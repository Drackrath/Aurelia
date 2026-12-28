//! Name Steam shows for this sign-in.

/// Used when no hostname is known.
pub const FALLBACK_DEVICE_NAME: &str = "Aurelia";
/// Longest name sent to Steam.
const MAX_CHARS: usize = 64;

/// `Aurelia on <hostname>`, or the fallback.
pub fn default_device_name() -> String {
    default_for(hostname().as_deref())
}

/// Default name for `host`.
pub(crate) fn default_for(host: Option<&str>) -> String {
    match host.map(clean).filter(|h| !h.is_empty()) {
        Some(host) => clean(&format!("{FALLBACK_DEVICE_NAME} on {host}")),
        None => FALLBACK_DEVICE_NAME.to_string(),
    }
}

/// Trimmed, single-line, capped; `None` if empty.
pub fn sanitize_device_name(name: &str) -> Option<String> {
    let name = clean(name);
    (!name.is_empty()).then_some(name)
}

fn clean(name: &str) -> String {
    let line: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words: Vec<&str> = line.split_whitespace().collect();
    words
        .join(" ")
        .chars()
        .take(MAX_CHARS)
        .collect::<String>()
        .trim_end()
        .to_string()
}

#[cfg(unix)]
fn hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: buffer and length match.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    let host = String::from_utf8_lossy(&buf[..end]);
    // Short name, like Steam shows.
    host.split('.').next().map(str::to_string)
}

#[cfg(windows)]
fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

#[cfg(not(any(unix, windows)))]
fn hostname() -> Option<String> {
    None
}
