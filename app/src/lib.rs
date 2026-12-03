//! Local app: loads the player's save and game data, optimises relic builds
//! and serves a loopback-only web UI.
//!
//! - [`api`]: handler logic as plain functions over [`api::AppState`].
//! - [`server`]: the loopback HTTP layer and request guards.
//! - [`cli`]: command-line flags and startup.

pub mod api;
pub mod cli;
pub mod server;
