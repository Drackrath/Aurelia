use super::*;

#[test]
fn hex_and_urls() {
    assert_eq!(avatar_hex(&[0; 20]), None);
    assert_eq!(avatar_hex(&[]), None);
    let hex = avatar_hex(&[0xAB, 0x01]).unwrap();
    assert_eq!(hex, "ab01");
    assert_eq!(
        avatar_url(&hex, AvatarSize::Small),
        "https://avatars.steamstatic.com/ab01.jpg"
    );
    assert!(avatar_url(&hex, AvatarSize::Medium).ends_with("ab01_medium.jpg"));
    assert!(avatar_url(&hex, AvatarSize::Large).ends_with("ab01_full.jpg"));
    assert_eq!(AvatarSize::from_wire(2), Some(AvatarSize::Large));
    assert_eq!(AvatarSize::from_wire(3), None);
}

#[test]
fn decodes_jpeg_to_rgba() {
    let jpeg = include_bytes!("avatar_test_4x2.jpg");
    let avatar = decode_jpeg(jpeg).unwrap();
    assert_eq!((avatar.width, avatar.height), (4, 2));
    assert_eq!(avatar.rgba.len(), 4 * 2 * 4);
    let px = &avatar.rgba[..4];
    assert!(
        px[0] > 240 && px[1] < 16 && px[2] < 16 && px[3] == 255,
        "{px:?}"
    );
    assert!(decode_jpeg(b"not a jpeg").is_err());
}

#[test]
fn cache_hits_skip_download() {
    let avatar = Arc::new(Avatar {
        width: 1,
        height: 1,
        rgba: vec![1, 2, 3, 4],
    });
    remember("cafe", AvatarSize::Small, Arc::clone(&avatar));
    let rt = tokio::runtime::Runtime::new().unwrap();
    let hit = rt
        .block_on(fetch_avatar("cafe", AvatarSize::Small))
        .unwrap();
    assert_eq!(hit, avatar);
    assert!(cached("cafe", AvatarSize::Large).is_none());
}
