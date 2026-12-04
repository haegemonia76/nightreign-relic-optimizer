//! Local app: loads the player's save and game data, optimises relic builds
//! and serves a loopback-only web UI.
//!
//! - [`api`]: handler logic as plain functions over [`api::AppState`].
//! - [`loadouts_api`]: read-only view of the vessels and presets a save holds.
//! - [`server`]: the loopback HTTP layer and request guards.
//! - [`weights_api`]: weight contributions and the user override file.
//! - [`cli`]: command-line flags and startup.
//! - [`session`], [`testpresets`]: terminal-only subcommands (no server).

pub mod api;
pub mod cli;
pub mod eac;
pub mod loadouts_api;
pub mod mod_api;
pub mod modlink;
pub mod probe_api;
pub mod screen_api;
pub mod server;
pub mod session;
pub mod testpresets;
pub mod weights_api;
