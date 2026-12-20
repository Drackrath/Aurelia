//! Workshop publishing calls, wire side.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aurelia::steam_client::workshop_publish::{
    ItemChanges, PreviewChange, PreviewSource, Published,
};

use super::steamworks::Fields;

pub mod cmd {
    /// Uploads and changes of one item.
    ///
    /// Also pushed back as progress.
    pub const UGC_PUBLISH: u8 = 203;
}

/// Most entries of one list.
const MAX_LIST: u32 = 1000;
/// Spacing of byte count pushes.
const PUSH_GAP: Duration = Duration::from_millis(200);

fn text(f: &mut Fields) -> Option<String> {
    String::from_utf8(f.blob()?.to_vec()).ok()
}

fn number(f: &mut Fields) -> Option<u32> {
    f.u32()
}

/// Presence byte, then the value.
fn optional<T>(f: &mut Fields, read: impl FnOnce(&mut Fields) -> Option<T>) -> Option<Option<T>> {
    match f.u8()? {
        0 => Some(None),
        _ => Some(Some(read(f)?)),
    }
}

fn list<T>(f: &mut Fields, read: impl Fn(&mut Fields) -> Option<T>) -> Option<Vec<T>> {
    let count = f.u32()?;
    if count > MAX_LIST {
        return None;
    }
    (0..count).map(|_| read(f)).collect()
}

/// Only absolute paths mean anything here.
fn path(f: &mut Fields) -> Option<PathBuf> {
    let path = PathBuf::from(text(f)?);
    path.is_absolute().then_some(path)
}

fn preview(f: &mut Fields) -> Option<PreviewChange> {
    let index = optional(f, number)?;
    let kind = optional(f, number)?;
    let source = match f.u8()? {
        0 => PreviewSource::File(path(f)?),
        1 => PreviewSource::Id(text(f)?),
        _ => return None,
    };
    Some(PreviewChange {
        index,
        kind,
        source,
    })
}

pub fn parse(body: &[u8]) -> Option<ItemChanges> {
    let mut f = Fields::new(body);
    let f = &mut f;
    let changes = ItemChanges {
        id: f.u64().filter(|id| *id != 0)?,
        language: optional(f, number)?.map(u32::cast_signed),
        title: optional(f, text)?,
        description: optional(f, text)?,
        metadata: optional(f, text)?,
        note: optional(f, text)?,
        visibility: optional(f, number)?,
        tags: optional(f, |f| list(f, text))?,
        admin_tags: f.u8()? != 0,
        content: optional(f, path)?,
        preview: optional(f, path)?,
        clear_pairs: f.u8()? != 0,
        removed_pairs: list(f, text)?,
        pairs: list(f, |f| Some((text(f)?, text(f)?)))?,
        previews: list(f, preview)?,
        removed_previews: list(f, number)?,
        descriptors: list(f, number)?,
        removed_descriptors: list(f, number)?,
        branch_min: optional(f, text)?,
        branch_max: optional(f, text)?,
    };
    f.rest().is_empty().then_some(changes)
}

/// Result, agreement flag, manifest.
pub fn published_body(done: &Published) -> Vec<u8> {
    let mut out = done.eresult.to_le_bytes().to_vec();
    out.push(u8::from(done.needs_agreement));
    out.extend_from_slice(&done.manifest.to_le_bytes());
    out
}

/// Item, status, bytes done and total.
pub fn progress_payload(item: u64, status: u32, done: u64, total: u64) -> Vec<u8> {
    let mut out = vec![cmd::UGC_PUBLISH];
    out.extend_from_slice(&item.to_le_bytes());
    out.extend_from_slice(&status.to_le_bytes());
    out.extend_from_slice(&done.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out
}

/// Drops byte counts that come too fast.
#[derive(Default)]
pub struct Pace(Mutex<Option<(u32, Instant)>>);

impl Pace {
    pub fn due(&self, status: u32, now: Instant) -> bool {
        let mut last = self.0.lock().unwrap();
        let due = last.is_none_or(|(old, at)| old != status || now >= at + PUSH_GAP);
        if due {
            *last = Some((status, now));
        }
        due
    }
}
