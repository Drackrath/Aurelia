//! Recently played-with users.
//!
//! Steam's own list under `userdata`.
use std::path::{Path, PathBuf};

use super::server_favorites::{Value, read_pairs, text_of, write_section};
use super::*;

/// Users kept, newest first.
const MAX_USERS: usize = 200;

/// Serializes read-change-write.
static FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One user from a shared game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coplay {
    pub steam_id: u64,
    pub app_id: u32,
    /// Unix seconds.
    pub time: u32,
}

/// `coplay_<id>.vdf` of one account.
pub fn coplay_path(account: u64) -> Result<PathBuf> {
    // Same folder as the Cloud files.
    let app_dir = crate::library::cloud_sync::default_cloud_root(account, 0)?;
    let user_dir = app_dir.parent().context("no userdata folder")?;
    Ok(user_dir
        .join("config")
        .join(format!("coplay_{account}.vdf")))
}

/// Users in the file's text.
pub fn parse(text: &str) -> Result<Vec<Coplay>> {
    let mut out = Vec::new();
    for (key, value) in read_pairs(text)? {
        let Value::Section(users) = value else {
            continue;
        };
        if !key.eq_ignore_ascii_case("coplay") {
            continue;
        }
        for (_, user) in users {
            let Value::Section(fields) = user else {
                continue;
            };
            let number = |key| text_of(&fields, key)?.trim().parse::<u64>().ok();
            let (Some(steam_id), Some(game)) = (number("steamID"), number("gameID")) else {
                continue;
            };
            out.push(Coplay {
                steam_id,
                // Upper bits mark mods.
                app_id: (game & 0xFF_FFFF) as u32,
                time: u32::try_from(number("playTime").unwrap_or(0)).unwrap_or(0),
            });
        }
    }
    Ok(out)
}

fn render(users: &[Coplay]) -> String {
    let entries = users.iter().enumerate().map(|(i, u)| {
        let text = |key: &str, v: u64| (key.to_string(), Value::Text(v.to_string()));
        let fields = vec![
            text("steamID", u.steam_id),
            text("gameID", u64::from(u.app_id)),
            text("playTime", u64::from(u.time)),
        ];
        (i.to_string(), Value::Section(fields))
    });
    let mut out = String::new();
    let root = [("coplay".to_string(), Value::Section(entries.collect()))];
    write_section(&mut out, &root, 0);
    out
}

/// Listed users; none without a file.
pub fn load(path: &Path) -> Result<Vec<Coplay>> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Puts one user on top.
pub fn record(path: &Path, user: Coplay) -> Result<()> {
    let _one = FILE.lock().unwrap_or_else(|e| e.into_inner());
    // Unreadable lists are never overwritten.
    let mut users = load(path)?;
    users.retain(|u| u.steam_id != user.steam_id);
    users.insert(0, user);
    users.sort_by_key(|u| std::cmp::Reverse(u.time));
    users.truncate(MAX_USERS);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("vdf.new");
    std::fs::write(&temp, render(&users))?;
    std::fs::rename(&temp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests;
