use super::super::*;

async fn refused(mut request: PlayRequest) -> String {
    check_request(&mut request).await.unwrap_err().to_string()
}

#[tokio::test]
async fn native_builds_take_no_proton() {
    let err = refused(PlayRequest {
        platform: Some(DepotPlatform::Linux),
        proton: Some("GE-Proton10-1".into()),
        ..Default::default()
    });
    assert!(err.await.contains("--proton"));
}

#[tokio::test]
async fn a_umu_request_means_umu() {
    let mut request = PlayRequest {
        umu_request: crate::compat::umu::UmuRequest {
            run: Some("/opt/umu-run".into()),
            env: Vec::new(),
        },
        ..Default::default()
    };
    let checked = check_request(&mut request).await;
    assert_eq!(checked.is_ok(), cfg!(target_os = "linux"));
    assert!(request.umu);
}

#[cfg(not(target_os = "windows"))]
#[tokio::test]
async fn running_without_proton_needs_a_windows_host() {
    let err = refused(PlayRequest {
        windows: true,
        ..Default::default()
    });
    assert!(err.await.contains("--windows"));
}
