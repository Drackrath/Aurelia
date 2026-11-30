use super::super::*;
use crate::library::depot_browser::{ManifestRef, pick_manifest};

fn appinfo(text: &str) -> Vdf<'static> {
    steam_vdf_parser::parse_text(&format!(r#""appinfo" {{ {text} }}"#))
        .unwrap()
        .into_owned()
}

/// Among Us with Steamworks redist.
fn game() -> Vdf<'static> {
    appinfo(
        r#""depots" {
            "945361" { "name" "Among Us Content" "manifests" { "public" { "gid" "111" } } }
            "228990" {
                "name" "DirectX Jun 2010 Redist"
                "config" { "oslist" "windows" }
                "depotfromapp" "228980"
                "sharedinstall" "1"
            }
        }"#,
    )
}

fn redist() -> Vdf<'static> {
    appinfo(
        r#""depots" {
            "228990" {
                "name" "DirectX Jun 2010 Redist"
                "manifests" { "public" { "gid" "1829726630299308803" } "beta" { "gid" "42" } }
            }
        }"#,
    )
}

#[tokio::test]
async fn install_resolution_still_skips_sharedinstall() {
    let resolved = resolve_with(945360, game(), None, |_| {
        std::future::ready(Err(anyhow!("must not fetch")))
    })
    .await
    .unwrap();
    let infos = manifest_infos(&resolved.rows);
    assert!(infos.iter().all(|m| m.depot_id != 228990));
}

#[tokio::test]
async fn sharedinstall_depot_resolves_through_owner_app() {
    let mut fetched = Vec::new();
    let resolved = resolve_one_with(945360, game(), 228990, |app_id| {
        fetched.push(app_id);
        std::future::ready(Ok(redist()))
    })
    .await
    .unwrap();

    assert_eq!(fetched, vec![228980]);
    // Key and request code use this.
    assert_eq!(resolved.source_app(228990), 228980);
    let infos = manifest_infos(&resolved.rows);
    let public = pick_manifest(&infos, 228990, &ManifestRef::Branch("public".into())).unwrap();
    assert_eq!(public, 1829726630299308803);
    let beta = pick_manifest(&infos, 228990, &ManifestRef::Branch("beta".into())).unwrap();
    assert_eq!(beta, 42);
}

#[tokio::test]
async fn own_depot_resolves_without_fetching() {
    let resolved = resolve_one_with(945360, game(), 945361, |_| {
        std::future::ready(Err(anyhow!("must not fetch")))
    })
    .await
    .unwrap();
    assert_eq!(resolved.source_app(945361), 945360);
    let infos = manifest_infos(&resolved.rows);
    let id = pick_manifest(&infos, 945361, &ManifestRef::Branch("public".into())).unwrap();
    assert_eq!(id, 111);
}

#[tokio::test]
async fn unknown_depot_keeps_no_manifests_error() {
    let resolved = resolve_one_with(945360, game(), 5, |_| {
        std::future::ready(Err(anyhow!("must not fetch")))
    })
    .await
    .unwrap();
    let infos = manifest_infos(&resolved.rows);
    let err = pick_manifest(&infos, 5, &ManifestRef::Branch("public".into())).unwrap_err();
    assert!(err.to_string().contains("no manifests"));
}

#[tokio::test]
async fn owner_without_manifests_names_owner_app() {
    let empty = appinfo(r#""depots" { "228990" { "name" "Redist" } }"#);
    let err = resolve_one_with(945360, game(), 228990, |_| {
        std::future::ready(Ok(empty.clone()))
    })
    .await
    .err()
    .expect("missing owner manifests must fail");
    assert!(err.to_string().contains("app 228980"), "{err:#}");
}

#[tokio::test]
async fn dlc_resolves_its_parent_rows_and_own_depots() {
    let parent = appinfo(
        r#""depots" {
            "101" { "manifests" { "public" { "gid" "1" } } }
            "102" { "dlcappid" "200" "manifests" { "public" { "gid" "2" } } }
            "103" { "dlcappid" "300" "manifests" { "public" { "gid" "3" } } }
            "104" { "manifests" { "public" { "gid" "6" } } }
        }"#,
    );
    let dlc = appinfo(
        r#""depots" {
            "103" { "manifests" { "public" { "gid" "4" } } }
            "104" { "manifests" { "public" { "gid" "6" } } }
            "201" { "manifests" { "public" { "gid" "5" } } }
            "branches" { }
        }"#,
    );
    let resolved = resolve_dlc_with(100, &parent, 200, &dlc, no_fetch)
        .await
        .unwrap();
    assert_eq!(
        resolved.rows.keys().collect::<Vec<_>>(),
        vec!["102", "104", "201"]
    );
    // Key and request code: parent for its rows, DLC for its own.
    assert_eq!(resolved.source_app(102), 100);
    assert_eq!(resolved.source_app(104), 200);
    assert_eq!(resolved.source_app(201), 200);
}

#[tokio::test]
async fn base_game_selections_use_dlc_id_for_its_own_depots() {
    let parent = appinfo(
        r#""depots" {
            "101" { "manifests" { "public" { "gid" "1" } } }
            "102" { "dlcappid" "200" "manifests" { "public" { "gid" "2" } } }
        }"#,
    );
    let dlc = appinfo(
        r#""depots" {
            "101" { "manifests" { "public" { "gid" "1" } } }
            "201" { "manifests" { "public" { "gid" "5" } } }
        }"#,
    );
    let installed: HashMap<u64, u64> = [(101, 1), (102, 2), (201, 4)].into_iter().collect();
    let mut resolved = resolve_with(100, parent, Some(&installed), no_fetch)
        .await
        .unwrap();
    resolved.extend(
        resolve_with(200, dlc, Some(&installed), no_fetch)
            .await
            .unwrap(),
    );
    let mut apps: Vec<_> = resolved
        .download_selections(&installed, "public", false)
        .into_iter()
        .map(|s| (s.depot_id, s.app_id, s.manifest_id))
        .collect();
    apps.sort();
    assert_eq!(apps, vec![(101, 100, 1), (102, 100, 2), (201, 200, 5)]);
}

#[tokio::test]
async fn license_only_dlc_has_no_rows() {
    let parent = appinfo(r#""depots" { "101" { "manifests" { "public" { "gid" "1" } } } }"#);
    // No depots object at all, as most DLC appinfo.
    let dlc = appinfo(r#""common" { "type" "DLC" }"#);
    let resolved = resolve_dlc_with(100, &parent, 200, &dlc, no_fetch)
        .await
        .unwrap();
    assert!(resolved.rows.is_empty());
}

#[test]
fn dlc_estimate_counts_only_its_own_tagged_depots() {
    let vdf = appinfo(
        r#""depots" {
            "102" { "dlcappid" "200" "manifests" { "public" { "gid" "2" "size" "20" } } }
            "103" { "dlcappid" "300" "manifests" { "public" { "gid" "3" "size" "30" } } }
        }"#,
    );
    let rows = pics_depots_value(&vdf).and_then(Value::as_obj).unwrap();
    assert_eq!(
        estimate_from_rows(rows, 200, DepotPlatform::Windows).disk_size,
        20
    );
    assert_eq!(
        estimate_from_rows(rows, 100, DepotPlatform::Windows).disk_size,
        0
    );
}

/// Fails any appinfo fetch: rows without shared depots need none.
fn no_fetch(app: u32) -> std::future::Ready<Result<Vdf<'static>>> {
    std::future::ready(Err(anyhow!("unexpected fetch of app {app}")))
}
