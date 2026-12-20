//! Launchers showing what Valve's overlay would.
//!
//! Games send events, launchers answer.

use std::sync::Mutex;

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use super::steamworks::{Fields, put_blob};

pub mod cmd {
    /// Event for an attached launcher.
    pub const LAUNCHER_EVENT: u8 = 202;
}

/// Launcher answers pushed to games.
pub mod push {
    pub const LAUNCHER: u8 = 202;
    pub const OVERLAY_ENABLED: u8 = 1;
    pub const OVERLAY_SHOWN: u8 = 2;
    pub const TEXT_INPUT: u8 = 3;
    pub const KEYBOARD_CLOSED: u8 = 4;
}

/// Events games may raise.
pub const EVENTS: &[&str] = &[
    "overlay",
    "text_input",
    "keyboard",
    "input_dismissed",
    "achievement",
    "timeline",
];
/// Fields per event.
const MAX_FIELDS: u32 = 16;

/// Name and typed fields as JSON.
pub fn parse_event(body: &[u8]) -> Option<Value> {
    let mut f = Fields::new(body);
    let text = |blob: &[u8]| String::from_utf8_lossy(blob).into_owned();
    let name = text(f.blob()?);
    if !EVENTS.contains(&name.as_str()) {
        return None;
    }
    let mut out = Map::new();
    out.insert("event".into(), name.into());
    let count = f.u32()?;
    if count > MAX_FIELDS {
        return None;
    }
    for _ in 0..count {
        let key = text(f.blob()?);
        let value = match f.u8()? {
            0 => Value::from(text(f.blob()?)),
            1 => Value::from(f.u64()?.cast_signed()),
            2 => Value::from(f64::from_bits(f.u64()?)),
            3 => Value::from(f.u8()? != 0),
            _ => return None,
        };
        // The event name stays ours.
        if key != "event" {
            out.insert(key, value);
        }
    }
    f.rest().is_empty().then_some(Value::Object(out))
}

/// IDs as strings or numbers.
fn id<'de, D: Deserializer<'de>>(from: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Number(u64),
        Text(String),
    }
    match Id::deserialize(from)? {
        Id::Number(n) => Ok(n),
        Id::Text(t) => t.parse().map_err(serde::de::Error::custom),
    }
}

/// One line from a launcher.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum LauncherCommand {
    /// Whether it draws an overlay.
    Capable {
        overlay: bool,
    },
    Shown,
    Hidden,
    TextInput {
        submitted: bool,
        #[serde(default)]
        text: String,
    },
    KeyboardClosed,
    Invite {
        #[serde(deserialize_with = "id")]
        friend: u64,
        #[serde(deserialize_with = "id")]
        lobby: u64,
    },
}

impl LauncherCommand {
    /// Push for the game, if any.
    pub fn payload(&self) -> Option<Vec<u8>> {
        let flag = |what: u8, on: bool| vec![push::LAUNCHER, what, u8::from(on)];
        match self {
            Self::Capable { overlay } => Some(flag(push::OVERLAY_ENABLED, *overlay)),
            Self::Shown => Some(flag(push::OVERLAY_SHOWN, true)),
            Self::Hidden => Some(flag(push::OVERLAY_SHOWN, false)),
            Self::TextInput { submitted, text } => {
                let mut out = flag(push::TEXT_INPUT, *submitted);
                put_blob(&mut out, text.as_bytes());
                Some(out)
            }
            Self::KeyboardClosed => Some(vec![push::LAUNCHER, push::KEYBOARD_CLOSED]),
            Self::Invite { .. } => None,
        }
    }
}

struct Launcher {
    id: u64,
    app_id: u32,
    overlay: bool,
    tx: mpsc::UnboundedSender<Value>,
}

/// Launchers watching games.
#[derive(Default)]
pub struct Hub {
    next: std::sync::atomic::AtomicU64,
    launchers: Mutex<Vec<Launcher>>,
}

impl Hub {
    pub fn attach(&self, app_id: u32) -> (u64, mpsc::UnboundedReceiver<Value>) {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        self.launchers.lock().unwrap().push(Launcher {
            id,
            app_id,
            overlay: false,
            tx,
        });
        (id, rx)
    }

    /// Whether the game's overlay state changed.
    pub fn detach(&self, id: u64) -> bool {
        let mut launchers = self.launchers.lock().unwrap();
        let Some(at) = launchers.iter().position(|l| l.id == id) else {
            return false;
        };
        let gone = launchers.remove(at);
        let others = launchers
            .iter()
            .any(|l| l.app_id == gone.app_id && l.overlay);
        gone.overlay && !others
    }

    pub fn set_overlay(&self, id: u64, overlay: bool) {
        let mut launchers = self.launchers.lock().unwrap();
        if let Some(launcher) = launchers.iter_mut().find(|l| l.id == id) {
            launcher.overlay = overlay;
        }
    }

    /// Whether some launcher draws for `app_id`.
    pub fn has_overlay(&self, app_id: u32) -> bool {
        let launchers = self.launchers.lock().unwrap();
        launchers.iter().any(|l| l.app_id == app_id && l.overlay)
    }

    /// False when nobody listens.
    pub fn deliver(&self, app_id: u32, event: &Value) -> bool {
        let launchers = self.launchers.lock().unwrap();
        let mut reached = false;
        for launcher in launchers.iter().filter(|l| l.app_id == app_id) {
            reached |= launcher.tx.send(event.clone()).is_ok();
        }
        reached
    }
}
