//! Per-effect stacking overrides, keyed by `AttachEffectParam` id (ADR 0011).
//!
//! Data, not code: the shipped table is `data/stacking.toml`, embedded at build
//! time, with an optional user file in the same format merged on top (entries
//! win per effect id), like the weights (see [`crate::weights`]).
//!
//! ```toml
//! version = 1
//! [effects]
//! 7012200 = { mode = "once", source = "measured", comment = "ids and numbers only" }
//! ```
//!
//! * `mode`: [`StackMode::Once`] counts once per effect id, [`StackMode::Add`]
//!   adds every copy (overriding the exclusivity and single-hero heuristic of
//!   [`crate::optimise::StackGroup`]), [`StackMode::Multiply`] multiplies the
//!   copies (see the scoring rule in [`crate::optimise`]).
//! * `source`: free text, `measured` for in-game measurements of the
//!   maintainer, `research` for community compilations that are not measured.
//!   The user file may omit it (stored as `user`).
//! * `comment`: optional, ids and numbers only (no game text).

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use serde::Deserialize;

/// Table shipped with the application.
pub const BASE_TOML: &str = include_str!("../data/stacking.toml");

const SUPPORTED_VERSION: u32 = 1;

/// How copies of one effect id combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StackMode {
    /// Count once per effect id: a second copy adds nothing.
    Once,
    /// Every copy adds.
    Add,
    /// Copies multiply (product of their rate factors).
    Multiply,
}

impl StackMode {
    /// Lower-case name, as in the data file and the build JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            StackMode::Once => "once",
            StackMode::Add => "add",
            StackMode::Multiply => "multiply",
        }
    }
}

/// One table entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackEntry {
    /// How copies combine.
    pub mode: StackMode,
    /// `measured`, `research`, `user` or a short citation.
    pub source: String,
    /// Optional note (ids and numbers only).
    pub comment: Option<String>,
}

/// Fatal problem loading a table.
#[derive(Debug, thiserror::Error)]
pub enum StackingError {
    /// TOML syntax or schema error.
    #[error("{source_name}: {message}")]
    Parse {
        /// Which input failed ("base" or "override").
        source_name: &'static str,
        /// Parser message (with location).
        message: String,
    },
    /// `version` is not supported.
    #[error("{source_name}: unsupported stacking table version {found}")]
    Version {
        /// Which input failed.
        source_name: &'static str,
        /// Version found.
        found: u32,
    },
    /// An `[effects]` key is not an effect id.
    #[error("{source_name}: `{key}` is not an effect id")]
    BadId {
        /// Which input failed.
        source_name: &'static str,
        /// The key.
        key: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    mode: StackMode,
    source: Option<String>,
    comment: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    version: Option<u32>,
    #[serde(default)]
    effects: BTreeMap<String, RawEntry>,
}

/// Stack mode per effect id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StackTable {
    entries: HashMap<u32, StackEntry>,
}

impl StackTable {
    /// The shipped table, parsed once.
    ///
    /// # Panics
    /// Never in a released build: the file is checked by the unit tests.
    pub fn builtin() -> &'static StackTable {
        static TABLE: LazyLock<StackTable> = LazyLock::new(|| {
            StackTable::load(BASE_TOML, None).expect("the shipped stacking table is valid")
        });
        &TABLE
    }

    /// Loads `base` and merges `user_override` on top (override wins per id).
    pub fn load(base: &str, user_override: Option<&str>) -> Result<Self, StackingError> {
        let mut table = StackTable::default();
        table.merge(base, "base")?;
        if let Some(text) = user_override {
            table.merge(text, "override")?;
        }
        Ok(table)
    }

    fn merge(&mut self, text: &str, source_name: &'static str) -> Result<(), StackingError> {
        let raw: RawFile = toml::from_str(text).map_err(|e| StackingError::Parse {
            source_name,
            message: e.to_string(),
        })?;
        if let Some(found) = raw.version.filter(|v| *v != SUPPORTED_VERSION) {
            return Err(StackingError::Version { source_name, found });
        }
        let default_source = if source_name == "override" {
            "user"
        } else {
            "base"
        };
        let mut parsed = Vec::new();
        for (key, e) in raw.effects {
            let id: u32 = key.trim().parse().map_err(|_| StackingError::BadId {
                source_name,
                key: key.clone(),
            })?;
            parsed.push((
                id,
                StackEntry {
                    mode: e.mode,
                    source: e.source.unwrap_or_else(|| default_source.to_owned()),
                    comment: e.comment,
                },
            ));
        }
        self.entries.extend(parsed);
        Ok(())
    }

    /// The entry of an effect id.
    pub fn get(&self, effect_id: i32) -> Option<&StackEntry> {
        u32::try_from(effect_id)
            .ok()
            .and_then(|id| self.entries.get(&id))
    }

    /// The mode of an effect id, `None` when the table has no entry for it.
    pub fn mode(&self, effect_id: i32) -> Option<StackMode> {
        self.get(effect_id).map(|e| e.mode)
    }

    /// Every entry, ascending by effect id.
    pub fn entries(&self) -> Vec<(u32, &StackEntry)> {
        let mut v: Vec<_> = self.entries.iter().map(|(k, e)| (*k, e)).collect();
        v.sort_by_key(|(k, _)| *k);
        v
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the table has no entry.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_table_parses_and_carries_the_measured_entries() {
        let t = StackTable::builtin();
        let measured = |id: i32| {
            let e = t.get(id).expect("entry");
            assert_eq!(e.source, "measured", "{id}");
            e.mode
        };
        assert_eq!(measured(7012200), StackMode::Once);
        assert_eq!(measured(7001100), StackMode::Add);
        assert_eq!(measured(7001402), StackMode::Multiply);
        assert_eq!(measured(6851300), StackMode::Add);
        // Every other entry is research and carries a recognised source.
        for (id, e) in t.entries() {
            assert!(e.source == "measured" || e.source == "research", "{id}");
        }
        assert!(t.len() > 100);
    }

    #[test]
    fn override_wins_per_id_and_defaults_its_source() {
        let base = "version = 1\n[effects]\n1 = { mode = \"once\", source = \"measured\" }\n2 = { mode = \"add\", source = \"research\" }\n";
        let user = "[effects]\n1 = { mode = \"multiply\" }\n3 = { mode = \"once\", source = \"x\", comment = \"c\" }\n";
        let t = StackTable::load(base, Some(user)).unwrap();
        assert_eq!(t.mode(1), Some(StackMode::Multiply));
        assert_eq!(t.get(1).unwrap().source, "user");
        assert_eq!(t.mode(2), Some(StackMode::Add));
        assert_eq!(t.get(3).unwrap().comment.as_deref(), Some("c"));
        assert_eq!(t.mode(4), None);
        assert_eq!(t.mode(-1), None);
    }

    #[test]
    fn broken_tables_are_refused() {
        assert!(StackTable::load("version = 2\n", None).is_err());
        assert!(StackTable::load("[effects]\nx = { mode = \"once\" }\n", None).is_err());
        assert!(StackTable::load("[effects]\n1 = { mode = \"twice\" }\n", None).is_err());
        assert!(StackTable::load("[effects]\n1 = { mode = \"once\", bogus = 1 }\n", None).is_err());
        assert!(StackTable::load("version = 1\n", Some("[effects")).is_err());
    }
}
