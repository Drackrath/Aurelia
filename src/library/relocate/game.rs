//! Move an installed game, start to finish.

use super::plan::{PrefixDirChange, Unify};
use crate::core::config::load_launcher_config;
use crate::library::install::{InstallEvent, OnEvent, drive};
use crate::steam_client::SteamClient;
use anyhow::{Context, Result};
use std::path::PathBuf;

/// What [`move_game`] should move.
#[derive(Debug, Clone)]
pub struct MoveRequest {
    pub app_id: u32,
    /// Library folder to move into.
    pub library: PathBuf,
    /// Copy to keep if both exist.
    pub unify: Option<Unify>,
}

/// Result of [`move_game`].
#[derive(Debug, Clone)]
pub struct MoveOutcome {
    /// Copy kept, if there were two.
    pub unified: Option<Unify>,
    pub prefix_path: Option<PathBuf>,
    pub links_copied: usize,
    pub links_skipped: usize,
    pub warnings: Vec<String>,
    pub steam_restarted: bool,
}

/// Move a game and its Wine prefix to another library.
///
/// Every check runs before Steam stops or a file moves.
pub async fn move_game(
    client: &SteamClient,
    request: MoveRequest,
    on_event: OnEvent<'_>,
) -> Result<MoveOutcome> {
    let app_id = request.app_id;
    let plan = client
        .plan_move(app_id, request.library, request.unify)
        .await
        .with_context(|| format!("cannot move app {app_id}"))?;
    let prefix_dir = plan.prefix_dir.clone();
    let mut outcome = MoveOutcome {
        unified: if plan.discard_source.is_some() {
            Some(Unify::Destination)
        } else if !plan.set_aside.is_empty() {
            Some(Unify::Source)
        } else {
            None
        },
        prefix_path: plan.prefix_path.clone(),
        links_copied: plan.links_copied,
        links_skipped: plan.links_skipped,
        warnings: plan.warnings.clone(),
        steam_restarted: false,
    };
    for warning in &outcome.warnings {
        on_event(InstallEvent::Warning(warning.clone()));
    }

    let rx = client
        .move_install(plan)
        .await
        .with_context(|| format!("failed to start moving app {app_id}"))?;
    drive(rx, on_event)
        .await
        .with_context(|| format!("failed to move app {app_id}"))?;

    // Launch must find the prefix.
    if prefix_dir != PrefixDirChange::Keep {
        let mut cfg = load_launcher_config().await?;
        let entry = cfg.game_configs.entry(app_id).or_default();
        entry.prefix_dir = match prefix_dir {
            PrefixDirChange::Set(dir) => Some(dir),
            _ => None,
        };
        if *entry == Default::default() {
            cfg.game_configs.remove(&app_id);
        }
        cfg.save()
            .await
            .context("moved, but failed saving the prefix location")?;
    }
    outcome.steam_restarted = client.steam_restarted()?;
    Ok(outcome)
}
