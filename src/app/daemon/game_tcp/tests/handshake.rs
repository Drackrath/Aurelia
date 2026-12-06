use super::*;

const TOKEN: Token = [0xAB; TOKEN_LEN];

fn table() -> Mutex<Tokens> {
    let mut t = Tokens::default();
    t.issue(480, TOKEN, Instant::now());
    Mutex::new(t)
}

/// Raw frame bytes.
fn frame(channel: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![channel];
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn hello(app_id: u32) -> Vec<u8> {
    let mut out = 1u32.to_le_bytes().to_vec();
    out.extend_from_slice(&app_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

async fn run(bytes: Vec<u8>, table: &Mutex<Tokens>) -> Option<(u32, Vec<u8>)> {
    let mut reader = std::io::Cursor::new(bytes);
    authenticate(&mut reader, table).await
}

#[tokio::test]
async fn good_token_then_hello_admits() {
    let hex = hex::encode(TOKEN);
    let mut bytes = frame(proto::C_SW_TOKEN, hex.as_bytes());
    bytes.extend(frame(proto::C_SW_HELLO, &hello(480)));
    let got = run(bytes, &table()).await;
    assert_eq!(got, Some((480, hello(480))));
}

#[tokio::test]
async fn uppercase_hex_is_accepted() {
    let hex = hex::encode_upper(TOKEN);
    let mut bytes = frame(proto::C_SW_TOKEN, hex.as_bytes());
    bytes.extend(frame(proto::C_SW_HELLO, &hello(480)));
    assert!(run(bytes, &table()).await.is_some());
}

#[tokio::test]
async fn wrong_token_closes_silently() {
    let hex = hex::encode([0x11u8; TOKEN_LEN]);
    let mut bytes = frame(proto::C_SW_TOKEN, hex.as_bytes());
    bytes.extend(frame(proto::C_SW_HELLO, &hello(480)));
    assert_eq!(run(bytes, &table()).await, None);
}

#[tokio::test]
async fn hello_first_is_rejected() {
    let bytes = frame(proto::C_SW_HELLO, &hello(480));
    assert_eq!(run(bytes, &table()).await, None);
}

#[tokio::test]
async fn wrong_length_token_is_rejected() {
    let hex = hex::encode(TOKEN);
    // Raw bytes, not hex.
    for payload in [&TOKEN[..], &hex.as_bytes()[..62], b"zz"] {
        let mut bytes = frame(proto::C_SW_TOKEN, payload);
        bytes.extend(frame(proto::C_SW_HELLO, &hello(480)));
        assert_eq!(run(bytes, &table()).await, None);
    }
}

#[tokio::test]
async fn non_hex_token_is_rejected() {
    let bad = "g".repeat(TOKEN_LEN * 2);
    let mut bytes = frame(proto::C_SW_TOKEN, bad.as_bytes());
    bytes.extend(frame(proto::C_SW_HELLO, &hello(480)));
    assert_eq!(run(bytes, &table()).await, None);
}

#[tokio::test]
async fn token_without_hello_is_rejected() {
    let hex = hex::encode(TOKEN);
    let mut bytes = frame(proto::C_SW_TOKEN, hex.as_bytes());
    bytes.extend(frame(proto::C_SW_REQUEST, &[0; 13]));
    assert_eq!(run(bytes, &table()).await, None);
}

#[tokio::test]
async fn huge_length_is_never_read() {
    let mut bytes = vec![proto::C_SW_TOKEN];
    bytes.extend_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(run(bytes, &table()).await, None);
}

#[tokio::test]
async fn lease_grants_and_revokes_on_close() {
    // Process-wide listener, set once.
    let addr = match TCP_ADDR.get() {
        Some(addr) => *addr,
        None => start().await.unwrap(),
    };
    assert_eq!(addr.ip(), std::net::Ipv4Addr::LOCALHOST);
    let (client, daemon) = tokio::io::duplex(1024);
    let (reader, writer) = proto::split_shared(daemon);
    let server =
        tokio::spawn(async move { serve_lease(reader, writer, &480u32.to_le_bytes()).await });
    let (mut client_read, mut client_write) = tokio::io::split(client);
    let (kind, payload) = proto::read_frame(&mut client_read).await.unwrap().unwrap();
    assert_eq!(kind, proto::C_SW_LEASE_GRANT);
    let (port, token) = parse_grant(&payload).unwrap();
    assert_eq!(port, addr.port());
    assert_eq!(
        tokens().lock().unwrap().admit(&token, Instant::now()),
        Some(480)
    );
    // Launch over: close the lease.
    tokio::io::AsyncWriteExt::shutdown(&mut client_write)
        .await
        .unwrap();
    drop(client_write);
    drop(client_read);
    server.await.unwrap().unwrap();
    assert_eq!(tokens().lock().unwrap().admit(&token, Instant::now()), None);
}

#[tokio::test]
async fn tcp_rejects_bad_token_without_reply() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        serve_connection(stream).await;
    });
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let hex = hex::encode([0x5Au8; TOKEN_LEN]);
    proto::write_frame(&mut stream, proto::C_SW_TOKEN, hex.as_bytes())
        .await
        .unwrap();
    proto::write_frame(&mut stream, proto::C_SW_HELLO, &hello(480))
        .await
        .unwrap();
    // Closed with nothing written.
    let mut buf = [0u8; 1];
    let n = stream.read(&mut buf).await.unwrap_or(0);
    assert_eq!(n, 0);
    server.await.unwrap();
}
