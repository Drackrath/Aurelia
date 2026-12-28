use super::*;

fn stream(encoding: &str, path: &str) -> AdaptiveTrailer {
    let mut s = AdaptiveTrailer::new();
    s.set_encoding(encoding.into());
    s.set_cdn_path(path.into());
    s
}

#[test]
fn trailers_prefer_hls() {
    let streams = [
        stream("dash_av1", "620/a.mpd"),
        stream("dash_h264", "620/b.mpd"),
        stream("hls_h264", "620/c.m3u8"),
    ];
    let url = |s: &[AdaptiveTrailer]| trailer_stream(s);
    let base = "https://video.steamstatic.com/store_trailers/620";
    assert_eq!(url(&streams), Some(format!("{base}/c.m3u8")));
    assert_eq!(url(&streams[..2]), Some(format!("{base}/b.mpd")));
    assert_eq!(url(&streams[..1]), Some(format!("{base}/a.mpd")));
    assert_eq!(url(&[]), None);
}
