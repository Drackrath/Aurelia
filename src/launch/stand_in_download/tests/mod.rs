use super::*;
use crate::launch::stand_in_lib::tests::{lib32, lib64};
use crate::launch::stand_in_pe::tests::pe_fixture;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type Files = HashMap<String, Vec<u8>>;

/// The four real release files.
fn release_files() -> Files {
    let dll = pe_fixture(0x8664, true, &["CreateInterface"]);
    let exe = pe_fixture(0x8664, false, &[]);
    [
        ("aureliaworks_linux_x86_64.so", lib64()),
        ("aureliaworks_linux_i686.so", lib32()),
        ("aureliaworks_windows_x86_64.dll", dll),
        ("aureliaworks-host.exe", exe),
    ]
    .map(|(n, b)| (n.to_string(), b))
    .into()
}

fn sums(files: &Files) -> Vec<u8> {
    let line = |(n, b): (&String, &Vec<u8>)| format!("{}  {n}\n", hex::encode(Sha256::digest(b)));
    files.iter().map(line).collect::<String>().into_bytes()
}

/// Serves a release; returns API URL.
async fn serve(files: Files) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let assets: Vec<_> = files
        .iter()
        .map(|(n, b)| {
            serde_json::json!({
                "name": n, "size": b.len(), "browser_download_url": format!("{base}/{n}"),
            })
        })
        .collect();
    let api = serde_json::json!({ "tag_name": "v0.1.0", "assets": assets });
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(sock.read_u8().await.unwrap());
            }
            let head = String::from_utf8(head).unwrap();
            let path = head.split_whitespace().nth(1).unwrap();
            let body = match path.trim_start_matches('/') {
                "latest" => Some(api.to_string().into_bytes()),
                name => files.get(name).cloned(),
            };
            let status = if body.is_some() {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let body = body.unwrap_or_default();
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(&body).await.unwrap();
        }
    });
    format!("{base}/latest")
}

async fn run(files: Files, linux: bool, dir: &Path) -> Result<Installed> {
    install_from(&serve(files).await, linux, dir, &mut |_, _| {}).await
}

/// Fails with `needle`, installs nothing.
async fn refused(files: Files, needle: &str) {
    let dir = tempfile::tempdir().unwrap();
    let err = format!("{:#}", run(files, true, dir.path()).await.unwrap_err());
    assert!(err.contains(needle), "{err}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

fn with_sums(mut files: Files) -> Files {
    files.insert(SUMS.into(), sums(&files));
    files
}

#[tokio::test]
async fn linux_gets_all_files_with_hashes() {
    let files = with_sums(release_files());
    let total: usize = release_files().values().map(Vec::len).sum();
    let dir = tempfile::tempdir().unwrap();
    let mut seen = Vec::new();
    let api = serve(files).await;
    let done = install_from(&api, true, dir.path(), &mut |n, t| seen.push((n, t)))
        .await
        .unwrap();
    assert_eq!(done.tag, "v0.1.0");
    for (_, rel) in wanted(true) {
        assert!(done.files.has(rel), "{rel}");
        stand_in_lib::verify(&dir.path().join(rel)).unwrap();
    }
    // One bar over all files.
    assert!(seen.is_sorted());
    assert_eq!(seen.last(), Some(&(total as u64, total as u64)));
}

#[tokio::test]
async fn other_systems_get_only_wine_files() {
    let dir = tempfile::tempdir().unwrap();
    let done = run(with_sums(release_files()), false, dir.path())
        .await
        .unwrap();
    assert!(done.files.win64.is_some() && done.files.host.is_some());
    assert!(done.files.sdk64.is_none() && done.files.sdk32.is_none());
    assert!(!dir.path().join("sdk64").exists());
}

#[tokio::test]
async fn changed_file_is_refused() {
    let mut files = with_sums(release_files());
    let exe = files.get_mut("aureliaworks-host.exe").unwrap();
    exe.push(0);
    refused(files, "does not match").await;
}

#[tokio::test]
async fn incomplete_release_is_refused() {
    refused(release_files(), "has no SHA256SUMS").await;
    let mut files = with_sums(release_files());
    files.remove("aureliaworks_linux_i686.so");
    refused(files, "has no aureliaworks_linux_i686.so").await;
    let mut files = release_files();
    files.insert(SUMS.into(), b"abc  aureliaworks_linux_x86_64.so\n".to_vec());
    refused(files, "no valid hash").await;
}

#[tokio::test]
async fn wrong_architecture_is_refused() {
    let mut files = release_files();
    files.insert("aureliaworks_linux_i686.so".into(), lib64());
    refused(
        with_sums(files),
        "aureliaworks_linux_i686.so is not a usable",
    )
    .await;
}

#[tokio::test]
async fn missing_release_points_to_path() {
    let api = serve(Files::new()).await.replace("latest", "none");
    let err = latest_release(&api).await.unwrap_err().to_string();
    assert!(err.contains("no published release"), "{err}");
    assert!(err.contains("--path"), "{err}");
}

#[test]
fn hash_lines_match_whole_names() {
    let (a, b) = ("a".repeat(64), "B".repeat(64));
    let sums = format!("{a}  lib.so.sig\r\n{b} *lib.so\r\n");
    assert_eq!(expected_hash(&sums, "lib.so").unwrap(), "b".repeat(64));
    assert!(expected_hash(&sums, "so").is_err());
}

mod update_check;
