use super::*;
use std::sync::{Arc, Mutex};
use steam_vent_proto::steammessages_depotbuilder_steamclient::ccontent_builder_get_missing_depot_chunks_response::Chunks;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Got {
    line: String,
    body: Vec<u8>,
}

type Log = Arc<Mutex<Vec<Got>>>;

/// Tiny HTTP server; fails the first `bad`.
async fn server(mut bad: usize, status: &'static str) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let log = Log::default();
    let seen = Arc::clone(&log);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let answer = if bad > 0 {
                bad -= 1;
                status
            } else {
                "200 OK"
            };
            let mut data = Vec::new();
            let mut buf = [0; 4096];
            let (head, length) = loop {
                let n = stream.read(&mut buf).await.unwrap();
                data.extend_from_slice(&buf[..n]);
                let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8(data[..end].to_vec()).unwrap();
                let length = head
                    .to_ascii_lowercase()
                    .split("content-length: ")
                    .nth(1)
                    .and_then(|l| l.split("\r\n").next()?.parse::<usize>().ok())
                    .unwrap();
                break (head, end + 4 + length);
            };
            while data.len() < length {
                let n = stream.read(&mut buf).await.unwrap();
                data.extend_from_slice(&buf[..n]);
            }
            let start = head.len() + 4;
            seen.lock().unwrap().push(Got {
                line: head.lines().next().unwrap().to_owned(),
                body: data[start..].to_vec(),
            });
            let reply =
                format!("HTTP/1.1 {answer}\r\ncontent-length: 3\r\nconnection: close\r\n\r\nwhy");
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (host, log)
}

struct FakeSteam {
    host: String,
    log: Log,
    /// Chunk names Steam wants.
    wanted: Vec<Vec<u8>>,
    /// Never satisfied when set.
    stuck: bool,
    started: Mutex<Option<(u64, u32)>>,
}

impl UploadService for FakeSteam {
    async fn init(&self, _: u32, _: u64) -> Result<CContentBuilder_InitDepotBuild_Response> {
        let mut out = CContentBuilder_InitDepotBuild_Response::new();
        out.set_aes_key(vec![3; 32]);
        out.set_url_host(self.host.clone());
        out.set_baseline_manifestid(77);
        out.set_chunk_size(4);
        Ok(out)
    }

    async fn start(&self, _: u32, _: u64, baseline: u64, size: u32) -> Result<u64> {
        *self.started.lock().unwrap() = Some((baseline, size));
        Ok(9)
    }

    async fn missing(
        &self,
        _: u32,
        _: u64,
    ) -> Result<CContentBuilder_GetMissingDepotChunks_Response> {
        let log = self.log.lock().unwrap();
        let mut out = CContentBuilder_GetMissingDepotChunks_Response::new();
        for sha in &self.wanted {
            let name = hex::encode(sha);
            if self.stuck || !log.iter().any(|g| g.line.contains(&name)) {
                let mut chunk = Chunks::new();
                chunk.set_sha(sha.clone());
                out.missing_chunks.push(chunk);
                // Pages hold one chunk here.
                break;
            }
        }
        Ok(out)
    }

    async fn finish(&self, _: u32, _: u64) -> Result<u64> {
        Ok(1234)
    }
}

async fn upload(steam: &FakeSteam, progress: &Progress<'_>) -> Result<u64> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), b"aaaabbbbcccc").unwrap();
    let spool = tempfile::tempdir().unwrap();
    let http = upload_client().unwrap();
    let (dir, spool) = (dir.path().to_owned(), spool.path().to_owned());
    upload_content(&http, steam, 480, 5, dir, spool, progress).await
}

async fn steam(stuck: bool, bad: usize, status: &'static str) -> FakeSteam {
    let (host, log) = server(bad, status).await;
    FakeSteam {
        host,
        log,
        // Steam already has "bbbb".
        wanted: [b"aaaa", b"cccc"]
            .map(|c| Sha1::digest(c).to_vec())
            .to_vec(),
        stuck,
        started: Mutex::default(),
    }
}

#[tokio::test]
async fn only_missing_chunks_go_up() {
    let steam = steam(false, 0, "").await;
    let stages = Mutex::new(Vec::new());
    let progress = |stage, done, total| stages.lock().unwrap().push((stage, done, total));
    assert_eq!(upload(&steam, &progress).await.unwrap(), 1234);
    let log = steam.log.lock().unwrap();
    assert_eq!(log.len(), 3);
    assert_eq!(
        log[0].line,
        "POST /manifestupload?appid=480&buildid=9 HTTP/1.1"
    );
    assert!(log[0].body.starts_with(b"PK"));
    let size = u32::try_from(log[0].body.len()).unwrap();
    assert_eq!(*steam.started.lock().unwrap(), Some((77, size)));
    let name = hex::encode(Sha1::digest(b"aaaa"));
    let body = &log[1].body;
    let expected = format!(
        "PUT /chunkupload/{name}?appid=480&depotid=480&buildid=9\
         &compressed_crc={}&compressed_size={} HTTP/1.1",
        crc32fast::hash(body),
        body.len()
    );
    assert_eq!(log[1].line, expected);
    let stages = stages.lock().unwrap();
    assert_eq!(stages[0], (stage::PREPARING_CONTENT, 0, 0));
    let last = stages.last().unwrap();
    assert_eq!(last.0, stage::UPLOADING_CONTENT);
    assert_eq!(last.1, (log[1].body.len() + log[2].body.len()) as u64);
}

#[tokio::test]
async fn refusals_and_loops_end() {
    let refused = steam(false, 1, "400 Bad Request").await;
    let error = upload(&refused, &|_, _, _| {}).await.unwrap_err();
    assert!(format!("{error:#}").contains("HTTP 400"), "{error:#}");
    assert_eq!(refused.log.lock().unwrap().len(), 1, "no retry");
    let stuck = steam(true, 0, "").await;
    assert!(upload(&stuck, &|_, _, _| {}).await.is_err());
}

#[tokio::test]
async fn server_errors_are_retried() {
    let (host, log) = server(2, "503 Busy").await;
    let request = upload_client().unwrap().put(host);
    send(request, vec![1, 2], "test").await.unwrap();
    assert_eq!(log.lock().unwrap().len(), 3);
}

#[test]
fn plan_reads_newer_fields() {
    let mut init = CContentBuilder_InitDepotBuild_Response::new();
    assert!(plan(&init).is_err(), "no key");
    init.set_aes_key(vec![1; 32]);
    assert!(plan(&init).is_err(), "no host");
    let fields = init.special_fields.mut_unknown_fields();
    fields.add_varint(init_field::METHOD, 7);
    fields.add_length_delimited(init_field::CHUNK_HOST, b"chunks".to_vec());
    fields.add_length_delimited(init_field::MANIFEST_HOST, b"manifests".to_vec());
    let got = plan(&init).unwrap();
    assert_eq!(
        (&*got.manifest_host, &*got.chunk_host),
        ("manifests", "chunks")
    );
    assert_eq!(base_url(&got.chunk_host), "https://chunks");
    let mut other = CContentBuilder_InitDepotBuild_Response::new();
    other.set_aes_key(vec![1; 32]);
    other.set_url_host("h".into());
    let fields = other.special_fields.mut_unknown_fields();
    fields.add_varint(init_field::METHOD, 5);
    assert!(plan(&other).is_err(), "old chunk format");
}

#[test]
fn untouched_fields_stay_unset() {
    let changes = ItemChanges {
        id: 5,
        title: Some(String::new()),
        ..ItemChanges::default()
    };
    let msg = update_message(480, &changes, None, Uploaded::default());
    let mut expected = CMsgClientUCMUpdatePublishedFile::new();
    expected.set_app_id(480);
    expected.set_published_file_id(5);
    expected.set_title(String::new());
    expected.set_update_title(true);
    expected.set_clear_in_progress(true);
    assert_eq!(msg, expected);
}

#[test]
fn every_change_is_carried() {
    let changes = ItemChanges {
        id: 5,
        visibility: Some(0),
        tags: Some(Vec::new()),
        metadata: Some("m".into()),
        note: Some("n".into()),
        clear_pairs: true,
        removed_pairs: vec!["old".into()],
        pairs: vec![("k".into(), "v".into())],
        previews: vec![
            PreviewChange {
                index: None,
                kind: Some(1),
                source: PreviewSource::Id("yt".into()),
            },
            PreviewChange {
                index: Some(2),
                kind: None,
                source: PreviewSource::File("/x/shot.png".into()),
            },
        ],
        removed_previews: vec![4],
        descriptors: vec![3],
        removed_descriptors: vec![1],
        ..ItemChanges::default()
    };
    let uploaded = Uploaded {
        main: Some("main".into()),
        extra: vec!["cloud".into()],
    };
    let msg = update_message(480, &changes, Some(88), uploaded);
    assert!(msg.update_tags() && msg.update_visibility() && msg.remove_all_kvtags());
    assert_eq!((msg.visibility, msg.content_manifest), (Some(0), Some(88)));
    assert_eq!(msg.preview_file_name(), "main");
    assert_eq!(msg.change_description(), "n");
    assert_eq!(msg.kvtags[0].value(), "v");
    assert_eq!(msg.previews[0].videoid(), "yt");
    assert_eq!(msg.previews[0].update_index, Some(-1));
    assert_eq!(msg.previews[1].internal_file_name(), "cloud");
    assert_eq!(msg.previews[1].original_file_name(), "shot.png");
    assert_eq!(msg.previews[1].update_index, Some(2));
    assert_eq!(msg.previews[1].preview_type, None);
    assert_eq!(msg.previews_to_remove, [4]);
    assert_eq!(msg.content_descriptors_to_add, [3]);
    assert_eq!(msg.content_descriptors_to_remove, [1]);
}

#[test]
fn preview_names_avoid_saves() {
    let name = preview_name(5, Path::new("/a/save.PNG"), &"ab".repeat(20));
    assert_eq!(name, "workshop_preview_5_abababababab.png");
    let name = preview_name(5, Path::new("/a/../x"), &"ab".repeat(20));
    assert_eq!(name, "workshop_preview_5_abababababab.img");
}
