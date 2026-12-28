//! Everything the `aurelia` command does, as Rust functions.
//!
//! Functions take a request and return typed results. Long ones report progress
//! to a callback. None of them print or need the `aurelia` command.
//!
//! - [`session`][]: log in, restore and check the login
//! - [`library`][]: list, install, update, move, Cloud saves, Workshop, store data
//! - [`launch`][]: play games, join friends, shaders, launch scripts
//! - [`compat`][]: Proton, Steam in Wine, luxtorpeda, umu
//! - [`host`][]: one shared login and stand-in games, without the daemon
//! - [`steam_client`][]: friends, chat, market, inventory and other Steam calls
//! - [`core::config`][]: settings
//! - [`doctor`][]: health checks
//!
//! ```no_run
//! use aurelia::launch::play::{PlayRequest, play};
//! use aurelia::library::install::{InstallEvent, InstallRequest, install};
//! use aurelia::library::listing::{ListRequest, list_games};
//!
//! # async fn example() -> anyhow::Result<()> {
//! // Shares one Steam login; keep while games run.
//! let _host = aurelia::host::start().await?;
//! // Needs a session stored by `aurelia login` or `aurelia::session`.
//! let mut client = aurelia::host::shared_authed_client().await?;
//!
//! let request = ListRequest { installed: true, ..Default::default() };
//! for listed in list_games(&mut client, request).await? {
//!     println!("{} {}", listed.game.app_id, listed.game.name);
//! }
//!
//! let request = InstallRequest { app_id: 480, ..Default::default() };
//! install(&mut client, request, &mut |event| {
//!     if let InstallEvent::Message(text) = event {
//!         println!("{text}");
//!     }
//! })
//! .await?;
//!
//! let request = PlayRequest { app_id: 480, ..Default::default() };
//! play(&mut client, request, std::sync::Arc::new(|event| println!("{event:?}"))).await?;
//! # Ok(())
//! # }
//! ```

#![warn(clippy::print_stdout)]

pub mod compat;
pub mod core;
pub mod doctor;
pub mod host;
pub mod launch;
pub mod library;
pub mod logging;
pub mod session;
pub mod steam_client;
pub mod web;

#[cfg(test)]
mod test_support;
