//! Screenshot calls of stand-in games.

use aurelia::steam_client::screenshots::Shot;

use super::steamworks::Fields;

pub mod cmd {
    /// Puts one shot into Steam's library.
    pub const SCREENSHOT: u8 = 200;
}

/// Kind, then sizes or files.
pub fn parse(body: &[u8]) -> Option<Shot> {
    let mut f = Fields::new(body);
    let shot = match f.u8()? {
        0 => Shot::Rgb {
            width: f.u32()?,
            height: f.u32()?,
            data: f.blob()?.to_vec(),
        },
        1 => {
            let image = f.blob()?.to_vec();
            let thumbnail = f.blob()?.to_vec();
            Shot::File {
                image,
                thumbnail: (!thumbnail.is_empty()).then_some(thumbnail),
            }
        }
        _ => return None,
    };
    f.rest().is_empty().then_some(shot)
}
