use super::*;
use steam_vent_proto::steammessages_clientserver_2::cmsg_client_ugsget_global_stats_response;
use steam_vent_proto::steammessages_clientserver_lbs::cmsg_client_lbsget_lbentries_response;

#[test]
fn percent_strings() {
    assert_eq!(parse_percent("12.5"), 12.5);
    assert_eq!(parse_percent(" 3 "), 3.0);
    assert_eq!(parse_percent(""), 0.0);
    assert_eq!(parse_percent("NaN"), 0.0);
    assert_eq!(parse_percent("250"), 100.0);
    assert_eq!(parse_percent("-1"), 0.0);
}

#[test]
fn details_keep_whole_ints() {
    assert_eq!(clamp_details(&[1, 0, 0, 0, 9]), vec![1, 0, 0, 0]);
    assert_eq!(clamp_details(&[0; 300]).len(), MAX_DETAILS * 4);
}

#[test]
fn global_stats_keep_days() {
    use cmsg_client_ugsget_global_stats_response::{Day, day::Stat};
    let mut response = CMsgClientUGSGetGlobalStatsResponse::new();
    response.set_eresult(1);
    response.set_day_current(20);
    let mut day = Day::new();
    day.set_day_id(20);
    let mut stat = Stat::new();
    stat.set_stat_id(3);
    stat.set_data(-9);
    day.stats.push(stat);
    let mut bad = Stat::new();
    bad.set_stat_id(-1);
    day.stats.push(bad);
    response.days.push(day);
    let stats = global_stats_from(&response);
    assert_eq!(
        stats,
        GlobalStats {
            eresult: 1,
            day_current: 20,
            days: vec![GlobalDay {
                day_id: 20,
                stats: vec![(3, -9)]
            }],
        }
    );
}

#[test]
fn entries_map_rows() {
    let mut response = CMsgClientLBSGetLBEntriesResponse::new();
    response.set_eresult(1);
    response.set_leaderboard_entry_count(40);
    let mut entry = cmsg_client_lbsget_lbentries_response::Entry::new();
    entry.set_steam_id_user(7);
    entry.set_global_rank(2);
    entry.set_score(300);
    entry.set_details(vec![5, 0, 0, 0, 1]);
    entry.set_ugc_id(11);
    response.entries.push(entry);
    let got = entries_from(&response);
    assert_eq!((got.eresult, got.total), (1, 40));
    assert_eq!(
        got.entries,
        vec![LeaderboardEntry {
            steam_id: 7,
            rank: 2,
            score: 300,
            ugc: 11,
            details: vec![5, 0, 0, 0],
        }]
    );
}
