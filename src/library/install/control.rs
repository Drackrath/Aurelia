//! Stop, pause, list and forget installs.

use super::*;

/// What a stop or pause request met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// Running here; it stops shortly.
    Signalled,
    /// Not running; its backlog entry was relabelled.
    Relabelled(backlog::BacklogState),
    NotFound,
}

/// Stop a running or queued install.
///
/// With `pause` it stays `paused` in the backlog, else `aborted`. Only
/// operations of this process can be signalled.
pub fn stop(app_id: u32, pause: bool) -> Result<StopOutcome> {
    let state = active_installs()
        .lock()
        .ok()
        .and_then(|map| map.get(&app_id).cloned());
    let Some(state) = state else {
        let target = if pause {
            backlog::BacklogState::Paused
        } else {
            backlog::BacklogState::Aborted
        };
        return Ok(if backlog::set_state(app_id, target)? {
            StopOutcome::Relabelled(target)
        } else {
            StopOutcome::NotFound
        });
    };
    // Pause first; the abort reads it.
    if let Ok(mut guard) = state.write() {
        guard.is_paused = pause;
        guard.abort_signal.store(true, Ordering::SeqCst);
    }
    Ok(StopOutcome::Signalled)
}

/// Whether an operation on `app_id` runs here.
pub fn is_active(app_id: u32) -> bool {
    active_installs()
        .lock()
        .is_ok_and(|map| map.contains_key(&app_id))
}

/// A running or unfinished install.
#[derive(Debug, Clone)]
pub struct InstallStatus {
    pub app_id: u32,
    pub name: String,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    /// Current step, or why it stopped.
    pub status: String,
    pub is_downloading: bool,
    /// `running`, else the backlog state.
    pub state: &'static str,
    /// Set unless running.
    pub entry: Option<backlog::BacklogEntry>,
}

/// Running installs, then the backlog.
pub fn list() -> Result<Vec<InstallStatus>> {
    let mut rows: Vec<InstallStatus> = Vec::new();
    if let Ok(map) = active_installs().lock() {
        for state in map.values() {
            if let Ok(s) = state.read() {
                rows.push(InstallStatus {
                    app_id: s.app_id,
                    name: s.app_name.clone(),
                    total_bytes: s.total_bytes,
                    downloaded_bytes: s.downloaded_bytes,
                    status: s.status_text.clone(),
                    is_downloading: s.is_downloading,
                    state: "running",
                    entry: None,
                });
            }
        }
    }
    rows.sort_by_key(|r| r.app_id);
    // A running install's entry is itself.
    let running: Vec<u32> = rows.iter().map(|r| r.app_id).collect();
    for entry in backlog::load()? {
        if running.contains(&entry.app_id) {
            continue;
        }
        rows.push(InstallStatus {
            app_id: entry.app_id,
            name: entry.name.clone(),
            total_bytes: entry.total_bytes,
            downloaded_bytes: entry.downloaded_bytes,
            status: entry.reason.clone().unwrap_or_default(),
            is_downloading: false,
            state: entry.state.as_str(),
            entry: Some(entry),
        });
    }
    Ok(rows)
}

/// What [`forget`] removed besides the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forgotten {
    pub deleted: Option<PathBuf>,
    /// Steam had installed the build itself.
    pub stage_dropped: bool,
}

/// Drop `app_id` from the backlog.
///
/// `delete_files` also deletes its partial download.
pub fn forget(app_id: u32, delete_files: bool) -> Result<Forgotten> {
    if is_active(app_id) {
        bail!("app {app_id} is downloading; stop it first with `aurelia install stop {app_id}`");
    }
    let Some(entry) = backlog::get(app_id)? else {
        return Err(TypedError::new(
            ErrorKind::NotFound,
            format!("app {app_id} is not in the install backlog"),
        )
        .into());
    };
    let mut deleted: Option<PathBuf> = None;
    if delete_files {
        let Some(dir) = backlog::deletable_dir(&entry) else {
            bail!(
                "won't delete files for app {app_id}: its folder is unknown, shared with a base \
                 game, or belongs to a finished install. Remove it by hand if needed."
            );
        };
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("failed deleting {}", dir.display()))?;
        }
        deleted = Some(dir);
    }
    // Kept files Steam installed meanwhile.
    let stage_dropped =
        crate::steam_client::drop_stage_if_steam_installed(&appmanifest(&entry.library, app_id));
    backlog::remove(app_id)?;
    Ok(Forgotten {
        deleted,
        stage_dropped,
    })
}
