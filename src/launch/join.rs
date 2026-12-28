//! Follow a friend into their game.

use crate::launch::play::PlayRequest;
use crate::steam_client::{Friend, SteamClient};
use anyhow::{Result, bail};
use std::fmt;

/// Where a join goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinTarget {
    Lobby(u64),
    Connect(String),
}

impl fmt::Display for JoinTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lobby(lobby) => write!(f, "lobby {lobby}"),
            Self::Connect(connect) => write!(f, "\"{connect}\""),
        }
    }
}

/// Whom to follow, and how.
#[derive(Debug, Clone, Default)]
pub struct JoinRequest {
    /// Friend's name, for error messages.
    pub friend: String,
    /// Connect string from an invite.
    pub connect: Option<String>,
    pub lobby: Option<u64>,
    /// Defaults to the friend's game.
    pub app: Option<u32>,
}

/// Find the app and target of a join.
///
/// Asks for the friend's rich presence when nothing else names a target.
/// Start the game with [`play_request`].
pub async fn resolve(
    client: &SteamClient,
    request: &JoinRequest,
    friend_id: u64,
    roster: &[Friend],
) -> Result<(u32, JoinTarget)> {
    let friend = roster.iter().find(|f| f.steam_id == friend_id);
    let needs_presence = request.lobby.is_none()
        && request.connect.is_none()
        && friend.and_then(|f| f.game_lobby_id).is_none();
    let presence_app = request.app.or(friend.and_then(|f| f.game_app_id));
    let presence = if let (true, Some(app)) = (needs_presence, presence_app) {
        client
            .friend_rich_presence(app, friend_id)
            .await
            .ok()
            .and_then(|pairs| pairs.into_iter().find(|(k, _)| k == "connect"))
            .map(|(_, v)| v)
    } else {
        None
    };
    plan(friend, request, presence)
}

/// Request that starts `app_id` into `target`.
pub fn play_request(app_id: u32, target: &JoinTarget) -> PlayRequest {
    PlayRequest {
        app_id,
        extra_args: launch_args(target),
        launch_command_line: Some(command_line(target)),
        ..Default::default()
    }
}

/// Picks app and target; presence last.
pub fn plan(
    friend: Option<&Friend>,
    request: &JoinRequest,
    presence_connect: Option<String>,
) -> Result<(u32, JoinTarget)> {
    let Some(app) = request.app.or(friend.and_then(|f| f.game_app_id)) else {
        bail!("{} isn't in a game; pass --app", request.friend);
    };
    let same_game = friend.and_then(|f| f.game_app_id) == Some(app);
    let friend_lobby = friend.and_then(|f| f.game_lobby_id).filter(|_| same_game);
    let target = if let Some(lobby) = request.lobby {
        JoinTarget::Lobby(lobby)
    } else if let Some(connect) = request.connect.clone().filter(|c| !c.trim().is_empty()) {
        JoinTarget::Connect(connect)
    } else if let Some(lobby) = friend_lobby {
        JoinTarget::Lobby(lobby)
    } else if let Some(connect) = presence_connect.filter(|c| !c.trim().is_empty()) {
        JoinTarget::Connect(connect)
    } else {
        bail!(
            "{} has no joinable lobby or connect string in app {app}; \
             pass --lobby or --connect from their invite",
            request.friend
        );
    };
    Ok((app, target))
}

/// Command-line form of a join.
pub fn launch_args(target: &JoinTarget) -> Vec<String> {
    match target {
        JoinTarget::Lobby(lobby) => vec!["+connect_lobby".into(), lobby.to_string()],
        // Remote text: arguments only.
        JoinTarget::Connect(connect) => {
            crate::launch::stages::user_launch_options::split_command_line(connect)
                .unwrap_or_else(|_| connect.split_whitespace().map(String::from).collect())
        }
    }
}

/// Steam URL command line form.
pub fn command_line(target: &JoinTarget) -> String {
    match target {
        JoinTarget::Connect(connect) => connect.trim().to_string(),
        lobby => launch_args(lobby).join(" "),
    }
}

#[cfg(test)]
mod tests;
