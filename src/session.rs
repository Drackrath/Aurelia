//! Stored Steam session: restore, check, end.
//!
//! [`restored_client`] logs on once per call. Keep the client: Steam
//! throttles repeated logons.

use crate::core::config::{load_session, save_session};
use crate::core::error::{ErrorKind, TypedError};
use crate::steam_client::{Friend, SteamClient};
use crate::web::web_session::WebSession;
use crate::web::web_token;
use anyhow::{Context, Result, bail};
use std::time::Duration;

/// Client from the stored session, if any.
///
/// Without a usable session the client is unauthenticated;
/// [`require_auth`] turns that into an error.
pub async fn restored_client() -> Result<SteamClient> {
    let mut client = SteamClient::new()?;
    // Surface decrypt/parse failures, don't mask as logged-out.
    let saved = load_session()
        .await
        .context("could not read the stored session")?;
    if saved.refresh_token.is_some() && saved.account_name.is_some() {
        tracing::info!("Restoring Steam session (connecting to Steam) ...");
        match client.restore_session().await {
            Ok(_) => tracing::info!("Restored Steam session from refresh token"),
            Err(e) => {
                tracing::warn!("Stored refresh token failed ({e:#}); run `aurelia login`");
                client.set_restore_error(e);
            }
        }
    }
    Ok(client)
}

/// [`restored_client`], failing when not logged in.
pub async fn authed_client() -> Result<SteamClient> {
    require_auth(restored_client().await?)
}

/// The client, or why it isn't logged in.
pub fn require_auth(client: SteamClient) -> Result<SteamClient> {
    if client.is_authenticated() {
        return Ok(client);
    }
    if let Some(e) = client.restore_error() {
        let c = crate::core::error::classify(e);
        return Err(restore_failed(c.kind, c.retry_after, &format!("{e:#}")));
    }
    Err(TypedError::new(
        ErrorKind::AuthRequired,
        "not logged in — run `aurelia login` first",
    )
    .into())
}

/// SteamID64 of `me`, an ID, URL or friend name.
///
/// `friends` is only awaited for a name.
pub async fn resolve_user<F>(client: &SteamClient, input: &str, friends: F) -> Result<u64>
where
    F: Future<Output = Result<Vec<Friend>>>,
{
    use crate::steam_client::ident::{Ident, match_friend_name, parse_ident};
    match parse_ident(input)? {
        Ident::SteamId(id) => Ok(id),
        Ident::Me => client.steam_id().ok_or_else(|| {
            TypedError::new(ErrorKind::AuthRequired, "`me` needs a logged-in session").into()
        }),
        Ident::Name(name) => Ok(match_friend_name(&name, &friends.await?)?.steam_id),
    }
}

/// Actual friends, collected over `client`.
pub async fn collect_friends(client: &SteamClient) -> Result<Vec<Friend>> {
    let mut all = client.collect_friends(Duration::from_secs(3)).await?;
    all.retain(|f| f.is_friend());
    Ok(all)
}

/// Bound on the Steam revoke call.
const REVOKE_TIMEOUT: Duration = Duration::from_secs(20);

/// Revoke the token at Steam, delete the session.
///
/// `client` is only awaited with a token to revoke.
pub async fn logout<F>(client: F) -> Result<Revocation>
where
    F: Future<Output = Result<SteamClient>>,
{
    // Unreadable sessions still get deleted.
    let revocation = match load_session().await {
        Ok(session) => match session.refresh_token {
            Some(token) => revoke(client, token.expose()).await,
            None => Revocation::NoToken,
        },
        Err(e) => Revocation::Failed(format!("{e:#}")),
    };
    crate::core::config::delete_session().await?;
    Ok(revocation)
}

/// Revoke `token` at Steam, bounded.
async fn revoke<F>(client: F, token: &str) -> Revocation
where
    F: Future<Output = Result<SteamClient>>,
{
    let attempt = async { client.await?.revoke_refresh_token(token).await };
    match tokio::time::timeout(REVOKE_TIMEOUT, attempt).await {
        Ok(Ok(())) => Revocation::Revoked,
        Ok(Err(e)) => Revocation::Failed(format!("{e:#}")),
        Err(_) => Revocation::Failed("timed out".to_string()),
    }
}

/// Token revocation result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Revocation {
    Revoked,
    /// Nothing to revoke.
    NoToken,
    /// Deleted locally only; the reason.
    Failed(String),
}

/// Typed restore failure; unknown kinds mean re-login.
pub fn restore_failed(
    kind: ErrorKind,
    retry_after: Option<std::time::Duration>,
    reason: &str,
) -> anyhow::Error {
    let kind = if kind == ErrorKind::Unknown {
        ErrorKind::AuthRequired
    } else {
        kind
    };
    TypedError::new(
        kind,
        format!("could not restore the stored session: {reason}"),
    )
    .with_retry_after(retry_after)
    .into()
}

/// Web session: from the login, else a pasted token.
pub async fn web_access(client: &SteamClient) -> Result<WebSession> {
    if client.is_authenticated() {
        return client.web_session().await;
    }
    let session = load_session().await.unwrap_or_default();
    let Some(token) = session
        .web_token
        .as_ref()
        .map(|t| t.expose())
        .filter(|t| !t.trim().is_empty())
    else {
        bail!(
            "not logged in — run `aurelia login` first, or `aurelia login --web-token` for \
             web-only (inventory/wallet/market) access"
        );
    };
    let steam_id = session.steam_id.context(
        "the stored session has a web token but no SteamID — re-run `aurelia login --web-token`",
    )?;
    // 60 s of leeway so a token about to lapse doesn't fail mid-command. Opaque
    // tokens carry no readable expiry; Steam rejects those server-side instead.
    web_token::check_stored_expiry(token, web_token::now_unix(), 60)?;
    WebSession::new(steam_id, token, None)
}

/// Signed-in SteamID, else the stored session's.
pub async fn account_steam_id(client: &SteamClient) -> Option<u64> {
    if let Some(id) = client.steam_id() {
        return Some(id);
    }
    load_session().await.ok().and_then(|s| s.steam_id)
}

/// Encrypt the freshly saved session and persist the persona name.
///
/// Called after a successful login. The key comes from the OS keyring
/// (created on demand) — never from the login credentials, and never via
/// a prompt. The daemon resolves the same keyring key itself. Best-effort
/// — a failure here must not undo a login that already succeeded.
pub async fn secure_session(client: &SteamClient) {
    use crate::core::config::{load_launcher_config, save_launcher_config};

    let persona = client.own_persona_name().await;
    let result = async {
        let mut config = load_launcher_config().await?;
        if !config.encrypt_session {
            config.encrypt_session = true;
            save_launcher_config(&config).await?;
        }
        let mut session = load_session().await?;
        if persona.is_some() {
            session.persona_name = persona;
        }
        save_session(&session).await
    }
    .await;
    if let Err(e) = result {
        tracing::warn!("could not encrypt session.json: {e:#}");
    }
}

/// The stored session, peeked without prompting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredSession {
    /// No usable session on disk.
    None,
    /// Session exists; account name unknown.
    Unknown,
    /// Session exists for this account.
    Account(String),
}

/// Peek at the stored session; never decrypts.
///
/// Encrypted sessions are identified by their plaintext display-name hint,
/// so this stays cheap and free of keyring round trips.
pub async fn peek_stored_session() -> StoredSession {
    use crate::core::models::SessionState;
    use crate::core::session_crypto::EncryptedSession;

    let Ok(path) = crate::core::config::session_path() else {
        return StoredSession::None;
    };
    let Ok(raw) = tokio::fs::read_to_string(&path).await else {
        return StoredSession::None;
    };
    let session: SessionState = if let Some(envelope) = EncryptedSession::from_json(&raw) {
        return match envelope.display_name.filter(|n| !n.trim().is_empty()) {
            Some(name) => StoredSession::Account(name),
            None => StoredSession::Unknown,
        };
    } else {
        match serde_json::from_str(&raw) {
            Ok(session) => session,
            Err(_) => return StoredSession::None,
        }
    };
    // Persona (display) name first, account name second.
    let name = session
        .persona_name
        .filter(|n| !n.trim().is_empty())
        .or_else(|| session.account_name.filter(|n| !n.trim().is_empty()));
    if let Some(name) = name {
        return StoredSession::Account(name);
    }
    if session.refresh_token.is_some() || session.web_token.is_some() {
        return StoredSession::Unknown;
    }
    StoredSession::None
}

/// How long to wait for a single Steam login attempt before giving up. The login
/// call blocks inside steam-vent while it waits for a Steam Guard code or for the
/// user to approve the login in the Steam Mobile app; this bounds that wait so a
/// `--json` driver never hangs indefinitely.
pub const LOGIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Run one `login` attempt with [`LOGIN_TIMEOUT`]. On timeout, returns a clear
/// error (so a `--json` driver gets `{ "error": ... }` rather than hanging).
pub async fn login_with_timeout(
    client: &mut SteamClient,
    username: &str,
    password: &str,
    guard: Option<String>,
) -> Result<crate::core::models::SessionState> {
    match tokio::time::timeout(
        LOGIN_TIMEOUT,
        client.login(username.to_string(), password.into(), guard, None),
    )
    .await
    {
        Ok(login_result) => login_result,
        Err(_) => bail!(
            "login timed out after {}s waiting for a Steam Guard code or Steam Mobile app approval",
            LOGIN_TIMEOUT.as_secs()
        ),
    }
}

/// Store a browser's web token in the session.
///
/// Accepts the JSON of [`web_token::CLIENTJSTOKEN_URL`] or a bare token.
/// Refuses expired tokens and ones of another account.
pub async fn save_web_token(raw: &str) -> Result<SavedWebToken> {
    // The stored session's SteamID doubles as the identity for bare opaque
    // tokens, which carry none of their own.
    let mut session = load_session().await.unwrap_or_default();
    let info = crate::web::web_token::parse_web_token(raw, session.steam_id)?;
    let now = crate::web::web_token::now_unix();
    if info.expires_at.is_some_and(|exp| exp <= now) {
        bail!(
            "this web token already expired — reload the clientjstoken page in a signed-in \
             browser and paste the fresh JSON"
        );
    }

    // Never let a web token silently operate a different account than the one
    // the stored session belongs to.
    if let Some(stored) = session.steam_id
        && stored != info.steam_id
    {
        bail!(
            "this web token belongs to SteamID {} but the stored session is for {stored} — \
             run `aurelia logout` first if you really want to switch accounts",
            info.steam_id
        );
    }
    session.web_token = Some(info.token.clone());
    if session.steam_id.is_none() {
        session.steam_id = Some(info.steam_id);
    }
    if session.account_name.is_none() {
        session.account_name = info.account_name.clone();
    }
    let full_session = session.refresh_token.is_some();
    save_session(&session).await?;
    Ok(SavedWebToken { info, full_session })
}

/// Result of [`save_web_token`].
#[derive(Debug, Clone)]
pub struct SavedWebToken {
    pub info: web_token::WebTokenInfo,
    /// A normal login is stored too.
    pub full_session: bool,
}

/// Who is signed in, and how.
#[derive(Debug, Clone)]
pub struct SessionStatus {
    pub authenticated: bool,
    pub account: Option<String>,
    pub steam_id: Option<u64>,
    /// A web token is stored.
    pub web_token: bool,
}

/// Status of `client` and the stored session.
pub async fn status(client: &SteamClient) -> SessionStatus {
    let session = load_session().await.ok();
    SessionStatus {
        authenticated: client.is_authenticated(),
        account: session.as_ref().and_then(|s| s.account_name.clone()),
        // Web-token sessions have no connection.
        steam_id: client
            .steam_id()
            .or(session.as_ref().and_then(|s| s.steam_id)),
        web_token: session
            .as_ref()
            .is_some_and(|s| s.web_token.as_ref().is_some_and(|t| !t.is_empty())),
    }
}
