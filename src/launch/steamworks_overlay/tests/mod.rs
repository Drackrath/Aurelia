use crate::core::config::LauncherConfig;
use crate::launch::error::LaunchErrorKind;
use crate::launch::runners::CommandSpec;
use crate::launch::steamworks_overlay::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn plan(home: &Path, sdk32: Option<PathBuf>, mirror: Vec<MirrorEntry>) -> OverlayPlan {
    OverlayPlan {
        bwrap: PathBuf::from("/usr/bin/bwrap"),
        home: home.to_path_buf(),
        libs: ClientLibs {
            sdk64: PathBuf::from("/opt/sw/sdk64/steamclient.so"),
            sdk32,
        },
        mirror,
        app_id: 480,
        account_id: Some(7),
        daemon_socket: None,
        log_path: None,
        dll_binds: Vec::new(),
    }
}

fn spec(program: &str, args: &[&str]) -> CommandSpec {
    CommandSpec {
        program: PathBuf::from(program),
        args: args.iter().map(|a| a.to_string()).collect(),
        cwd: Some(PathBuf::from("/games/x")),
        env: HashMap::new(),
    }
}

/// Position of `seq` in `args`.
fn find_seq(args: &[String], seq: &[&str]) -> Option<usize> {
    args.windows(seq.len())
        .position(|w| w.iter().zip(seq).all(|(a, b)| a == b))
}

#[test]
fn resolve_libs_accepts_single_file() {
    let dir = tempfile::tempdir().unwrap();
    let so = dir.path().join("libsteamclient.so");
    write(&so, "x");
    let libs = resolve_client_libs(&so).unwrap();
    assert_eq!(libs.sdk64, so);
    assert_eq!(libs.sdk32, None);
}

#[test]
fn resolve_libs_reads_sdk_directories() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("sdk64/steamclient.so"), "64");
    let libs = resolve_client_libs(dir.path()).unwrap();
    assert_eq!(libs.sdk64, dir.path().join("sdk64/steamclient.so"));
    assert_eq!(libs.sdk32, None);

    write(&dir.path().join("sdk32/steamclient.so"), "32");
    let libs = resolve_client_libs(dir.path()).unwrap();
    assert_eq!(libs.sdk32, Some(dir.path().join("sdk32/steamclient.so")));
}

#[test]
fn resolve_libs_fails_without_sdk64() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("sdk32/steamclient.so"), "32");
    let err = resolve_client_libs(dir.path()).unwrap_err();
    assert!(matches!(err.kind, LaunchErrorKind::Dependency));
    assert!(err.message.contains("sdk64/steamclient.so"));
}

#[test]
fn scan_skips_overlaid_entries_and_keeps_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let steam = dir.path();
    std::os::unix::fs::symlink("/somewhere/Steam", steam.join("root")).unwrap();
    std::fs::create_dir(steam.join("debian-installation")).unwrap();
    std::fs::create_dir(steam.join("sdk64")).unwrap();
    std::os::unix::fs::symlink("/x/linux32", steam.join("sdk32")).unwrap();
    write(&steam.join("steam.pid"), "1");
    write(&steam.join("registry.vdf"), "");

    let mirror = scan_steam_dir(steam);
    assert_eq!(
        mirror,
        vec![
            MirrorEntry {
                name: "debian-installation".into(),
                kind: MirrorKind::Bind,
            },
            MirrorEntry {
                name: "root".into(),
                kind: MirrorKind::Symlink(PathBuf::from("/somewhere/Steam")),
            },
        ]
    );
}

#[test]
fn scan_of_missing_dir_is_empty() {
    assert!(scan_steam_dir(Path::new("/nonexistent/aurelia/.steam")).is_empty());
}

#[test]
fn registry_vdf_wraps_pid_and_libraries() {
    let (head, tail) = registry_vdf_parts(Path::new("/home/u/.steam"), Some(42));
    let text = format!("{head}1234{tail}");
    assert!(text.starts_with("\"Registry\"\n{\n\t\"HKCU\""));
    assert!(text.contains("\"ActiveProcess\""));
    assert!(text.contains("\"pid\"\t\t\"1234\"\n"));
    assert!(text.contains("\"SteamClientDll\"\t\t\"/home/u/.steam/sdk32/steamclient.so\""));
    assert!(text.contains("\"SteamClientDll64\"\t\t\"/home/u/.steam/sdk64/steamclient.so\""));
    assert!(text.contains("\"ActiveUser\"\t\t\"42\""));
    assert_eq!(text.matches('{').count(), text.matches('}').count());
}

#[test]
fn registry_vdf_omits_unknown_user_and_escapes() {
    let (head, tail) = registry_vdf_parts(Path::new("/home/a\"b/.steam"), None);
    let text = format!("{head}1{tail}");
    assert!(!text.contains("ActiveUser"));
    assert!(text.contains("/home/a\\\"b/.steam/sdk64/steamclient.so"));
}

#[test]
fn bwrap_args_overlay_only_steam_dir() {
    let mirror = vec![
        MirrorEntry {
            name: "root".into(),
            kind: MirrorKind::Symlink(PathBuf::from("/data/Steam")),
        },
        MirrorEntry {
            name: "debian-installation".into(),
            kind: MirrorKind::Bind,
        },
    ];
    let p = plan(Path::new("/home/u"), None, mirror);
    let args = bwrap_args(&p, Some(Path::new("/games/x")));

    assert_eq!(&args[..3], ["--dev-bind", "/", "/"]);
    let tmpfs = find_seq(&args, &["--tmpfs", "/home/u/.steam"]).unwrap();
    let link = find_seq(&args, &["--symlink", "/data/Steam", "/home/u/.steam/root"]).unwrap();
    let bind = find_seq(
        &args,
        &[
            "--bind",
            "/home/u/.steam/debian-installation",
            "/home/u/.steam/debian-installation",
        ],
    )
    .unwrap();
    let lib = find_seq(
        &args,
        &[
            "--ro-bind",
            "/opt/sw/sdk64/steamclient.so",
            "/home/u/.steam/sdk64/steamclient.so",
        ],
    )
    .unwrap();
    assert!(tmpfs < link && tmpfs < bind && tmpfs < lib);
    assert!(find_seq(&args, &["--dir", "/home/u/.steam/sdk64"]).unwrap() < lib);
    assert!(!args.iter().any(|a| a.contains("sdk32")));
    assert!(find_seq(&args, &["--chdir", "/games/x"]).is_some());
    // Only the tmpfs touches ~/.steam.
    assert!(
        !args
            .iter()
            .any(|a| a == "/home/u" || a == "/home/u/.steam/steam.pid")
    );
}

#[test]
fn bwrap_args_add_sdk32_when_present() {
    let p = plan(
        Path::new("/home/u"),
        Some(PathBuf::from("/opt/sw/sdk32/steamclient.so")),
        Vec::new(),
    );
    let args = bwrap_args(&p, None);
    assert!(
        find_seq(
            &args,
            &[
                "--ro-bind",
                "/opt/sw/sdk32/steamclient.so",
                "/home/u/.steam/sdk32/steamclient.so",
            ],
        )
        .is_some()
    );
    assert!(!args.iter().any(|a| a == "--chdir"));
}

#[test]
fn wrap_command_execs_original_after_wrapper() {
    let mut original = spec("/games/x/game.bin", &["-v", "--fast"]);
    original.env.insert("FOO".into(), "bar".into());
    original
        .env
        .insert("PROTON_DISABLE_LSTEAMCLIENT".into(), "1".into());
    let p = plan(Path::new("/home/u"), None, Vec::new());
    let wrapped = wrap_command(&original, &p);

    assert_eq!(wrapped.program, PathBuf::from("/usr/bin/bwrap"));
    assert_eq!(wrapped.cwd, original.cwd);
    let sep = wrapped.args.iter().position(|a| a == "--").unwrap();
    let tail = &wrapped.args[sep + 1..];
    assert_eq!(&tail[..2], ["/bin/sh", "-c"]);
    assert_eq!(tail[3], "aureliaworks");
    assert_eq!(tail[4], "/home/u/.steam");
    assert!(tail[5].ends_with("\"pid\"\t\t\""));
    assert!(tail[6].contains("\"ActiveUser\"\t\t\"7\""));
    assert_eq!(&tail[7..], ["/games/x/game.bin", "-v", "--fast"]);

    assert_eq!(wrapped.env["SteamAppId"], "480");
    assert_eq!(wrapped.env["SteamGameId"], "480");
    assert_eq!(wrapped.env["SteamOverlayGameId"], "480");
    assert_eq!(wrapped.env["SteamClientLaunch"], "1");
    assert_eq!(wrapped.env["SteamEnv"], "1");
    assert_eq!(wrapped.env["FOO"], "bar");
    assert!(!wrapped.env.contains_key("PROTON_DISABLE_LSTEAMCLIENT"));
}

#[test]
fn wrap_command_keeps_existing_app_ids() {
    let mut original = spec("/g", &[]);
    original.env.insert("SteamAppId".into(), "1".into());
    original.env.insert("SteamGameId".into(), "2".into());
    let wrapped = wrap_command(&original, &plan(Path::new("/h"), None, Vec::new()));
    assert_eq!(wrapped.env["SteamAppId"], "1");
    assert_eq!(wrapped.env["SteamGameId"], "2");
    assert_eq!(wrapped.env["SteamOverlayGameId"], "2");
}

#[test]
fn wrapper_script_writes_live_pid_then_execs() {
    let dir = tempfile::tempdir().unwrap();
    let steam = dir.path().join(".steam");
    std::fs::create_dir(&steam).unwrap();
    let p = plan(dir.path(), None, Vec::new());
    let wrapped = wrap_command(&spec("/bin/sh", &["-c", "echo $$; echo \"$0\""]), &p);
    let sep = wrapped.args.iter().position(|a| a == "--").unwrap();
    let tail = &wrapped.args[sep + 1..];

    // Run without bwrap, on a temp dir.
    let out = Command::new(&tail[0]).args(&tail[1..]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let mut lines = stdout.lines();
    let pid = lines.next().unwrap();
    assert_eq!(lines.next(), Some("/bin/sh"));

    let pid_file = std::fs::read_to_string(steam.join("steam.pid")).unwrap();
    assert_eq!(pid_file, format!("{pid}\n"));
    let registry = std::fs::read_to_string(steam.join("registry.vdf")).unwrap();
    assert!(registry.contains(&format!("\"pid\"\t\t\"{pid}\"\n")));
}

#[test]
fn wrapper_script_fails_when_dir_unwritable() {
    let p = plan(Path::new("/nonexistent/aurelia-home"), None, Vec::new());
    let wrapped = wrap_command(&spec("/bin/true", &[]), &p);
    let sep = wrapped.args.iter().position(|a| a == "--").unwrap();
    let tail = &wrapped.args[sep + 1..];
    let status = Command::new(&tail[0])
        .args(&tail[1..])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(127));
}

#[test]
fn only_native_and_proton_runners_supported() {
    assert!(runner_supported("Native"));
    assert!(runner_supported("Wine-TKG"));
    assert!(!runner_supported("Luxtorpeda"));
}

#[test]
fn stand_in_is_off_by_default() {
    let mut config = LauncherConfig::default();
    assert!(!config.aureliaworks);
    assert!(!crate::launch::runners::wine_tkg::stand_in_client_active(
        &config
    ));
    config.aureliaworks = true;
    assert!(crate::launch::runners::wine_tkg::stand_in_client_active(
        &config
    ));
}

/// Sidecar like `--path` writes.
fn record_hash(lib: &Path) {
    use crate::launch::stand_in_lib::{hash_file, sha256_hex};
    std::fs::write(hash_file(lib), sha256_hex(lib).unwrap()).unwrap();
}

#[test]
fn plan_refuses_a_changed_library() {
    let dir = tempfile::tempdir().unwrap();
    let so = dir.path().join("lib/sdk64/steamclient.so");
    write(&so, "stand-in");
    record_hash(&so);
    write(&so, "swapped");
    let config = LauncherConfig {
        aureliaworks: true,
        aureliaworks_path: Some(dir.path().join("lib").to_string_lossy().into()),
        ..Default::default()
    };
    let mut s = spec("/g", &[]);
    s.env
        .insert("HOME".into(), dir.path().to_string_lossy().into());
    let err = plan_for(&config, &s, 480, None).unwrap_err();
    assert!(matches!(err.kind, LaunchErrorKind::Dependency));
    assert!(
        err.message.contains("changed since it was installed"),
        "{}",
        err.message
    );
    // Refused before any mount point.
    assert!(!dir.path().join(".steam").exists());
}

#[test]
fn libraries_are_bound_read_only() {
    let p = plan(
        Path::new("/home/u"),
        Some(PathBuf::from("/opt/sw/sdk32/steamclient.so")),
        Vec::new(),
    );
    let args = bwrap_args(&p, None);
    for (src, dest) in [
        (
            "/opt/sw/sdk64/steamclient.so",
            "/home/u/.steam/sdk64/steamclient.so",
        ),
        (
            "/opt/sw/sdk32/steamclient.so",
            "/home/u/.steam/sdk32/steamclient.so",
        ),
    ] {
        let at = find_seq(&args, &[src, dest]).expect(src);
        assert_eq!(args[at - 1], "--ro-bind", "{src}");
    }
}

#[test]
fn plan_fails_closed_without_library() {
    let dir = tempfile::tempdir().unwrap();
    let config = LauncherConfig {
        aureliaworks: true,
        aureliaworks_path: Some(dir.path().join("missing").to_string_lossy().into()),
        ..Default::default()
    };
    let mut s = spec("/g", &[]);
    s.env
        .insert("HOME".into(), dir.path().to_string_lossy().into());
    let err = plan_for(&config, &s, 480, None).unwrap_err();
    assert!(matches!(err.kind, LaunchErrorKind::Dependency));
    assert!(!dir.path().join(".steam").exists());
}

#[test]
fn plan_uses_spec_home_and_mirrors_it() {
    if find_bwrap().is_none() {
        eprintln!("skipping: bwrap not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let so = dir.path().join("lib/sdk64/steamclient.so");
    write(&so, "stand-in");
    record_hash(&so);
    write(&home.join(".steam/registry.vdf"), "real");
    std::os::unix::fs::symlink("/data/Steam", home.join(".steam/root")).unwrap();
    let config = LauncherConfig {
        aureliaworks: true,
        aureliaworks_path: Some(dir.path().join("lib").to_string_lossy().into()),
        ..Default::default()
    };
    let mut s = spec("/g", &[]);
    s.env.insert("HOME".into(), home.to_string_lossy().into());

    let p = plan_for(&config, &s, 480, Some(9)).unwrap();
    assert_eq!(p.home, home);
    assert_eq!(p.libs.sdk64, so);
    assert_eq!(p.app_id, 480);
    assert_eq!(p.account_id, Some(9));
    assert_eq!(
        p.mirror,
        vec![MirrorEntry {
            name: "root".into(),
            kind: MirrorKind::Symlink(PathBuf::from("/data/Steam")),
        }]
    );
}

#[test]
fn plan_creates_only_empty_mount_point() {
    if find_bwrap().is_none() {
        eprintln!("skipping: bwrap not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let so = dir.path().join("libsteamclient.so");
    write(&so, "stand-in");
    record_hash(&so);
    let config = LauncherConfig {
        aureliaworks: true,
        aureliaworks_path: Some(so.to_string_lossy().into()),
        ..Default::default()
    };
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let mut s = spec("/g", &[]);
    s.env.insert("HOME".into(), home.to_string_lossy().into());
    plan_for(&config, &s, 1, None).unwrap();
    let steam = home.join(".steam");
    assert!(steam.is_dir());
    assert_eq!(std::fs::read_dir(&steam).unwrap().count(), 0);
}

/// Can this host run unprivileged bwrap?
fn bwrap_usable() -> Option<PathBuf> {
    let bwrap = find_bwrap()?;
    let ok = Command::new(&bwrap)
        .args(["--dev-bind", "/", "/", "/bin/true"])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    ok.then_some(bwrap)
}

#[test]
fn overlay_runs_under_bwrap_without_touching_real_dir() {
    let Some(bwrap) = bwrap_usable() else {
        eprintln!("skipping: bwrap unusable here");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let steam = home.join(".steam");
    let data = dir.path().join("data");
    write(&data.join("marker"), "data");
    write(&steam.join("sdk64/steamclient.so"), "real");
    write(&steam.join("steam.pid"), "1\n");
    write(&steam.join("keep/file"), "kept");
    std::os::unix::fs::symlink(&data, steam.join("root")).unwrap();
    let so = dir.path().join("stand-in.so");
    write(&so, "stand-in");
    let socket = dir.path().join("run/aurelia-test.sock");
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();

    std::fs::create_dir_all(dir.path().join("logs")).unwrap();
    let p = OverlayPlan {
        bwrap,
        home: home.clone(),
        libs: ClientLibs {
            sdk64: so,
            sdk32: None,
        },
        mirror: scan_steam_dir(&steam),
        app_id: 480,
        account_id: None,
        daemon_socket: Some(socket.clone()),
        log_path: Some(dir.path().join("logs/steamworks.log")),
        dll_binds: Vec::new(),
    };
    let script = "s=\"$HOME/.steam\"; cat \"$s/sdk64/steamclient.so\"; echo; \
                  [ \"$(cat \"$s/steam.pid\")\" = \"$$\" ] && echo pid-ok; \
                  grep -q \"\\\"pid\\\".*\\\"$$\\\"\" \"$s/registry.vdf\" && echo reg-ok; \
                  cat \"$s/root/marker\" \"$s/keep/file\"; echo; echo \"$SteamAppId\"; \
                  [ -S \"$AURELIA_DAEMON_SOCKET\" ] && echo sock-ok; \
                  echo '[aureliaworks] missing interface: X1' >> \"$AURELIAWORKS_LOG\"";
    let mut original = spec("/bin/sh", &["-c", script]);
    original.cwd = Some(dir.path().to_path_buf());
    original
        .env
        .insert("HOME".into(), home.to_string_lossy().into());
    let wrapped = wrap_command(&original, &p);
    let out = Command::new(&wrapped.program)
        .args(&wrapped.args)
        .envs(&wrapped.env)
        .current_dir(wrapped.cwd.as_ref().unwrap())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout, "stand-in\npid-ok\nreg-ok\ndatakept\n480\nsock-ok\n");
    let log = dir.path().join("logs/steamworks.log");
    assert_eq!(summarize_log_file(&log, false).len(), 2);

    // Real directory is untouched.
    assert_eq!(
        std::fs::read_to_string(steam.join("sdk64/steamclient.so")).unwrap(),
        "real"
    );
    assert_eq!(
        std::fs::read_to_string(steam.join("steam.pid")).unwrap(),
        "1\n"
    );
    assert!(!steam.join("registry.vdf").exists());
}

#[test]
fn wrap_command_passes_daemon_socket() {
    let mut p = plan(Path::new("/home/u"), None, Vec::new());
    p.daemon_socket = Some(PathBuf::from("/run/user/1000/aurelia-1000-ab.sock"));
    let mut original = spec("/games/x/game", &[]);
    original
        .env
        .insert("PRESSURE_VESSEL_FILESYSTEMS_RW".into(), "/mnt/games".into());
    let wrapped = wrap_command(&original, &p);
    assert_eq!(
        wrapped.env.get(DAEMON_SOCKET_ENV).map(String::as_str),
        Some("/run/user/1000/aurelia-1000-ab.sock")
    );
    assert_eq!(
        wrapped
            .env
            .get("PRESSURE_VESSEL_FILESYSTEMS_RW")
            .map(String::as_str),
        Some("/mnt/games:/run/user/1000/aurelia-1000-ab.sock")
    );
}

#[test]
fn daemon_socket_is_shared_once() {
    let mut env = HashMap::new();
    let socket = Path::new("/tmp/a.sock");
    add_daemon_socket(&mut env, socket);
    add_daemon_socket(&mut env, socket);
    assert_eq!(env["PRESSURE_VESSEL_FILESYSTEMS_RW"], "/tmp/a.sock");
    assert_eq!(env[DAEMON_SOCKET_ENV], "/tmp/a.sock");
}

#[test]
fn no_socket_leaves_env_alone() {
    let p = plan(Path::new("/home/u"), None, Vec::new());
    let wrapped = wrap_command(&spec("/games/x/game", &[]), &p);
    assert!(!wrapped.env.contains_key(DAEMON_SOCKET_ENV));
    assert!(!wrapped.env.contains_key("PRESSURE_VESSEL_FILESYSTEMS_RW"));
}

const SAMPLE_LOG: &str = "\
[aureliaworks] missing interface: SteamFoo001
[aureliaworks] unimplemented: SteamUser021::GetSteamID (slot 2) returns 0
[aureliaworks] game reports missing interface: SteamBar002 (pipe 1)
[aureliaworks] game reports missing interface: SteamFoo001 (pipe 1)
[aureliaworks] game created SteamNetworkingSockets012: no Steam Datagram Relay, P2P only over direct or ICE paths, so its multiplayer may not connect
[aureliaworks] game created SteamNetworkingSockets012: no Steam Datagram Relay, P2P only over direct or ICE paths, so its multiplayer may not connect
[aureliaworks] game created SteamNetworking006: Steam networking (SDR and P2P) is not supported yet, so its multiplayer may not connect
[aureliaworks] game created a lobby: not an interface line
missing interface: NotOurs001
";

#[test]
fn summary_dedupes_missing_and_networking() {
    let summary = summarize_log(SAMPLE_LOG);
    assert_eq!(summary.missing, vec!["SteamFoo001", "SteamBar002"]);
    assert_eq!(
        summary.networking,
        vec!["SteamNetworkingSockets012", "SteamNetworking006"]
    );
}

#[test]
fn networking_lines_match_current_and_old_wording() {
    // Current aureliaworks iface.rs text.
    let now = "game created SteamNetworkingMessages002: no Steam Datagram Relay, P2P only over direct or ICE paths, so its multiplayer may not connect";
    assert_eq!(networking_version(now), Some("SteamNetworkingMessages002"));
    let old =
        "game created SteamNetworking006: Steam networking (SDR and P2P) is not supported yet";
    assert_eq!(networking_version(old), Some("SteamNetworking006"));
    assert_eq!(networking_version("game created a lobby: x"), None);
    assert_eq!(networking_version("game created SteamFoo001"), None);
}

#[test]
fn summary_lines_name_log_path() {
    let lines = summarize_log(SAMPLE_LOG).lines(Path::new("/l/steamworks.log"));
    assert_eq!(lines.len(), 3);
    assert!(lines[0].contains("SteamFoo001, SteamBar002"));
    assert!(lines[1].contains("SteamNetworkingSockets012, SteamNetworking006"));
    assert!(lines[1].contains("multiplayer may not have connected"));
    assert_eq!(lines[2], "stand-in log: /l/steamworks.log");
}

#[test]
fn quiet_log_has_no_summary() {
    let summary = summarize_log("[aureliaworks] unimplemented: A::b (slot 1) x\n");
    assert!(summary.is_empty());
    assert!(summary.lines(Path::new("/l")).is_empty());
    assert!(summarize_log_file(Path::new("/nonexistent/aurelia/steamworks.log"), true).is_empty());
}

#[test]
fn log_path_is_set_and_shared_once() {
    let mut env = HashMap::new();
    env.insert(
        "PRESSURE_VESSEL_FILESYSTEMS_RW".to_string(),
        "/run/a.sock".to_string(),
    );
    let log = Path::new("/home/u/.config/Aurelia/logs/s1/steamworks.log");
    add_log_path(&mut env, log);
    add_log_path(&mut env, log);
    assert_eq!(env[LOG_ENV], log.to_string_lossy());
    assert_eq!(
        env["PRESSURE_VESSEL_FILESYSTEMS_RW"],
        "/run/a.sock:/home/u/.config/Aurelia/logs/s1"
    );
}

#[test]
fn wrap_command_sets_log_env() {
    let mut p = plan(Path::new("/h"), None, Vec::new());
    p.log_path = Some(PathBuf::from("/logs/s/steamworks.log"));
    let wrapped = wrap_command(&spec("/g", &[]), &p);
    assert_eq!(wrapped.env[LOG_ENV], "/logs/s/steamworks.log");
    let without = wrap_command(&spec("/g", &[]), &plan(Path::new("/h"), None, Vec::new()));
    assert!(!without.env.contains_key(LOG_ENV));
}

mod stand_in_mode {
    use crate::core::config::LauncherConfig;
    use crate::core::dll_overrides::{DllOverrideInputs, build_dll_overrides};
    use crate::core::models::{SteamWinePolicy, UserAppConfig};
    use crate::launch::runners::wine_tkg::{
        STAND_IN_SOURCE, SteamMode, keeps_lsteamclient, resolve_steam_mode_for,
    };

    fn stand_in(on: bool) -> LauncherConfig {
        LauncherConfig {
            aureliaworks: on,
            // Global runtime must not win.
            steam_wine_policy: SteamWinePolicy::Enabled,
            ..LauncherConfig::default()
        }
    }

    fn per_game(policy: SteamWinePolicy) -> UserAppConfig {
        UserAppConfig {
            steam_wine_policy: policy,
            ..UserAppConfig::default()
        }
    }

    #[test]
    fn stand_in_forces_standalone_by_default() {
        let config = stand_in(true);
        let auto = per_game(SteamWinePolicy::Auto);
        for steam in [false, true] {
            for user in [None, Some(&auto)] {
                assert_eq!(
                    resolve_steam_mode_for(user, &config, steam),
                    (SteamMode::Standalone, STAND_IN_SOURCE)
                );
            }
        }
    }

    #[test]
    fn explicit_modes_are_kept() {
        let config = stand_in(true);
        let none = per_game(SteamWinePolicy::Disabled);
        assert_eq!(
            resolve_steam_mode_for(Some(&none), &config, false),
            (SteamMode::Standalone, "policy_disabled")
        );
        let runtime = per_game(SteamWinePolicy::Enabled);
        let (_, source) = resolve_steam_mode_for(Some(&runtime), &config, true);
        assert!(source.starts_with("policy_enabled"), "{source}");
    }

    #[test]
    fn without_stand_in_nothing_changes() {
        let config = stand_in(false);
        let (_, source) = resolve_steam_mode_for(None, &config, false);
        assert_ne!(source, STAND_IN_SOURCE);
    }

    #[test]
    fn stand_in_keeps_lsteamclient_loadable() {
        let on = stand_in(true);
        let off = stand_in(false);
        assert!(keeps_lsteamclient(SteamMode::Standalone, &on));
        assert!(keeps_lsteamclient(SteamMode::HostBridge, &off));
        assert!(!keeps_lsteamclient(SteamMode::Standalone, &off));
        assert!(!keeps_lsteamclient(SteamMode::InWineSteam, &on));

        let overrides = |keep| {
            build_dll_overrides(DllOverrideInputs {
                dxvk_active: false,
                vkd3d_proton_active: false,
                vkd3d_active: false,
                no_overlay: false,
                force_builtin_d3d: false,
                game_dir: None,
                strict_dxvk: false,
                steam_enabled: keep,
            })
        };
        let bridged = overrides(keeps_lsteamclient(SteamMode::Standalone, &on));
        assert!(!bridged.contains("lsteamclient="), "{bridged}");
        assert!(!bridged.contains("steamclient64=n"), "{bridged}");
        let neutral = overrides(false);
        assert!(neutral.contains("lsteamclient="), "{neutral}");
        assert!(neutral.contains("steamclient64=n"), "{neutral}");
    }
}

mod prefix_shim {
    use super::*;

    const STEAM: &str = "drive_c/Program Files (x86)/Steam";

    #[test]
    fn every_existing_prefix_is_checked_once() {
        let dir = tempfile::tempdir().unwrap();
        let compat = dir.path().join("compat");
        std::fs::create_dir_all(compat.join("pfx/drive_c")).unwrap();
        let master = dir.path().join("master/pfx");
        std::fs::create_dir_all(master.join("drive_c")).unwrap();
        let mut env = HashMap::new();
        env.insert(
            "STEAM_COMPAT_DATA_PATH".into(),
            compat.to_string_lossy().into_owned(),
        );
        env.insert("WINEPREFIX".into(), master.to_string_lossy().into_owned());
        let real = |p: &Path| p.canonicalize().unwrap();
        assert_eq!(
            game_prefixes(&env),
            vec![real(&compat.join("pfx")), real(&master)]
        );
        // umu: pfx links to itself.
        std::os::unix::fs::symlink(".", master.join("pfx")).unwrap();
        env.insert(
            "STEAM_COMPAT_DATA_PATH".into(),
            master.to_string_lossy().into_owned(),
        );
        assert_eq!(game_prefixes(&env), vec![real(&master)]);
        // Dirs without drive_c are not prefixes.
        env.insert(
            "WINEPREFIX".into(),
            dir.path().to_string_lossy().into_owned(),
        );
        env.remove("STEAM_COMPAT_DATA_PATH");
        assert!(game_prefixes(&env).is_empty());
    }

    /// Live VRChat setup, T-181.
    #[test]
    fn shared_master_prefix_with_symlinked_legacycompat() {
        let dir = tempfile::tempdir().unwrap();
        // Host Steam: legacycompat symlinks.
        let host = dir.path().join("Steam");
        write(&host.join("steamclient64.dll"), "valve 64");
        write(&host.join("steamclient.dll"), "valve 32");
        std::fs::create_dir_all(host.join("legacycompat")).unwrap();
        for name in ["steamclient64.dll", "steamclient.dll"] {
            std::os::unix::fs::symlink(format!("../{name}"), host.join("legacycompat").join(name))
                .unwrap();
        }
        // Master prefix with in-Wine Steam.
        let master = dir.path().join("master_steam_prefix/pfx");
        let steam = master.join(STEAM);
        for name in [
            "steamclient64.dll",
            "steamclient64_aurelia.dll",
            "steamclient.dll",
        ] {
            write(&steam.join(name), "in-wine steam");
        }
        // Per-game compatdata pfx exists, empty.
        let compat = dir.path().join("library/steamapps/compatdata/438100");
        std::fs::create_dir_all(compat.join("pfx/drive_c")).unwrap();
        let mut env = HashMap::new();
        env.insert(
            "STEAM_COMPAT_DATA_PATH".into(),
            compat.to_string_lossy().into_owned(),
        );
        env.insert("WINEPREFIX".into(), master.to_string_lossy().into_owned());

        let (binds, notes) = plan_dll_binds(&env, Some(&host), None, false);
        let steam = steam.canonicalize().unwrap();
        let v64 = host.join("steamclient64.dll").canonicalize().unwrap();
        let v32 = host.join("steamclient.dll").canonicalize().unwrap();
        assert_eq!(
            binds,
            vec![
                (v64.clone(), steam.join("steamclient64.dll")),
                (v64, steam.join("steamclient64_aurelia.dll")),
                (v32, steam.join("steamclient.dll")),
            ]
        );
        let shadowed = notes.iter().filter(|n| n.contains("shadowed by")).count();
        assert_eq!(shadowed, 3, "{notes:?}");
        // Empty compat pfx: missing, said so.
        assert!(
            notes
                .iter()
                .any(|n| n.contains("438100") && n.contains("missing")),
            "{notes:?}"
        );

        // Override: runner lsteamclient instead.
        let runner = dir.path().join("Proton");
        write(
            &runner.join("files/lib/wine/x86_64-windows/lsteamclient.dll"),
            "b64",
        );
        let (binds, _) = plan_dll_binds(&env, Some(&host), Some(&runner), true);
        assert_eq!(binds.len(), 2, "{binds:?}");
        assert!(
            binds
                .iter()
                .all(|(src, _)| src.ends_with("lsteamclient.dll"))
        );
    }

    #[test]
    fn identical_copies_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let prefix = dir.path().join("pfx");
        write(&prefix.join(STEAM).join("steamclient64.dll"), "valve 64");
        let shim = dir.path().join("shim.dll");
        write(&shim, "valve 64");
        let (binds, notes) = prefix_dll_plan(&prefix, &[Some(shim), None]);
        assert!(binds.is_empty());
        assert!(
            notes.iter().any(|n| n.contains("already is the shim")),
            "{notes:?}"
        );
    }

    /// T-182 modes: env from layouts.
    #[test]
    fn host_mode_leaves_proton_prefix_alone_in_wine_shadows() {
        let dir = tempfile::tempdir().unwrap();
        let host = dir.path().join("Steam");
        write(&host.join("steamclient64.dll"), "valve 64");
        std::fs::create_dir_all(host.join("legacycompat")).unwrap();
        std::os::unix::fs::symlink(
            "../steamclient64.dll",
            host.join("legacycompat/steamclient64.dll"),
        )
        .unwrap();
        // Host mode: Proton refreshes copies.
        let compat = dir.path().join("compatdata/438100");
        write(
            &compat.join("pfx").join(STEAM).join("steamclient64.dll"),
            "old valve",
        );
        let mut env = HashMap::new();
        env.insert(
            "STEAM_COMPAT_DATA_PATH".into(),
            compat.to_string_lossy().into_owned(),
        );
        env.insert(
            "WINEPREFIX".into(),
            compat.join("pfx").to_string_lossy().into_owned(),
        );
        env.insert(
            "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
            host.to_string_lossy().into_owned(),
        );
        let (binds, notes) = plan_dll_binds(&env, Some(&host), None, false);
        assert!(binds.is_empty(), "{binds:?}");
        assert!(
            notes
                .iter()
                .any(|n| n.contains("gets Steam files from Proton")),
            "{notes:?}"
        );

        // In-wine mode: master, fake trap.
        let master = dir.path().join("master_steam_prefix");
        write(
            &master.join("pfx").join(STEAM).join("steamclient64.dll"),
            "in-wine steam",
        );
        let trap = dir.path().join("fake_env");
        std::fs::create_dir_all(&trap).unwrap();
        let mut env = HashMap::new();
        env.insert(
            "STEAM_COMPAT_DATA_PATH".into(),
            master.to_string_lossy().into_owned(),
        );
        env.insert(
            "WINEPREFIX".into(),
            master.join("pfx").to_string_lossy().into_owned(),
        );
        env.insert(
            "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
            trap.to_string_lossy().into_owned(),
        );
        let (binds, _) = plan_dll_binds(&env, Some(&host), None, false);
        assert_eq!(binds.len(), 1, "{binds:?}");
        assert!(binds[0].1.ends_with("steamclient64.dll"));
    }

    #[test]
    fn skipped_shadowing_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let (binds, notes) = plan_dll_binds(&HashMap::new(), None, None, false);
        assert!(binds.is_empty());
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].contains("no prefix steamclient DLL shadowed"),
            "{notes:?}"
        );
        assert!(notes[0].contains("prefixes: none found"), "{notes:?}");
        let _ = dir;
    }

    #[test]
    fn runner_root_from_protonpath_or_argv() {
        let mut s = spec(
            "/usr/bin/python3",
            &["/opt/Proton/proton", "run", "game.exe"],
        );
        assert_eq!(runner_root(&s), Some(PathBuf::from("/opt/Proton")));
        s.env.insert("PROTONPATH".into(), "/opt/GE".into());
        assert_eq!(runner_root(&s), Some(PathBuf::from("/opt/GE")));
        assert_eq!(runner_root(&spec("/usr/bin/wine", &["game.exe"])), None);
    }

    #[test]
    fn valve_legacycompat_wins_over_lsteamclient() {
        let dir = tempfile::tempdir().unwrap();
        let host = dir.path().join("Steam");
        let runner = dir.path().join("Proton");
        let builtin64 = runner.join("files/lib/wine/x86_64-windows/lsteamclient.dll");
        let builtin32 = runner.join("files/lib/wine/i386-windows/lsteamclient.dll");
        write(&builtin64, "b64");
        write(&builtin32, "b32");
        let [s64, s32] = shim_sources(Some(&host), Some(&runner));
        assert_eq!(
            (s64.unwrap(), s32.unwrap()),
            (
                builtin64.canonicalize().unwrap(),
                builtin32.canonicalize().unwrap()
            )
        );
        let valve64 = host.join("steamclient64.dll");
        write(&valve64, "valve64");
        std::fs::create_dir_all(host.join("legacycompat")).unwrap();
        std::os::unix::fs::symlink(
            "../steamclient64.dll",
            host.join("legacycompat/steamclient64.dll"),
        )
        .unwrap();
        let [s64, s32] = shim_sources(Some(&host), Some(&runner));
        assert_eq!(s64.unwrap(), valve64.canonicalize().unwrap());
        assert_eq!(s32.unwrap(), builtin32.canonicalize().unwrap());
        assert_eq!(shim_sources(None, None), [None, None]);
    }

    #[test]
    fn only_existing_prefix_dlls_are_shadowed() {
        let dir = tempfile::tempdir().unwrap();
        let prefix = dir.path().join("pfx");
        let steam = prefix.join(STEAM);
        write(&steam.join("steamclient64.dll"), "wine-steam 64");
        write(&steam.join("steamclient64_aurelia.dll"), "aurelia copy");
        let shim64 = dir.path().join("shim64.dll");
        let shim32 = dir.path().join("shim32.dll");
        write(&shim64, "s64");
        write(&shim32, "s32");
        let binds = prefix_dll_binds(&prefix, &[Some(shim64.clone()), Some(shim32.clone())]);
        assert_eq!(
            binds,
            vec![
                (shim64.clone(), steam.join("steamclient64.dll")),
                (shim64.clone(), steam.join("steamclient64_aurelia.dll")),
            ]
        );
        // No 32-bit file: nothing created.
        assert!(!steam.join("steamclient.dll").exists());
        // Already the shim: no bind.
        let same = prefix_dll_binds(&prefix, &[Some(steam.join("steamclient64.dll")), None]);
        assert_eq!(
            same,
            vec![(
                steam.join("steamclient64.dll"),
                steam.join("steamclient64_aurelia.dll")
            )]
        );
        assert!(
            prefix_dll_binds(&dir.path().join("none"), &[Some(shim64), Some(shim32)]).is_empty()
        );
    }

    #[test]
    fn binds_become_read_only_mounts() {
        let mut p = plan(Path::new("/home/u"), None, Vec::new());
        p.dll_binds = vec![(
            PathBuf::from("/s/shim.dll"),
            PathBuf::from("/p/Steam/steamclient64.dll"),
        )];
        let args = bwrap_args(&p, None);
        assert!(
            find_seq(
                &args,
                &["--ro-bind", "/s/shim.dll", "/p/Steam/steamclient64.dll"]
            )
            .is_some()
        );
    }

    #[test]
    fn shim_is_mounted_without_touching_the_prefix() {
        let Some(bwrap) = bwrap_usable() else {
            eprintln!("skipping: bwrap unusable here");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".steam")).unwrap();
        let so = dir.path().join("stand-in.so");
        write(&so, "stand-in");
        let target = dir.path().join("pfx").join(STEAM).join("steamclient64.dll");
        write(&target, "valve in-wine steam");
        let shim = dir.path().join("shim.dll");
        write(&shim, "proton shim");
        let mut p = plan(&home, None, Vec::new());
        p.bwrap = bwrap;
        p.libs.sdk64 = so;
        p.dll_binds = vec![(shim, target.clone())];
        let script = format!("cat '{}'", target.display());
        let mut original = spec("/bin/sh", &["-c", &script]);
        original.cwd = Some(dir.path().to_path_buf());
        original
            .env
            .insert("HOME".into(), home.to_string_lossy().into());
        let wrapped = wrap_command(&original, &p);
        let out = Command::new(&wrapped.program)
            .args(&wrapped.args)
            .envs(&wrapped.env)
            .current_dir(wrapped.cwd.as_ref().unwrap())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "proton shim");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "valve in-wine steam"
        );
    }
}

/// Requires the cross-repo marker check.
const STRICT_ENV: &str = "AURELIAWORKS_STRICT";
/// Explicit aureliaworks checkout.
const DIR_ENV: &str = "AURELIAWORKS_DIR";
/// Pre-rename names, still read.
const OLD_STRICT_ENV: &str = "AURELIA_STEAMWORKS_STRICT";
const OLD_DIR_ENV: &str = "AURELIA_STEAMWORKS_DIR";

/// New name, else deprecated one.
fn env_either(new: &str, old: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(new).or_else(|| {
        let value = std::env::var_os(old)?;
        eprintln!("{old} is deprecated; set {new}");
        Some(value)
    })
}

/// Checkout to compare, or why not.
///
/// `Ok(None)` skips; `Err` fails.
fn pick_checkout(
    explicit: Option<PathBuf>,
    siblings: &[PathBuf],
    strict: bool,
) -> Result<Option<PathBuf>, String> {
    let valid = |dir: &Path| dir.join("src/log.rs").is_file();
    if let Some(dir) = explicit {
        // A set path must be right.
        return if valid(&dir) {
            Ok(Some(dir))
        } else {
            Err(format!("{DIR_ENV}={} has no src/log.rs", dir.display()))
        };
    }
    match siblings.iter().find(|d| valid(d)) {
        Some(dir) => Ok(Some(dir.clone())),
        None if strict => Err(format!(
            "{STRICT_ENV} is set but no aureliaworks checkout was found; set {DIR_ENV}"
        )),
        None => Ok(None),
    }
}

/// Stand-in checkout next to Aurelia.
fn steamworks_checkout(strict: bool) -> Result<Option<PathBuf>, String> {
    let explicit = env_either(DIR_ENV, OLD_DIR_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    // Main checkout or `.worktrees/<name>`.
    let siblings = [
        manifest.join("../aureliaworks"),
        manifest.join("../../aureliaworks"),
        // Until the folder moves.
        manifest.join("../aurelia-steamworks"),
        manifest.join("../../aurelia-steamworks"),
    ];
    pick_checkout(explicit, &siblings, strict)
}

fn strict_markers() -> bool {
    env_either(STRICT_ENV, OLD_STRICT_ENV).is_some_and(|v| v == "1")
}

/// Values of `pub const` strings.
fn rust_consts(source: &str, module: &str) -> Option<Vec<(String, String)>> {
    let start = source.find(&format!("pub mod {module} {{"))?;
    let body = &source[start..];
    let body = &body[..body.find("\n}")?];
    let consts = body
        .lines()
        .filter_map(|l| {
            let l = l.trim().strip_prefix("pub const ")?;
            let (name, rest) = l.split_once(": &str = \"")?;
            Some((name.to_string(), rest.strip_suffix("\";")?.to_string()))
        })
        .collect();
    Some(consts)
}

#[test]
fn markers_match_the_stand_in() {
    let strict = strict_markers();
    let dir = match steamworks_checkout(strict) {
        Ok(Some(dir)) => dir,
        Ok(None) => {
            eprintln!("aureliaworks checkout not found; set {DIR_ENV} (and {STRICT_ENV}=1)");
            return;
        }
        Err(why) => panic!("{why}"),
    };
    let source = std::fs::read_to_string(dir.join("src/log.rs")).unwrap();
    let Some(theirs) = rust_consts(&source, "marker") else {
        assert!(!strict, "{} predates shared markers", dir.display());
        eprintln!("{} predates shared markers; skipped", dir.display());
        return;
    };
    let ours = rust_consts(include_str!("../../steamworks_overlay.rs"), "marker").unwrap();
    assert_eq!(ours, theirs, "stand-in log markers drifted");
    // Real lines the stand-in emits.
    let fixture = dir.join("tests/fixtures/stand-in-markers.log");
    let summary = summarize_log(&std::fs::read_to_string(fixture).unwrap());
    assert_eq!(summary.missing, ["SteamFoo001", "SteamBar002"]);
    assert_eq!(summary.networking, ["SteamNetworkingSockets012"]);
    assert_eq!(
        summary.refused,
        [
            "encrypted app: refused (EResult 15)",
            "networking cert: refused: InsufficientPrivilege"
        ]
    );
}

#[test]
fn checkout_choice_is_strict_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("good");
    write(&good.join("src/log.rs"), "");
    let bad = dir.path().join("bad");
    // Explicit dir must be valid.
    assert_eq!(
        pick_checkout(Some(good.clone()), &[], false),
        Ok(Some(good.clone()))
    );
    assert!(pick_checkout(Some(bad.clone()), std::slice::from_ref(&good), false).is_err());
    // Siblings: found, skipped, or failed.
    assert_eq!(
        pick_checkout(None, &[bad.clone(), good.clone()], true),
        Ok(Some(good))
    );
    assert_eq!(
        pick_checkout(None, std::slice::from_ref(&bad), false),
        Ok(None)
    );
    assert!(pick_checkout(None, &[bad], true).is_err());
}

#[test]
fn const_reader_reads_markers() {
    let ours = rust_consts(include_str!("../../steamworks_overlay.rs"), "marker").unwrap();
    assert_eq!(ours.len(), 6);
    assert_eq!(ours[0], ("PREFIX".to_string(), marker::PREFIX.to_string()));
}

#[test]
fn refused_tickets_and_borrowed_line() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("steamworks.log");
    std::fs::write(
        &log,
        "[aureliaworks] ticket ownership: ok\n\
         [aureliaworks] ticket ownership: refused (empty or invalid ticket)\n\
         [aureliaworks] ticket encrypted app: refused (EResult 15)\n",
    )
    .unwrap();
    let lines = summarize_log_file(&log, true);
    assert_eq!(lines[0], BORROWED_REFUSED);
    assert!(lines[1].contains("ownership: refused (empty or invalid ticket)"));
    assert!(lines[1].contains("encrypted app: refused (EResult 15)"));
    assert!(!lines[1].contains(": ok"));
    let own = summarize_log_file(&log, false);
    assert!(!own.contains(&BORROWED_REFUSED.to_string()));
    // All fine: nothing to say.
    std::fs::write(&log, "[aureliaworks] ticket web api: ok\n").unwrap();
    assert!(summarize_log_file(&log, true).is_empty());
}

#[test]
fn old_stand_in_folder_moves_once() {
    let base = tempfile::tempdir().unwrap();
    let old = base.path().join(OLD_CLIENT_DIR);
    std::fs::create_dir_all(old.join("sdk64")).unwrap();
    std::fs::write(old.join("sdk64/steamclient.so"), b"lib").unwrap();
    std::fs::write(old.join("sdk64/steamclient.so.sha256"), b"abc\n").unwrap();
    let new = migrate_client_dir(base.path());
    assert_eq!(new, base.path().join(CLIENT_DIR));
    assert!(!old.exists());
    assert_eq!(
        std::fs::read(new.join("sdk64/steamclient.so")).unwrap(),
        b"lib"
    );
    assert_eq!(
        std::fs::read_to_string(new.join("sdk64/steamclient.so.sha256")).unwrap(),
        "abc\n",
        "hash kept"
    );
    // Both present: leave the old one.
    std::fs::create_dir_all(&old).unwrap();
    assert_eq!(migrate_client_dir(base.path()), new);
    assert!(old.exists());
}

#[test]
fn old_default_path_setting_is_remapped() {
    let base = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(base.path().join(OLD_CLIENT_DIR)).unwrap();
    let custom = base
        .path()
        .join(OLD_CLIENT_DIR)
        .join("sdk64/steamclient.so");
    assert_eq!(
        remap_old_dir(&custom, base.path()),
        base.path().join(CLIENT_DIR).join("sdk64/steamclient.so")
    );
    assert!(base.path().join(CLIENT_DIR).is_dir(), "moved on use");
    let elsewhere = Path::new("/opt/lib.so");
    assert_eq!(remap_old_dir(elsewhere, base.path()), elsewhere);
}

#[test]
fn log_env_sets_new_and_old_names() {
    let mut env = HashMap::new();
    add_log_path(&mut env, Path::new("/logs/s/steamworks.log"));
    assert_eq!(env[LOG_ENV], "/logs/s/steamworks.log");
    assert_eq!(env[OLD_LOG_ENV], "/logs/s/steamworks.log");
}
