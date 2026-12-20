use crate::launch::{
    context::PipelineContext,
    error::{LaunchError, LaunchErrorKind},
    pipeline::PipelineStage,
};
use async_trait::async_trait;

pub struct SpawnProcessStage;

#[async_trait]
impl PipelineStage for SpawnProcessStage {
    fn name(&self) -> &str {
        "SpawnProcess"
    }
    async fn execute(&self, ctx: &mut PipelineContext) -> std::result::Result<(), LaunchError> {
        // Native captures game output into session logs.
        if ctx.runner.as_ref().is_some_and(|r| r.name() == "Native")
            && let (Some(session), Some(spec)) = (&ctx.session, ctx.command_spec.as_mut())
        {
            spec.env.insert(
                "AURELIA_STDOUT_LOG".to_string(),
                session.stdout_path().to_string_lossy().into_owned(),
            );
            spec.env.insert(
                "AURELIA_STDERR_LOG".to_string(),
                session.stderr_path().to_string_lossy().into_owned(),
            );
        }

        apply_stand_in(ctx).await?;

        if let Some(runner) = &ctx.runner {
            if let Some(spec) = &ctx.command_spec {
                // Stringify env only when logging.
                if ctx.logger.is_some() {
                    let mut metadata = std::collections::HashMap::new();
                    metadata.insert(
                        "program".to_string(),
                        spec.program.to_string_lossy().to_string(),
                    );
                    metadata.insert("args".to_string(), spec.args.join(" "));
                    for (k, v) in &spec.env {
                        metadata.insert(format!("env:{}", k), v.clone());
                    }
                    ctx.log_info(
                        "process_spawn_attempt",
                        "Attempting to spawn process via runner".to_string(),
                        Some("SpawnProcess".to_string()),
                        metadata,
                    );
                }

                let child = runner.launch(spec).map_err(|e| {
                    match e
                        .source
                        .as_ref()
                        .and_then(|s| s.downcast_ref::<std::io::Error>())
                    {
                        Some(io_err) => {
                            let dup_info =
                                crate::launch::diagnostics::detect_duplicate_instance(ctx);
                            crate::launch::error::map_io_error(io_err, Some(&dup_info))
                        }
                        None => e,
                    }
                })?;
                // Before the game can connect.
                let _ = crate::compat::running::record_launch(&spawn_record(ctx, child.id()));
                if ctx.stand_in {
                    crate::compat::running::capture_launch_namespace(ctx.app_id, child.id());
                }
                ctx.child = Some(child);
            }
        } else {
            // Legacy fallback when no runner resolved.
            let app = ctx
                .app
                .as_ref()
                .ok_or_else(|| LaunchError::new(LaunchErrorKind::Validation, "app missing"))?;
            let launch_info = ctx.launch_info.as_ref().ok_or_else(|| {
                LaunchError::new(LaunchErrorKind::Validation, "launch_info missing")
            })?;
            let launcher_config = ctx.launcher_config.as_ref().ok_or_else(|| {
                LaunchError::new(LaunchErrorKind::Validation, "launcher_config missing")
            })?;

            // ResolveComponentsStage normally always sets one.
            let client = crate::steam_client::SteamClient::new().map_err(|e| {
                LaunchError::new(
                    LaunchErrorKind::Environment,
                    "failed to initialize steam client",
                )
                .with_source(e)
            })?;
            let child = client
                .internal_legacy_launch_adhoc(
                    app,
                    launch_info,
                    ctx.proton_path.as_deref(),
                    launcher_config,
                    ctx.user_config.as_ref(),
                )
                .await
                .map_err(|e| {
                    if let Some(io_err) = e.downcast_ref::<std::io::Error>() {
                        let dup_info = crate::launch::diagnostics::detect_duplicate_instance(ctx);
                        crate::launch::error::map_io_error(io_err, Some(&dup_info))
                    } else {
                        LaunchError::new(LaunchErrorKind::Process, "failed to spawn adhoc process")
                            .with_source(e)
                    }
                })?;
            ctx.child = Some(child);
        }
        Ok(())
    }
}

/// Spawn-time record, stand-in flag included.
pub fn spawn_record(ctx: &PipelineContext, pid: u32) -> crate::compat::running::RunningGame {
    crate::compat::running::RunningGame::new(
        ctx.app_id,
        ctx.app.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
        pid,
        None,
    )
    .with_stand_in(ctx.stand_in)
}

/// Session account id, low 32 bits.
async fn session_account_id() -> Option<u32> {
    crate::core::config::load_session()
        .await
        .ok()
        .and_then(|s| s.steam_id)
        .map(|id| (id & 0xffff_ffff) as u32)
}

/// Pick the flavour, then apply it.
async fn apply_stand_in(ctx: &mut PipelineContext) -> Result<(), LaunchError> {
    use crate::launch::stand_in_dll::{self as dll, Flavour};
    if !ctx.launcher_config.as_ref().is_some_and(|c| c.aureliaworks) {
        return Ok(());
    }
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        return Ok(());
    }
    let runner = ctx.runner.as_ref().map(|r| r.name().to_string());
    let (Some(runner), Some(spec)) = (runner, ctx.command_spec.as_ref()) else {
        tracing::warn!("aureliaworks is on, but this launch path has no stand-in");
        return Ok(());
    };
    match dll::flavour_for(cfg!(target_os = "macos"), &runner, spec) {
        Some(Flavour::Dll) => apply_stand_in_dll(ctx).await,
        #[cfg(target_os = "linux")]
        Some(Flavour::So) => apply_steamworks_overlay(ctx).await,
        #[cfg(not(target_os = "linux"))]
        Some(Flavour::So) => Ok(()),
        None => {
            tracing::warn!("aureliaworks is on, but runner {runner} has no stand-in");
            Ok(())
        }
    }
}

/// Session log path for the stand-in.
fn stand_in_log_path(ctx: &PipelineContext) -> Option<std::path::PathBuf> {
    ctx.session.as_ref().and_then(|session| {
        let log = session.log_dir.join("steamworks.log");
        std::fs::create_dir_all(&session.log_dir).ok()?;
        Some(log)
    })
}

/// Install the DLL, wire the token.
async fn apply_stand_in_dll(ctx: &mut PipelineContext) -> Result<(), LaunchError> {
    use crate::launch::stand_in_dll as dll;
    let (Some(config), Some(spec)) = (ctx.launcher_config.as_ref(), ctx.command_spec.as_ref())
    else {
        return Ok(());
    };
    let dir = crate::launch::stand_in_lib::configured_client_dir(config).ok_or_else(|| {
        LaunchError::new(
            LaunchErrorKind::Environment,
            "cannot locate the stand-in install directory",
        )
    })?;
    let libs = dll::resolve_wine_libs(&dir)
        .map_err(|e| LaunchError::new(LaunchErrorKind::Dependency, format!("{e:#}")))?;
    let lease = dll::issue_token(ctx.app_id).await.map_err(|e| {
        LaunchError::new(
            LaunchErrorKind::Dependency,
            format!("the stand-in DLL needs the Aurelia daemon: {e:#}"),
        )
    })?;
    let log = stand_in_log_path(ctx);
    let request = dll::Request {
        spec,
        libs: &libs,
        account_id: session_account_id().await,
        log: log.as_deref(),
        lease,
    };
    let (spec, session) = dll::prepare(request).await?;
    tracing::info!(
        win64 = ?libs.win64,
        win32 = ?libs.win32,
        "launching with the stand-in steamclient DLL"
    );
    ctx.steamworks_log = log;
    ctx.command_spec = Some(spec);
    ctx.stand_in_dll = Some(session);
    ctx.stand_in = true;
    Ok(())
}

/// Wrap the command in the overlay.
#[cfg(target_os = "linux")]
async fn apply_steamworks_overlay(ctx: &mut PipelineContext) -> Result<(), LaunchError> {
    use crate::launch::steamworks_overlay as overlay;
    let (Some(config), Some(spec)) = (ctx.launcher_config.as_ref(), ctx.command_spec.as_ref())
    else {
        return Ok(());
    };
    let account_id = session_account_id().await;
    let mut plan = overlay::plan_for(config, spec, ctx.app_id, account_id)?;
    plan.log_path = stand_in_log_path(ctx);
    ctx.steamworks_log = plan.log_path.clone();
    tracing::info!(
        sdk64 = %plan.libs.sdk64.display(),
        "launching with the stand-in steamclient.so"
    );
    ctx.command_spec = Some(overlay::wrap_command(spec, &plan));
    ctx.stand_in = true;
    Ok(())
}

#[cfg(test)]
mod tests;
