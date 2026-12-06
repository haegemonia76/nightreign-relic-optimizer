//! Command-line flags and startup of the local app.

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use nr_core::locate::{self, Env, Overrides};
use nr_core::save::apply::{GameProbe, SystemProbe};
use nr_core::stacking::{self, StackTable};
use nr_core::weights::{BASE_TOML, WeightProfile};

use crate::api::{AppState, GameData, WeightsInfo};
use crate::applog;
use crate::modlink::{ModLink, ModLinkConfig};
use crate::server::LocalServer;

/// Port used when `--port` is not given.
pub const DEFAULT_PORT: u16 = 7878;

/// Usage text printed by `--help`.
pub const USAGE: &str = "\
nr-app: local Nightreign relic optimizer (serves a web UI on 127.0.0.1 only)

Usage: nr-app [--port N] [--game-dir DIR] [--save FILE] [--weights FILE]
              [--link-dir DIR] [--link-port N] [--no-open]

  --port N        port to listen on, 127.0.0.1 only (default 7878)
  --game-dir DIR  the `Game` folder of the install (default: auto-detect)
  --save FILE     a NR0000.sl2 / NR0000.co2 file to offer first
  --weights FILE  the weight override file to read and edit
                  (default: nr-optimizer/weights.toml in the config directory)
  --link-dir DIR  where to write nr-link.json for the in-game mod: the folder
                  of nr_mod.dll (default: nr-optimizer/mod/ in the config directory)
  --link-port N   loopback port for the mod link (default: a free one)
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
    /// `--link-dir`.
    pub link_dir: Option<PathBuf>,
    /// `--link-port` (0 picks a free port).
    pub link_port: u16,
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
            link_dir: None,
            link_port: 0,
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
                "--link-dir" => {
                    // Drops `.` components, so `C:\dir\.` (from `%~dp0.` in a .bat) reads `C:\dir`.
                    out.link_dir = Some(PathBuf::from(value("--link-dir")?).components().collect());
                }
                "--link-port" => {
                    let v = value("--link-port")?;
                    out.link_port = v.parse().map_err(|_| format!("invalid port `{v}`"))?;
                }
                "--no-open" => out.no_open = true,
                "-h" | "--help" => out.help = true,
                other => return Err(format!("unknown argument `{other}`\n\n{USAGE}")),
            }
        }
        Ok(out)
    }
}

/// `<config dir>/nr-optimizer`, when a config dir can be found.
fn user_config_dir(env: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    config_dir_for(cfg!(windows), env)
}

/// [`user_config_dir`] for an explicit platform (`%APPDATA%` on Windows,
/// XDG on the rest), so both can be tested on any host.
fn config_dir_for(windows: bool, env: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    let base = if windows {
        env("APPDATA")
    } else {
        env("XDG_CONFIG_HOME")
            .filter(|p| p.is_absolute())
            .or_else(|| env("HOME").map(|h| h.join(".config")))
    }?;
    Some(base.join("nr-optimizer"))
}

/// `<config dir>/nr-optimizer/weights.toml`, when a config dir can be found.
pub fn user_weights_path(env: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    Some(user_config_dir(env)?.join("weights.toml"))
}

/// The weight override file: `--weights`, else the default in the config
/// directory.
pub fn weights_path(args: &Args, env: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    args.weights.clone().or_else(|| user_weights_path(env))
}

/// `nr-app.log`, next to the weights file (so `--weights` moves it like it
/// moves `mod-ack.toml`).
pub fn log_path(args: &Args, env: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    weights_path(args, env).map(|p| p.with_file_name(crate::applog::FILE_NAME))
}

/// Where the link file goes: `--link-dir`, else `<config dir>/nr-optimizer/mod/`.
pub fn link_dir(args: &Args, env: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    args.link_dir
        .clone()
        .or_else(|| Some(user_config_dir(env)?.join("mod")))
}

/// Starts the mod link listener and hands it to `state`. A failure is not
/// fatal: it is kept in the state (shown in the UI) and printed.
pub fn start_modlink(args: &Args, state: &mut AppState) {
    let Some(dir) = link_dir(args, |k| std::env::var_os(k).map(PathBuf::from)) else {
        let why = "no config directory for the mod link; pass --link-dir".to_owned();
        applog::say(&format!("mod link: {why}"));
        state.modlink.error = Some(why);
        return;
    };
    let path = ModLinkConfig::link_path_in(&dir);
    let mut config = ModLinkConfig::new(&path, env!("CARGO_PKG_VERSION"));
    config.port = args.link_port;
    let started = std::fs::create_dir_all(&dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))
        .and_then(|()| ModLink::start(config).map_err(|e| e.to_string()));
    match started {
        Ok(link) => {
            applog::say(&format!(
                "mod link: listening on 127.0.0.1:{}; link file {}",
                link.port(),
                path.display()
            ));
            applog::say(
                "mod link: the mod finds it automatically when it is in the default folder or next to nr_mod.dll",
            );
            if args.link_dir.is_some() || !cfg!(windows) {
                applog::say(
                    "mod link: a custom folder or a Wine/Proton game needs the folder of nr_mod.dll: \
                     restart with --link-dir <folder of nr_mod.dll> (the file changes on every start)",
                );
            }
            state.modlink.attach(link, path);
        }
        Err(why) => {
            applog::say(&format!("mod link: not started: {why}"));
            state.modlink.error = Some(why);
        }
    }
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

/// The stacking override file next to the weights file: `stacking.toml` in
/// the same folder.
pub fn user_stacking_path(weights_path: &std::path::Path) -> PathBuf {
    weights_path.with_file_name("stacking.toml")
}

/// The shipped stacking table with the user file merged on top. `Ok(None)`
/// when there is no file; a broken file is an error (the caller keeps the
/// shipped table).
pub fn load_stacking(path: &std::path::Path) -> Result<Option<StackTable>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    StackTable::load(stacking::BASE_TOML, Some(&text))
        .map(Some)
        .map_err(|e| format!("ignoring {}: {e}", path.display()))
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
        Some(g) => applog::say(&format!("install: {}", g.game_dir.display())),
        None => applog::say("install: not found (use --game-dir)"),
    }
    applog::say(&format!("saves found: {}", located.saves.len()));
    for s in &located.saves {
        applog::info(&format!("save: {} ({:?})", s.path.display(), s.kind));
    }

    let data = match &located.game {
        Some(game) => {
            applog::say("loading game data (a few seconds)...");
            let started = Instant::now();
            let data = GameData::load(game);
            match &data {
                Ok(_) => applog::say(&format!("game data loaded in {:.1?}", started.elapsed())),
                Err(e) => applog::warn(&format!("game data unavailable: {e}")),
            }
            data
        }
        None => Err("no Nightreign install found; pass --game-dir".to_owned()),
    };

    let weights_path = weights_path(args, |k| std::env::var_os(k).map(PathBuf::from));
    let known = data.as_ref().ok().map(GameData::effect_ids);
    let weights_path_for_stacking = weights_path.clone();
    let (weights, info) = load_weights(known.as_ref(), weights_path);
    match &info.path {
        Some(p) => applog::say(&format!(
            "weights: built-in profile; user override file {} ({})",
            p.display(),
            if info.user_file_loaded {
                "loaded"
            } else {
                "not used"
            }
        )),
        None => applog::say("weights: built-in profile; no config directory for an override"),
    }
    if let Some(e) = &info.error {
        applog::warn(&format!("weights: {e}"));
        eprintln!("weights: {e}");
    }
    let mut state = AppState::new(located, data, weights, info, probe);
    state.modlink.ack_path = weights_path_for_stacking
        .as_ref()
        .map(|p| p.with_file_name(crate::ack::FILE_NAME));
    if let Some(path) = weights_path_for_stacking {
        match load_stacking(&user_stacking_path(&path)) {
            Ok(Some(table)) => {
                applog::say(&format!(
                    "stacking: user file {} merged",
                    user_stacking_path(&path).display()
                ));
                state.stacking = table;
            }
            Ok(None) => {}
            Err(e) => {
                applog::warn(&format!("stacking: {e}"));
                eprintln!("stacking: {e}");
            }
        }
    }
    Ok(state)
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
        applog::warn(&format!("could not open a browser; open {url} yourself"));
        eprintln!("could not open a browser; open {url} yourself");
    }
}

/// The first log lines: version, OS, executable, flags and resolved paths.
fn log_startup(args: &Args) {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let show = |p: &Option<PathBuf>| {
        p.as_ref()
            .map_or_else(|| "-".to_owned(), |p| p.display().to_string())
    };
    applog::info(&format!(
        "nightreign-relic-optimizer {} started, os={} {}, exe={}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::current_exe().map_or_else(|_| "?".to_owned(), |p| p.display().to_string()),
    ));
    applog::info(&format!(
        "args: port={} game_dir={} save={} weights={} link_dir={} link_port={} no_open={}",
        args.port,
        show(&args.game_dir),
        show(&args.save),
        show(&args.weights),
        show(&args.link_dir),
        args.link_port,
        args.no_open
    ));
    applog::info(&format!(
        "paths: config_dir={} weights={} log={} link_dir={}",
        show(&user_config_dir(env)),
        show(&weights_path(args, env)),
        show(&log_path(args, env)),
        show(&link_dir(args, env)),
    ));
}

/// Runs the app until the process is killed.
pub fn run(args: Args) -> Result<(), String> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    applog::init(log_path(&args, env));
    log_startup(&args);
    let mut state = match build_state(&args, Box::new(SystemProbe)) {
        Ok(s) => s,
        Err(e) => {
            applog::warn(&format!("startup failed: {e}"));
            return Err(e);
        }
    };
    start_modlink(&args, &mut state);
    let server = LocalServer::bind(args.port).map_err(|e| {
        let why = format!("cannot listen on 127.0.0.1:{}: {e}", args.port);
        applog::warn(&why);
        why
    })?;
    let url = format!("http://127.0.0.1:{}/", server.port());
    applog::say(&format!(
        "serving {url} (loopback only); press Ctrl+C to stop"
    ));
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
    use nr_proto::LINK_FILE_NAME;
    use std::path::Path;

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
    fn link_dir_on_windows_is_appdata_nr_optimizer_mod() {
        // The mod's second candidate is %APPDATA%\nr-optimizer\mod\nr-link.json.
        let env =
            |k: &str| (k == "APPDATA").then(|| PathBuf::from("C:/Users/player/AppData/Roaming"));
        let dir = config_dir_for(true, env).unwrap().join("mod");
        assert_eq!(
            dir,
            Path::new("C:/Users/player/AppData/Roaming/nr-optimizer/mod")
        );
        // Unset APPDATA: no default (the app asks for --link-dir).
        assert_eq!(config_dir_for(true, |_| None), None);
    }

    #[test]
    fn link_flags_parse_and_the_link_dir_defaults_to_the_config_dir() {
        let a = parse(&[]).unwrap();
        assert_eq!((a.link_dir.clone(), a.link_port), (None, 0));
        let env = |k: &str| (k == "HOME").then(|| PathBuf::from("/home/u"));
        if !cfg!(windows) {
            assert_eq!(
                link_dir(&a, env),
                Some("/home/u/.config/nr-optimizer/mod".into())
            );
        }
        let a = parse(&["--link-dir", "/g/mods", "--link-port=4711"]).unwrap();
        assert_eq!(
            (a.link_dir.clone(), a.link_port),
            (Some("/g/mods".into()), 4711)
        );
        assert_eq!(link_dir(&a, |_| None), Some("/g/mods".into()));
        // A trailing `.` (a .bat passing `%~dp0.`) is dropped.
        let a = parse(&["--link-dir", "/g/mods/."]).unwrap();
        assert_eq!(a.link_dir, Some("/g/mods".into()));
        assert!(parse(&["--link-dir"]).is_err());
        assert!(parse(&["--link-port", "70000"]).is_err());
    }

    #[test]
    fn start_modlink_writes_the_link_file_and_reports_failures() {
        let state = || {
            let (w, _) = nr_core::weights::WeightProfile::builtin(None).unwrap();
            AppState::new(
                nr_core::locate::Located::default(),
                Err("test".into()),
                w,
                WeightsInfo::default(),
                Box::new(|| false),
            )
        };
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("not-yet").join("mod");
        let mut args = parse(&[]).unwrap();
        args.link_dir = Some(target.clone());
        let mut st = state();
        start_modlink(&args, &mut st);
        let link = st.modlink.link.as_ref().expect("link started");
        let file = nr_proto::LinkFile::parse(&std::fs::read(target.join(LINK_FILE_NAME)).unwrap())
            .unwrap();
        assert_eq!(
            (file.port, file.token.as_str()),
            (link.port(), link.token())
        );
        assert_eq!(
            st.modlink.link_file.as_deref(),
            Some(target.join(LINK_FILE_NAME).as_path())
        );
        // The port is taken: the failure is kept for the UI instead of aborting.
        let mut clash = parse(&[]).unwrap();
        clash.link_dir = Some(dir.path().join("second"));
        clash.link_port = link.port();
        let mut st2 = state();
        start_modlink(&clash, &mut st2);
        assert!(st2.modlink.link.is_none());
        assert!(st2.modlink.error.is_some());
        // A link dir that cannot be created.
        let blocker = dir.path().join("file");
        std::fs::write(&blocker, b"x").unwrap();
        clash.link_dir = Some(blocker.join("sub"));
        clash.link_port = 0;
        let mut st3 = state();
        start_modlink(&clash, &mut st3);
        assert!(
            st3.modlink
                .error
                .as_deref()
                .unwrap()
                .contains("cannot create")
        );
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
    fn user_stacking_file_sits_next_to_the_weights_and_wins_per_id() {
        use nr_core::stacking::StackMode;
        let dir = tempfile::tempdir().unwrap();
        let weights = dir.path().join("weights.toml");
        let path = user_stacking_path(&weights);
        assert_eq!(path, dir.path().join("stacking.toml"));
        assert_eq!(load_stacking(&path), Ok(None));
        std::fs::write(&path, "[effects]\n7001402 = { mode = \"add\" }\n").unwrap();
        let t = load_stacking(&path).unwrap().unwrap();
        assert_eq!(t.mode(7001402), Some(StackMode::Add));
        // The shipped entries are still there.
        assert_eq!(t.mode(7012200), Some(StackMode::Once));
        std::fs::write(&path, "[effects").unwrap();
        assert!(load_stacking(&path).is_err());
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

    #[test]
    fn log_file_sits_next_to_the_weights_file_like_the_ack() {
        let env = |k: &str| (k == "HOME").then(|| PathBuf::from("/home/u"));
        let args = Args::parse(Vec::<String>::new()).unwrap();
        assert_eq!(
            log_path(&args, env),
            Some(PathBuf::from("/home/u/.config/nr-optimizer/nr-app.log"))
        );
        let args = Args::parse(["--weights".to_owned(), "/w/my.toml".to_owned()]).unwrap();
        assert_eq!(
            log_path(&args, env),
            Some(PathBuf::from("/w/nr-app.log")),
            "--weights moves it"
        );
        assert_eq!(
            log_path(&Args::parse(Vec::<String>::new()).unwrap(), |_| None),
            None
        );
    }
}
