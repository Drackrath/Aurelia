use super::super::*;
use steam_vent_proto::steammessages_publishedfile_steamclient::published_file_details::{
    Preview, Tag, VoteData,
};

fn preview(url: &str, kind: u32, order: u32) -> Preview {
    let mut p = Preview::new();
    p.set_url(url.to_string());
    p.set_preview_type(kind);
    p.set_sortorder(order);
    p
}

#[test]
fn maps_art_tags_and_stats() {
    let mut d = PublishedFileDetails::new();
    d.set_publishedfileid(5);
    d.set_preview_url("https://img/main.jpg".to_string());
    d.set_short_description("A map".to_string());
    d.set_subscriptions(1200);
    d.set_lifetime_subscriptions(5000);
    d.set_creator(76561198000000001);
    d.set_favorited(30);
    d.set_views(9000);
    d.set_maybe_inappropriate_violence(true);
    let mut tag = Tag::new();
    tag.set_tag("Maps".to_string());
    d.tags.push(tag);
    d.tags.push(Tag::new());
    let mut votes = VoteData::new();
    votes.set_votes_up(90);
    votes.set_votes_down(10);
    votes.set_score(0.9);
    d.vote_data = Some(votes).into();
    d.previews.push(preview("https://img/b.jpg", 0, 2));
    d.previews.push(preview("", 1, 0));
    d.previews.push(preview("https://img/a.jpg", 0, 1));

    let item = detail_to_workshop_item(&d, 570);
    assert_eq!(item.preview_url, "https://img/main.jpg");
    assert_eq!(item.previews, ["https://img/a.jpg", "https://img/b.jpg"]);
    assert_eq!(item.short_description, "A map");
    assert_eq!(item.tags, ["Maps"]);
    assert_eq!(
        (item.subscriptions, item.favorited, item.views),
        (1200, 30, 9000)
    );
    assert_eq!((item.votes_up, item.votes_down), (90, 10));
    assert!((item.vote_score - 0.9).abs() < f32::EPSILON);
    assert!(item.mature);
    assert_eq!(item.lifetime_subscriptions, 5000);
    assert_eq!(item.creator_id, "76561198000000001");
    assert!(item.creator_name.is_empty());
}

#[test]
fn missing_art_is_empty() {
    let mut d = PublishedFileDetails::new();
    d.set_publishedfileid(6);
    let item = detail_to_workshop_item(&d, 570);
    assert!(item.preview_url.is_empty());
    assert!(item.previews.is_empty());
    assert_eq!(item.vote_score, 0.0);
    assert!(!item.mature);
}

#[test]
fn media_puts_main_preview_first_and_keeps_videos() {
    let mut d = PublishedFileDetails::new();
    d.set_preview_url("https://img/main.jpg".to_string());
    d.previews.push(preview("https://img/b.jpg", 0, 3));
    let mut video = preview("", 1, 1);
    video.set_youtubevideoid("abc123".to_string());
    d.previews.push(video);
    d.previews.push(preview("", 2, 2));

    let media = detail_media(&d);
    let summary: Vec<_> = media
        .iter()
        .map(|m| (m.kind.as_str(), m.url.as_str(), m.youtube_id.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("image", "https://img/main.jpg", ""),
            ("video", "", "abc123"),
            ("image", "https://img/b.jpg", ""),
        ]
    );
}
