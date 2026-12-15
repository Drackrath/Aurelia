use super::super::*;
use crate::test_support::{EnvGuard, make_exec};
use std::time::Duration;

/// A cache and a forking replayer.
struct FakeReplay {
    tmp: tempfile::TempDir,
    _env: EnvGuard,
}

impl FakeReplay {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let foz = tmp.path().join(FOZ_DIR);
        std::fs::create_dir_all(&foz).unwrap();
        std::fs::write(foz.join("steam_pipeline_cache.foz"), b"a").unwrap();
        let tool = tmp.path().join("replay");
        make_exec(&tool);
        let script = format!(
            "#!/bin/sh\necho $$ > '{}'\nsleep 300 &\necho $! > '{}'\necho 'Overall 1 / 2' >&2\nwait\n",
            tmp.path().join("leader").display(),
            tmp.path().join("worker").display()
        );
        std::fs::write(&tool, script).unwrap();
        let _env = EnvGuard::set(&[("AURELIA_FOSSILIZE_REPLAY", Some(tool.as_os_str()))]);
        Self { tmp, _env }
    }

    fn dir(&self) -> &Path {
        self.tmp.path()
    }

    fn worker_started(&self) -> bool {
        self.dir().join("worker").exists()
    }

    fn assert_worker_dies(&self) {
        assert!(dies(self.dir(), "worker"), "the worker survived");
    }
}

/// Whether `dir`'s recorded process ends soon.
fn dies(dir: &Path, name: &str) -> bool {
    let pid = std::fs::read_to_string(dir.join(name)).unwrap();
    let stat = format!("/proc/{}/stat", pid.trim());
    (0..100).any(|_| {
        // Gone, or a zombie awaiting init.
        let ended = std::fs::read_to_string(&stat).map_or(true, |s| s.contains(") Z "));
        if !ended {
            std::thread::sleep(Duration::from_millis(50));
        }
        ended
    })
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Runtime::new().unwrap().block_on(future)
}

/// Runs `then` at the first progress.
fn on_progress(then: impl Fn() + Send + Sync + 'static) -> ShaderProgressFn {
    Arc::new(move |e| {
        if matches!(e, ShaderEvent::Progress { .. }) {
            then();
        }
    })
}

#[test]
fn cancel_kills_the_workers_too() {
    let fake = FakeReplay::new();
    let cancel = ShaderCancel::default();
    let handle = cancel.clone();
    let cb = on_progress(move || {
        assert!(handle.is_replaying());
        handle.cancel();
    });
    let env = HashMap::new();
    let replay = precache(fake.dir(), &env, false, Some(&cb), &cancel);
    let out = block_on(async { tokio::time::timeout(Duration::from_secs(20), replay).await });
    assert_eq!(
        out.expect("cancel ends it").unwrap(),
        ShaderEvent::Skipped("cancelled".into())
    );
    assert!(!cancel.is_replaying());
    fake.assert_worker_dies();
    // Unfinished: the next launch replays.
    assert!(!fake.dir().join(FOZ_DIR).join(MARKER).exists());
}

#[test]
fn dropping_the_launch_kills_the_workers_too() {
    let fake = FakeReplay::new();
    let started = Arc::new(tokio::sync::Notify::new());
    let notify = started.clone();
    let cb = on_progress(move || notify.notify_one());
    let (env, cancel) = (HashMap::new(), ShaderCancel::default());
    block_on(async {
        tokio::select! {
            out = precache(fake.dir(), &env, false, Some(&cb), &cancel) => panic!("{out:?}"),
            () = started.notified() => {}
        }
    });
    fake.assert_worker_dies();
}

#[test]
fn cancelled_early_starts_nothing() {
    let fake = FakeReplay::new();
    let cancel = ShaderCancel::default();
    cancel.cancel();
    let out = block_on(precache(fake.dir(), &HashMap::new(), false, None, &cancel)).unwrap();
    assert_eq!(out, ShaderEvent::Skipped("cancelled".into()));
    assert!(!fake.worker_started());
}

/// Cache folder for the re-executed test.
const ORPHAN_DIR: &str = "AURELIA_TEST_ORPHAN_DIR";

/// Run by the test below, then killed.
#[test]
#[ignore = "helper process"]
fn orphan_helper() {
    let dir = PathBuf::from(std::env::var_os(ORPHAN_DIR).expect("set by the test"));
    let cancel = ShaderCancel::default();
    let _ = block_on(precache(&dir, &HashMap::new(), false, None, &cancel));
}

#[test]
fn a_killed_aurelia_takes_the_replay_along() {
    let fake = FakeReplay::new();
    let mut aurelia = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--ignored"])
        .arg("launch::shaders::tests::cancel::orphan_helper")
        .env(ORPHAN_DIR, fake.dir())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let started = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        std::fs::read_to_string(fake.dir().join("worker")).is_ok_and(|pid| pid.ends_with('\n'))
    });
    aurelia.kill().unwrap();
    aurelia.wait().unwrap();
    assert!(started, "the replay never started");
    let ended = dies(fake.dir(), "leader");
    // `sleep` ignores its parent's death.
    let worker = std::fs::read_to_string(fake.dir().join("worker")).unwrap();
    // SAFETY: plain kill of our process.
    unsafe { libc::kill(worker.trim().parse().unwrap(), libc::SIGKILL) };
    assert!(ended, "the replayer survived");
}
