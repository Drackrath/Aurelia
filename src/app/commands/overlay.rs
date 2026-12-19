//! `overlay`: a launcher's side of the overlay.

use crate::app::commands::common::*;
use crate::app::{daemon, output};

use anyhow::{Result, bail};
use daemon::LauncherCommand;

/// Detaches however the command ends.
struct Attached {
    app_id: u32,
    id: u64,
}

impl Drop for Attached {
    fn drop(&mut self) {
        daemon::detach_launcher(self.app_id, self.id);
    }
}

fn error_line(message: String) {
    print_json_line(&serde_json::json!({ "event": "error", "message": message }));
}

/// Events out, commands in, as NDJSON.
pub(crate) async fn cmd_overlay(app_id: u32) -> Result<()> {
    if !daemon::in_daemon() {
        bail!("overlay events come from the session daemon; it is not running");
    }
    let (id, mut events) = daemon::attach_launcher(app_id);
    let attached = Attached { app_id, id };
    print_json_line(&serde_json::json!({ "event": "ready", "app_id": app_id }));
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(event) => print_json_line(&event),
                None => break,
            },
            line = output::read_line_opt() => {
                let Ok(Some(line)) = line else { break };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_str::<LauncherCommand>(line) {
                    Ok(command) => {
                        if let Err(e) = daemon::launcher_command(app_id, attached.id, &command).await {
                            error_line(format!("{e:#}"));
                        }
                    }
                    Err(e) => error_line(format!("bad command: {e}")),
                }
            }
        }
    }
    print_json_line(&serde_json::json!({ "event": "closed", "app_id": app_id }));
    Ok(())
}
