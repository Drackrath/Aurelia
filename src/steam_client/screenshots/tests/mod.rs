use super::*;

fn rgb(width: u32, height: u32) -> Shot {
    Shot::Rgb {
        width,
        height,
        data: vec![200; (width * height * 3) as usize],
    }
}

#[test]
fn stamp_is_fourteen_digits() {
    assert_eq!(stamp(0), "19700101000000");
    assert_eq!(stamp(1_792_527_856), "20261020202416");
}

#[test]
fn raw_shot_becomes_jpeg_thumbnail_and_entry() {
    let dir = tempfile::tempdir().unwrap();
    let path = save(dir.path(), 480, rgb(640, 320), true).unwrap();
    let image = decode(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!((image.width(), image.height()), (640, 320));
    let name = path.file_name().unwrap().to_str().unwrap();
    let thumb = path.with_file_name("thumbnails").join(name);
    let thumb = decode(&std::fs::read(thumb).unwrap()).unwrap();
    assert_eq!((thumb.width(), thumb.height()), (200, 100));
    let list = std::fs::read_to_string(dir.path().join(LIST)).unwrap();
    assert_eq!(
        listed(&list, 480).unwrap(),
        [format!("480/screenshots/{name}")]
    );
}

#[test]
fn shots_in_one_second_do_not_collide() {
    let dir = tempfile::tempdir().unwrap();
    let a = save(dir.path(), 480, rgb(8, 8), true).unwrap();
    let b = save(dir.path(), 480, rgb(8, 8), true).unwrap();
    assert_ne!(a, b);
    let list = std::fs::read_to_string(dir.path().join(LIST)).unwrap();
    let files = listed(&list, 480).unwrap();
    assert_eq!(files.len(), 2);
    let newest = b.file_name().unwrap().to_str().unwrap();
    assert!(files[0].ends_with(newest), "newest first");
}

#[test]
fn other_entries_survive() {
    let old = "\"screenshots\"\n{\n\t\"70\"\n\t{\n\t\t\"0\"\n\t\t{\n\t\t\t\"filename\"\t\t\"70/screenshots/a.jpg\"\n\t\t\t\"timelineid\"\t\t\"t1\"\n\t\t}\n\t}\n\t\"shortcutnames\"\n\t{\n\t\t\"175\"\t\t\"I am Fish\"\n\t}\n}\n";
    let entry = Entry {
        app_id: 480,
        file: "x.jpg".into(),
        width: 1,
        height: 1,
        created: 5,
    };
    let new = add_entry(old, &entry).unwrap();
    assert!(new.contains("\"timelineid\"\t\t\"t1\""));
    assert!(new.contains("\"175\"\t\t\"I am Fish\""));
    assert_eq!(listed(&new, 70).unwrap(), ["70/screenshots/a.jpg"]);
    assert_eq!(listed(&new, 480).unwrap(), ["480/screenshots/x.jpg"]);
}

#[test]
fn broken_list_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(LIST), "\"screenshots\" { \"4").unwrap();
    assert!(save(dir.path(), 480, rgb(8, 8), true).is_err());
    let kept = std::fs::read_to_string(dir.path().join(LIST)).unwrap();
    assert_eq!(kept, "\"screenshots\" { \"4");
}

#[test]
fn running_steam_keeps_its_list() {
    let dir = tempfile::tempdir().unwrap();
    let path = save(dir.path(), 480, rgb(8, 8), false).unwrap();
    assert!(path.exists());
    assert!(!dir.path().join(LIST).exists());
}

#[test]
fn files_keep_jpeg_and_convert_png() {
    let dir = tempfile::tempdir().unwrap();
    let image = DynamicImage::ImageRgb8(RgbImage::new(16, 16));
    let jpeg = encode(&image).unwrap();
    let file = |image: Vec<u8>| Shot::File {
        image,
        thumbnail: None,
    };
    let path = save(dir.path(), 480, file(jpeg.clone()), true).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), jpeg, "untouched");
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let path = save(dir.path(), 480, file(png.into_inner()), true).unwrap();
    let saved = std::fs::read(path).unwrap();
    let format = image::guess_format(&saved).unwrap();
    assert_eq!(format, image::ImageFormat::Jpeg);
    assert!(save(dir.path(), 480, file(b"text".to_vec()), true).is_err());
}

#[test]
fn bad_sizes_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    assert!(save(dir.path(), 480, rgb(0, 8), true).is_err());
    let short = Shot::Rgb {
        width: 100,
        height: 100,
        data: vec![0; 10],
    };
    assert!(save(dir.path(), 480, short, true).is_err());
    assert!(!dir.path().join("remote").exists());
}
