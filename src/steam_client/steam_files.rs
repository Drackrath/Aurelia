//! Every change to a Steam file (`appmanifest_<appid>.acf`, `libraryfolders.vdf`,
//! `config.vdf`) goes through a [`Lease`]. A running Steam reads these files at
//! startup and later writes its own copy back, undoing any change made since.
use super::*;
use crate::core::error::{ErrorKind, TypedError};
use std::sync::{Mutex, MutexGuard};

/// Whether a client may stop Steam, and what its leases did.
#[derive(Clone, Default)]
pub(crate) struct SteamFileAccess {
    may_restart: bool,
    report: Arc<Mutex<AccessReport>>,
}

#[derive(Default)]
struct AccessReport {
    stopped_steam: bool,
    restart_error: Option<anyhow::Error>,
}

/// How Aurelia controls host Steam. Plain fn pointers so a test can swap in a fake.
struct SteamControl {
    running: fn() -> bool,
    stop: fn() -> Result<()>,
    start: fn() -> Result<()>,
}

static HOST_STEAM: SteamControl = SteamControl {
    running: SteamClient::steam_is_running,
    stop: SteamClient::shutdown_steam,
    start: SteamClient::start_steam,
};

/// One hold per process. Commands share it through the daemon.
static HOST_HOLD: Hold = Hold::new(&HOST_STEAM);

struct HoldState {
    /// Live leases, including ones that didn't need Steam stopped.
    leases: usize,
    /// A lease stopped Steam and nothing has started it since.
    stopped: bool,
}

struct Hold {
    state: Mutex<HoldState>,
    /// Keeps two leases on one file from losing each other's edit.
    writes: Mutex<()>,
    steam: &'static SteamControl,
}

impl Hold {
    const fn new(steam: &'static SteamControl) -> Self {
        Self {
            state: Mutex::new(HoldState {
                leases: 0,
                stopped: false,
            }),
            writes: Mutex::new(()),
            steam,
        }
    }

    /// Blocks while Steam stops, which can take 30 s. The state lock stays held, so
    /// no other lease sees Steam half stopped.
    fn lease(&'static self, files: Vec<PathBuf>, access: SteamFileAccess) -> Result<Lease> {
        let mut state = lock(&self.state);
        let running = (self.steam.running)();
        // Steam can only hold a file that existed when it read it.
        let held = running && files.iter().any(|f| f.exists());
        let stopped_steam = match (held, access.may_restart) {
            (false, _) => false,
            (true, false) => return Err(undone()),
            (true, true) => {
                tracing::warn!("Stopping Steam until Aurelia's change is done");
                (self.steam.stop)()?;
                state.stopped = true;
                lock(&access.report).stopped_steam = true;
                true
            }
        };
        state.leases += 1;
        Ok(Lease {
            hold: self,
            access,
            files,
            steam_down: !running || stopped_steam,
            stopped_steam,
        })
    }

    fn release(&self, stopped_steam: bool, access: &SteamFileAccess) {
        let mut state = lock(&self.state);
        state.leases -= 1;
        if state.leases > 0 {
            if stopped_steam {
                tracing::warn!("Steam stays closed until Aurelia's other changes are done");
            }
            return;
        }
        if let Err(err) = self.start_if_stopped(&mut state) {
            lock(&access.report).restart_error = Some(err);
        }
    }

    /// Runs under the state lock, so a lease admitted next sees Steam running.
    fn start_if_stopped(&self, state: &mut HoldState) -> Result<()> {
        if !std::mem::take(&mut state.stopped) {
            return Ok(());
        }
        tracing::warn!("Starting Steam again");
        (self.steam.start)()
            .inspect_err(|err| tracing::error!("failed starting Steam again: {err:#}"))
    }
}

/// Permission to change `files`. Move it into the task that writes them. When the
/// last lease ends, however it ends, Steam starts again if a lease stopped it.
#[must_use = "dropping a lease ends it"]
pub struct Lease {
    hold: &'static Hold,
    access: SteamFileAccess,
    files: Vec<PathBuf>,
    /// Steam was not running once the lease was granted.
    steam_down: bool,
    stopped_steam: bool,
}

impl Lease {
    /// Replace a leased file with `edit`'s result. `edit` gets the file's text, or
    /// `None` if it doesn't exist yet.
    pub(crate) fn rewrite(
        &self,
        file: &Path,
        edit: impl FnOnce(Option<&str>) -> Result<String>,
    ) -> Result<()> {
        self.check_covers(file)?;
        let _writing = lock(&self.hold.writes);
        let old = match std::fs::read_to_string(file) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("failed reading {}", file.display())),
        };
        let new =
            edit(old.as_deref()).with_context(|| format!("failed updating {}", file.display()))?;
        if old.as_ref() == Some(&new) {
            return Ok(());
        }
        self.warn_if_steam_started(file);
        crate::core::atomic::write_atomic(file, new.as_bytes())
    }

    /// [`Self::rewrite`] a leased file that must exist.
    pub(crate) fn edit(
        &self,
        file: &Path,
        edit: impl FnOnce(&str) -> Result<String>,
    ) -> Result<()> {
        self.rewrite(file, |old| edit(old.context("the file is missing")?))
    }

    /// Move one leased file to another leased path.
    pub(crate) fn move_file(&self, from: &Path, to: &Path) -> Result<()> {
        self.check_covers(from)?;
        self.check_covers(to)?;
        let _writing = lock(&self.hold.writes);
        self.warn_if_steam_started(from);
        std::fs::copy(from, to).with_context(|| format!("failed writing {}", to.display()))?;
        std::fs::remove_file(from).with_context(|| format!("failed removing {}", from.display()))
    }

    /// End the lease before reporting completion, so the Steam restart it may
    /// trigger, and any error from it, come first.
    pub(crate) fn finish(self) {}

    fn check_covers(&self, file: &Path) -> Result<()> {
        if !self.files.iter().any(|f| f == file) {
            bail!("{} is not covered by this Steam-file lease", file.display());
        }
        Ok(())
    }

    fn warn_if_steam_started(&self, file: &Path) {
        if self.steam_down && (self.hold.steam.running)() {
            tracing::warn!(
                "Steam was started while Aurelia was changing {} and may undo the change",
                file.display()
            );
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.hold.release(self.stopped_steam, &self.access);
    }
}

/// Refuse a change because Steam is running; `why` says what Steam would do.
pub fn steam_running(why: impl std::fmt::Display) -> anyhow::Error {
    TypedError::new(
        ErrorKind::SteamRunning,
        format!("{why}. Close Steam and run the command again, or add -r."),
    )
    .into()
}

fn undone() -> anyhow::Error {
    steam_running("Steam is running and would undo this change")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether a Steam-file change is running.
pub(crate) fn steam_files_leased() -> bool {
    lock(&HOST_HOLD.state).leases > 0
}

/// Start Steam if a lease stopped it. For a process about to exit, whose spawned
/// tasks die before their leases end.
pub fn restart_stopped_steam() {
    let _ = HOST_HOLD.start_if_stopped(&mut lock(&HOST_HOLD.state));
}

impl SteamClient {
    /// Let this client's changes stop a running Steam and start it again afterward.
    /// Without it they fail with [`ErrorKind::SteamRunning`] when Steam holds a file
    /// they would change.
    pub fn with_steam_restart(mut self, allow: bool) -> Self {
        self.steam_files.may_restart = allow;
        self
    }

    /// Whether this client's changes stopped Steam, or the error from starting it
    /// again.
    pub fn steam_restarted(&self) -> Result<bool> {
        let mut report = lock(&self.steam_files.report);
        match report.restart_error.take() {
            Some(err) => Err(err),
            None => Ok(report.stopped_steam),
        }
    }

    /// Fails as [`Self::lease_steam_files`] would now, without stopping Steam. For
    /// long work that leases only once it is done, so a refusal still comes first.
    pub fn check_steam_files(&self, files: &[&Path]) -> Result<()> {
        let held = (HOST_HOLD.steam.running)() && files.iter().any(|f| f.exists());
        if held && !self.steam_files.may_restart {
            return Err(undone());
        }
        Ok(())
    }

    /// Writers take this before any long work, so a refusal comes first.
    pub async fn lease_steam_files(&self, files: &[&Path]) -> Result<Lease> {
        let files = files.iter().map(|f| f.to_path_buf()).collect();
        let access = self.steam_files.clone();
        tokio::task::spawn_blocking(move || HOST_HOLD.lease(files, access)).await?
    }
}

#[cfg(test)]
pub(super) mod tests;
