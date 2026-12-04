//! Detects whether Nightreign is running with Easy Anti-Cheat components
//! (ADR 0007, risk 2, check 5). The mod refuses to start under EAC by its own
//! guard; this scan lets the app warn the player too.
//!
//! [`eac_running`] is the entry point; `/api/state` may call it to show a
//! warning. It is not wired into the server here. Linux scans `/proc/*/comm`
//! and `/proc/*/cmdline` (Wine processes carry the Windows image path in
//! their arguments), Windows runs `tasklist`. [`scan`] is pure over an
//! injectable [`ProcessLister`].

use std::io;

/// Lower-case markers of EAC components in a process name or command line.
const COMPONENTS: [&str; 2] = ["easyanticheat_eos", "start_protected_game.exe"];
/// Lower-case marker of the game process.
const GAME: &str = "nightreign.exe";

/// One running process as seen by the scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcEntry {
    /// Process name (`comm` on Linux, image name on Windows).
    pub name: String,
    /// Full command line when available.
    pub cmdline: String,
}

/// Result of the scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EacState {
    /// No EAC component found in the process list.
    NotRunning,
    /// EAC components found: their canonical names, and whether the game
    /// itself is running.
    Running {
        /// Canonical component names (`EasyAntiCheat_EOS`, `start_protected_game.exe`).
        components: Vec<String>,
        /// Whether a Nightreign process is present too.
        game_running: bool,
    },
    /// The process list could not be read; treat as unknown, not as clear.
    Unknown(String),
}

/// Source of the process list; replace it in tests.
pub trait ProcessLister {
    /// Lists the running processes.
    fn list(&self) -> io::Result<Vec<ProcEntry>>;
}

impl<F: Fn() -> io::Result<Vec<ProcEntry>>> ProcessLister for F {
    fn list(&self) -> io::Result<Vec<ProcEntry>> {
        self()
    }
}

/// The real process list of this platform.
pub struct SystemProcesses;

impl ProcessLister for SystemProcesses {
    fn list(&self) -> io::Result<Vec<ProcEntry>> {
        system_list()
    }
}

#[cfg(target_os = "linux")]
fn system_list() -> io::Result<Vec<ProcEntry>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc")? {
        let e = e?;
        if !e
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
        {
            continue;
        }
        // Processes may vanish or be unreadable (other users): skip them.
        let name = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default();
        let raw = std::fs::read(e.path().join("cmdline")).unwrap_or_default();
        let cmdline = raw
            .split(|&b| b == 0)
            .map(|a| String::from_utf8_lossy(a))
            .collect::<Vec<_>>()
            .join(" ");
        out.push(ProcEntry {
            name: name.trim_end().to_owned(),
            cmdline,
        });
    }
    Ok(out)
}

#[cfg(windows)]
fn system_list() -> io::Result<Vec<ProcEntry>> {
    let o = std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .output()?;
    if !o.status.success() {
        return Err(io::Error::other("tasklist failed"));
    }
    Ok(parse_tasklist(&String::from_utf8_lossy(&o.stdout)))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn system_list() -> io::Result<Vec<ProcEntry>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "process listing not supported on this platform",
    ))
}

/// Parses `tasklist /FO CSV /NH` output (first CSV field is the image name).
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_tasklist(text: &str) -> Vec<ProcEntry> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim().strip_prefix('"')?;
            let name = l.split("\",\"").next()?.trim_end_matches('"');
            Some(ProcEntry {
                name: name.to_owned(),
                cmdline: String::new(),
            })
        })
        .collect()
}

/// Pure scan over a process list.
pub fn scan(procs: &[ProcEntry]) -> EacState {
    let mut components: Vec<String> = Vec::new();
    let mut game_running = false;
    for p in procs {
        let hay = format!("{} {}", p.name, p.cmdline).to_ascii_lowercase();
        if hay.contains(GAME) {
            game_running = true;
        }
        for c in COMPONENTS {
            if hay.contains(c) {
                let canon = if c == COMPONENTS[0] {
                    "EasyAntiCheat_EOS"
                } else {
                    c
                };
                if !components.iter().any(|x| x == canon) {
                    components.push(canon.to_owned());
                }
            }
        }
    }
    if components.is_empty() {
        EacState::NotRunning
    } else {
        EacState::Running {
            components,
            game_running,
        }
    }
}

/// Scans with a given lister; a listing failure yields [`EacState::Unknown`].
pub fn eac_running_with(lister: &dyn ProcessLister) -> EacState {
    match lister.list() {
        Ok(p) => scan(&p),
        Err(e) => EacState::Unknown(e.to_string()),
    }
}

/// Scans the real process list of this machine.
pub fn eac_running() -> EacState {
    eac_running_with(&SystemProcesses)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pe(name: &str, cmd: &str) -> ProcEntry {
        ProcEntry {
            name: name.into(),
            cmdline: cmd.into(),
        }
    }

    #[test]
    fn scan_table() {
        let cases: Vec<(&str, Vec<ProcEntry>, EacState)> = vec![
            ("empty", vec![], EacState::NotRunning),
            (
                "game without eac",
                vec![
                    pe("nightreign.exe", r"Z:\g\nightreign.exe"),
                    pe("bash", "bash"),
                ],
                EacState::NotRunning,
            ),
            (
                "bootstrapper via wine args",
                vec![pe("wine64-preloader", r"C:\g\Start_Protected_Game.exe -x")],
                EacState::Running {
                    components: vec!["start_protected_game.exe".into()],
                    game_running: false,
                },
            ),
            (
                "service and game",
                vec![pe("EasyAntiCheat_EOS.exe", ""), pe("nightreign.exe", "")],
                EacState::Running {
                    components: vec!["EasyAntiCheat_EOS".into()],
                    game_running: true,
                },
            ),
            (
                "both components, deduplicated",
                vec![
                    pe("start_protected_game.exe", ""),
                    pe("x", "start_protected_game.exe"),
                    pe("EasyAntiCheat_EOS", ""),
                ],
                EacState::Running {
                    components: vec![
                        "start_protected_game.exe".into(),
                        "EasyAntiCheat_EOS".into(),
                    ],
                    game_running: false,
                },
            ),
        ];
        for (n, procs, want) in cases {
            assert_eq!(scan(&procs), want, "case: {n}");
        }
    }

    #[test]
    fn lister_failure_is_unknown() {
        let f = || -> io::Result<Vec<ProcEntry>> { Err(io::Error::other("boom")) };
        assert_eq!(eac_running_with(&f), EacState::Unknown("boom".into()));
    }

    #[test]
    fn injected_list_is_used() {
        let f = || Ok(vec![pe("start_protected_game.exe", "")]);
        assert!(matches!(eac_running_with(&f), EacState::Running { .. }));
    }

    #[test]
    fn tasklist_csv() {
        let t = "\"nightreign.exe\",\"123\",\"Console\",\"1\",\"1 K\"\r\n\"EasyAntiCheat_EOS.exe\",\"9\",\"Services\",\"0\",\"2 K\"\r\n";
        let p = parse_tasklist(t);
        assert_eq!(
            p.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["nightreign.exe", "EasyAntiCheat_EOS.exe"]
        );
    }

    #[test]
    fn real_listing_does_not_panic() {
        let _ = eac_running();
    }
}
