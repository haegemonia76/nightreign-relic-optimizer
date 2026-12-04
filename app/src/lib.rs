//! Local app: loads the player's save and game data, optimises relic builds
//! and serves a loopback-only web UI.
//!
//! - [`api`]: handler logic as plain functions over [`api::AppState`].
//! - [`applog`]: the app's log file, `nr-app.log`.
//! - [`loadouts_api`]: read-only view of the vessels and presets a save holds.
//! - [`server`]: the loopback HTTP layer and request guards.
//! - [`ttl`]: the short-lived cache of the process-list checks.
//! - [`targets_api`]: the Nightlord targets a Damage build can be tuned to.
//! - [`weights_api`]: weight contributions and the user override file.
//! - [`cli`]: command-line flags and startup.
//! - [`session`], [`testpresets`]: terminal-only subcommands (no server).

pub mod ack;
pub mod api;
pub mod applog;
pub mod cli;
pub mod eac;
pub mod loadouts_api;
pub mod mod_api;
pub mod modlink;
pub mod probe_api;
pub mod screen_api;
pub mod server;
pub mod session;
pub mod targets_api;
pub mod testpresets;
pub mod ttl;
pub mod weights_api;
