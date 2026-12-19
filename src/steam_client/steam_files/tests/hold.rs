use super::super::*;
use crate::core::error::classify;
use std::cell::Cell;

#[derive(Clone, Copy, Default)]
struct FakeSteam {
    running: bool,
    stops: usize,
    starts: usize,
    start_fails: bool,
    /// Steam closes, but only after the stop gave up waiting.
    stop_times_out: bool,
    /// Checks left before a started Steam shows as running.
    booting: usize,
    boots_slowly: bool,
    /// The hold whose lease stops Steam, and whether the stop found it locked.
    hold: Option<&'static Hold>,
    stop_locked_hold: bool,
}

thread_local! {
    // Per test thread, so parallel tests drive separate fakes.
    static STEAM: Cell<FakeSteam> = Cell::default();
}

fn steam() -> FakeSteam {
    STEAM.get()
}

fn set_steam(edit: impl FnOnce(&mut FakeSteam)) {
    let mut fake = STEAM.get();
    edit(&mut fake);
    STEAM.set(fake);
}

fn running() -> bool {
    set_steam(|s| {
        if s.booting > 0 {
            s.booting -= 1;
            s.running = s.booting == 0;
        }
    });
    steam().running
}

fn stop() -> Result<()> {
    set_steam(|s| {
        s.stops += 1;
        s.running = false;
        s.stop_locked_hold = s.hold.is_some_and(|h| h.state.try_lock().is_err());
    });
    if steam().stop_times_out {
        bail!("Steam did not shut down within 30s");
    }
    Ok(())
}

fn start() -> Result<()> {
    set_steam(|s| s.starts += 1);
    if steam().start_fails {
        bail!("Steam failed to start");
    }
    set_steam(|s| {
        if s.boots_slowly {
            s.booting = 2;
        } else {
            s.running = true;
        }
    });
    Ok(())
}

static FAKE: SteamControl = SteamControl {
    running,
    stop,
    start,
};

fn hold() -> &'static Hold {
    Box::leak(Box::new(Hold::new(&FAKE)))
}

/// A lease while the fake Steam is closed, for writers' tests.
pub(in crate::steam_client) fn lease() -> Lease {
    hold()
        .lease(Vec::new(), SteamFileAccess::default())
        .unwrap()
}

/// [`lease`] covering `files`.
pub(in crate::steam_client) fn lease_on(files: &[&Path]) -> Lease {
    hold()
        .lease(
            files.iter().map(|f| f.to_path_buf()).collect(),
            SteamFileAccess::default(),
        )
        .unwrap()
}

fn existing_file(dir: &Path) -> PathBuf {
    let path = dir.join("appmanifest_1.acf");
    std::fs::write(&path, "\"AppState\"\n{\n}\n").unwrap();
    path
}

#[test]
fn held_files_refuse_and_fresh_files_proceed() {
    let dir = tempfile::tempdir().unwrap();
    let held = existing_file(dir.path());
    let fresh = dir.path().join("appmanifest_2.acf");
    let hold = hold();
    let refuse = SteamClient::new().unwrap();
    set_steam(|s| s.running = true);

    let files = vec![fresh.clone(), held.clone()];
    let Err(err) = hold.lease(files, refuse.steam_files.clone()) else {
        panic!("a held file was leased while Steam runs");
    };
    assert_eq!(classify(&err).kind, ErrorKind::SteamRunning);
    drop(hold.lease(vec![fresh], refuse.steam_files.clone()).unwrap());
    assert_eq!(steam().stops, 0, "a fresh file proceeds with Steam open");

    let restart = SteamClient::new().unwrap().with_steam_restart(true);
    drop(
        hold.lease(vec![held.clone()], restart.steam_files.clone())
            .unwrap(),
    );
    assert_eq!((steam().stops, steam().starts), (1, 1));

    set_steam(|s| s.running = false);
    drop(hold.lease(vec![held], refuse.steam_files.clone()).unwrap());
    assert_eq!(steam().stops, 1, "a closed Steam holds nothing");
}

#[test]
fn steam_restarts_once_after_overlap_even_when_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let held = existing_file(dir.path());
    let hold = hold();
    let restart = SteamClient::new().unwrap().with_steam_restart(true);
    set_steam(|s| s.running = true);

    // As `enable` does for several DLC: an outer lease on no file.
    let cancelled = hold.lease(Vec::new(), restart.steam_files.clone()).unwrap();
    let stopping = hold
        .lease(vec![held.clone()], restart.steam_files.clone())
        .unwrap();
    let overlapping = hold
        .lease(vec![held.clone()], SteamFileAccess::default())
        .unwrap();
    assert!(hold.leased());
    overlapping.finish();
    stopping.finish();
    assert_eq!(steam().starts, 0, "Steam stays down while a change runs");
    assert!(!hold.leased(), "a lease on no file blocks play");
    drop(cancelled);
    assert_eq!((steam().stops, steam().starts), (1, 1));

    set_steam(|s| s.start_fails = true);
    let failing = SteamClient::new().unwrap().with_steam_restart(true);
    hold.lease(vec![held], failing.steam_files.clone())
        .unwrap()
        .finish();
    let err = failing.steam_restarted().unwrap_err();
    assert_eq!(err.to_string(), "Steam failed to start");
}

#[test]
fn each_command_reports_only_its_own_restart() {
    let dir = tempfile::tempdir().unwrap();
    let held = existing_file(dir.path());
    let hold = hold();
    let dlc = SteamClient::new().unwrap().with_steam_restart(true);
    let update = SteamClient::new().unwrap().with_steam_restart(true);
    set_steam(|s| s.running = true);

    let stopping = hold
        .lease(vec![held.clone()], dlc.steam_files.clone())
        .unwrap();
    let keeping = hold.lease(vec![held], update.steam_files.clone()).unwrap();
    stopping.finish();
    assert!(
        !dlc.steam_restarted().unwrap(),
        "the update kept Steam closed"
    );
    keeping.finish();
    assert!(update.steam_restarted().unwrap());
}

#[test]
fn stopping_steam_leaves_other_leases_free() {
    let dir = tempfile::tempdir().unwrap();
    let held = existing_file(dir.path());
    let hold = hold();
    let restart = SteamClient::new().unwrap().with_steam_restart(true);
    set_steam(|s| {
        s.running = true;
        s.hold = Some(hold);
    });

    let _lease = hold.lease(vec![held], restart.steam_files.clone()).unwrap();
    assert_eq!(steam().stops, 1);
    assert!(
        !steam().stop_locked_hold,
        "a 30 s stop stalls every release"
    );
}

#[test]
fn a_stop_that_times_out_still_starts_steam_again() {
    let dir = tempfile::tempdir().unwrap();
    let held = existing_file(dir.path());
    let hold = hold();
    let restart = SteamClient::new().unwrap().with_steam_restart(true);
    set_steam(|s| {
        s.running = true;
        s.stop_times_out = true;
    });

    assert!(hold.lease(vec![held], restart.steam_files.clone()).is_err());
    assert_eq!(
        steam().starts,
        1,
        "Steam stayed closed with no lease to start it"
    );
}

#[test]
fn a_restart_ends_once_steam_shows_as_running() {
    let dir = tempfile::tempdir().unwrap();
    let held = existing_file(dir.path());
    let hold = hold();
    let restart = SteamClient::new().unwrap().with_steam_restart(true);
    set_steam(|s| {
        s.running = true;
        s.boots_slowly = true;
    });

    hold.lease(vec![held], restart.steam_files.clone())
        .unwrap()
        .finish();

    assert!(
        steam().running,
        "the next lease would write while Steam boots"
    );
}
