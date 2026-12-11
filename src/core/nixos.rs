//! NixOS hosts without an FHS layout.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Nixpkgs' FHS wrapper for foreign binaries.
pub const STEAM_RUN: &str = "steam-run";

/// Why a launch needs `steam-run`.
pub const NO_STEAM_RUN: &str = "NixOS can't run Proton, the Steam Linux Runtime or native \
     Steam games outside an FHS environment, and `steam-run` is not on PATH. Enable \
     `programs.steam.enable` (it installs steam-run) or add `pkgs.steam-run` to \
     `environment.systemPackages`, or run Aurelia inside an FHS shell";

/// Why Aurelia won't download umu.
pub const USE_NIXPKGS_UMU: &str = "the downloaded umu-launcher can't run on NixOS; install \
     `pkgs.umu-launcher` from nixpkgs (e.g. `environment.systemPackages`) and Aurelia uses \
     its `umu-run` from PATH";

/// NixOS outside any FHS env.
pub fn needs_fhs() -> bool {
    cfg!(target_os = "linux") && needs_fhs_at(Path::new("/"))
}

/// `needs_fhs` against `root`.
pub fn needs_fhs_at(root: &Path) -> bool {
    root.join("etc/NIXOS").exists() && !root.join("usr/lib").is_dir()
}

/// `steam-run` on `PATH`.
pub fn steam_run() -> Option<PathBuf> {
    which(STEAM_RUN, &std::env::var_os("PATH")?)
}

/// First executable `name` in `path`.
pub fn which(name: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        // Relative entries depend on cwd.
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|bin| is_executable(bin))
}

/// Regular file with exec bit.
pub fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests;
