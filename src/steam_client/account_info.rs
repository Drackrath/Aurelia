//! Account facts Steam pushes at logon.

use std::sync::{LazyLock, Mutex};

use steam_vent::ReadonlyConnection;
use steam_vent_proto::steammessages_clientserver_login::CMsgClientAccountInfo;
use tokio_stream::{Stream, StreamExt};

/// Phone and authenticator facts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AccountFacts {
    pub phone_verified: bool,
    pub two_factor: bool,
    pub phone_identifying: bool,
    pub phone_needs_verification: bool,
}

impl From<&CMsgClientAccountInfo> for AccountFacts {
    fn from(m: &CMsgClientAccountInfo) -> Self {
        Self {
            phone_verified: m.is_phone_verified(),
            // 1 is the mobile authenticator.
            two_factor: m.two_factor_state() == 1,
            phone_identifying: m.is_phone_identifying(),
            phone_needs_verification: m.is_phone_needing_reverify(),
        }
    }
}

/// Last push with its account.
static FACTS: LazyLock<Mutex<Option<(u64, AccountFacts)>>> = LazyLock::new(Mutex::default);

/// Account pushes of one session.
pub(super) type AccountStream = std::pin::Pin<
    Box<
        dyn Stream<Item = Result<CMsgClientAccountInfo, steam_vent::NetworkError>> + Send + 'static,
    >,
>;

/// Subscribe before logon; Steam pushes once.
pub(super) fn subscribe(
    unauthenticated: &steam_vent::connection::UnAuthenticatedConnection,
) -> AccountStream {
    Box::pin(unauthenticated.on::<CMsgClientAccountInfo>())
}

/// Keeps the newest facts.
pub(super) fn watch(mut stream: AccountStream, steam_id: u64) {
    tokio::spawn(async move {
        while let Some(info) = stream.next().await {
            if let Ok(info) = info {
                remember(steam_id, AccountFacts::from(&info));
            }
        }
    });
}

fn remember(steam_id: u64, facts: AccountFacts) {
    *FACTS.lock().unwrap_or_else(|e| e.into_inner()) = Some((steam_id, facts));
}

/// Facts for this account, once pushed.
pub fn account_facts(steam_id: u64) -> Option<AccountFacts> {
    let facts = FACTS.lock().unwrap_or_else(|e| e.into_inner());
    facts.filter(|(id, _)| *id == steam_id).map(|(_, f)| f)
}

#[cfg(test)]
mod tests;
