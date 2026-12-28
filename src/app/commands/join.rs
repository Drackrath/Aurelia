//! `join`: follow a friend in.

use crate::app::commands::common::*;
use crate::app::commands::launch::cmd_play;
use crate::app::daemon;

use anyhow::{Result, bail};
use aurelia::launch::join::{self, JoinRequest};

/// `aurelia join` options.
pub(crate) struct JoinArgs {
    pub friend: String,
    pub connect: Option<String>,
    pub lobby: Option<u64>,
    pub app: Option<u32>,
    pub no_launch: bool,
}

/// `aurelia join FRIEND`.
pub(crate) async fn cmd_join(args: JoinArgs, json: bool) -> Result<()> {
    let client = authed_client().await?;
    let friend_id = resolve_user_ident(&client, &args.friend).await?;
    let roster = if daemon::in_daemon() {
        daemon::shared_roster().await
    } else {
        client
            .collect_friends(std::time::Duration::from_secs(3))
            .await?
    };
    let request = JoinRequest {
        friend: args.friend.clone(),
        connect: args.connect,
        lobby: args.lobby,
        app: args.app,
    };
    let (app, target) = join::resolve(&client, &request, friend_id, &roster).await?;

    let told = if daemon::in_daemon() {
        daemon::join_running_game(app, friend_id, &target)
    } else {
        0
    };
    if told > 0 {
        if json {
            print_json(&serde_json::json!({
                "app_id": app, "friend": friend_id, "join": target.to_string(), "launched": false,
            }));
        } else {
            cli_println!(
                "Asked running app {app} to join {} ({}).",
                args.friend,
                target.to_string()
            );
        }
        return Ok(());
    }
    if args.no_launch {
        bail!("app {app} isn't running under Aurelia's stand-in; drop --no-launch to start it");
    }
    if !json {
        cli_println!(
            "Starting app {app} to join {} ({}).",
            args.friend,
            target.to_string()
        );
    }
    cmd_play(join::play_request(app, &target), json).await
}
