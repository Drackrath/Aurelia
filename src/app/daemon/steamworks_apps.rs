//! ISteamApps extras, wire side.

use aurelia::steam_client::steamworks_info::{AppInstallInfo, BetaBranch};

use super::steamworks::{Fields, put_blob};

/// Apps range 150-159.
pub mod cmd {
    pub const PURCHASE_TIME: u8 = 150;
    pub const BETAS: u8 = 151;
    pub const SET_BETA: u8 = 152;
    pub const SET_DLC: u8 = 153;

    pub fn is_apps(command: u8) -> bool {
        (PURCHASE_TIME..=SET_DLC).contains(&command)
    }
}

/// `EBetaBranchFlags` bits.
pub mod beta_flag {
    pub const DEFAULT: u32 = 1;
    pub const AVAILABLE: u32 = 2;
    pub const SELECTED: u32 = 8;
    pub const INSTALLED: u32 = 16;
}

/// Longest branch name accepted.
pub const MAX_BRANCH_NAME: usize = 255;

/// Flags against the local manifest.
pub fn beta_flags(branch: &BetaBranch, info: &AppInstallInfo) -> u32 {
    let current = info.beta.as_deref().unwrap_or("public");
    let mut flags = beta_flag::AVAILABLE;
    if branch.name == "public" {
        flags |= beta_flag::DEFAULT;
    }
    if branch.name == current {
        flags |= beta_flag::SELECTED;
        if info.install_dir.is_some() {
            flags |= beta_flag::INSTALLED;
        }
    }
    flags
}

/// Count, then each branch's fields.
pub fn betas_body(branches: &[BetaBranch], info: &AppInstallInfo) -> Vec<u8> {
    let count = u32::try_from(branches.len()).unwrap_or(u32::MAX);
    let mut out = count.to_le_bytes().to_vec();
    for b in branches.iter().take(count as usize) {
        put_blob(&mut out, b.name.as_bytes());
        out.extend_from_slice(&beta_flags(b, info).to_le_bytes());
        out.extend_from_slice(&b.build_id.to_le_bytes());
        out.extend_from_slice(&b.time_updated.to_le_bytes());
        put_blob(&mut out, b.description.as_bytes());
    }
    out
}

/// Branch name, nothing after.
pub fn parse_set_beta(body: &[u8]) -> Option<String> {
    let mut f = Fields::new(body);
    let name = std::str::from_utf8(f.blob()?).ok()?;
    let valid = !name.is_empty() && name.len() <= MAX_BRANCH_NAME;
    (valid && f.rest().is_empty()).then(|| name.to_string())
}

/// DLC id and enable flag.
pub fn parse_set_dlc(body: &[u8]) -> Option<(u32, bool)> {
    let mut f = Fields::new(body);
    let dlc = f.u32().filter(|&id| id != 0)?;
    let enable = f.u8()? != 0;
    f.rest().is_empty().then_some((dlc, enable))
}
