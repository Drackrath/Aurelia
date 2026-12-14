use std::collections::HashMap;
use std::path::Path;

use async_trait::async_trait;

use crate::core::nixos;
use crate::launch::runners::CommandSpec;
use crate::launch::{
    context::PipelineContext,
    error::{LaunchError, LaunchErrorKind},
    pipeline::PipelineStage,
};

/// Runs the launch through `steam-run`.
pub struct HostFhsStage;

/// Prefix `spec` with `wrapper`.
fn wrap(spec: &mut CommandSpec, wrapper: &Path) {
    let program = std::mem::replace(&mut spec.program, wrapper.to_path_buf());
    spec.args.insert(0, program.to_string_lossy().into_owned());
}

#[async_trait]
impl PipelineStage for HostFhsStage {
    fn name(&self) -> &str {
        "HostFhs"
    }

    async fn execute(&self, ctx: &mut PipelineContext) -> std::result::Result<(), LaunchError> {
        // Nixpkgs' umu brings its own.
        if ctx.use_umu || !nixos::needs_fhs() {
            return Ok(());
        }
        let Some(spec) = ctx.command_spec.as_mut() else {
            return Ok(());
        };
        let wrapper = nixos::steam_run()
            .ok_or_else(|| LaunchError::new(LaunchErrorKind::Runner, nixos::NO_STEAM_RUN))?;
        wrap(spec, &wrapper);

        tracing::info!("NixOS: running through {}", wrapper.display());
        let metadata = HashMap::from([(
            "wrapper".to_string(),
            wrapper.to_string_lossy().into_owned(),
        )]);
        ctx.log_info(
            "host_fhs_applied",
            format!("Running through {}", wrapper.display()),
            Some("HostFhs".to_string()),
            metadata,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
