//! Item uploads over IPC.

use super::*;
use crate::app::daemon::steamworks_workshop::{Pace, cmd::UGC_PUBLISH, parse};
use aurelia::steam_client::workshop_publish::{PreviewChange, PreviewSource};
use std::time::{Duration, Instant};

/// This system's absolute path.
fn absolute(name: &str) -> String {
    let root = if cfg!(windows) { "C:\\" } else { "/" };
    format!("{root}{name}")
}

struct Body(Vec<u8>);

impl Body {
    fn text(mut self, value: Option<&str>) -> Self {
        self.0.push(u8::from(value.is_some()));
        if let Some(value) = value {
            put_blob(&mut self.0, value.as_bytes());
        }
        self
    }

    fn bytes(mut self, bytes: &[u8]) -> Self {
        self.0.extend_from_slice(bytes);
        self
    }

    fn number(self, value: u32) -> Self {
        self.bytes(&value.to_le_bytes())
    }

    fn blob(mut self, value: &str) -> Self {
        put_blob(&mut self.0, value.as_bytes());
        self
    }
}

fn changes(id: u64, content: &str) -> Vec<u8> {
    Body(id.to_le_bytes().to_vec())
        // German, title, no text, metadata, note.
        .bytes(&[1])
        .number(1)
        .text(Some("Title"))
        .text(None)
        .text(Some("meta"))
        .text(Some("note"))
        // Public, one tag, no admin tags.
        .bytes(&[1])
        .number(0)
        .bytes(&[1])
        .number(1)
        .blob("Maps")
        .bytes(&[0])
        .text(Some(content))
        .text(None)
        // Pairs: keep, remove one, add one.
        .bytes(&[0])
        .number(1)
        .blob("old")
        .number(1)
        .blob("k")
        .blob("v")
        // A new video, a replaced file.
        .number(2)
        .bytes(&[0, 1])
        .number(1)
        .bytes(&[1])
        .blob("video")
        .bytes(&[1])
        .number(3)
        .bytes(&[0, 0])
        .blob(&absolute("shot.png"))
        .number(1)
        .number(7)
        .number(0)
        .number(1)
        .number(5)
        .text(None)
        .text(Some("v2"))
        .0
}

fn expected() -> ItemChanges {
    ItemChanges {
        id: 5,
        language: Some(1),
        title: Some("Title".into()),
        metadata: Some("meta".into()),
        note: Some("note".into()),
        visibility: Some(0),
        tags: Some(vec!["Maps".into()]),
        content: Some(absolute("mod").into()),
        removed_pairs: vec!["old".into()],
        pairs: vec![("k".into(), "v".into())],
        previews: vec![
            PreviewChange {
                index: None,
                kind: Some(1),
                source: PreviewSource::Id("video".into()),
            },
            PreviewChange {
                index: Some(3),
                kind: None,
                source: PreviewSource::File(absolute("shot.png").into()),
            },
        ],
        removed_previews: vec![7],
        removed_descriptors: vec![5],
        branch_max: Some("v2".into()),
        ..ItemChanges::default()
    }
}

#[test]
fn bodies_parse_exactly() {
    let body = changes(5, &absolute("mod"));
    assert_eq!(parse(&body), Some(expected()));
    for cut in 0..body.len() {
        assert_eq!(parse(&body[..cut]), None, "cut at {cut}");
    }
    assert_eq!(parse(&[&body[..], &[0]].concat()), None);
    assert_eq!(parse(&changes(5, "relative/mod")), None);
    assert_eq!(parse(&changes(0, &absolute("mod"))), None);
}

#[test]
fn progress_is_paced() {
    let (pace, now) = (Pace::default(), Instant::now());
    assert!(pace.due(2, now));
    assert!(!pace.due(2, now));
    assert!(pace.due(3, now), "new status");
    assert!(pace.due(3, now + Duration::from_secs(1)));
}

#[tokio::test]
async fn uploads_report_progress_and_result() {
    let fake = Arc::new(Fake {
        steam_id: Mutex::new(Some(SID)),
        publish: true,
        ..Fake::default()
    });
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let body = changes(5, &absolute("mod"));
    proto::write_frame(
        &mut game.stream,
        proto::C_SW_REQUEST,
        &request(1, UGC_PUBLISH, &body),
    )
    .await
    .unwrap();
    let (mut pushed, mut answer) = (Vec::new(), None);
    while answer.is_none() || pushed.len() < 2 {
        match game.next().await {
            (proto::C_SW_PUSH, payload) => pushed.push(payload),
            (_, payload) => answer = Some(payload[4..].to_vec()),
        }
    }
    let mut first = vec![UGC_PUBLISH];
    first.extend_from_slice(&5u64.to_le_bytes());
    first.extend_from_slice(&2u32.to_le_bytes());
    first.extend_from_slice(&[0; 16]);
    assert_eq!(pushed[0], first);
    assert_eq!((pushed[1][9], pushed[1][13], pushed[1][21]), (3, 1, 10));
    let mut done = vec![status::OK, 1, 0, 0, 0, 1];
    done.extend_from_slice(&99u64.to_le_bytes());
    assert_eq!(answer, Some(done));
    assert_eq!(*fake.ugc_updates.lock().unwrap(), [(480, expected())]);
    let bad = game.ask(2, UGC_PUBLISH, &[1]).await;
    assert_eq!(bad.0, status::MALFORMED);
    game.hang_up().await;
}

#[tokio::test]
async fn uploads_need_the_switch() {
    let fake = Fake::logged_in();
    let router = Arc::new(Router::default());
    let (mut game, _) = Game::connect(fake.clone(), router, hello(480), None).await;
    let body = changes(5, &absolute("mod"));
    let answer = game.ask(1, UGC_PUBLISH, &body).await;
    assert_eq!(answer.0, status::FAILED);
    assert!(fake.ugc_updates.lock().unwrap().is_empty());
    game.hang_up().await;
}
