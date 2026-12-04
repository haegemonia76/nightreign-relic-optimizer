//! Command-line flags and startup of the local app.

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use nr_core::locate::{self, Env, Overrides};
use nr_core::save::apply::{GameProbe, SystemProbe};
use nr_core::weights::{BASE_TOML, WeightProfile};

use crate::api::{AppState, GameData, WeightsInfo};
use crate::server::LocalServer;

/// Port used when `--port` is not given.
pub const DEFAULT_PORT: u16 = 7878;

/// Usage text printed by `--help`.
pub const USAGE: &str = "\
nr-app: local Nightreign relic optimizer (serves a web UI on 127.0.0.1 only)

Usage: nr-app [--port N] [--game-dir DIR] [--save FILE] [--weights FILE] [--no-open]

  --port N        port to listen on, 127.0.0.1 only (default 7878)
  --game-dir DIR  the `Game` folder of the install (default: auto-detect)
  --save FILE     a NR0000.sl2 / NR0000.co2 file to offer first
  --weights FILE  the weight override file to read and edit
                  (default: nr-optimizer/weights.toml in the config directory)
  --no-open       do not open the browser
  -h, --help      show this text
";

/// Parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// Listening port.
    pub port: u16,
    /// `--game-dir`.
    pub game_dir: Option<PathBuf>,
    /// `--save`.
    pub save: Option<PathBuf>,
    /// `--weights`.
    pub weights: Option<PathBuf>,
    /// `--no-open`.
    pub no_open: bool,
    /// `--help` was requested.
    pub help: bool,
}

impl Args {
    /// Parses the arguments after the program name. Accepts `--flag value`
    /// and `--flag=value`.
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Args, String> {
        let mut out = Args {
            port: DEFAULT_PORT,
            game_dir: None,
            save: None,
            weights: None,
            no_open: false,
            help: false,
        };
        let mut it = args.into_iter();
        while let Some(arg) = it.next() {
            let (flag, inline) = match arg.split_once('=') {
                Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
                _ => (arg, None),
            };
            let mut value = |name: &str| {
                inline
                    .clone()
                    .or_else(|| it.next())
                    .ok_or_else(|| format!("{name} needs a value"))
            };
            match flag.as_str() {
                "--port" => {
                    let v = value("--port")?;
                    out.port = v.parse().map_err(|_| format!("invalid port `{v}`"))?;
                }
                "--game-dir" => out.game_dir = Some(value("--game-dir")?.into()),
                "--save" => out.save = Some(value("--save")?.into()),
                "--weights" => out.weights = Some(value("--weights")?.into()),
                "--no-open" => out.no_open = true,
                "-h" | "--help" => out.help = true,
                other => return Err(format!("unknown argument `{other}`\n\n{USAGE}")),
            }
        }
        Ok(out)
    }
}

/// `<config dir>/nr-optimizer/weights.toml`, when a config dir can be found.
pub fn user_weights_path(env: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    let base = if cfg!(windows) {
        env("APPDATA")
    } else {
        env("XDG_CONFIG_HOME")
            .filter(|p| p.is_absolute())
            .or_else(|| env("HOME").map(|h| h.join(".config")))
    }?;
    Some(base.join("nr-optimizer").join("weights.toml"))
}

/// Loads the base weights and merges the user file, when it exists. A broken
/// user file is reported in the returned info and the base profile is used.
pub fn load_weights(
    known: Option<&HashSet<u32>>,
    path: Option<PathBuf>,
) -> (WeightProfile, WeightsInfo) {
    let mut info = WeightsInfo {
        path: path.clone(),
        ..WeightsInfo::default()
    };
    let user = path
        .as_deref()
        .and_then(|p| match std::fs::read_to_string(p) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                info.error = Some(format!("cannot read {}: {e}", p.display()));
                None
            }
        });
    if let Some(text) = &user {
        match WeightProfile::load(BASE_TOML, Some(text), known) {
            Ok((profile, warnings)) => {
                info.user_file_loaded = true;
                info.warnings = warnings.len();
                return (profile, info);
            }
            Err(e) => info.error = Some(format!("ignoring the weights file: {e}")),
        }
    }
    let (profile, warnings) =
        WeightProfile::builtin(known).expect("the shipped base weights are valid");
    info.warnings = warnings.len();
    (profile, info)
}

/// Discovers files, loads game data and weights, and builds the app state.
/// Progress goes to stderr. `probe` tells whether the game runs: the binary
/// passes [`SystemProbe`]; tests inject their own.
pub fn build_state(args: &Args, probe: Box<dyn GameProbe + Send>) -> Result<AppState, String> {
    let located = locate::locate(
        &Env::from_process(),
        &Overrides {
            game_dir: args.game_dir.clone(),
            save_file: args.save.clone(),
        },
    )
    .map_err(|e| e.to_string())?;
    match &located.game {
        Some(g) => eprintln!("install: {}", g.game_dir.display()),
        None => eprintln!("install: not found (use --game-dir)"),
    }
    eprintln!("saves found: {}", located.saves.len());

    let data = match &located.game {
        Some(game) => {
            eprintln!("loading game data (a few seconds)...");
            let started = Instant::now();
            let data = GameData::load(game);
            match &data {
                Ok(_) => eprintln!("game data loaded in {:.1?}", started.elapsed()),
                Err(e) => eprintln!("game data unavailable: {e}"),
            }
            data
        }
        None => Err("no Nightreign install found; pass --game-dir".to_owned()),
    };

    let weights_path = args
        .weights
        .clone()
        .or_else(|| user_weights_path(|k| std::env::var_os(k).map(PathBuf::from)));
    let known = data.as_ref().ok().map(GameData::effect_ids);
    let (weights, info) = load_weights(known.as_ref(), weights_path);
    match &info.path {
        Some(p) => eprintln!(
            "weights: built-in profile; user override file {} ({})",
            p.display(),
            if info.user_file_loaded {
                "loaded"
            } else {
                "not used"
            }
        ),
        None => eprintln!("weights: built-in profile; no config directory for an override"),
    }
    if let Some(e) = &info.error {
        eprintln!("weights: {e}");
    }
    Ok(AppState::new(located, data, weights, info, probe))
}

/// Opens `url` in the default browser; failure is not fatal.
pub fn open_browser(url: &str) {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(url);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if cmd.spawn().is_err() {
        eprintln!("could not open a browser; open {url} yourself");
    }
}

/// Runs the app until the process is killed.
pub fn run(args: Args) -> Result<(), String> {
    let mut state = build_state(&args, Box::new(SystemProbe))?;
    let server = LocalServer::bind(args.port)
        .map_err(|e| format!("cannot listen on 127.0.0.1:{}: {e}", args.port))?;
    let url = format!("http://127.0.0.1:{}/", server.port());
    eprintln!("serving {url} (loopback only); press Ctrl+C to stop");
    if !args.no_open {
        open_browser(&url);
    }
    static NEVER: AtomicBool = AtomicBool::new(false);
    server.serve(&mut state, &NEVER);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        Args::parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn flags_parse() {
        let a = parse(&[]).unwrap();
        assert_eq!(
            (a.port, a.no_open, a.game_dir, a.save),
            (7878, false, None, None)
        );
        let a = parse(&[
            "--port",
            "9000",
            "--game-dir=/g",
            "--save",
            "/s/NR0000.co2",
            "--weights=/w.toml",
            "--no-open",
        ])
        .unwrap();
        assert_eq!(a.port, 9000);
        assert_eq!(a.game_dir, Some("/g".into()));
        assert_eq!(a.save, Some("/s/NR0000.co2".into()));
        assert_eq!(a.weights, Some("/w.toml".into()));
        assert!(a.no_open);
        assert!(parse(&["--port"]).is_err());
        assert!(parse(&["--port", "x"]).is_err());
        assert!(parse(&["--port", "70000"]).is_err());
        assert!(parse(&["--bind", "0.0.0.0"]).is_err());
        assert!(parse(&["--help"]).unwrap().help);
    }

    #[test]
    fn weights_path_follows_xdg_then_home() {
        let env = |xdg: Option<&str>, home: Option<&str>| {
            let (xdg, home) = (xdg.map(PathBuf::from), home.map(PathBuf::from));
            move |k: &str| match k {
                "XDG_CONFIG_HOME" => xdg.clone(),
                "HOME" => home.clone(),
                _ => None,
            }
        };
        if cfg!(windows) {
            return;
        }
        assert_eq!(
            user_weights_path(env(Some("/cfg"), Some("/home/u"))),
            Some("/cfg/nr-optimizer/weights.toml".into())
        );
        assert_eq!(
            user_weights_path(env(None, Some("/home/u"))),
            Some("/home/u/.config/nr-optimizer/weights.toml".into())
        );
        assert_eq!(user_weights_path(env(None, None)), None);
    }

    #[test]
    fn user_weights_override_wins_and_bad_files_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("weights.toml");
        // Missing file: built-in only, no error.
        let (_, info) = load_weights(None, Some(path.clone()));
        assert!(!info.user_file_loaded && info.error.is_none());
        std::fs::write(&path, "version = 1\n[default.damage.effects]\n7 = 42.0\n").unwrap();
        let (w, info) = load_weights(None, Some(path.clone()));
        assert!(info.user_file_loaded);
        use nr_core::weights::{Hero, Objective};
        assert_eq!(w.weight(Hero::Wylder, Objective::Damage, 7), 42.0);
        std::fs::write(&path, "this is = not [valid").unwrap();
        let (w, info) = load_weights(None, Some(path));
        assert!(!info.user_file_loaded && info.error.is_some());
        assert_eq!(w.weight(Hero::Wylder, Objective::Damage, 7), 0.0);
    }
}
