use super::super::*;
use encoding_rs::UTF_8;
use std::io::Write;

#[test]
fn decodes_gzip_bodies_and_keeps_plain_ones() {
    let css = ".profile_header { color: #fff; }";
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(css.as_bytes()).unwrap();
    let gz = gz.finish().unwrap();
    assert_eq!(body_text(&gz, true, UTF_8).unwrap(), css);
    assert_eq!(body_text(css.as_bytes(), false, UTF_8).unwrap(), css);
    assert!(body_text(css.as_bytes(), true, UTF_8).is_err());
}

#[test]
fn decodes_by_the_content_type_charset() {
    let mut headers = reqwest::header::HeaderMap::new();
    assert_eq!(charset_of(&headers), UTF_8);
    headers.insert(
        reqwest::header::CONTENT_TYPE,
        "text/html; Charset=ISO-8859-1".parse().unwrap(),
    );
    assert_eq!(
        body_text(b"Pok\xe9mon", false, charset_of(&headers)).unwrap(),
        "Pokémon"
    );
}
