//! Game HTTP through a local server.

use super::*;
use crate::app::daemon::steamworks_http::{self as h, outcome};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const BIG: usize = 3 * 1024 * 1024 + 17;

/// Reads one request: head, body.
async fn read_request(sock: &mut tokio::net::TcpStream) -> (String, Vec<u8>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        let n = sock.read(&mut chunk).await.unwrap();
        if n == 0 {
            return (String::new(), Vec::new());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let len = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().to_string())
        })
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[end..].to_vec();
    while body.len() < len {
        let n = sock.read(&mut chunk).await.unwrap();
        body.extend_from_slice(&chunk[..n]);
    }
    (head, body)
}

/// Local server; returns its base URL.
async fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let (head, body) = read_request(&mut sock).await;
                let target = head.split_whitespace().nth(1).unwrap_or("");
                let path = target.split('?').next().unwrap_or("").to_string();
                match path.as_str() {
                    "/hello" => {
                        let reply = "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nX-Test: a\r\n\
                                     Set-Cookie: x=1\r\nSet-Cookie: y=2\r\nConnection: close\r\n\r\nhello world";
                        sock.write_all(reply.as_bytes()).await.unwrap();
                    }
                    "/echo" => {
                        let mut text = head.into_bytes();
                        text.extend_from_slice(&body);
                        let reply = format!(
                            "HTTP/1.1 201 Created\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            text.len()
                        );
                        sock.write_all(reply.as_bytes()).await.unwrap();
                        sock.write_all(&text).await.unwrap();
                    }
                    "/big" => {
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {BIG}\r\nConnection: close\r\n\r\n"
                        );
                        sock.write_all(reply.as_bytes()).await.unwrap();
                        let data: Vec<u8> = (0..BIG).map(|i| (i % 251) as u8).collect();
                        sock.write_all(&data).await.unwrap();
                    }
                    "/stall" => {
                        let reply = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nabc";
                        sock.write_all(reply.as_bytes()).await.unwrap();
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                    // Never answers.
                    _ => tokio::time::sleep(Duration::from_secs(30)).await,
                }
            });
        }
    });
    format!("http://{addr}")
}

fn send(token: u32, method: u8, url: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = token.to_le_bytes().to_vec();
    out.push(method);
    out.push(h::send_flag::VERIFY_CERT);
    // Activity 500 ms, no total.
    out.extend_from_slice(&500u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    put_blob(&mut out, url.as_bytes());
    out.extend_from_slice(&(headers.len() as u32).to_le_bytes());
    for (n, v) in headers {
        put_blob(&mut out, n.as_bytes());
        put_blob(&mut out, v.as_bytes());
    }
    put_blob(&mut out, body);
    out
}

fn read(token: u32, max: u32) -> Vec<u8> {
    let mut out = token.to_le_bytes().to_vec();
    out.extend_from_slice(&max.to_le_bytes());
    out
}

struct Head {
    status: u32,
    length: u64,
    headers: Vec<(String, String)>,
}

fn parse_head(body: &[u8]) -> Head {
    let mut f = Fields::new(body);
    assert_eq!(
        f.u8(),
        Some(outcome::OK),
        "{:?}",
        String::from_utf8_lossy(body)
    );
    let status = f.u32().unwrap();
    let length = f.u64().unwrap();
    let n = f.u32().unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let headers = (0..n)
        .map(|_| (text(f.blob().unwrap()), text(f.blob().unwrap())))
        .collect();
    Head {
        status,
        length,
        headers,
    }
}

/// Reads until END; returns body.
async fn drain(game: &mut Game, id: &mut u32, token: u32, max: u32) -> (Vec<u8>, usize) {
    let mut body = Vec::new();
    let mut reads = 0;
    loop {
        *id += 1;
        let (code, reply) = game.ask(*id, h::cmd::HTTP_READ, &read(token, max)).await;
        assert_eq!(code, status::OK);
        let mut f = Fields::new(&reply);
        match f.u8().unwrap() {
            outcome::OK => {
                let chunk = f.blob().unwrap();
                assert!(chunk.len() <= max as usize);
                body.extend_from_slice(chunk);
                reads += 1;
            }
            outcome::END => return (body, reads),
            other => panic!("outcome {other}"),
        }
    }
}

#[tokio::test]
async fn get_returns_status_headers_and_body() {
    let base = server().await;
    let (mut game, _) = Game::connect(Fake::logged_in(), Arc::default(), hello(480), None).await;
    let url = format!("{base}/hello");
    let (code, reply) = game
        .ask(1, h::cmd::HTTP_SEND, &send(5, 1, &url, &[], b""))
        .await;
    assert_eq!(code, status::OK);
    let head = parse_head(&reply);
    assert_eq!((head.status, head.length), (200, 11));
    let cookies: Vec<_> = head
        .headers
        .iter()
        .filter(|(n, _)| n == "set-cookie")
        .map(|(_, v)| v.as_str())
        .collect();
    assert_eq!(cookies, ["x=1", "y=2"], "repeated headers kept");
    assert!(head.headers.contains(&("x-test".into(), "a".into())));
    let mut id = 1;
    let (body, _) = drain(&mut game, &mut id, 5, 4).await;
    assert_eq!(body, b"hello world");
    // Ended transfers are gone.
    let (_, reply) = game.ask(50, h::cmd::HTTP_READ, &read(5, 4)).await;
    assert_eq!(reply[0], outcome::FAILED);
    game.hang_up().await;
}

#[tokio::test]
async fn post_sends_headers_and_body() {
    let base = server().await;
    let (mut game, _) = Game::connect(Fake::logged_in(), Arc::default(), hello(480), None).await;
    let url = format!("{base}/echo?q=1");
    let headers = [
        ("User-Agent", "Valve/Steam HTTP Client 1.0"),
        ("Content-Type", "application/x-www-form-urlencoded"),
        ("Cookie", "a=b"),
    ];
    let body = send(9, 3, &url, &headers, b"k=v&x=%20");
    let (code, reply) = game.ask(1, h::cmd::HTTP_SEND, &body).await;
    assert_eq!(code, status::OK);
    assert_eq!(parse_head(&reply).status, 201);
    let mut id = 1;
    let (echo, _) = drain(&mut game, &mut id, 9, 64 * 1024).await;
    let echo = String::from_utf8(echo).unwrap();
    assert!(echo.starts_with("POST /echo?q=1 HTTP/1.1\r\n"), "{echo}");
    let lower = echo.to_ascii_lowercase();
    assert!(
        lower.contains("user-agent: valve/steam http client 1.0\r\n"),
        "{echo}"
    );
    assert!(lower.contains("cookie: a=b\r\n"));
    assert!(lower.contains("content-length: 9\r\n"));
    assert!(echo.ends_with("\r\n\r\nk=v&x=%20"));
    game.hang_up().await;
}

#[tokio::test]
async fn large_bodies_arrive_in_bounded_chunks() {
    let base = server().await;
    let (mut game, _) = Game::connect(Fake::logged_in(), Arc::default(), hello(480), None).await;
    let url = format!("{base}/big");
    let (_, reply) = game
        .ask(1, h::cmd::HTTP_SEND, &send(1, 1, &url, &[], b""))
        .await;
    assert_eq!(parse_head(&reply).length, BIG as u64);
    let mut id = 1;
    let (body, reads) = drain(&mut game, &mut id, 1, 256 * 1024).await;
    assert_eq!(body.len(), BIG);
    assert!(body.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8));
    assert!(reads >= BIG / (256 * 1024), "{reads}");
    game.hang_up().await;
}

#[tokio::test]
async fn silence_times_out() {
    let base = server().await;
    let (mut game, _) = Game::connect(Fake::logged_in(), Arc::default(), hello(480), None).await;
    let url = format!("{base}/never");
    let (code, reply) = game
        .ask(1, h::cmd::HTTP_SEND, &send(1, 1, &url, &[], b""))
        .await;
    assert_eq!((code, reply[0]), (status::OK, outcome::TIMED_OUT));
    // Token is free again.
    let url = format!("{base}/stall");
    let (_, reply) = game
        .ask(2, h::cmd::HTTP_SEND, &send(1, 1, &url, &[], b""))
        .await;
    assert_eq!(parse_head(&reply).status, 200);
    let (_, reply) = game.ask(3, h::cmd::HTTP_READ, &read(1, 1024)).await;
    assert_eq!(reply[0], outcome::OK);
    let (_, reply) = game.ask(4, h::cmd::HTTP_READ, &read(1, 1024)).await;
    assert_eq!(reply[0], outcome::TIMED_OUT, "stalled body");
    game.hang_up().await;
}

#[tokio::test]
async fn cancel_and_refusals() {
    let base = server().await;
    let (mut game, _) = Game::connect(Fake::logged_in(), Arc::default(), hello(480), None).await;
    let url = format!("{base}/hello");
    game.ask(1, h::cmd::HTTP_SEND, &send(3, 1, &url, &[], b""))
        .await;
    let (code, reply) = game
        .ask(2, h::cmd::HTTP_SEND, &send(3, 1, &url, &[], b""))
        .await;
    assert_eq!(code, status::MALFORMED, "token in use");
    assert!(!reply.is_empty());
    let (_, found) = game.ask(3, h::cmd::HTTP_CANCEL, &3u32.to_le_bytes()).await;
    assert_eq!(found, vec![1]);
    let (_, reply) = game.ask(4, h::cmd::HTTP_READ, &read(3, 16)).await;
    assert_eq!(reply[0], outcome::FAILED);
    let bad = send(4, 1, "file:///etc/passwd", &[], b"");
    assert_eq!(
        game.ask(5, h::cmd::HTTP_SEND, &bad).await.0,
        status::MALFORMED
    );
    // Unreachable port: transport failure.
    // Windows retries refused connects: may time out.
    let dead = send(6, 1, "http://127.0.0.1:1/", &[], b"");
    let (code, reply) = game.ask(6, h::cmd::HTTP_SEND, &dead).await;
    assert_eq!(code, status::OK);
    assert!(
        [outcome::FAILED, outcome::TIMED_OUT].contains(&reply[0]),
        "outcome {}",
        reply[0]
    );
    game.hang_up().await;
}

#[tokio::test]
async fn works_without_a_steam_session() {
    let base = server().await;
    let fake = offline(&[(480, vec![0xCC])]);
    let (mut game, _) = Game::connect(fake, Arc::default(), hello(480), None).await;
    let url = format!("{base}/hello");
    let (code, reply) = game
        .ask(1, h::cmd::HTTP_SEND, &send(1, 1, &url, &[], b""))
        .await;
    assert_eq!(code, status::OK);
    assert_eq!(parse_head(&reply).status, 200);
    game.hang_up().await;
}

#[tokio::test]
async fn send_keeps_the_transfer_open() {
    let base = server().await;
    let conn = bare_conn(Fake::logged_in());
    let url = format!("{base}/stall");
    let req = request(1, h::cmd::HTTP_SEND, &send(1, 1, &url, &[], b""));
    respond(&conn, &req).await;
    assert_eq!(conn.http.open_count(), 1);
    drop(conn);
}
