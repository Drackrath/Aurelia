//! Operations running in this process.

use super::*;

/// Tracks in-flight installs in this process (the daemon) so `install stop` /
/// `install list` can reach a running download's shared state across the
/// separate forwarded connections that the daemon serves.
static ACTIVE_INSTALLS: OnceLock<Mutex<HashMap<u32, Arc<RwLock<DownloadState>>>>> = OnceLock::new();

pub fn active_installs() -> &'static Mutex<HashMap<u32, Arc<RwLock<DownloadState>>>> {
    ACTIVE_INSTALLS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// RAII handle: registers an install's shared state on construction and removes
/// it on drop, so the registry entry is cleared on success, error, or `?`/abort.
///
/// Dropping it before [`finish`](Self::finish) also raises the abort flag.
pub struct InstallGuard {
    app_id: u32,
    state: Arc<RwLock<DownloadState>>,
    finished: bool,
}

impl InstallGuard {
    /// Register a fresh shared [`DownloadState`].
    pub fn begin(app_id: u32) -> Result<(Self, Arc<RwLock<DownloadState>>)> {
        let state = Arc::new(RwLock::new(DownloadState::default()));
        let guard = Self::register(app_id, Arc::clone(&state))?;
        Ok((guard, state))
    }

    /// Register `app_id`'s operation
    pub fn register(app_id: u32, state: Arc<RwLock<DownloadState>>) -> Result<Self> {
        let mut map = active_installs()
            .lock()
            .map_err(|_| anyhow::anyhow!("install registry lock poisoned"))?;
        if map.contains_key(&app_id) {
            bail!(
                "an install/update/verify for app {app_id} is already running, wait for it \
                 or stop it with `aurelia install stop {app_id}`"
            );
        }
        map.insert(app_id, Arc::clone(&state));
        Ok(Self {
            app_id,
            state,
            finished: false,
        })
    }

    pub fn finish(&mut self) {
        self.finished = true;
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        if !self.finished
            && let Ok(state) = self.state.read()
        {
            state.abort_signal.store(true, Ordering::SeqCst);
        }
        if let Ok(mut map) = active_installs().lock() {
            map.remove(&self.app_id);
        }
    }
}
