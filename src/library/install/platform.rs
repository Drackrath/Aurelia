//! Which build to install.

use super::*;

/// Prefer the Windows depot off a Mac; Proton runs it on Linux.
///
/// Native Linux builds are often older or fussier than the Windows build under
/// Proton/DXVK, so `--platform linux` opts into the native build explicitly.
/// A Mac prefers its native build, which runs without the translation layer a
/// Windows build needs there.
pub fn auto_select_platform(platforms: &[DepotPlatform], host: DepotPlatform) -> DepotPlatform {
    let preferred: &[DepotPlatform] = match host {
        DepotPlatform::Macos => &[
            DepotPlatform::Macos,
            DepotPlatform::Windows,
            DepotPlatform::Linux,
        ],
        DepotPlatform::Windows | DepotPlatform::Linux => {
            &[DepotPlatform::Windows, DepotPlatform::Linux]
        }
    };
    preferred
        .iter()
        .copied()
        .find(|p| platforms.contains(p))
        .unwrap_or(DepotPlatform::Windows)
}

/// A downgrade's platform, fitting `pinned`'s platforms.
pub fn downgrade_platform(
    requested: Option<DepotPlatform>,
    installed: Option<DepotPlatform>,
    available: &[DepotPlatform],
    pinned: &[DepotPlatform],
    host: DepotPlatform,
) -> Result<DepotPlatform> {
    let names = |platforms: &[DepotPlatform]| {
        let names: Vec<&str> = platforms.iter().map(|p| p.as_str()).collect();
        names.join(", ")
    };
    let refuse = |message: String| Err(TypedError::new(ErrorKind::InvalidInput, message).into());
    let Some(wanted) = requested else {
        let auto = auto_select_platform(available, host);
        return match installed
            .into_iter()
            .chain([auto])
            .chain(available.iter().copied())
            .find(|p| pinned.contains(p))
        {
            Some(platform) => Ok(platform),
            None => refuse(
                "the chosen depots belong to different platforms, so installing them \
                 together would mix builds; downgrade one platform's depots"
                    .to_string(),
            ),
        };
    };
    if !available.contains(&wanted) {
        return refuse(format!(
            "this app has no {} build (available: {})",
            wanted.as_str(),
            names(available)
        ));
    }
    if !pinned.contains(&wanted) {
        return refuse(format!(
            "a chosen depot is not part of the {} build, so installing it would mix \
             builds; choose that build's depots or another --platform",
            wanted.as_str()
        ));
    }
    Ok(wanted)
}
