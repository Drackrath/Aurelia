//! Stored Steam session: restore, check, end.
//!
//! [`restored_client`] logs on once per call. Keep the client: Steam
//! throttles repeated logons.

use crate::core::config::load_session;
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
