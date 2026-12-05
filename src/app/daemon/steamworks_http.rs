//! Game `ISteamHTTP` transfers, wire side.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use reqwest::header::{HeaderName, HeaderValue};
use tokio::time::Instant;

use super::steamworks::{Fields, put_blob, status};

/// HTTP range 140-144.
pub mod cmd {
    pub const HTTP_SEND: u8 = 140;
    pub const HTTP_READ: u8 = 141;
    pub const HTTP_CANCEL: u8 = 142;

    pub fn is_http(command: u8) -> bool {
        (HTTP_SEND..=HTTP_CANCEL).contains(&command)
    }
}

/// First byte of HTTP answers.
pub mod outcome {
    /// Send: headers follow. Read: data.
    pub const OK: u8 = 0;
    /// Read: body complete.
    pub const END: u8 = 1;
    pub const FAILED: u8 = 2;
    pub const TIMED_OUT: u8 = 3;
}

/// `HTTP_SEND` flag bits.
pub mod send_flag {
    pub const VERIFY_CERT: u8 = 1;
}

/// Open transfers per game.
pub const MAX_TRANSFERS: usize = 64;
/// Largest `HTTP_READ` chunk.
pub const MAX_CHUNK: usize = 1 << 20;
pub const MAX_URL: usize = 8 * 1024;
pub const MAX_HEADERS: usize = 128;
/// Length when the server sent none.
pub const UNKNOWN_LENGTH: u64 = u64::MAX;
/// Idle limit if game set none.
pub const DEFAULT_ACTIVITY: Duration = Duration::from_secs(60);

/// A parsed `HTTP_SEND`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRequest {
    pub token: u32,
    pub method: reqwest::Method,
    pub verify: bool,
    /// Longest wait for any progress.
    pub activity: Duration,
    /// Whole-transfer limit, if any.
    pub total: Option<Duration>,
    pub url: reqwest::Url,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Vec<u8>,
}

/// `EHTTPMethod` value to method.
pub fn method_of(value: u8) -> Option<reqwest::Method> {
    Some(match value {
        1 => reqwest::Method::GET,
        2 => reqwest::Method::HEAD,
        3 => reqwest::Method::POST,
        4 => reqwest::Method::PUT,
        5 => reqwest::Method::DELETE,
        6 => reqwest::Method::OPTIONS,
        7 => reqwest::Method::PATCH,
        _ => return None,
    })
}

/// Parses one `HTTP_SEND` body.
pub fn parse_send(body: &[u8]) -> Option<SendRequest> {
    let mut f = Fields::new(body);
    let token = f.u32()?;
    let method = method_of(f.u8()?)?;
    let flags = f.u8()?;
    let activity_ms = f.u32()?;
    let total_ms = f.u32()?;
    let url = f.blob()?;
    if url.len() > MAX_URL {
        return None;
    }
    let url = reqwest::Url::parse(std::str::from_utf8(url).ok()?).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    let count = usize::try_from(f.u32()?).ok()?;
    if count > MAX_HEADERS {
        return None;
    }
    let mut headers = Vec::with_capacity(count);
    for _ in 0..count {
        let name = HeaderName::from_bytes(f.blob()?).ok()?;
        let value = HeaderValue::from_bytes(f.blob()?).ok()?;
        headers.push((name, value));
    }
    let body = f.blob()?.to_vec();
    if !f.rest().is_empty() {
        return None;
    }
    let activity = match activity_ms {
        0 => DEFAULT_ACTIVITY,
        ms => Duration::from_millis(u64::from(ms)),
    };
    let total = (total_ms != 0).then(|| Duration::from_millis(u64::from(total_ms)));
    Some(SendRequest {
        token,
        method,
        verify: flags & send_flag::VERIFY_CERT != 0,
        activity,
        total,
        url,
        headers,
        body,
    })
}

/// Status, length, then header pairs.
pub fn head_body(code: u16, length: Option<u64>, headers: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![outcome::OK];
    out.extend_from_slice(&u32::from(code).to_le_bytes());
    out.extend_from_slice(&length.unwrap_or(UNKNOWN_LENGTH).to_le_bytes());
    let count = u32::try_from(headers.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&count.to_le_bytes());
    for (name, value) in headers {
        put_blob(&mut out, name.as_bytes());
        put_blob(&mut out, value);
    }
    out
}

/// Outcome byte, then a blob.
pub fn outcome_body(code: u8, blob: &[u8]) -> Vec<u8> {
    let mut out = vec![code];
    put_blob(&mut out, blob);
    out
}

fn client(verify: bool) -> Result<&'static reqwest::Client, String> {
    static VERIFIED: OnceLock<reqwest::Client> = OnceLock::new();
    static UNVERIFIED: OnceLock<reqwest::Client> = OnceLock::new();
    let cell = if verify { &VERIFIED } else { &UNVERIFIED };
    if let Some(client) = cell.get() {
        return Ok(client);
    }
    // Game sets its own agent.
    let built = reqwest::Client::builder()
        .tls_danger_accept_invalid_certs(!verify)
        .build()
        .map_err(|e| format!("HTTP client: {e}"))?;
    Ok(cell.get_or_init(|| built))
}

struct Transfer {
    response: reqwest::Response,
    leftover: Bytes,
    activity: Duration,
    deadline: Option<Instant>,
}

impl Transfer {
    /// Wait allowed before timing out.
    fn wait(&self) -> Duration {
        match self.deadline {
            Some(at) => self
                .activity
                .min(at.saturating_duration_since(Instant::now())),
            None => self.activity,
        }
    }
}

enum Slot {
    /// Headers not in yet.
    Pending,
    Active(Arc<tokio::sync::Mutex<Transfer>>),
}

/// One game's open transfers.
#[derive(Default)]
pub struct Transfers(Mutex<HashMap<u32, Slot>>);

impl Transfers {
    /// Answers one HTTP command.
    pub async fn answer(&self, command: u8, body: &[u8]) -> (u8, Vec<u8>) {
        match command {
            cmd::HTTP_SEND => match parse_send(body) {
                Some(req) => self.send(req).await,
                None => (status::MALFORMED, b"bad HTTP request".to_vec()),
            },
            cmd::HTTP_READ => {
                let mut f = Fields::new(body);
                match (f.u32(), f.u32()) {
                    (Some(token), Some(max)) if max > 0 => {
                        let max = usize::try_from(max).unwrap_or(MAX_CHUNK).min(MAX_CHUNK);
                        (status::OK, self.read(token, max).await)
                    }
                    _ => (status::MALFORMED, b"bad HTTP read".to_vec()),
                }
            }
            cmd::HTTP_CANCEL => match Fields::new(body).u32() {
                Some(token) => {
                    let found = self.0.lock().unwrap().remove(&token).is_some();
                    (status::OK, vec![u8::from(found)])
                }
                None => (status::MALFORMED, b"no token".to_vec()),
            },
            _ => (status::UNSUPPORTED, b"unknown command".to_vec()),
        }
    }

    /// Open transfers, pending included.
    #[cfg(test)]
    pub fn open_count(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    async fn send(&self, req: SendRequest) -> (u8, Vec<u8>) {
        {
            let mut map = self.0.lock().unwrap();
            if map.contains_key(&req.token) {
                return (status::MALFORMED, b"token in use".to_vec());
            }
            if map.len() >= MAX_TRANSFERS {
                return (status::FAILED, b"too many HTTP transfers".to_vec());
            }
            map.insert(req.token, Slot::Pending);
        }
        let token = req.token;
        let fail = |code: u8, why: String| {
            self.0.lock().unwrap().remove(&token);
            (status::OK, outcome_body(code, why.as_bytes()))
        };
        let client = match client(req.verify) {
            Ok(c) => c,
            Err(e) => return fail(outcome::FAILED, e),
        };
        let deadline = req.total.map(|t| Instant::now() + t);
        let host = req.url.host_str().unwrap_or_default().to_string();
        tracing::debug!(method = %req.method, host, "steamworks: game HTTP request");
        let mut builder = client.request(req.method, req.url);
        for (name, value) in req.headers {
            builder = builder.header(name, value);
        }
        if !req.body.is_empty() {
            builder = builder.body(req.body);
        }
        let wait = match deadline {
            Some(at) => req
                .activity
                .min(at.saturating_duration_since(Instant::now())),
            None => req.activity,
        };
        let response = match tokio::time::timeout(wait, builder.send()).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) if e.is_timeout() => return fail(outcome::TIMED_OUT, e.to_string()),
            Ok(Err(e)) => return fail(outcome::FAILED, format!("{e:#}")),
            Err(_) => return fail(outcome::TIMED_OUT, format!("no answer from {host}")),
        };
        let headers: Vec<(String, Vec<u8>)> = response
            .headers()
            .iter()
            .map(|(n, v)| (n.as_str().to_string(), v.as_bytes().to_vec()))
            .collect();
        let head = head_body(
            response.status().as_u16(),
            response.content_length(),
            &headers,
        );
        let transfer = Transfer {
            response,
            leftover: Bytes::new(),
            activity: req.activity,
            deadline,
        };
        let mut map = self.0.lock().unwrap();
        // Cancelled meanwhile: drop it.
        if let Some(slot @ Slot::Pending) = map.get_mut(&token) {
            *slot = Slot::Active(Arc::new(tokio::sync::Mutex::new(transfer)));
        }
        (status::OK, head)
    }

    async fn read(&self, token: u32, max: usize) -> Vec<u8> {
        let transfer = match self.0.lock().unwrap().get(&token) {
            Some(Slot::Active(t)) => Arc::clone(t),
            _ => return outcome_body(outcome::FAILED, b"no such transfer"),
        };
        let mut t = transfer.lock().await;
        if t.leftover.is_empty() {
            let wait = t.wait();
            match tokio::time::timeout(wait, t.response.chunk()).await {
                Ok(Ok(Some(bytes))) => t.leftover = bytes,
                Ok(Ok(None)) => {
                    self.0.lock().unwrap().remove(&token);
                    return outcome_body(outcome::END, &[]);
                }
                Ok(Err(e)) => {
                    self.0.lock().unwrap().remove(&token);
                    let code = if e.is_timeout() {
                        outcome::TIMED_OUT
                    } else {
                        outcome::FAILED
                    };
                    return outcome_body(code, format!("{e:#}").as_bytes());
                }
                Err(_) => {
                    self.0.lock().unwrap().remove(&token);
                    return outcome_body(outcome::TIMED_OUT, b"transfer stalled");
                }
            }
        }
        let n = t.leftover.len().min(max);
        let chunk = t.leftover.split_to(n);
        outcome_body(outcome::OK, &chunk)
    }
}

#[cfg(test)]
mod tests;
