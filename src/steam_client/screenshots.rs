//! Game screenshots in Steam's library.
//!
//! Same files Valve's client writes.
use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, RgbImage};

use super::server_favorites::{Value, read_pairs, text_of, write_section};
use super::*;
use crate::core::atomic::write_private;
use crate::core::time::{now_unix, unix_to_ymd};

/// App id of the screenshot store.
const STORE_APP: u32 = 760;
const LIST: &str = "screenshots.vdf";
const QUALITY: u8 = 90;
/// Width of Steam's thumbnails.
const THUMB_WIDTH: u32 = 200;
/// Largest side accepted.
const MAX_SIDE: u32 = 16_384;

/// Serializes writers of the list.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Image as the game hands it over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shot {
    /// Tightly packed RGB rows.
    Rgb {
        width: u32,
        height: u32,
        data: Vec<u8>,
    },
    /// JPEG, PNG or TGA files.
    File {
        image: Vec<u8>,
        thumbnail: Option<Vec<u8>>,
    },
}

/// Steam's folder for one account.
pub fn store_dir(account: u64) -> Result<PathBuf> {
    crate::library::cloud_sync::default_cloud_root(account, STORE_APP)
}

fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    // TGA has no magic number.
    let format = image::guess_format(bytes).unwrap_or(image::ImageFormat::Tga);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    reader.decode().context("unreadable screenshot file")
}

fn encode(image: &DynamicImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let rgb = image.to_rgb8();
    rgb.write_with_encoder(JpegEncoder::new_with_quality(&mut out, QUALITY))?;
    Ok(out)
}

fn thumbnail_of(image: &DynamicImage) -> Result<Vec<u8>> {
    let height = u64::from(image.height()) * u64::from(THUMB_WIDTH) / u64::from(image.width());
    let height = u32::try_from(height).unwrap_or(MAX_SIDE).max(1);
    encode(&image.thumbnail_exact(THUMB_WIDTH, height))
}

/// `YYYYMMDDHHMMSS` in UTC.
fn stamp(secs: u64) -> String {
    let day = unix_to_ymd(i64::try_from(secs).unwrap_or(0)).replace('-', "");
    let rest = secs % 86_400;
    let (h, m, s) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{day}{h:02}{m:02}{s:02}")
}

/// A listed screenshot.
struct Entry {
    app_id: u32,
    file: String,
    width: u32,
    height: u32,
    created: u64,
}

fn entry_value(e: &Entry) -> Value {
    let text = |key: &str, v: String| (key.to_string(), Value::Text(v));
    Value::Section(vec![
        text("type", "1".into()),
        text("filename", format!("{}/screenshots/{}", e.app_id, e.file)),
        text(
            "thumbnail",
            format!("{}/screenshots/thumbnails/{}", e.app_id, e.file),
        ),
        text("imported", "1".into()),
        text("width", e.width.to_string()),
        text("height", e.height.to_string()),
        text("gameid", e.app_id.to_string()),
        text("creation", e.created.to_string()),
        text("Permissions", "2".into()),
        // Not uploaded yet.
        text("hscreenshot", u64::MAX.to_string()),
    ])
}

/// Adds an entry, newest first.
fn add_entry(text: &str, entry: &Entry) -> Result<String> {
    let mut root = read_pairs(text)?;
    if root.is_empty() {
        root.push(("screenshots".into(), Value::Section(Vec::new())));
    }
    let Some((name, Value::Section(apps))) = root.first_mut() else {
        bail!("{LIST} has no list");
    };
    if !name.eq_ignore_ascii_case("screenshots") {
        bail!("{LIST} starts with {name}");
    }
    let key = entry.app_id.to_string();
    let known = apps
        .iter()
        .position(|(k, v)| *k == key && matches!(v, Value::Section(_)));
    let at = known.unwrap_or_else(|| {
        apps.insert(0, (key, Value::Section(Vec::new())));
        0
    });
    if let Value::Section(shots) = &mut apps[at].1 {
        shots.insert(0, (String::new(), entry_value(entry)));
        for (i, (key, _)) in shots.iter_mut().enumerate() {
            *key = i.to_string();
        }
    }
    let mut out = String::new();
    write_section(&mut out, &root, 0);
    Ok(out)
}

/// File name no other shot uses.
fn free_name(folder: &Path, created: u64) -> String {
    let stamp = stamp(created);
    let mut n = 1;
    loop {
        let name = format!("{stamp}_{n}.jpg");
        if !folder.join(&name).exists() {
            return name;
        }
        n += 1;
    }
}

/// Stores a shot; returns its path.
///
/// `list` false leaves `screenshots.vdf` alone.
pub fn save(store: &Path, app_id: u32, shot: Shot, list: bool) -> Result<PathBuf> {
    let (image, given, thumbnail) = match shot {
        Shot::Rgb {
            width,
            height,
            data,
        } => {
            if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
                bail!("bad screenshot size {width}x{height}");
            }
            let image = RgbImage::from_raw(width, height, data).context("short screenshot")?;
            (DynamicImage::ImageRgb8(image), None, None)
        }
        Shot::File { image, thumbnail } => {
            let decoded = decode(&image)?;
            let jpeg = image::guess_format(&image).is_ok_and(|f| f == image::ImageFormat::Jpeg);
            (decoded, jpeg.then_some(image), thumbnail)
        }
    };
    let jpeg = given.map_or_else(|| encode(&image), Ok)?;
    let thumbnail = match thumbnail.map(|t| decode(&t)) {
        Some(Ok(thumb)) => encode(&thumb)?,
        _ => thumbnail_of(&image)?,
    };

    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let created = now_unix();
    let folder = store
        .join("remote")
        .join(app_id.to_string())
        .join("screenshots");
    let file = free_name(&folder, created);
    let path = folder.join(&file);
    write_private(&path, &jpeg)?;
    write_private(&folder.join("thumbnails").join(&file), &thumbnail)?;
    if list {
        let entry = Entry {
            app_id,
            file,
            width: image.width(),
            height: image.height(),
            created,
        };
        let list = store.join(LIST);
        let old = match std::fs::read_to_string(&list) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).context("cannot read the screenshot list"),
        };
        write_private(&list, add_entry(&old, &entry)?.as_bytes())?;
    }
    Ok(path)
}

/// Files of one app Steam lists.
pub fn listed(text: &str, app_id: u32) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for (_, root) in read_pairs(text)? {
        let Value::Section(apps) = root else { continue };
        for (key, shots) in apps {
            let Value::Section(shots) = shots else {
                continue;
            };
            if key != app_id.to_string() {
                continue;
            }
            for (_, shot) in shots {
                if let Value::Section(fields) = shot {
                    out.extend(text_of(&fields, "filename").map(str::to_string));
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
