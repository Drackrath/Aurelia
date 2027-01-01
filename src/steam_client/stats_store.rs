//! Stats kept for playing offline.
//!
//! Last known stats per game.
//! Offline stores wait in a queue.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::user_stats::{StoreOutcome, UserStats};
use super::*;
use crate::core::atomic::write_private;

/// Steam refusals before giving up.
const MAX_TRIES: u32 = 5;

/// One stat changed offline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Change {
    pub value: u32,
    /// Value before the first change.
    pub base: u32,
}

/// Stores Steam has not seen.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Queue {
    pub changes: BTreeMap<u32, Change>,
    /// Times Steam refused it.
    #[serde(default)]
    pub tries: u32,
}

/// Queue edits never interleave.
static QUEUE_EDIT: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn edit_queue() -> std::sync::MutexGuard<'static, ()> {
    QUEUE_EDIT.lock().unwrap_or_else(|e| e.into_inner())
}

/// One account's folder.
#[derive(Debug, Clone)]
pub struct StatsStore {
    dir: PathBuf,
}

/// Unlocked bits of one block.
fn block_mask(stats: &UserStats, block: u32) -> Option<u32> {
    let mut bits = stats.achievements.iter().filter(|a| a.block == block);
    let first = bits.next()?;
    // Copies saved before blocks were kept have no raw value.
    if let Some(raw) = stats.stats.iter().find(|s| s.id == block) {
        return Some(raw.value);
    }
    let bit = |a: &user_stats::Achievement| u32::from(a.unlock_time != 0) << a.bit;
    Some(bits.fold(bit(first), |mask, a| mask | bit(a)))
}

/// Current bits of any stat.
fn value_of(stats: &UserStats, id: u32) -> u32 {
    let plain = || stats.stats.iter().find(|s| s.id == id).map(|s| s.value);
    block_mask(stats, id).or_else(plain).unwrap_or(0)
}

/// Puts stored values into `stats`.
pub fn apply(stats: &mut UserStats, changes: &[(u32, u32)], now: u32) {
    for &(id, value) in changes {
        for stat in stats.stats.iter_mut().filter(|s| s.id == id) {
            stat.value = value;
        }
        for ach in stats.achievements.iter_mut().filter(|a| a.block == id) {
            match (value >> ach.bit & 1 == 1, ach.unlock_time) {
                (true, 0) => ach.unlock_time = now.max(1),
                (false, _) => ach.unlock_time = 0,
                _ => {}
            }
        }
    }
}

/// What to send on top of `fresh`.
///
/// Achievements other devices unlocked stay.
pub fn merge(fresh: &UserStats, queue: &Queue) -> Vec<(u32, u32)> {
    let changes = queue.changes.iter().map(|(&id, change)| {
        let value = match block_mask(fresh, id) {
            Some(mask) => {
                let unlocked = change.value & !change.base;
                let cleared = change.base & !change.value;
                (mask | unlocked) & !cleared
            }
            None => change.value,
        };
        (id, value)
    });
    changes
        .filter(|(id, value)| value_of(fresh, *id) != *value)
        .collect()
}

impl StatsStore {
    /// Folder of `account` under `root`.
    pub fn new(root: &Path, account: u64) -> Self {
        Self {
            dir: root.join(account.to_string()),
        }
    }

    /// The daemon's usual place.
    pub fn open(account: u64) -> Result<Self> {
        let root = crate::core::config::data_dir()?.join("app-stats");
        Ok(Self::new(&root, account))
    }

    fn stats_path(&self, app_id: u32) -> PathBuf {
        self.dir.join(format!("{app_id}.stats.json"))
    }

    fn queue_path(&self, app_id: u32) -> PathBuf {
        self.dir.join(format!("{app_id}.queue.json"))
    }

    /// Remembers Steam's answer.
    pub fn save(&self, app_id: u32, stats: &UserStats) -> Result<()> {
        write_private(&self.stats_path(app_id), &serde_json::to_vec(stats)?)
    }

    /// Last known stats, queue included.
    pub fn load(&self, app_id: u32) -> Option<UserStats> {
        let bytes = std::fs::read(self.stats_path(app_id)).ok()?;
        let mut stats: UserStats = serde_json::from_slice(&bytes).ok()?;
        if let Some(queue) = self.queue(app_id) {
            let values: Vec<_> = queue.changes.iter().map(|(k, c)| (*k, c.value)).collect();
            apply(&mut stats, &values, 1);
        }
        Some(stats)
    }

    /// Updates the copy after a store.
    pub fn stored(&self, app_id: u32, changes: &[(u32, u32)], outcome: &StoreOutcome, now: u32) {
        let bytes = std::fs::read(self.stats_path(app_id)).ok();
        let Some(mut stats) = bytes.and_then(|b| serde_json::from_slice::<UserStats>(&b).ok())
        else {
            return;
        };
        stats.crc = outcome.crc;
        apply(&mut stats, changes, now);
        apply(&mut stats, &outcome.reverted, now);
        if let Err(e) = self.save(app_id, &stats) {
            tracing::warn!(app_id, "stats copy not saved: {e:#}");
        }
    }

    pub fn queue(&self, app_id: u32) -> Option<Queue> {
        let bytes = std::fs::read(self.queue_path(app_id)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Keeps changes; false without known stats.
    pub fn enqueue(&self, app_id: u32, changes: &[(u32, u32)]) -> Result<bool> {
        let _edit = edit_queue();
        let Some(known) = self.load(app_id) else {
            return Ok(false);
        };
        let mut queue = self.queue(app_id).unwrap_or_default();
        for &(id, value) in changes {
            queue
                .changes
                .entry(id)
                .and_modify(|c| c.value = value)
                .or_insert_with(|| Change {
                    value,
                    base: value_of(&known, id),
                });
        }
        self.write_queue(app_id, &queue)?;
        Ok(true)
    }

    fn write_queue(&self, app_id: u32, queue: &Queue) -> Result<()> {
        write_private(&self.queue_path(app_id), &serde_json::to_vec(queue)?)
    }

    /// Games with waiting stores.
    pub fn waiting(&self) -> Vec<u32> {
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let app = |f: std::fs::DirEntry| {
            let name = f.file_name().into_string().ok()?;
            name.strip_suffix(".queue.json")?.parse().ok()
        };
        files.flatten().filter_map(app).collect()
    }

    /// Steam has `sent`; later changes stay.
    pub fn done(&self, app_id: u32, sent: &Queue) {
        let _edit = edit_queue();
        self.remove_sent(app_id, sent);
    }

    fn remove_sent(&self, app_id: u32, sent: &Queue) {
        let mut queue = self.queue(app_id).unwrap_or_default();
        queue.tries = 0;
        queue.changes.retain(|id, change| {
            let Some(sent) = sent.changes.get(id) else {
                return true;
            };
            change.base = sent.value;
            change.value != sent.value
        });
        self.replace_queue(app_id, &queue);
    }

    /// A newer online store replaced these.
    pub fn superseded(&self, app_id: u32, changes: &[(u32, u32)]) {
        let _edit = edit_queue();
        let Some(mut queue) = self.queue(app_id) else {
            return;
        };
        for (id, _) in changes {
            queue.changes.remove(id);
        }
        self.replace_queue(app_id, &queue);
    }

    /// An empty queue has no file.
    fn replace_queue(&self, app_id: u32, queue: &Queue) {
        if queue.changes.is_empty() {
            let _ = std::fs::remove_file(self.queue_path(app_id));
        } else if let Err(e) = self.write_queue(app_id, queue) {
            tracing::warn!(app_id, "stats queue not saved: {e:#}");
        }
    }

    /// Counts a refusal; true when dropped.
    pub fn refused(&self, app_id: u32, sent: &Queue) -> Result<bool> {
        let _edit = edit_queue();
        let Some(mut queue) = self.queue(app_id) else {
            return Ok(true);
        };
        queue.tries += 1;
        if queue.tries >= MAX_TRIES {
            self.remove_sent(app_id, sent);
            return Ok(true);
        }
        self.write_queue(app_id, &queue)?;
        Ok(false)
    }
}

#[cfg(test)]
mod tests;
