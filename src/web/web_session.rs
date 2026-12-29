//! Minimal Steam **web** session.
//!
//! The Steam Community Market, inventory, and wallet are HTTP surfaces on
//! `steamcommunity.com` — not the CM binary protocol `steam-vent` speaks — so they
//! authenticate with browser cookies, chiefly `steamLoginSecure`. This module holds
//! those cookies plus a `reqwest` client, built from a short-lived **web access
//! token** minted off the CM session (see `SteamClient::web_session`).
//!
//! Cookies are hand-set on a `Cookie:` header rather than via `reqwest`'s cookie
//! store, so no extra crate feature is needed for the two values we manage.

use crate::core::error::{ErrorKind, TypedError};
use anyhow::{Context, Result, bail};

/// CDN base for economy item icons (`icon_url` values are relative to this).
pub const ECON_IMAGE_BASE: &str = "https://community.cloudflare.steamstatic.com/economy/image/";

/// Makes Steam's pages answer JSON.
pub(crate) const REQUEST_TYPE_HEADER: &str = "x-valve-request-type";
pub(crate) const QUERY_ACTION: &str = "queryAction";

/// An authenticated Steam web session: a `reqwest` client plus the cookies Steam's
/// web endpoints require.
#[derive(Clone)]
pub struct WebSession {
    http: reqwest::Client,
    steam_id: u64,
    sessionid: String,
    /// `steamLoginSecure` value, URL-encoded.
    login_secure: crate::core::secret::Secret,
    /// Unix expiry; opaque tokens lack it.
    expires_at: Option<u64>,
    /// `Cookie:` header; gains server cookies.
    cookie: std::sync::Arc<std::sync::Mutex<crate::core::secret::Secret>>,
}

impl WebSession {
    /// Build a session from a freshly minted web access token. `country` (e.g. the
    /// account's GeoIP country code) sets `steamCountry`, which some market endpoints
    /// use to resolve wallet currency.
    pub fn new(steam_id: u64, web_access_token: &str, country: Option<&str>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent("aurelia")
            .timeout(std::time::Duration::from_secs(20))
            // `get_text` follows safe redirects itself.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("failed to build HTTP client")?;

        // steamLoginSecure = urlencode("<steamid64>||<access_token>"); the only
        // character needing encoding is `|` → %7C (the JWT itself is URL-safe).
        let login_secure = format!("{steam_id}%7C%7C{web_access_token}");
        // Steam only matches cookie and form.
        let sessionid = random_sessionid();
        let mut cookie = format!("steamLoginSecure={login_secure}; sessionid={sessionid}");
        if let Some(cc) = country.filter(|c| !c.is_empty()) {
            cookie.push_str("; steamCountry=");
            cookie.push_str(cc);
        }

        Ok(Self {
            http,
            steam_id,
            sessionid,
            login_secure: login_secure.into(),
            expires_at: crate::web::web_token::jwt_claims(web_access_token)
                .ok()
                .and_then(|c| c.get("exp")?.as_u64()),
            cookie: std::sync::Arc::new(std::sync::Mutex::new(cookie.into())),
        })
    }

    /// SteamID64 this session is authenticated as.
    pub fn steam_id(&self) -> u64 {
        self.steam_id
    }

    /// `steamLoginSecure` value; grants account access.
    pub fn login_secure(&self) -> &crate::core::secret::Secret {
        &self.login_secure
    }

    /// When Steam stops accepting it.
    pub fn expires_at(&self) -> Option<u64> {
        self.expires_at
    }

    /// Perform an authenticated GET and return the response body text. Maps Steam's
    /// common failure modes (rate limiting, an expired/invalid session) to clear,
    /// actionable errors.
    pub async fn get_text(&self, url: &str) -> Result<String> {
        self.get(url, None).await
    }

    /// Like `get_text`, for page query actions.
    pub async fn query_action(&self, url: &str) -> Result<String> {
        self.get(url, Some(QUERY_ACTION)).await
    }

    /// Call a Web API service method.
    pub async fn service_call(&self, method: &str, input: &serde_json::Value) -> Result<String> {
        let token = self
            .login_secure
            .expose()
            .split_once("%7C%7C")
            .map(|(_, token)| token)
            .context("the web session has no access token")?;
        // The body keeps tokens out of URLs.
        let mut form = reqwest::Url::parse("https://form.invalid")?;
        form.query_pairs_mut()
            .append_pair("access_token", token)
            .append_pair("input_json", &input.to_string());
        let request = self
            .http
            .post(format!("https://api.steampowered.com/{method}/v1/"))
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(form.query().unwrap_or_default().to_string());
        read_checked(crate::core::net::send_with_retry(&self.http, request).await?).await
    }

    async fn get(&self, url: &str, request_type: Option<&str>) -> Result<String> {
        let mut resp = self.send_get(url, request_type).await?;
        if let Some(check) = eligibility_redirect(&resp) {
            self.pass_eligibility_check(&check?).await?;
            // Retry once with new cookies.
            resp = self.send_get(url, request_type).await?;
        }
        for _ in 0..MAX_REDIRECTS {
            let Some(next) =
                redirect_location(&resp).and_then(|l| same_host_target(resp.url(), &l))
            else {
                break;
            };
            resp = self.send_get(&next, request_type).await?;
        }
        read_checked(resp).await
    }

    /// Form POST; true when Steam accepted.
    ///
    /// Never retried: it may write.
    pub async fn post_form(&self, url: &str, form: &[(&str, String)]) -> Result<bool> {
        let cookie = self.cookie_header();
        // Url encodes the form for us.
        let mut encoded = reqwest::Url::parse("https://form.invalid")?;
        encoded
            .query_pairs_mut()
            .extend_pairs(form)
            // Steam matches it with the cookie.
            .append_pair("sessionid", &self.sessionid);
        let resp = self
            .http
            .post(url)
            .header(reqwest::header::COOKIE, cookie.expose())
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(encoded.query().unwrap_or_default().to_string())
            .send()
            .await
            .context("Steam community request failed")?;
        if redirect_location(&resp).is_some_and(|l| l.contains("/login")) {
            return Err(login_redirect_error());
        }
        Ok(resp.status().is_success())
    }

    /// GET with the current cookies.
    async fn send_get(&self, url: &str, request_type: Option<&str>) -> Result<reqwest::Response> {
        let cookie = self.cookie_header();
        let mut request = self
            .http
            .get(url)
            .header(reqwest::header::COOKIE, cookie.expose())
            .header(reqwest::header::ACCEPT_ENCODING, "gzip");
        if let Some(kind) = request_type {
            request = request.header(REQUEST_TYPE_HEADER, kind);
        }
        crate::core::net::send_with_retry(&self.http, request).await
    }

    /// Snapshot of the cookie header.
    fn cookie_header(&self) -> crate::core::secret::Secret {
        let guard = self.cookie.lock().unwrap_or_else(|e| e.into_inner());
        guard.expose().into()
    }

    /// Visit check once, keep cookies.
    async fn pass_eligibility_check(&self, check_url: &str) -> Result<()> {
        tracing::debug!("following Steam market eligibility check");
        let resp = self.send_get(check_url, None).await?;
        if redirect_location(&resp).is_some_and(|l| l.contains("/login")) {
            return Err(login_redirect_error());
        }
        let set: Vec<(String, String)> = resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(parse_set_cookie)
            .collect();
        if set.is_empty() {
            return Err(ineligible_error());
        }
        let mut guard = self.cookie.lock().unwrap_or_else(|e| e.into_inner());
        let merged = merge_cookies(guard.expose(), &set);
        *guard = merged.into();
        Ok(())
    }
}

/// A redirect's `Location` header, if any.
fn redirect_location(resp: &reqwest::Response) -> Option<String> {
    if !resp.status().is_redirection() {
        return None;
    }
    resp.headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// Absolute eligibility-check URL, if redirected there.
fn eligibility_redirect(resp: &reqwest::Response) -> Option<Result<String>> {
    eligibility_target(resp.url(), &redirect_location(resp)?)
}

/// Check URL, only on Steam over https.
fn eligibility_target(base: &reqwest::Url, location: &str) -> Option<Result<String>> {
    if !location.contains("eligibilitycheck") {
        return None;
    }
    let Ok(url) = base.join(location) else {
        return Some(Err(ineligible_error()));
    };
    let steam_host = matches!(
        url.host_str(),
        Some("steamcommunity.com" | "store.steampowered.com")
    );
    if url.scheme() != "https" || !steam_host {
        tracing::warn!("ignoring eligibility redirect to {url}");
        return Some(Err(ineligible_error()));
    }
    Some(Ok(url.to_string()))
}

/// Redirect hops `get_text` follows.
const MAX_REDIRECTS: usize = 5;

/// Same-host https target, not login.
fn same_host_target(base: &reqwest::Url, location: &str) -> Option<String> {
    if location.contains("eligibilitycheck") {
        return None;
    }
    let url = base.join(location).ok()?;
    let login = url.path().split('/').nth(1) == Some("login");
    (url.scheme() == "https" && url.host_str() == base.host_str() && !login)
        .then(|| url.to_string())
}

/// Typed "market not available" error.
fn ineligible_error() -> anyhow::Error {
    TypedError::new(
        ErrorKind::AccessDenied,
        "this account cannot use the Steam Community Market yet. Steam requires the \
         Steam Guard Mobile Authenticator enabled for 15+ days (and no recent new-device \
         holds) before market and wallet features become available.",
    )
    .into()
}

/// Typed "session rejected" error.
fn login_redirect_error() -> anyhow::Error {
    TypedError::new(
        ErrorKind::AuthRequired,
        "the Steam web session was rejected (redirected to login). Run \
         `aurelia login --reconnect`.",
    )
    .into()
}

/// `Set-Cookie` header's name and value.
fn parse_set_cookie(header: &str) -> Option<(String, String)> {
    let pair = header.split(';').next()?.trim();
    let (name, value) = pair.split_once('=')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some((name.to_string(), value.trim().to_string()))
}

/// Merge cookies; existing auth cookies win.
fn merge_cookies(existing: &str, new: &[(String, String)]) -> String {
    // Never let the server replace these.
    const KEEP: &[&str] = &["steamLoginSecure", "sessionid"];
    let mut pairs: Vec<(String, String)> = existing
        .split(';')
        .filter_map(|p| {
            let (n, v) = p.trim().split_once('=')?;
            Some((n.to_string(), v.to_string()))
        })
        .collect();
    for (name, value) in new {
        if KEEP.contains(&name.as_str()) {
            continue;
        }
        match pairs.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = value.clone(),
            None => pairs.push((name.clone(), value.clone())),
        }
    }
    pairs
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Map HTTP status to an error or the body text.
async fn read_checked(resp: reqwest::Response) -> Result<String> {
    let status = resp.status();
    if status.as_u16() == 429 {
        return Err(TypedError::new(
            ErrorKind::RateLimited,
            "Steam is rate-limiting market requests (HTTP 429). Wait a few minutes before \
             trying again — repeated requests during a block extend it.",
        )
        .into());
    }
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(TypedError::new(
            ErrorKind::AuthRequired,
            format!(
                "the Steam web session was rejected (HTTP {}). Run `aurelia login --reconnect`, \
                 or `aurelia login` if you are not signed in.",
                status.as_u16()
            ),
        )
        .into());
    }
    if status.is_redirection() {
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("(unknown)");
        // Steam redirects authenticated-but-ineligible accounts to an eligibility
        // check; an actually-rejected session goes to the login page. Distinguish them.
        if location.contains("eligibilitycheck") {
            return Err(ineligible_error());
        }
        if location.contains("/login") {
            return Err(login_redirect_error());
        }
        bail!(
            "the request was redirected unexpectedly (HTTP {} → {location}).",
            status.as_u16()
        );
    }
    if let Some(e) = failed_status(status) {
        return Err(e.into());
    }
    let gzip = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .is_some_and(|e| e.as_bytes().eq_ignore_ascii_case(b"gzip"));
    let charset = charset_of(resp.headers());
    let bytes = resp
        .bytes()
        .await
        .context("failed reading the response body")?;
    body_text(&bytes, gzip, charset)
}

/// `Content-Type` charset, UTF-8 by default.
fn charset_of(headers: &reqwest::header::HeaderMap) -> &'static encoding_rs::Encoding {
    headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.split(';').find_map(|p| {
                let (key, value) = p.split_once('=')?;
                key.trim()
                    .eq_ignore_ascii_case("charset")
                    .then_some(value.trim())
            })
        })
        .and_then(|c| encoding_rs::Encoding::for_label(c.trim_matches('"').as_bytes()))
        .unwrap_or(encoding_rs::UTF_8)
}

/// Body as text, gunzipped: reqwest is built without gzip.
fn body_text(bytes: &[u8], gzip: bool, charset: &'static encoding_rs::Encoding) -> Result<String> {
    let mut out = Vec::new();
    let bytes = if gzip {
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(bytes), &mut out)
            .context("failed decoding the gzip response body")?;
        &out
    } else {
        bytes
    };
    Ok(charset.decode(bytes).0.into_owned())
}

/// Typed error for remaining failure statuses.
fn failed_status(status: reqwest::StatusCode) -> Option<TypedError> {
    if status.is_success() {
        return None;
    }
    let kind = match status.as_u16() {
        404 => ErrorKind::NotFound,
        408 | 500..=599 => ErrorKind::NetworkTimeout,
        _ => ErrorKind::Unknown,
    };
    Some(TypedError::new(
        kind,
        format!("Steam answered with HTTP {}", status.as_u16()),
    ))
}

/// A random 24-hex-character `sessionid` token.
fn random_sessionid() -> String {
    use rand::RngExt;
    let mut rng = rand::rng();
    (0..24)
        .map(|_| char::from_digit(rng.random_range(0..16), 16).unwrap())
        .collect()
}

#[cfg(test)]
mod tests;
