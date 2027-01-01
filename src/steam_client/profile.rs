//! User profiles over the CM.
use super::*;
use steam_vent_proto::steammessages_clientserver_friends::{
    CMsgClientFriendProfileInfo, CMsgClientFriendProfileInfoResponse, CMsgClientPersonaState,
};
use steam_vent_proto::steammessages_player_steamclient::{
    CPlayer_GetPlayerLinkDetails_Request, CPlayer_GetPlayerLinkDetails_Response,
    CPlayer_GetProfileCustomization_Request, CPlayer_GetProfileCustomization_Response,
    CPlayer_GetProfileItemsEquipped_Request, CPlayer_GetProfileItemsEquipped_Response,
    ProfileCustomizationSlot, ProfileItem,
};
use tokio_stream::StreamExt;

/// `EAccountFlags::LimitedUser`.
const ACCOUNT_FLAG_LIMITED: u32 = 4096;
/// Re-request interval while waiting.
const PERSONA_RETRY: std::time::Duration = std::time::Duration::from_secs(3);
/// Community visibility: 1 private, 2 friends-only, 3 public.
const VISIBILITY_PUBLIC: i32 = 3;

/// Everything the CM tells us about one user.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct UserProfile {
    pub steam_id: u64,
    pub persona_name: Option<String>,
    pub profile_url: String,
    pub avatar_url: Option<String>,
    /// 1 private, 2 friends-only, 3 public.
    pub visibility: i32,
    /// Raw `privacy_state` as sent by Steam.
    pub privacy_state: i32,
    pub is_public: bool,
    pub is_limited: bool,
    pub ban_expires: Option<u64>,
    pub created: Option<u64>,
    pub real_name: Option<String>,
    pub location: Option<String>,
    pub headline: Option<String>,
    pub summary: Option<String>,
    /// 0 offline … 6 looking-to-play.
    pub persona_state: Option<u32>,
    pub game_app_id: Option<u32>,
    pub game_name: Option<String>,
    pub last_logoff: Option<u64>,
    /// Which sources answered.
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ProfileInfo {
    pub real_name: Option<String>,
    pub location: Option<String>,
    pub headline: Option<String>,
    pub summary: Option<String>,
    pub created: Option<u64>,
}

pub(super) fn profile_info(resp: &CMsgClientFriendProfileInfoResponse) -> ProfileInfo {
    let place: Vec<String> = [resp.city_name(), resp.state_name(), resp.country_name()]
        .into_iter()
        .filter_map(nonempty)
        .collect();
    ProfileInfo {
        real_name: nonempty(resp.real_name()),
        location: (!place.is_empty()).then(|| place.join(", ")),
        headline: nonempty(resp.headline()),
        summary: nonempty(resp.summary()),
        created: (resp.time_created() > 0).then(|| u64::from(resp.time_created())),
    }
}

fn nonempty(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

fn avatar_url(hash: &[u8]) -> Option<String> {
    if hash.is_empty() || hash.iter().all(|&b| b == 0) {
        return None;
    }
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    Some(format!(
        "https://avatars.cloudflare.steamstatic.com/{hex}_full.jpg"
    ))
}

/// A user's public name and avatar.
#[derive(Debug, Clone)]
pub struct PersonaSummary {
    pub name: String,
    pub avatar_url: Option<String>,
}

/// An equipped profile item. URLs are absolute.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct EquippedItem {
    pub communityitemid: u64,
    pub name: Option<String>,
    pub item_title: Option<String>,
    pub item_description: Option<String>,
    /// `ECommunityItemClass`.
    pub item_class: u32,
    pub appid: u32,
    pub image_small: Option<String>,
    pub image_large: Option<String>,
    pub movie_webm: Option<String>,
    pub movie_mp4: Option<String>,
    pub movie_webm_small: Option<String>,
    pub movie_mp4_small: Option<String>,
    /// Flag 1: full-page background.
    pub equipped_flags: u32,
}

/// Equipped items; `None` when empty.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ProfileItems {
    pub background: Option<EquippedItem>,
    pub mini_background: Option<EquippedItem>,
    pub avatar_frame: Option<EquippedItem>,
    pub animated_avatar: Option<EquippedItem>,
    pub modifier: Option<EquippedItem>,
}

/// One showcase slot.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ShowcaseSlot {
    pub slot: u32,
    pub appid: u32,
    pub publishedfileid: u64,
    pub item_assetid: u64,
    pub item_contextid: u64,
    pub notes: String,
    pub title: String,
    pub accountid: u32,
    pub badgeid: u32,
    pub border_color: u32,
    pub item_classid: u64,
    pub item_instanceid: u64,
}

/// One profile showcase.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Showcase {
    /// `EProfileCustomizationType`.
    pub customization_type: i32,
    /// `EProfileCustomizationStyle`.
    pub customization_style: i32,
    pub large: bool,
    pub slots: Vec<ShowcaseSlot>,
}

/// A user's showcases and theme.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ProfileCustomization {
    pub showcases: Vec<Showcase>,
    pub theme_id: Option<String>,
}

fn item_url(path: &str) -> Option<String> {
    (!path.is_empty())
        .then(|| format!("https://shared.fastly.steamstatic.com/community_assets/images/{path}"))
}

pub(super) fn equipped_item(i: &ProfileItem) -> Option<EquippedItem> {
    (i.communityitemid() != 0).then(|| EquippedItem {
        communityitemid: i.communityitemid(),
        name: nonempty(i.name()),
        item_title: nonempty(i.item_title()),
        item_description: nonempty(i.item_description()),
        item_class: i.item_class(),
        appid: i.appid(),
        image_small: item_url(i.image_small()),
        image_large: item_url(i.image_large()),
        movie_webm: item_url(i.movie_webm()),
        movie_mp4: item_url(i.movie_mp4()),
        movie_webm_small: item_url(i.movie_webm_small()),
        movie_mp4_small: item_url(i.movie_mp4_small()),
        equipped_flags: i.equipped_flags(),
    })
}

fn showcase_slot(s: &ProfileCustomizationSlot) -> ShowcaseSlot {
    ShowcaseSlot {
        slot: s.slot(),
        appid: s.appid(),
        publishedfileid: s.publishedfileid(),
        item_assetid: s.item_assetid(),
        item_contextid: s.item_contextid(),
        notes: s.notes().to_string(),
        title: s.title().to_string(),
        accountid: s.accountid(),
        badgeid: s.badgeid(),
        border_color: s.border_color(),
        item_classid: s.item_classid(),
        item_instanceid: s.item_instanceid(),
    }
}

/// Steam IDs per `GetPlayerLinkDetails` call.
const LINK_DETAILS_BATCH: usize = 100;

impl SteamClient {
    /// Public names and avatars for many users (`Player.GetPlayerLinkDetails`).
    /// Unknown or private ids are simply absent.
    pub async fn persona_summaries(
        &self,
        steam_ids: &[u64],
    ) -> Result<HashMap<u64, PersonaSummary>> {
        let connection = self.require_connection()?;
        let mut out = HashMap::new();
        for chunk in steam_ids.chunks(LINK_DETAILS_BATCH) {
            let mut request = CPlayer_GetPlayerLinkDetails_Request::new();
            request.steamids = chunk.to_vec();
            let resp: CPlayer_GetPlayerLinkDetails_Response = connection
                .service_method(request)
                .await
                .context("failed calling Player.GetPlayerLinkDetails")?;
            for acc in &resp.accounts {
                if let Some(p) = acc.public_data.as_ref()
                    && let Some(name) = nonempty(p.persona_name())
                {
                    out.insert(
                        p.steamid(),
                        PersonaSummary {
                            name,
                            avatar_url: avatar_url(p.sha_digest_avatar()),
                        },
                    );
                }
            }
        }
        Ok(out)
    }

    /// Equipped profile items (`Player.GetProfileItemsEquipped`).
    pub async fn profile_items_equipped(&self, steam_id: u64) -> Result<ProfileItems> {
        let connection = self.require_connection()?;
        let mut request = CPlayer_GetProfileItemsEquipped_Request::new();
        request.set_steamid(steam_id);
        let resp: CPlayer_GetProfileItemsEquipped_Response = connection
            .service_method(request)
            .await
            .context("failed calling Player.GetProfileItemsEquipped")?;
        let item = |i: &protobuf::MessageField<ProfileItem>| i.as_ref().and_then(equipped_item);
        Ok(ProfileItems {
            background: item(&resp.profile_background),
            mini_background: item(&resp.mini_profile_background),
            avatar_frame: item(&resp.avatar_frame),
            animated_avatar: item(&resp.animated_avatar),
            modifier: item(&resp.profile_modifier),
        })
    }

    /// Showcases and theme (`Player.GetProfileCustomization`).
    pub async fn profile_customization(&self, steam_id: u64) -> Result<ProfileCustomization> {
        let connection = self.require_connection()?;
        let mut request = CPlayer_GetProfileCustomization_Request::new();
        request.set_steamid(steam_id);
        let resp: CPlayer_GetProfileCustomization_Response = connection
            .service_method(request)
            .await
            .context("failed calling Player.GetProfileCustomization")?;
        Ok(ProfileCustomization {
            showcases: resp
                .customizations
                .iter()
                .map(|c| Showcase {
                    customization_type: c.customization_type.map_or(0, |t| t.value()),
                    customization_style: c.customization_style.map_or(0, |s| s.value()),
                    large: c.large(),
                    slots: c.slots.iter().map(showcase_slot).collect(),
                })
                .collect(),
            theme_id: resp
                .profile_theme
                .as_ref()
                .and_then(|t| nonempty(t.theme_id())),
        })
    }

    /// Unlike `user_profile`, doesn't announce presence or wait for persona state.
    pub async fn friend_profile_info(&self, steam_id: u64) -> Result<ProfileInfo> {
        let connection = self.require_connection()?;
        let mut info = CMsgClientFriendProfileInfo::new();
        info.set_steamid_friend(steam_id);
        let resp = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            connection.job::<_, CMsgClientFriendProfileInfoResponse>(info),
        )
        .await
        .context("ClientFriendProfileInfo timed out")?
        .context("ClientFriendProfileInfo failed")?;
        if resp.eresult() != 1 {
            bail!("ClientFriendProfileInfo EResult {}", resp.eresult());
        }
        Ok(profile_info(&resp))
    }

    /// Merge link details, profile info and persona state.
    pub async fn user_profile(&self, steam_id: u64) -> Result<UserProfile> {
        let connection = self.require_connection()?;
        let mut profile = UserProfile {
            steam_id,
            profile_url: format!("https://steamcommunity.com/profiles/{steam_id}"),
            ..Default::default()
        };

        // 1. Public link details (works for anyone).
        let mut link = CPlayer_GetPlayerLinkDetails_Request::new();
        link.steamids.push(steam_id);
        match connection
            .service_method::<CPlayer_GetPlayerLinkDetails_Request>(link)
            .await
        {
            Ok(resp) => {
                let resp: CPlayer_GetPlayerLinkDetails_Response = resp;
                if let Some(acc) = resp.accounts.first() {
                    if let Some(p) = acc.public_data.as_ref() {
                        profile.persona_name = nonempty(p.persona_name());
                        // `profile_url` is the custom-URL slug, not a URL.
                        if let Some(slug) = nonempty(p.profile_url()) {
                            profile.profile_url = if slug.starts_with("http") {
                                slug
                            } else {
                                format!("https://steamcommunity.com/id/{slug}")
                            };
                        }
                        profile.avatar_url = avatar_url(p.sha_digest_avatar());
                        profile.privacy_state = p.privacy_state();
                        profile.visibility = p.visibility_state();
                        profile.is_public = p.visibility_state() == VISIBILITY_PUBLIC;
                        profile.is_limited = p.account_flags() & ACCOUNT_FLAG_LIMITED != 0;
                        profile.ban_expires =
                            (p.ban_expires_time() > 0).then(|| u64::from(p.ban_expires_time()));
                    }
                    if let Some(p) = acc.private_data.as_ref() {
                        profile.persona_state = Some(p.persona_state().max(0) as u32);
                        profile.game_app_id = (p.game_id() > 0).then(|| p.game_id() as u32);
                        profile.game_name = nonempty(p.game_extra_info());
                        profile.last_logoff =
                            (p.last_logoff_time() > 0).then(|| u64::from(p.last_logoff_time()));
                        profile.created =
                            (p.time_created() > 0).then(|| u64::from(p.time_created()));
                    }
                    profile.sources.push("link_details".to_string());
                }
            }
            Err(e) => tracing::debug!("GetPlayerLinkDetails failed: {e}"),
        }

        // 2. Profile text (real name, location, summary).
        match self.friend_profile_info(steam_id).await {
            Ok(info) => {
                profile.real_name = info.real_name;
                profile.location = info.location;
                profile.headline = info.headline;
                profile.summary = info.summary;
                profile.created = profile.created.or(info.created);
                profile.sources.push("profile_info".to_string());
            }
            Err(e) => tracing::debug!("{e:#}"),
        }

        // 3. Live persona state (name, status, game).
        let mut stream = connection.on::<CMsgClientPersonaState>();
        if let Err(e) = self.announce_configured_presence().await {
            tracing::debug!("persona announce failed: {e}");
        }
        let is_self = u64::from(connection.steam_id()) == steam_id;
        // Own status is what we announced.
        let own_state = if is_self {
            self.announced_persona()
        } else {
            None
        };
        if own_state.is_some() {
            profile.persona_state = own_state;
        }
        let wait = crate::core::config::load_launcher_config()
            .await
            .map(|c| c.persona_wait_secs)
            .unwrap_or(crate::core::config::DEFAULT_PERSONA_WAIT_SECS);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait.max(1));
        let mut next_request = tokio::time::Instant::now();
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            // Steam may ignore early requests.
            if now >= next_request {
                if self.request_friend_data(&[steam_id]).await.is_err() {
                    break;
                }
                next_request = now + PERSONA_RETRY;
            }
            match tokio::time::timeout_at(deadline.min(next_request), stream.next()).await {
                Ok(Some(Ok(state))) => {
                    if let Some(fr) = state.friends.iter().find(|f| f.friendid() == steam_id) {
                        if let Some(name) = nonempty(fr.player_name()) {
                            profile.persona_name = Some(name);
                        }
                        if fr.has_persona_state() {
                            profile.persona_state = Some(fr.persona_state());
                        }
                        if fr.game_played_app_id() > 0 {
                            profile.game_app_id = Some(fr.game_played_app_id());
                        }
                        if let Some(g) = nonempty(fr.game_name()) {
                            profile.game_name = Some(g);
                        }
                        if fr.last_logoff() > 0 {
                            profile.last_logoff = Some(u64::from(fr.last_logoff()));
                        }
                        if profile.avatar_url.is_none() {
                            profile.avatar_url = avatar_url(fr.avatar_hash());
                        }
                        if !profile.sources.iter().any(|s| s == "persona_state") {
                            profile.sources.push("persona_state".to_string());
                        }
                        // Self: wait for a status.
                        if !is_self || profile.persona_state.is_some() {
                            break;
                        }
                    }
                }
                Err(_) | Ok(Some(Err(_))) => continue, // retry tick or lag
                Ok(None) => break,
            }
        }

        if profile.sources.is_empty() {
            return Err(crate::core::error::TypedError::new(
                crate::core::error::ErrorKind::NotFound,
                format!("Steam returned no profile data for {steam_id}"),
            )
            .into());
        }
        Ok(profile)
    }
}
