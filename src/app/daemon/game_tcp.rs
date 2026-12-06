//! Localhost TCP for Windows stand-in DLLs.

use std::net::SocketAddr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

use super::proto;
use aurelia::launch::stand_in_dll::{Lease, LeaseFuture};

/// Token length in bytes.
pub const TOKEN_LEN: usize = 32;
/// Unused tokens expire after this.
pub const UNUSED_TTL: Duration = Duration::from_secs(10 * 60);
/// Time allowed for the token frame.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

/// One raw token.
pub type Token = [u8; TOKEN_LEN];

/// Equal without early exit.
pub fn ct_eq(a: &Token, b: &Token) -> bool {
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

#[derive(Debug)]
struct Entry {
    id: u64,
    token: Token,
    app_id: u32,
    issued: Instant,
    used: bool,
}

/// Live tokens and their apps.
#[derive(Debug, Default)]
pub struct Tokens {
    entries: Vec<Entry>,
    next_id: u64,
}

impl Tokens {
    /// Register `token`; returns its id.
    pub fn issue(&mut self, app_id: u32, token: Token, now: Instant) -> u64 {
        self.next_id += 1;
        self.entries.push(Entry {
            id: self.next_id,
            token,
            app_id,
            issued: now,
            used: false,
        });
        self.next_id
    }

    /// App of a valid token.
    pub fn admit(&mut self, token: &Token, now: Instant) -> Option<u32> {
        self.entries
            .retain(|e| e.used || now.duration_since(e.issued) < UNUSED_TTL);
        let mut found = None;
        // Compare every entry; no early exit.
        for (i, entry) in self.entries.iter().enumerate() {
            if ct_eq(&entry.token, token) && entry.app_id != 0 {
                found = Some(i);
            }
        }
        let entry = &mut self.entries[found?];
        entry.used = true;
        Some(entry.app_id)
    }

    /// Forget one token.
    pub fn revoke(&mut self, id: u64) {
        self.entries.retain(|e| e.id != id);
    }
}

fn tokens() -> &'static Mutex<Tokens> {
    static TOKENS: OnceLock<Mutex<Tokens>> = OnceLock::new();
    TOKENS.get_or_init(Mutex::default)
}

static TCP_ADDR: OnceLock<SocketAddr> = OnceLock::new();

/// Revokes its token on drop.
struct Revoke(u64);

impl Drop for Revoke {
    fn drop(&mut self) {
        if let Ok(mut t) = tokens().lock() {
            t.revoke(self.0);
        }
    }
}

/// Fresh random token.
fn random_token() -> Token {
    let mut token = [0u8; TOKEN_LEN];
    rand::fill(&mut token[..]);
    token
}

/// Issue in this process.
fn issue_local(app_id: u32) -> Result<(SocketAddr, Token, Revoke)> {
    let Some(addr) = TCP_ADDR.get().copied() else {
        bail!("the daemon's stand-in TCP listener is not running");
    };
    if app_id == 0 {
        bail!("no app id for the stand-in token");
    }
    let token = random_token();
    let id = tokens()
        .lock()
        .map_err(|_| anyhow::anyhow!("token table poisoned"))?
        .issue(app_id, token, Instant::now());
    Ok((addr, token, Revoke(id)))
}

/// Grant payload: port, then token.
pub fn grant_payload(port: u16, token: &Token) -> Vec<u8> {
    let mut out = port.to_le_bytes().to_vec();
    out.extend_from_slice(token);
    out
}

/// Parse a grant; `None` when refused.
pub fn parse_grant(payload: &[u8]) -> Option<(u16, Token)> {
    let port = u16::from_le_bytes(payload.get(..2)?.try_into().ok()?);
    let token: Token = payload.get(2..)?.try_into().ok()?;
    (port != 0).then_some((port, token))
}

/// Ask the running daemon for one.
async fn issue_remote(app_id: u32) -> Result<Lease> {
    let mut stream = super::transport::connect()
        .await
        .context("cannot reach the Aurelia daemon")?;
    proto::write_frame(&mut stream, proto::C_SW_LEASE, &app_id.to_le_bytes()).await?;
    let reply = proto::read_frame(&mut stream)
        .await?
        .context("the daemon closed before granting a token")?;
    let grant = match reply {
        (proto::C_SW_LEASE_GRANT, payload) => parse_grant(&payload),
        _ => None,
    };
    let Some((port, token)) = grant else {
        bail!("the daemon refused a stand-in token (is its TCP listener up?)");
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], port)).to_string();
    // Open stream keeps the token.
    Ok(Lease::new(addr, hex::encode(token), Box::new(stream)))
}

/// Issuer for `aurelia::launch::stand_in_dll`.
pub fn issue_game_token(app_id: u32) -> LeaseFuture {
    Box::pin(async move {
        if TCP_ADDR.get().is_some() {
            let (addr, token, revoke) = issue_local(app_id)?;
            return Ok(Lease::new(
                addr.to_string(),
                hex::encode(token),
                Box::new(revoke),
            ));
        }
        issue_remote(app_id).await
    })
}

/// Grant a token, hold until close.
pub async fn serve_lease<R, W>(
    mut reader: R,
    writer: proto::SharedWriter<W>,
    payload: &[u8],
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let app_id = payload
        .try_into()
        .map(u32::from_le_bytes)
        .unwrap_or_default();
    let issued = issue_local(app_id);
    let reply = match &issued {
        Ok((addr, token, _)) => grant_payload(addr.port(), token),
        Err(e) => {
            tracing::warn!(app_id, "stand-in: token refused: {e:#}");
            Vec::new()
        }
    };
    proto::send_frame(&writer, proto::C_SW_LEASE_GRANT, &reply).await?;
    let Ok((_, _, revoke)) = issued else {
        return Ok(());
    };
    // Launch ends when this closes.
    while let Ok(Some(_)) = proto::read_frame(&mut reader).await {}
    drop(revoke);
    Ok(())
}

/// Hex token frame, else `None`.
pub async fn read_token<R: AsyncRead + Unpin>(reader: &mut R) -> Option<Token> {
    let channel = reader.read_u8().await.ok()?;
    let len = reader.read_u32().await.ok()?;
    if channel != proto::C_SW_TOKEN || len != (TOKEN_LEN * 2) as u32 {
        return None;
    }
    let mut hex_token = [0u8; TOKEN_LEN * 2];
    reader.read_exact(&mut hex_token).await.ok()?;
    let mut token = [0u8; TOKEN_LEN];
    hex::decode_to_slice(hex_token, &mut token).ok()?;
    Some(token)
}

/// Token check, then the hello.
///
/// `None` closes without an answer.
pub async fn authenticate<R: AsyncRead + Unpin>(
    reader: &mut R,
    table: &Mutex<Tokens>,
) -> Option<(u32, Vec<u8>)> {
    let token = tokio::time::timeout(AUTH_TIMEOUT, read_token(reader))
        .await
        .ok()??;
    let app_id = table.lock().ok()?.admit(&token, Instant::now())?;
    let hello = tokio::time::timeout(AUTH_TIMEOUT, proto::read_frame(reader))
        .await
        .ok()?
        .ok()??;
    match hello {
        (proto::C_SW_HELLO, payload) => Some((app_id, payload)),
        _ => None,
    }
}

/// Bind 127.0.0.1 and serve.
pub async fn start() -> Result<SocketAddr> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .context("cannot bind the stand-in TCP listener")?;
    let addr = listener.local_addr()?;
    let _ = TCP_ADDR.set(addr);
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    tokio::spawn(serve_connection(stream));
                }
                Err(e) => {
                    tracing::warn!("daemon: stand-in TCP accept error: {e:#}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    });
    Ok(addr)
}

/// One DLL connection.
async fn serve_connection(stream: tokio::net::TcpStream) {
    let _ = stream.set_nodelay(true);
    let (mut reader, writer) = proto::split_shared(stream);
    let Some((app_id, hello)) = authenticate(&mut reader, tokens()).await else {
        tracing::debug!("daemon: dropped an unauthenticated stand-in TCP connection");
        return;
    };
    let admit = super::steamworks::Admit::Token(app_id);
    if let Err(e) = super::server::serve_game(reader, writer, &hello, admit).await {
        tracing::warn!("daemon: stand-in TCP game failed: {e:#}");
    }
}

#[cfg(test)]
mod tests;
