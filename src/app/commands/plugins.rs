//! `plugins` command handlers (luxtorpeda, umu-launcher).
//!
//! One generic handler per [`PluginCmd`].

use crate::app::commands::common::*;

use anyhow::Result;
use aurelia::compat::plugins::{Plugin, PluginStatus};

/// Command-side description of an optional plugin.
struct PluginCmd {
    plugin: Plugin,
    /// Name leading a sentence ("Luxtorpeda", "umu-launcher").
    name: &'static str,
    /// Pinning `config game` flag.
    pin_flag: &'static str,
    /// Auto-download hint subject.
    download_subject: &'static str,
    /// Header line for `status`.
    status_header: &'static str,
    /// Optional Linux `status` note.
    linux_note: Option<&'static str>,
    /// JSON key for the enabled flag.
    enabled_key: &'static str,
}

static LUXTORPEDA: PluginCmd = PluginCmd {
    plugin: Plugin::Luxtorpeda,
    name: "Luxtorpeda",
    pin_flag: "--native-engine",
    download_subject: "The client",
    status_header: "Luxtorpeda native-engine plugin:",
    linux_note: Some(
        "engines run outside the Steam Runtime container; if one fails to \
         find system libraries, prefer Proton for that title.",
    ),
    enabled_key: "luxtorpeda_enabled",
};

static UMU: PluginCmd = PluginCmd {
    plugin: Plugin::Umu,
    name: "umu-launcher",
    pin_flag: "--umu",
    download_subject: "umu-launcher",
    status_header: "umu-launcher plugin (Proton via umu):",
    linux_note: None,
    enabled_key: "umu_enabled",
};

/// `<plugin> enable|disable`: flip the master toggle.
async fn plugin_toggle(p: &PluginCmd, enable: bool, json: bool) -> Result<()> {
    let status = p.plugin.set_enabled(enable).await?;

    if json {
        let mut obj = serde_json::Map::new();
        obj.insert(p.enabled_key.to_string(), enable.into());
        print_json(&serde_json::Value::Object(obj));
    } else if enable {
        cli_println!(
            "{} enabled. Pin a game with `aurelia config game <id> {}`.",
            p.name,
            p.pin_flag
        );
        match &status.custom_path {
            Some(path) => cli_println!("Using your configured install at {path} (no download)."),
            None => cli_println!(
                "{} downloads automatically on first use (or run `aurelia {} install`).",
                p.download_subject,
                p.plugin.slug()
            ),
        }
        if !cfg!(target_os = "linux") {
            cli_println!("Note: {} only runs on Linux.", p.plugin.project());
        }
    } else {
        cli_println!(
            "{} disabled. Pinned games fall back to native/Proton launch.",
            p.name
        );
    }
    Ok(())
}

/// `<plugin> install|update`: download latest release.
async fn plugin_install(p: &PluginCmd, json: bool) -> Result<()> {
    p.plugin.check_install().await?;
    if !json {
        cli_println!("Downloading {} ...", p.plugin.project());
    }
    let mut on_progress = byte_progress_printer(json);
    let entry = p.plugin.install(&mut on_progress).await?;
    let installed = p.plugin.installed(None);
    let version = installed.map(|i| i.version).unwrap_or_default();

    if json {
        print_json(&serde_json::json!({
            "status": "installed",
            "version": version,
            "entry": entry,
        }));
    } else {
        cli_println!("\n  Installed {} {version}", p.plugin.project());
        cli_println!("  Entry: {}", entry.display());
    }
    Ok(())
}

/// `<plugin> status`: report plugin state.
async fn plugin_status(p: &PluginCmd, json: bool) -> Result<()> {
    let PluginStatus {
        enabled,
        custom_path,
        installed,
    } = p.plugin.status().await?;

    if json {
        print_json(&serde_json::json!({
            "enabled": enabled,
            "custom_path": custom_path,
            "installed": installed,
            "linux": cfg!(target_os = "linux"),
        }));
        return Ok(());
    }

    cli_println!("{}", p.status_header);
    cli_println!("  Enabled  : {}", enabled);
    match &custom_path {
        Some(path) => cli_println!("  Source   : custom path ({path})"),
        None => cli_println!("  Source   : managed download"),
    }
    match &installed {
        Some(i) => {
            cli_println!("  Installed: {} ({})", i.version, i.entry.display());
        }
        None if custom_path.is_some() => {
            cli_println!("  Installed: NOT FOUND at the configured custom path");
        }
        None => cli_println!(
            "  Installed: no (run `aurelia {} install`)",
            p.plugin.slug()
        ),
    }
    if !cfg!(target_os = "linux") {
        cli_println!("  Note     : {} only runs on Linux.", p.plugin.project());
    } else if let Some(note) = p.linux_note {
        cli_println!("  Note     : {note}");
    }
    Ok(())
}

/// `<plugin> path`: set/show/clear custom path.
async fn plugin_path(p: &PluginCmd, path: Option<String>, clear: bool, json: bool) -> Result<()> {
    if clear {
        p.plugin.set_path(None).await?;
    } else if path.is_some() {
        p.plugin.set_path(path).await?;
    }

    let current = p.plugin.status().await?.custom_path;
    if json {
        print_json(&serde_json::json!({ "custom_path": current }));
    } else {
        match current {
            Some(path) => {
                cli_println!(
                    "Custom {} path: {path} (managed download disabled)",
                    p.plugin.slug()
                )
            }
            None => cli_println!(
                "Custom {} path: (none — using the managed download)",
                p.plugin.slug()
            ),
        }
    }
    Ok(())
}

/// `<plugin> uninstall`: delete the downloaded payload.
async fn plugin_uninstall(p: &PluginCmd, json: bool) -> Result<()> {
    let removed = p.plugin.uninstall()?;
    if json {
        print_json(
            &serde_json::json!({ "status": if removed { "removed" } else { "not_installed" } }),
        );
    } else if removed {
        cli_println!("Removed the {} payload.", p.plugin.project());
    } else {
        cli_println!("{} was not installed.", p.name);
    }
    Ok(())
}

pub(crate) async fn cmd_luxtorpeda_toggle(enable: bool, json: bool) -> Result<()> {
    plugin_toggle(&LUXTORPEDA, enable, json).await
}

pub(crate) async fn cmd_luxtorpeda_install(json: bool) -> Result<()> {
    plugin_install(&LUXTORPEDA, json).await
}

pub(crate) async fn cmd_luxtorpeda_status(json: bool) -> Result<()> {
    plugin_status(&LUXTORPEDA, json).await
}

pub(crate) async fn cmd_luxtorpeda_path(
    path: Option<String>,
    clear: bool,
    json: bool,
) -> Result<()> {
    plugin_path(&LUXTORPEDA, path, clear, json).await
}

pub(crate) async fn cmd_luxtorpeda_uninstall(json: bool) -> Result<()> {
    plugin_uninstall(&LUXTORPEDA, json).await
}

pub(crate) async fn cmd_umu_toggle(enable: bool, json: bool) -> Result<()> {
    plugin_toggle(&UMU, enable, json).await
}

pub(crate) async fn cmd_umu_install(json: bool) -> Result<()> {
    plugin_install(&UMU, json).await
}

pub(crate) async fn cmd_umu_status(json: bool) -> Result<()> {
    plugin_status(&UMU, json).await
}

pub(crate) async fn cmd_umu_path(path: Option<String>, clear: bool, json: bool) -> Result<()> {
    plugin_path(&UMU, path, clear, json).await
}

pub(crate) async fn cmd_umu_uninstall(json: bool) -> Result<()> {
    plugin_uninstall(&UMU, json).await
}
