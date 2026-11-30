use std::collections::HashMap;
use std::path::PathBuf;

use async_trait::async_trait;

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
        let libraries = crate::library::all_library_roots().await;
        ctx.linux_runtime = find(runtime, choice != RuntimeChoice::Auto, &libraries)?;
        Ok(())
    }
}

/// Runtime a compat tool's toolmanifest requires.
async fn tool_runtime(ctx: &PipelineContext) -> Option<(Runtime, PathBuf)> {
    if !enabled(ctx) || choice(ctx) == RuntimeChoice::None {
        return None;
    }
    let spec = ctx.command_spec.as_ref()?;
    if luxtorpeda(ctx) {
        let root = tool_root(&spec.program)?;
        let runtime = linux_runtime::proton_runtime(&root)?;
        return Some((runtime, root));
    }
    if spec.program.file_name().is_none_or(|n| n != "proton") {
        return None;
    }
    // In-Wine Steam uses the master prefix.
    let launcher = ctx.launcher_config.as_ref()?;
    let (mode, _) = crate::launch::runners::wine_tkg::steam_mode::resolve_steam_mode_for(
        ctx.user_config.as_ref(),
        launcher,
        ctx.steam_enabled,
    );
    if mode == crate::launch::runners::wine_tkg::steam_mode::SteamMode::InWineRuntime {
        return None;
    }
    let root = spec.program.parent()?.to_path_buf();
    let runtime = linux_runtime::proton_runtime(&root)?;
    Some((runtime, root))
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
        let libraries = crate::library::all_library_roots().await;
        let (located, extra_tools) = match ctx.linux_runtime.clone() {
            Some(located) => (located, Vec::new()),
            None => match tool_runtime(ctx).await {
                Some((runtime, root)) => match find(runtime, false, &libraries)? {
                    Some(located) => (located, vec![root]),
                    None => return Ok(()),
                },
                None => return Ok(()),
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
