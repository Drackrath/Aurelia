use super::super::run::downgrade_platform;
use aurelia::core::error::{ErrorKind, classify};
use aurelia::core::models::DepotPlatform::{self, Linux, Windows};

const BOTH: &[DepotPlatform] = &[Windows, Linux];

fn refused(result: anyhow::Result<DepotPlatform>) -> String {
    let err = result.unwrap_err();
    assert_eq!(classify(&err).kind, ErrorKind::InvalidInput);
    err.to_string()
}

#[test]
fn the_installed_build_is_the_default() {
    for installed in [Linux, Windows] {
        let chosen = downgrade_platform(None, Some(installed), BOTH, BOTH, Linux);
        assert_eq!(chosen.unwrap(), installed);
    }
    // Not installed: auto-selected.
    let chosen = downgrade_platform(None, None, BOTH, BOTH, Linux);
    assert_eq!(chosen.unwrap(), Windows);
}

#[test]
fn pinned_depots_outweigh_the_installed_build() {
    let chosen = downgrade_platform(None, Some(Linux), BOTH, &[Windows], Linux);
    assert_eq!(chosen.unwrap(), Windows);
    // A mixed install names no platform.
    let chosen = downgrade_platform(None, None, BOTH, &[Linux], Linux);
    assert_eq!(chosen.unwrap(), Linux);
}

#[test]
fn depots_of_two_platforms_are_refused() {
    let err = refused(downgrade_platform(None, Some(Linux), BOTH, &[], Linux));
    assert!(err.contains("different platforms"), "{err}");
}

#[test]
fn a_requested_platform_must_fit() {
    let pick = |available, pinned| {
        downgrade_platform(Some(Linux), Some(Windows), available, pinned, Linux)
    };
    assert_eq!(pick(BOTH, BOTH).unwrap(), Linux);
    // A Windows depot beside Linux ones.
    assert!(refused(pick(BOTH, &[Windows])).contains("not part of the linux build"));
    // Would delete the Windows depots.
    assert!(refused(pick(&[Windows], &[Windows])).contains("no linux build"));
}
