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
    /// A lease of this client was the last to end and started Steam again.
    restarted: bool,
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
    /// Live leases on any file. One on none only keeps Steam closed for those inside it.
    writers: usize,
    /// A lease stopped Steam and nothing has started it since.
    stopped: bool,
}

struct Hold {
    state: Mutex<HoldState>,
    /// Held while Steam is checked and stopped or started, so two leases never both
    /// stop it, and none is admitted while it starts.
    control: Mutex<()>,
    /// Keeps two leases on one file from losing each other's edit.
    writes: Mutex<()>,
    steam: &'static SteamControl,
}

impl Hold {
    const fn new(steam: &'static SteamControl) -> Self {
        Self {
            state: Mutex::new(HoldState {
                leases: 0,
                writers: 0,
                stopped: false,
            }),
            control: Mutex::new(()),
            writes: Mutex::new(()),
            steam,
        }
    }

    fn leased(&self) -> bool {
        lock(&self.state).writers > 0
    }

    /// Blocks while Steam stops, which can take 30 s. Only `control` stays held, so
    /// no other lease sees Steam half stopped, but none waits to end.
    fn lease(&'static self, files: Vec<PathBuf>, access: SteamFileAccess) -> Result<Lease> {
        let control = lock(&self.control);
        let running = (self.steam.running)();
        // Steam can only hold a file that existed when it read it.
        let held = running && files.iter().any(|f| f.exists());
        if held && !access.may_restart {
            return Err(undone());
        }
        // Counted first, so a stop that gives up after Steam began closing still
        // starts it again.
        {
            let mut state = lock(&self.state);
            state.stopped |= held;
            state.leases += 1;
            state.writers += usize::from(!files.is_empty());
        }
        let lease = Lease {
            hold: self,
            access,
            files,
            steam_down: !running || held,
            stopped_steam: held,
        };
        if held {
            tracing::warn!("Stopping Steam until Aurelia's change is done");
            if let Err(err) = (self.steam.stop)() {
                drop(control);
                drop(lease);
                return Err(err);
            }
        }
        Ok(lease)
    }

    fn release(&self, lease: &Lease) {
        let mut state = lock(&self.state);
        state.leases -= 1;
        state.writers -= usize::from(!lease.files.is_empty());
        if state.leases > 0 {
            if lease.stopped_steam {
                tracing::warn!("Steam stays closed until Aurelia's other changes are done");
            }
            return;
        }
        if !state.stopped {
            return;
        }
        drop(state);
        let _control = lock(&self.control);
        // A lease admitted meanwhile keeps Steam closed.
        if lock(&self.state).leases > 0 {
            return;
        }
        let restarted = self.start_if_stopped();
        let mut report = lock(&lease.access.report);
        match restarted {
            Ok(restarted) => report.restarted |= restarted,
            Err(err) => report.restart_error = Some(err),
        }
    }

    /// Call with `control` held, so a lease admitted next sees Steam starting.
    fn start_if_stopped(&self) -> Result<bool> {
        if !std::mem::take(&mut lock(&self.state).stopped) {
            return Ok(false);
        }
        tracing::warn!("Starting Steam again");
        self.start()
            .inspect_err(|err| tracing::error!("failed starting Steam again: {err:#}"))?;
        Ok(true)
    }

    /// Call with `control` held. Waits, up to 15 s, until Steam shows as running,
    /// so a lease admitted next doesn't take a booting Steam for a closed one.
    fn start(&self) -> Result<()> {
        (self.steam.start)()?;
        let up = crate::core::time::wait_until(
            self.steam.running,
            std::time::Duration::from_secs(15),
            std::time::Duration::from_millis(250),
        );
        if !up {
            tracing::warn!("Steam was started but doesn't show as running after 15s");
        }
        Ok(())
    }

    /// Start Steam for play unless a lease is changing a Steam file, which a Steam
    /// started now would undo. Under `control`, so no lease is admitted between
    /// the check and the start.
    fn start_for_play(&self) -> Result<()> {
        let _control = lock(&self.control);
        if (self.steam.running)() {
            return Ok(());
        }
        if self.leased() {
            bail!(
                "Aurelia is changing Steam's library files, and starting Steam now would undo \
                 that. Try again once it's done."
            );
        }
        tracing::info!("Steam client not running; starting it with -silent");
        if let Err(e) = self.start() {
            tracing::warn!("could not start Steam client: {e:#}");
        }
        Ok(())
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
        self.hold.release(self);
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

/// Start host Steam for play, unless a Steam-file change is running.
pub(crate) fn start_steam_for_play() -> Result<()> {
    HOST_HOLD.start_for_play()
}

/// Start Steam if a lease stopped it. For a process about to exit, whose spawned
/// tasks die before their leases end.
pub fn restart_stopped_steam() {
    let _control = lock(&HOST_HOLD.control);
    let _ = HOST_HOLD.start_if_stopped();
}

impl SteamClient {
    /// Let this client's changes stop a running Steam and start it again afterward.
    /// Without it they fail with [`ErrorKind::SteamRunning`] when Steam holds a file
    /// they would change.
    pub fn with_steam_restart(mut self, allow: bool) -> Self {
        self.steam_files.may_restart = allow;
        self
    }

    /// Whether this client's changes started Steam again, or the error from trying.
    /// A change that ended while another kept Steam closed restarted nothing.
    pub fn steam_restarted(&self) -> Result<bool> {
        let mut report = lock(&self.steam_files.report);
        match report.restart_error.take() {
            Some(err) => Err(err),
            None => Ok(report.restarted),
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
