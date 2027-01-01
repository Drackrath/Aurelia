//! Achievement definitions joined with a user's state.

use super::*;
use steam_vent_proto::steammessages_player_steamclient::EAchievementProgressType;

/// Build the full Steam Community CDN URL for an achievement icon hash. Returns
/// it unchanged if it's already a URL, and empty for an empty hash.
pub(crate) fn achievement_icon_url(appid: u32, icon: &str) -> String {
    if icon.is_empty() {
        String::new()
    } else if icon.starts_with("http") {
        icon.to_string()
    } else {
        format!("https://shared.steamstatic.com/community_assets/images/apps/{appid}/{icon}")
    }
}

/// Joins definitions and user state on `internal_key`.
pub(super) fn game_achievements_from(
    appid: u32,
    defs: &CPlayer_GetGameAchievements_Response,
    user: &CPlayer_GetUserAchievements_Response,
) -> GameAchievements {
    let user_by_key: HashMap<u32, _> = user
        .achievements
        .iter()
        .map(|a| (a.internal_key(), a))
        .collect();
    let achievements = defs
        .achievements
        .iter()
        .map(|def| {
            let mine = user_by_key.get(&def.internal_key());
            let unlocked = mine.is_some_and(|a| a.unlocked());
            let progress = match def.progress_type() {
                EAchievementProgressType::k_EAchievementProgressType_Int => {
                    Some(AchievementProgress::Int {
                        current: mine.map_or(0, |a| a.progress_int()),
                        min: def.min_progress_int(),
                        max: def.max_progress_int(),
                    })
                }
                EAchievementProgressType::k_EAchievementProgressType_Float => {
                    Some(AchievementProgress::Float {
                        current: mine.map_or(0.0, |a| a.progress_float()),
                        min: def.min_progress_float(),
                        max: def.max_progress_float(),
                    })
                }
                _ => None,
            };
            GameAchievement {
                api_name: def.internal_name().to_string(),
                name: def.localized_name().to_string(),
                description: def.localized_desc().to_string(),
                hidden: def.hidden(),
                icon_unlocked: achievement_icon_url(appid, def.icon()),
                icon_locked: achievement_icon_url(appid, def.icon_gray()),
                global_percent: def.player_percent_unlocked().parse::<f32>().unwrap_or(0.0),
                unlocked,
                unlock_time: mine.map(|a| a.unlock_time()).filter(|&t| t > 0),
                groupid: def.groupid(),
                archived: def.archived(),
                progress,
            }
        })
        .collect();
    let groups = defs
        .groups
        .iter()
        .map(|g| {
            let mine = user.groups.iter().find(|u| u.groupid() == g.groupid());
            AchievementGroup {
                groupid: g.groupid(),
                name: g.localized_name().to_string(),
                dlcappid: Some(g.dlcappid()).filter(|&id| id != 0),
                total: g.total_achievements(),
                completed: mine.map_or(0, |u| u.completed_achievements()),
                is_completed: mine.is_some_and(|u| u.is_completed()),
                time_completed: mine.map(|u| u.time_completed()).filter(|&t| t > 0),
                owned: mine.is_some(),
            }
        })
        .collect();
    GameAchievements {
        achievements,
        groups,
        schema_version: defs.schema_version(),
        schema_hash: defs.schema_hash(),
    }
}
