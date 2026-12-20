//! Games crossing between online and offline.
//!
//! Stats survive in `StatsStore`.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Result, anyhow};
use tokio::sync::Mutex as AsyncMutex;

use aurelia::steam_client::stats_store;
use aurelia::steam_client::ticket_cache::now_rtime;
use aurelia::steam_client::user_stats::{StoreOutcome, UserStats};

use super::steamworks::{Backend, Conn, OnlineParts};

/// Push kind: session came or went.
pub const PUSH_CONNECTION: u8 = 105;
/// `EResult` OK.
const OK: i32 = 1;
/// How often a game's session is checked.
const POLL: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(5)
};
/// First wait before a reconnect.
const RETRY_FIRST: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(30)
};
/// Longest wait between reconnects.
const RETRY_MAX: Duration = Duration::from_secs(600);
/// How often waiting stores are sent.
const DRAIN_EVERY: Duration = Duration::from_secs(30);

/// One queue run at a time.
static DRAIN: AsyncMutex<()> = AsyncMutex::const_new(());

fn push(online: bool) -> Vec<u8> {
    vec![PUSH_CONNECTION, u8::from(online)]
}

/// Our stats: Steam's, else the copy.
pub async fn own_stats<B: Backend>(
    backend: &B,
    account: u64,
    app_id: u32,
    online: bool,
) -> Result<UserStats> {
    let store = backend.stats_store(account);
    if online {
        drain_app(backend, account, app_id).await;
        match backend.user_stats(app_id, None).await {
            Ok(stats) => {
                if stats.eresult == OK
                    && let Some(Err(e)) = store.map(|s| s.save(app_id, &stats))
                {
                    tracing::warn!(app_id, "steamworks: stats copy not saved: {e:#}");
                }
                return Ok(stats);
            }
            Err(e) => tracing::debug!(app_id, "steamworks: stats from the copy: {e:#}"),
        }
    }
    store
        .and_then(|s| s.load(app_id))
        .ok_or_else(|| anyhow!("no saved stats for app {app_id}"))
}

/// Sends a store, else queues it.
pub async fn store_own<B: Backend>(
    backend: &B,
    account: u64,
    app_id: u32,
    online: bool,
    (crc, reset, changes): (u32, bool, Vec<(u32, u32)>),
) -> Result<StoreOutcome> {
    let store = backend.stats_store(account);
    let mut why = anyhow!("offline");
    if online {
        match backend
            .store_stats(app_id, crc, reset, changes.clone())
            .await
        {
            Ok(outcome) => {
                if let Some(store) = store.filter(|_| outcome.eresult == OK) {
                    store.superseded(app_id, &changes);
                    store.stored(app_id, &changes, &outcome, now_rtime());
                }
                return Ok(outcome);
            }
            Err(e) => why = e,
        }
    }
    // Resets never wait in a queue.
    let queued = match store.filter(|_| !reset) {
        Some(store) => store.enqueue(app_id, &changes)?,
        None => false,
    };
    if !queued {
        return Err(why);
    }
    tracing::info!(app_id, stats = changes.len(), "steamworks: stats queued");
    Ok(StoreOutcome {
        eresult: OK,
        crc,
        reverted: Vec::new(),
    })
}

/// Sends one game's waiting stores.
pub async fn drain_app<B: Backend>(backend: &B, account: u64, app_id: u32) {
    let _one = DRAIN.lock().await;
    let Some(store) = backend.stats_store(account) else {
        return;
    };
    let Some(queue) = store.queue(app_id) else {
        return;
    };
    if !backend.stats_writes().await {
        return;
    }
    let fresh = match backend.user_stats(app_id, None).await {
        Ok(fresh) if fresh.eresult == OK => fresh,
        Ok(fresh) => {
            tracing::warn!(app_id, eresult = fresh.eresult, "steamworks: stats refused");
            return;
        }
        Err(e) => return tracing::debug!(app_id, "steamworks: queue waits: {e:#}"),
    };
    let changes = stats_store::merge(&fresh, &queue);
    if changes.is_empty() {
        return store.done(app_id, &queue);
    }
    let sent = backend.store_stats(app_id, fresh.crc, false, changes.clone());
    match sent.await {
        Ok(outcome) if outcome.eresult == OK => {
            store.done(app_id, &queue);
            if store.save(app_id, &fresh).is_ok() {
                store.stored(app_id, &changes, &outcome, now_rtime());
            }
            tracing::info!(
                app_id,
                stats = changes.len(),
                reverted = outcome.reverted.len(),
                "steamworks: offline stats sent"
            );
        }
        Ok(outcome) => {
            let dropped = store.refused(app_id, &queue).unwrap_or(false);
            tracing::warn!(
                app_id,
                eresult = outcome.eresult,
                dropped,
                "steamworks: Steam refused offline stats"
            );
        }
        Err(e) => tracing::debug!(app_id, "steamworks: queue waits: {e:#}"),
    }
}

/// Sends waiting stores of closed games.
pub async fn pump_queues<B: Backend>(backend: Arc<B>) {
    loop {
        tokio::time::sleep(DRAIN_EVERY).await;
        // Never logs on by itself.
        let Some((account, _)) = backend.online().await else {
            continue;
        };
        let Some(store) = backend.stats_store(account) else {
            continue;
        };
        for app_id in store.waiting() {
            drain_app(&*backend, account, app_id).await;
        }
    }
}

/// Keeps one game's session state true.
pub async fn watch<B: Backend>(
    conn: Arc<Conn<B>>,
    parts: Arc<AsyncMutex<OnlineParts>>,
    pid: Option<u32>,
) {
    let mut wait = RETRY_FIRST;
    let mut retry_at = tokio::time::Instant::now() + wait;
    loop {
        tokio::time::sleep(POLL).await;
        let was_online = conn.online.load(Ordering::SeqCst);
        let mut session = conn.backend.online().await;
        if was_online {
            if session.is_some() && session == parts.lock().await.session {
                continue;
            }
            conn.online.store(false, Ordering::SeqCst);
            parts.lock().await.stop_pumps();
            tracing::info!(app_id = conn.app_id, "steamworks: game lost the session");
            let _ = conn.push_tx.send(push(false));
            wait = RETRY_FIRST;
            retry_at = tokio::time::Instant::now() + wait;
        }
        if session.is_none() && tokio::time::Instant::now() >= retry_at {
            conn.backend.reconnect().await;
            session = conn.backend.online().await;
            wait = (wait * 2).min(RETRY_MAX);
            retry_at = tokio::time::Instant::now() + wait;
        }
        // Another login is another player.
        if session.is_none_or(|(account, _)| account != conn.account) {
            continue;
        }
        if let Err(e) = parts.lock().await.start(&conn, pid).await {
            tracing::warn!(app_id = conn.app_id, "steamworks: stays offline: {e:#}");
            // Refused launches ask rarely.
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(RETRY_MAX);
            continue;
        }
        drain_app(&*conn.backend, conn.account, conn.app_id).await;
        conn.online.store(true, Ordering::SeqCst);
        // Stores queued during the first run.
        drain_app(&*conn.backend, conn.account, conn.app_id).await;
        tracing::info!(app_id = conn.app_id, "steamworks: game is online");
        let _ = conn.push_tx.send(push(true));
        wait = RETRY_FIRST;
    }
}
