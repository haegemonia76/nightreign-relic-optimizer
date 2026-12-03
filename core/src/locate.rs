//! Locating the Nightreign install and save files.
//!
//! Steam libraries come from `libraryfolders.vdf` under the default Steam
//! roots (native Linux, Flatpak, Windows). Saves are looked up under every
//! Proton compatdata prefix (app 2622380) and in `%APPDATA%\Nightreign`.
//! Everything is found through an injectable [`Env`], so tests use temp dirs.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Steam app id of Elden Ring Nightreign.
pub const APP_ID: u32 = 2622380;
/// Install folder name under `steamapps/common`.
pub const INSTALL_DIR_NAME: &str = "ELDEN RING NIGHTREIGN";

/// Kind of save file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SaveKind {
    /// `NR0000.sl2`, vanilla save (read-only for this tool).
    Sl2,
    /// `NR0000.co2`, Seamless Co-op save (the writable target).
    Co2,
}

impl SaveKind {
    /// File name of this save kind.
    pub fn file_name(self) -> &'static str {
        match self {
            SaveKind::Sl2 => "NR0000.sl2",
            SaveKind::Co2 => "NR0000.co2",
        }
    }

    fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "sl2" => Some(SaveKind::Sl2),
            "co2" => Some(SaveKind::Co2),
            _ => None,
        }
    }
}

/// A save file found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveCandidate {
    /// Sl2 or Co2.
    pub kind: SaveKind,
    /// Full path of the file.
    pub path: PathBuf,
    /// Steam ID taken from the parent folder name, when it is numeric.
    pub steam_id: Option<u64>,
    /// Last modification time, when available.
    pub modified: Option<SystemTime>,
}

impl SaveCandidate {
    /// Builds a candidate from a user-supplied file path (manual override).
    /// Fails when the file is missing or its extension is not `.sl2`/`.co2`.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, LocateError> {
        let path = path.as_ref();
        let kind = SaveKind::from_path(path).ok_or_else(|| LocateError::NotASave(path.into()))?;
        let meta = fs::metadata(path).map_err(|source| LocateError::Io {
            path: path.into(),
            source,
        })?;
        if !meta.is_file() {
            return Err(LocateError::NotASave(path.into()));
        }
        Ok(SaveCandidate {
            kind,
            path: path.into(),
            steam_id: steam_id_of(path.parent()),
            modified: meta.modified().ok(),
        })
    }
}

/// A validated game installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameInstall {
    /// The `Game` folder (contains `nightreign.exe` and `regulation.bin`).
    pub game_dir: PathBuf,
    /// Path of `regulation.bin`.
    pub regulation: PathBuf,
}

impl GameInstall {
    /// Validates a `Game` folder (manual override or discovered).
    pub fn from_game_dir(dir: impl AsRef<Path>) -> Result<Self, LocateError> {
        let dir = dir.as_ref();
        let regulation = dir.join("regulation.bin");
        if !dir.join("nightreign.exe").is_file() || !regulation.is_file() {
            return Err(LocateError::NotAGameDir(dir.into()));
        }
        Ok(GameInstall {
            game_dir: dir.into(),
            regulation,
        })
    }
}

/// Errors from validating manual overrides.
#[derive(Debug, thiserror::Error)]
pub enum LocateError {
    /// The folder lacks `nightreign.exe` or `regulation.bin`.
    #[error("{0} is not a Nightreign `Game` folder (needs nightreign.exe and regulation.bin)")]
    NotAGameDir(PathBuf),
    /// The path is not a `.sl2`/`.co2` file.
    #[error("{0} is not a .sl2/.co2 save file")]
    NotASave(PathBuf),
    /// Filesystem error.
    #[error("{path}: {source}")]
    Io {
        /// Offending path.
        path: PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
}

/// The environment searched; inject temp dirs in tests.
#[derive(Debug, Clone, Default)]
pub struct Env {
    /// User home directory (Linux Steam roots, Flatpak).
    pub home: Option<PathBuf>,
    /// `%APPDATA%` on Windows (`Nightreign/<steamid>` lives below it).
    pub appdata: Option<PathBuf>,
    /// Windows `Program Files` style directories; `Steam` is looked up in each.
    pub program_files: Vec<PathBuf>,
    /// Extra Steam roots or library folders supplied by the user.
    pub extra_libraries: Vec<PathBuf>,
}

impl Env {
    /// Environment of the running process.
    pub fn from_process() -> Self {
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = var("HOME").or_else(|| var("USERPROFILE"));
        let mut program_files = Vec::new();
        if cfg!(windows) {
            program_files
                .extend(var("ProgramFiles(x86)").or(Some("C:\\Program Files (x86)".into())));
            program_files.extend(var("ProgramFiles"));
        }
        Env {
            home,
            appdata: var("APPDATA"),
            program_files,
            extra_libraries: Vec::new(),
        }
    }

    /// Default Steam root folders (those containing `steamapps`) that exist.
    pub fn steam_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(h) = &self.home {
            for rel in [
                ".local/share/Steam",
                ".steam/steam",
                ".steam/root",
                ".var/app/com.valvesoftware.Steam/.local/share/Steam",
                ".var/app/com.valvesoftware.Steam/.steam/steam",
            ] {
                roots.push(h.join(rel));
            }
        }
        for pf in &self.program_files {
            roots.push(pf.join("Steam"));
        }
        roots.extend(self.extra_libraries.iter().cloned());
        roots.retain(|r| r.is_dir());
        roots
    }

    /// Every distinct Steam library folder (roots plus `libraryfolders.vdf`
    /// entries) that exists on disk.
    pub fn libraries(&self) -> Vec<PathBuf> {
        let mut seen = HashSet::new();
        let mut libs = Vec::new();
        let mut add = |p: PathBuf, libs: &mut Vec<PathBuf>| {
            if p.is_dir() && seen.insert(fs::canonicalize(&p).unwrap_or_else(|_| p.clone())) {
                libs.push(p);
            }
        };
        for root in self.steam_roots() {
            add(root.clone(), &mut libs);
            let vdf = root.join("steamapps").join("libraryfolders.vdf");
            if let Ok(text) = fs::read_to_string(&vdf) {
                for p in parse_library_folders(&text) {
                    add(p, &mut libs);
                }
            }
        }
        libs
    }

    /// Finds the Nightreign install in any library.
    pub fn find_game(&self) -> Option<GameInstall> {
        self.libraries().into_iter().find_map(|lib| {
            GameInstall::from_game_dir(
                lib.join("steamapps/common")
                    .join(INSTALL_DIR_NAME)
                    .join("Game"),
            )
            .ok()
        })
    }

    /// Directories that directly contain per-Steam-ID save folders.
    pub fn save_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(a) = &self.appdata {
            roots.push(a.join("Nightreign"));
        }
        for lib in self.libraries() {
            roots.push(
                lib.join("steamapps/compatdata")
                    .join(APP_ID.to_string())
                    .join("pfx/drive_c/users/steamuser/AppData/Roaming/Nightreign"),
            );
        }
        roots
    }

    /// All save candidates (every Steam ID folder, both extensions), newest first.
    pub fn find_saves(&self) -> Vec<SaveCandidate> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for root in self.save_roots() {
            let Ok(entries) = fs::read_dir(&root) else {
                continue;
            };
            for entry in entries.flatten() {
                let dir = entry.path();
                if !dir.is_dir() || steam_id_of(Some(&dir)).is_none() {
                    continue;
                }
                for kind in [SaveKind::Sl2, SaveKind::Co2] {
                    let path = dir.join(kind.file_name());
                    let Ok(meta) = fs::metadata(&path) else {
                        continue;
                    };
                    if !meta.is_file() {
                        continue;
                    }
                    if !seen.insert(fs::canonicalize(&path).unwrap_or_else(|_| path.clone())) {
                        continue;
                    }
                    out.push(SaveCandidate {
                        kind,
                        path,
                        steam_id: steam_id_of(Some(&dir)),
                        modified: meta.modified().ok(),
                    });
                }
            }
        }
        out.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.steam_id.cmp(&b.steam_id))
                .then_with(|| a.kind.cmp(&b.kind))
                .then_with(|| a.path.cmp(&b.path))
        });
        out
    }
}

fn steam_id_of(dir: Option<&Path>) -> Option<u64> {
    let name = dir?.file_name()?.to_str()?;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    name.parse().ok()
}

/// Everything found, with optional manual overrides applied.
#[derive(Debug, Clone, Default)]
pub struct Located {
    /// The install, if found or overridden.
    pub game: Option<GameInstall>,
    /// All save candidates. A manual save override is placed first.
    pub saves: Vec<SaveCandidate>,
}

/// Manual overrides from the user.
#[derive(Debug, Clone, Default)]
pub struct Overrides {
    /// `Game` folder to use instead of discovery.
    pub game_dir: Option<PathBuf>,
    /// Save file to offer first (in addition to discovered ones).
    pub save_file: Option<PathBuf>,
}

/// Runs discovery on `env` and applies `overrides`. Invalid overrides are errors.
pub fn locate(env: &Env, overrides: &Overrides) -> Result<Located, LocateError> {
    let game = match &overrides.game_dir {
        Some(d) => Some(GameInstall::from_game_dir(d)?),
        None => env.find_game(),
    };
    let mut saves = env.find_saves();
    if let Some(p) = &overrides.save_file {
        let manual = SaveCandidate::from_path(p)?;
        saves.retain(|s| s.path != manual.path);
        saves.insert(0, manual);
    }
    Ok(Located { game, saves })
}

/// Extracts library paths from `libraryfolders.vdf` text. Handles the modern
/// format (`"path"` keys) and the legacy one (`"1" "/path"`).
pub fn parse_library_folders(text: &str) -> Vec<PathBuf> {
    let toks = vdf_tokens(text);
    let mut out = Vec::new();
    let (mut i, mut depth) = (0, 0usize);
    while i < toks.len() {
        match (&toks[i], toks.get(i + 1)) {
            (Tok::Str(k), Some(Tok::Str(v))) => {
                // Legacy numeric keys only count directly under the root block.
                let legacy = depth == 1 && !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit());
                if (k.eq_ignore_ascii_case("path") || legacy) && !v.is_empty() {
                    out.push(PathBuf::from(v));
                }
                i += 2;
            }
            (Tok::Open, _) => {
                depth += 1;
                i += 1;
            }
            (Tok::Close, _) => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

#[derive(Debug)]
enum Tok {
    Str(String),
    Open,
    Close,
}

fn vdf_tokens(text: &str) -> Vec<Tok> {
    let mut toks = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => toks.push(Tok::Open),
            '}' => toks.push(Tok::Close),
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some(o) => s.push(o),
                            None => break,
                        },
                        o => s.push(o),
                    }
                }
                toks.push(Tok::Str(s));
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    toks
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn touch(p: &Path, content: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    fn game_files(lib: &Path) -> PathBuf {
        let g = lib
            .join("steamapps/common")
            .join(INSTALL_DIR_NAME)
            .join("Game");
        touch(&g.join("nightreign.exe"), "");
        touch(&g.join("regulation.bin"), "");
        g
    }

    fn proton_root(lib: &Path) -> PathBuf {
        lib.join(
            "steamapps/compatdata/2622380/pfx/drive_c/users/steamuser/AppData/Roaming/Nightreign",
        )
    }

    #[test]
    fn parses_modern_and_legacy_vdf() {
        let modern = r#""libraryfolders"
{
    "0" { "path" "/home/u/.local/share/Steam" "label" "" "apps" { "2622380" "123" } }
    "1" { "path" "D:\\SteamLibrary" "apps" { } }
}"#;
        let p = parse_library_folders(modern);
        assert_eq!(
            p,
            vec![
                PathBuf::from("/home/u/.local/share/Steam"),
                PathBuf::from("D:\\SteamLibrary")
            ]
        );
        let legacy = "\"LibraryFolders\"\n{\n\t\"TimeNextStatsReport\"\t\"1\"\n\t\"1\"\t\"/mnt/games/SteamLibrary\"\n}";
        assert_eq!(
            parse_library_folders(legacy),
            vec![PathBuf::from("/mnt/games/SteamLibrary")]
        );
    }

    #[test]
    fn linux_layout_lists_all_ids_and_kinds_across_libraries() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let lib2 = t.path().join("games/SteamLibrary");
        let root = home.join(".local/share/Steam");
        touch(
            &root.join("steamapps/libraryfolders.vdf"),
            &format!(
                "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} }}",
                root.display(),
                lib2.display()
            ),
        );
        game_files(&lib2);
        touch(&proton_root(&lib2).join("111/NR0000.sl2"), "a");
        touch(&proton_root(&lib2).join("111/NR0000.co2"), "b");
        touch(&proton_root(&lib2).join("222/NR0000.sl2"), "c");
        touch(&proton_root(&lib2).join("222/NR0000.sl2.bak"), "x");
        touch(&proton_root(&lib2).join("notanid/NR0000.sl2"), "x");
        touch(&proton_root(&root).join("333/NR0000.co2"), "d");

        let env = Env {
            home: Some(home),
            ..Env::default()
        };
        assert_eq!(env.libraries().len(), 2, "duplicate root/vdf entry deduped");
        let found = locate(&env, &Overrides::default()).unwrap();
        assert_eq!(
            found.game.unwrap().game_dir,
            lib2.join("steamapps/common")
                .join(INSTALL_DIR_NAME)
                .join("Game")
        );
        let mut got: Vec<_> = found
            .saves
            .iter()
            .map(|s| (s.steam_id.unwrap(), s.kind))
            .collect();
        got.sort();
        let mut want = vec![
            (111, SaveKind::Sl2),
            (111, SaveKind::Co2),
            (222, SaveKind::Sl2),
            (333, SaveKind::Co2),
        ];
        want.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn flatpak_root_is_searched() {
        let t = tempfile::tempdir().unwrap();
        let root = t
            .path()
            .join(".var/app/com.valvesoftware.Steam/.local/share/Steam");
        game_files(&root);
        touch(&proton_root(&root).join("42/NR0000.co2"), "z");
        let env = Env {
            home: Some(t.path().into()),
            ..Env::default()
        };
        assert!(env.find_game().is_some());
        let s = env.find_saves();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].steam_id, Some(42));
        assert_eq!(s[0].kind, SaveKind::Co2);
    }

    #[test]
    fn windows_layout() {
        let t = tempfile::tempdir().unwrap();
        let appdata = t.path().join("AppData/Roaming");
        let pf = t.path().join("Program Files (x86)");
        game_files(&pf.join("Steam"));
        touch(&appdata.join("Nightreign/7656/NR0000.sl2"), "a");
        touch(&appdata.join("Nightreign/7656/NR0000.co2"), "b");
        touch(&appdata.join("Nightreign/8888/NR0000.co2"), "c");
        let env = Env {
            appdata: Some(appdata),
            program_files: vec![pf.clone()],
            ..Env::default()
        };
        let found = locate(&env, &Overrides::default()).unwrap();
        assert_eq!(found.saves.len(), 3);
        assert!(found.game.unwrap().game_dir.starts_with(&pf));
    }

    #[test]
    fn incomplete_install_is_rejected() {
        let t = tempfile::tempdir().unwrap();
        let g = t.path().join("Game");
        touch(&g.join("nightreign.exe"), "");
        assert!(matches!(
            GameInstall::from_game_dir(&g),
            Err(LocateError::NotAGameDir(_))
        ));
    }

    #[test]
    fn newest_first_and_manual_override() {
        let t = tempfile::tempdir().unwrap();
        let appdata = t.path().join("a");
        let old = appdata.join("Nightreign/1/NR0000.sl2");
        let new = appdata.join("Nightreign/2/NR0000.co2");
        touch(&old, "o");
        touch(&new, "n");
        let f = fs::File::options().write(true).open(&old).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        let env = Env {
            appdata: Some(appdata),
            ..Env::default()
        };
        let saves = env.find_saves();
        assert_eq!(saves[0].path, new);
        assert_eq!(saves[1].path, old);

        let manual = t.path().join("elsewhere/99/NR0000.sl2");
        touch(&manual, "m");
        let found = locate(
            &env,
            &Overrides {
                save_file: Some(manual.clone()),
                ..Overrides::default()
            },
        )
        .unwrap();
        assert_eq!(found.saves[0].path, manual);
        assert_eq!(found.saves[0].steam_id, Some(99));
        assert_eq!(found.saves.len(), 3);

        let bad = t.path().join("x.txt");
        touch(&bad, "");
        assert!(SaveCandidate::from_path(&bad).is_err());
    }

    #[test]
    fn real_machine() {
        if std::env::var_os("NR_LOCATE_REAL").is_none() {
            return;
        }
        let found = locate(&Env::from_process(), &Overrides::default()).unwrap();
        eprintln!("game: {:?}", found.game);
        for s in &found.saves {
            eprintln!("save: {s:?}");
        }
    }
}
