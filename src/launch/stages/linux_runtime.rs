use std::collections::HashMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;

use crate::launch::linux_runtime::libraries_for;
use crate::launch::linux_runtime::{self, ContainerEnv, Located, Pick, Runtime, RuntimeChoice};
use crate::launch::{
    context::PipelineContext,
    error::{LaunchError, LaunchErrorKind},
    pipeline::PipelineStage,
};
use crate::steam_client::LaunchTarget;

/// Picks a native game's runtime.
pub struct ResolveLinuxRuntimeStage;

/// Wraps the command in it.
pub struct ApplyLinuxRuntimeStage;

/// This game's per-game choice.
fn choice(ctx: &PipelineContext) -> RuntimeChoice {
    ctx.launcher_config
        .as_ref()
        .and_then(|c| c.game_configs.get(&ctx.app_id))
        .map(|g| g.linux_runtime)
        .unwrap_or_default()
}

/// Global switch, default on.
fn enabled(ctx: &PipelineContext) -> bool {
    ctx.launcher_config.as_ref().is_none_or(|c| c.linux_runtime)
}

/// Launches that bring their own setup.
fn skipped(ctx: &PipelineContext) -> bool {
    !cfg!(target_os = "linux") || ctx.use_umu
}

/// Routed through the luxtorpeda plugin.
fn luxtorpeda(ctx: &PipelineContext) -> bool {
    ctx.runner
        .as_ref()
        .is_some_and(|r| r.name() == "Luxtorpeda")
}

/// Tell the caller it runs uncontained.
fn report_host(ctx: &PipelineContext, reason: &'static str) {
    tracing::info!(
        "running on the host: {}",
        linux_runtime::host_reason_text(reason)
    );
    if let Some(report) = &ctx.on_runtime_event {
        report(linux_runtime::RuntimeEvent::Host { reason });
    }
}

/// Find `runtime`, or explain why not.
fn find(
    runtime: Runtime,
    explicit: bool,
    libraries: &[PathBuf],
) -> Result<Option<Located>, LaunchError> {
    match linux_runtime::locate_all(runtime, libraries) {
        Ok(located) => Ok(Some(located)),
        Err(missing) if explicit => Err(LaunchError::new(
            LaunchErrorKind::Runner,
            format!(
                "{} is not installed; install it with `aurelia install {}`, or pick another \
                 runtime with `aurelia config game <app> --linux-runtime`",
                missing.display_name(),
                missing.app_id()
            ),
        )),
        Err(missing) => {
            tracing::warn!(
                "{} is not installed; running without the {} container",
                missing.display_name(),
                runtime.name()
            );
            Ok(None)
        }
    }
}

#[async_trait]
impl PipelineStage for ResolveLinuxRuntimeStage {
    fn name(&self) -> &str {
        "ResolveLinuxRuntime"
    }

    async fn execute(&self, ctx: &mut PipelineContext) -> std::result::Result<(), LaunchError> {
        let native = ctx
            .launch_info
            .as_ref()
            .is_some_and(|i| i.target == LaunchTarget::NativeLinux);
        if !native || skipped(ctx) || luxtorpeda(ctx) {
            return Ok(());
        }
        let choice = choice(ctx);
        let pick = linux_runtime::native_pick(choice, enabled(ctx), ctx.app_id).await;
        let Pick::Container(runtime) = pick else {
            return Ok(());
        };
        let libraries = libraries_for(runtime).await;
        ctx.linux_runtime = find(runtime, choice != RuntimeChoice::Auto, &libraries)?;
        if ctx.linux_runtime.is_none() {
            report_host(ctx, "not-installed");
        }
        Ok(())
    }
}

/// Runtime a compat tool's toolmanifest requires.
///
/// `Err(Some(_))`: a Wine launch left uncontained.
async fn tool_runtime(ctx: &PipelineContext) -> Result<(Runtime, PathBuf), Option<&'static str>> {
    let spec = ctx.command_spec.as_ref().ok_or(None)?;
    if luxtorpeda(ctx) {
        if !enabled(ctx) || choice(ctx) == RuntimeChoice::None {
            return Err(None);
        }
        let root = tool_root(&spec.program).ok_or(None)?;
        let runtime = linux_runtime::proton_runtime(&root).ok_or(None)?;
        return Ok((runtime, root));
    }
    let windows = ctx
        .launch_info
        .as_ref()
        .is_some_and(|i| i.target == LaunchTarget::WindowsProton);
    // In-Wine Steam uses the master prefix.
    let launcher = ctx.launcher_config.as_ref().ok_or(None)?;
    let (mode, _) = crate::launch::runners::wine_tkg::steam_mode::resolve_steam_mode_for(
        ctx.user_config.as_ref(),
        launcher,
        ctx.steam_enabled,
    );
    if mode == crate::launch::runners::wine_tkg::steam_mode::SteamMode::InWineSteam {
        return Err(None);
    }
    // Only Wine launches get a reason.
    let host = |reason| Err(windows.then_some(reason));
    if !enabled(ctx) || choice(ctx) == RuntimeChoice::None {
        return host("disabled");
    }
    if spec.program.file_name().is_none_or(|n| n != "proton") {
        return host("runner-not-proton");
    }
    let Some(root) = spec.program.parent().map(std::path::Path::to_path_buf) else {
        return host("no-toolmanifest");
    };
    match linux_runtime::proton_runtime(&root) {
        Some(runtime) => Ok((runtime, root)),
        None => host("no-toolmanifest"),
    }
}

/// Nearest folder holding a toolmanifest.
fn tool_root(program: &std::path::Path) -> Option<PathBuf> {
    program
        .ancestors()
        .skip(1)
        .find(|dir| dir.join("toolmanifest.vdf").is_file())
        .map(std::path::Path::to_path_buf)
}

/// Container exits with the tool; wait.
fn wait_for_proton(spec: &mut crate::launch::runners::CommandSpec) {
    if let Some(verb) = spec.args.first_mut()
        && verb == "run"
    {
        *verb = "waitforexitandrun".to_string();
    }
}

/// The first Steam root on disk.
fn steam_root() -> Option<PathBuf> {
    crate::library::steam_root_candidates()
        .into_iter()
        .find(|r| r.join("steamapps").is_dir())
}

#[async_trait]
impl PipelineStage for ApplyLinuxRuntimeStage {
    fn name(&self) -> &str {
        "ApplyLinuxRuntime"
    }

    async fn execute(&self, ctx: &mut PipelineContext) -> std::result::Result<(), LaunchError> {
        if skipped(ctx) || ctx.command_spec.is_none() {
            return Ok(());
        }
        let libraries = crate::library::library_roots_holding(|libraries| {
            let dir = ctx
                .app
                .as_ref()
                .and_then(|a| a.install_path.as_deref())
                .map(Path::new);
            dir.is_none_or(|dir| libraries.iter().any(|l| dir.starts_with(l)))
        })
        .await;
        let (located, extra_tools) = match ctx.linux_runtime.clone() {
            Some(located) => (located, Vec::new()),
            None => match tool_runtime(ctx).await {
                Ok((runtime, root)) => match find(runtime, false, &libraries_for(runtime).await)? {
                    Some(located) => (located, vec![root]),
                    None => {
                        report_host(ctx, "not-installed");
                        return Ok(());
                    }
                },
                Err(reason) => {
                    if let Some(reason) = reason {
                        report_host(ctx, reason);
                    }
                    return Ok(());
                }
            },
        };
        let env = ContainerEnv {
            app_id: ctx.app_id,
            install_dir: ctx
                .app
                .as_ref()
                .and_then(|a| a.install_path.as_ref().map(PathBuf::from)),
            libraries,
            extra_tools,
            steam_root: steam_root(),
        };
        let spec = ctx.command_spec.as_mut().expect("checked above");
        if !env.extra_tools.is_empty() {
            wait_for_proton(spec);
        }
        linux_runtime::wrap(spec, &located, &env);

        tracing::info!("Running in {}", located.runtime.display_name());
        if let Some(report) = &ctx.on_runtime_event {
            report(linux_runtime::RuntimeEvent::Applied(located.runtime));
        }
        let metadata = HashMap::from([
            ("runtime".to_string(), located.runtime.name().to_string()),
            (
                "entry_point".to_string(),
                located.entry_point.to_string_lossy().into_owned(),
            ),
        ]);
        ctx.log_info(
            "linux_runtime_applied",
            format!("Running in {}", located.runtime.display_name()),
            Some("ApplyLinuxRuntime".to_string()),
            metadata,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
