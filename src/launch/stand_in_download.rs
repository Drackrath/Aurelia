//! Installs aureliaworks from its releases.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use reqwest::StatusCode;

use crate::compat::proton::{GhAsset, GhRelease, download_to, github_client};
use crate::launch::stand_in_lib::{self, HOST_INSTALL, Resolved};

/// Latest stable aureliaworks release.
pub const RELEASE_API: &str =
    "https://api.github.com/repos/Aurelia-Steam/aureliaworks/releases/latest";
/// Checksum list in every release.
const SUMS: &str = "SHA256SUMS";

/// Linux assets and install paths.
const LINUX_FILES: &[(&str, &str)] = &[
    ("aureliaworks_linux_x86_64.so", "sdk64/steamclient.so"),
    ("aureliaworks_linux_i686.so", "sdk32/steamclient.so"),
];
/// Wine assets and install paths.
const WINE_FILES: &[(&str, &str)] = &[
    ("aureliaworks_windows_x86_64.dll", "win64/steamclient64.dll"),
    ("aureliaworks-host.exe", HOST_INSTALL),
];

/// Assets this OS needs.
fn wanted(linux: bool) -> Vec<(&'static str, &'static str)> {
    let linux_files = if linux { LINUX_FILES } else { &[] };
    [linux_files, WINE_FILES].concat()
}

/// A finished release install.
#[derive(Debug)]
pub struct Installed {
    /// Release tag, like `v0.1.0`.
    pub tag: String,
    pub files: Resolved,
}

/// Downloads, checks, installs into `dir`.
///
/// Nothing is installed unless every file passes.
pub async fn install_latest(
    dir: &Path,
    on_progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<Installed> {
    install_from(RELEASE_API, cfg!(target_os = "linux"), dir, on_progress).await
}

async fn install_from(
    api: &str,
    linux: bool,
    dir: &Path,
    on_progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<Installed> {
    let release = latest_release(api).await?;
    let stage = tempfile::tempdir().context("cannot create a download folder")?;
    let staged = download(&release, &wanted(linux), stage.path(), on_progress)
        .await
        .with_context(|| format!("cannot install aureliaworks {}", release.tag_name))?;
    Ok(Installed {
        files: stand_in_lib::install(&staged, dir)?,
        tag: release.tag_name,
    })
}

async fn latest_release(api: &str) -> Result<GhRelease> {
    let resp = github_client()?
        .get(api)
        .send()
        .await
        .context("cannot reach GitHub for the latest aureliaworks release")?;
    match resp.status() {
        StatusCode::NOT_FOUND => bail!(
            "aureliaworks has no published release yet; build it and use \
             `aurelia config aureliaworks --path <checkout>`"
        ),
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => bail!(
            "GitHub refused the aureliaworks release lookup ({}), probably its rate limit; \
             try again later or set GITHUB_TOKEN",
            resp.status()
        ),
        _ => {}
    }
    resp.error_for_status()
        .context("GitHub returned an error for the latest aureliaworks release")?
        .json()
        .await
        .context("cannot read the aureliaworks release data")
}

/// Fetches `files` into `stage`, all checked.
async fn download(
    release: &GhRelease,
    files: &[(&str, &'static str)],
    stage: &Path,
    on_progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<Resolved> {
    let sums_path = stage.join(SUMS);
    let sums_url = &asset(release, SUMS)?.browser_download_url;
    download_to(sums_url, &sums_path, &mut |_, _| {}).await?;
    let sums = std::fs::read_to_string(&sums_path)
        .with_context(|| format!("cannot read the release's {SUMS}"))?;

    // Missing pieces fail before big downloads.
    let mut plan = Vec::new();
    for (name, rel) in files {
        plan.push((asset(release, name)?, expected_hash(&sums, name)?, *rel));
    }
    let total: u64 = plan.iter().map(|(a, ..)| a.size).sum();
    let mut done = 0;
    for (asset, expected, rel) in &plan {
        let dest = stage.join(rel);
        create_parent(&dest)?;
        download_to(&asset.browser_download_url, &dest, &mut |now, _| {
            on_progress(done + now, total)
        })
        .await
        .with_context(|| format!("cannot download {}", asset.name))?;
        done += asset.size;
        let actual = stand_in_lib::sha256_hex(&dest)?;
        if actual != *expected {
            bail!(
                "{} does not match the release's {SUMS} (expected {expected}, got {actual}); \
                 nothing was installed",
                asset.name
            );
        }
    }

    let found = stand_in_lib::resolve(&stage.to_string_lossy(), stage, stage)?;
    for (asset, _, rel) in &plan {
        if !found.has(rel) {
            bail!(
                "{} is not a usable stand-in file; nothing was installed",
                asset.name
            );
        }
    }
    Ok(found)
}

fn create_parent(path: &Path) -> Result<()> {
    let parent: PathBuf = path.parent().map(Path::to_path_buf).unwrap_or_default();
    std::fs::create_dir_all(&parent).with_context(|| format!("cannot create {}", parent.display()))
}

fn asset<'a>(release: &'a GhRelease, name: &str) -> Result<&'a GhAsset> {
    release
        .assets
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| {
            anyhow!("the release has no {name}; it may still be building, try again later")
        })
}

/// Hash of `name` in `sha256sum` output.
fn expected_hash(sums: &str, name: &str) -> Result<String> {
    sums.lines()
        .filter_map(|line| line.split_once(char::is_whitespace))
        // `*` marks binary mode.
        .find(|(_, file)| file.trim().trim_start_matches('*') == name)
        .map(|(hash, _)| hash.to_ascii_lowercase())
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| anyhow!("the release's {SUMS} has no valid hash for {name}"))
}

#[cfg(test)]
mod tests;
