//! Guided, one-command sessions for the maintainer: `nr-app session screen`.
//!
//! The session walks through a list of game screens ([`SCREEN_STEPS`]). At each
//! one the maintainer presses Enter and the session takes three fast stack
//! scans and one full object capture under the step's label (the same
//! functions the `/api/mod/screen/*` endpoints use), then writes everything
//! into one folder: `report.json`, the `capture-*.bin` files, a copy of
//! `nr-mod.log`, and a `README.txt` saying what to send back. Everything is
//! read-only on the game.
//!
//! The engine is generic over [`Io`] (the terminal) and [`Backend`] (the mod
//! link), so it is tested without sockets or a terminal. The report is
//! rewritten after every step, so Ctrl+C, closing the terminal or `q` still
//! leave a usable partial report.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nr_proto::LINK_FILE_NAME;
use serde::Serialize;
use serde_json::{Value, json};

use crate::modlink::{CaptureRecord, ModLink, ModLinkConfig};
use crate::screen_api::{CaptureError, capture_once, capture_stack_keys, diff};

/// Labels whose captures count as "screen closed" in the state diff.
pub const CLOSED_LABELS: [&str; 3] = ["titre", "hold", "hold_again"];

/// How long the session waits for the game to connect.
const CONNECT_WAIT_MS: u64 = 15 * 60 * 1000;
/// Stack scans per step and the pause between them.
const STACK_SCANS: usize = 3;
const SCAN_GAP_MS: u64 = 300;

/// One screen of a guided session.
#[derive(Debug, Clone, Copy)]
pub struct Step {
    /// Label the captures are stored under.
    pub label: &'static str,
    /// What the maintainer does in the game, in plain English.
    pub instruction: &'static str,
    /// What the capture does.
    pub does: &'static str,
    /// The step may be skipped without comment (it is always skippable with `s`).
    pub optional: bool,
    /// The maintainer may type a hero name before Enter (recorded in the report).
    pub asks_name: bool,
}

const DOES: &str = "3 quick stack scans and 1 object capture (read-only)";

/// The steps of the `screen` session.
pub const SCREEN_STEPS: &[Step] = &[
    Step {
        label: "titre",
        instruction: "Be on the TITLE screen (before pressing Continue).",
        does: DOES,
        optional: false,
        asks_name: false,
    },
    Step {
        label: "hold",
        instruction: "Load your character and stand in the Roundtable Hold, no menu open.",
        does: DOES,
        optional: false,
        asks_name: false,
    },
    Step {
        label: "equip_duchess",
        instruction: "Open Relic Rites. You should see the slots of one vessel (\"Slot 1\"). Select the DUCHESS tab at the top.",
        does: DOES,
        optional: false,
        asks_name: false,
    },
    Step {
        label: "equip_ironeye",
        instruction: "Same screen, switch to the IRONEYE tab.",
        does: DOES,
        optional: false,
        asks_name: false,
    },
    Step {
        label: "equip_hero3",
        instruction: "Same screen, switch to any OTHER hero tab. Type its name then Enter, or just Enter.",
        does: DOES,
        optional: true,
        asks_name: true,
    },
    Step {
        label: "vessels_duchess",
        instruction: "Press the Change-vessels button to see the list of vessels; Duchess tab.",
        does: DOES,
        optional: false,
        asks_name: false,
    },
    Step {
        label: "all_presets",
        instruction: "Go back to the slots screen and open All Presets.",
        does: DOES,
        optional: false,
        asks_name: false,
    },
    Step {
        label: "save_preset_name",
        instruction: "Press Save as Preset; when the name box appears, press Enter here (you can cancel with B in the game afterwards, do NOT save).",
        does: DOES,
        optional: true,
        asks_name: false,
    },
    Step {
        label: "hold_again",
        instruction: "Close all menus and stand in the Hold.",
        does: DOES,
        optional: false,
        asks_name: false,
    },
];

// ---------------------------------------------------------------------------
// Terminal and backend abstractions
// ---------------------------------------------------------------------------

/// The terminal.
pub trait Io {
    /// Prints a line.
    fn say(&mut self, text: &str);
    /// Prints `prompt` and reads one line; `None` when the input is closed.
    fn ask(&mut self, prompt: &str) -> Option<String>;
    /// Waits `ms` milliseconds.
    fn sleep(&mut self, ms: u64);
}

/// Why a capture failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    /// The game or the mod is not connected.
    Disconnected,
    /// The mod did not answer in time.
    Timeout,
}

/// Identity of the connected game and mod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameInfo {
    /// Game version reported by the mod.
    pub game_version: String,
    /// Mod version.
    pub mod_version: String,
}

/// Outcome of one capture, for the one-line result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaptureSummary {
    /// Keys of the stack hits.
    pub stack_keys: Vec<String>,
    /// Threads the mod listed.
    pub threads: usize,
    /// Objects captured.
    pub objects: usize,
    /// Bytes captured.
    pub bytes: usize,
    /// Wall time of the call.
    pub millis: u64,
    /// The saved file, when saving worked.
    pub saved: Option<String>,
}

/// The mod link, as the session needs it.
pub trait Backend {
    /// The connected game, `None` when not connected.
    fn game(&self) -> Option<GameInfo>;
    /// One capture of `kind` (`stack` or `heap`) under `label`.
    fn capture(&mut self, label: &str, kind: &str) -> Result<CaptureSummary, BackendError>;
    /// Every capture taken so far.
    fn captures(&self) -> Vec<CaptureRecord>;
}

// ---------------------------------------------------------------------------
// Results and analysis
// ---------------------------------------------------------------------------

/// What happened at one step.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepResult {
    /// The step's label.
    pub label: String,
    /// `captured`, `skipped` or `failed`.
    pub status: String,
    /// Capture attempts (retries after errors).
    pub attempts: u32,
    /// Seconds from the prompt to the end of the step.
    pub seconds: f64,
    /// Union of the stack hit keys over the step's captures.
    pub stack_keys: Vec<String>,
    /// Threads the mod listed.
    pub threads: usize,
    /// Objects in the full capture.
    pub objects: usize,
    /// What the maintainer typed (a hero name), if anything.
    pub note: Option<String>,
    /// The last error, if any.
    pub error: Option<String>,
}

/// One best candidate field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Best {
    /// `state` (closed against open) or `hero` (Duchess against Ironeye).
    pub from: String,
    /// The object, class and address or key.
    pub object: String,
    /// Offset in the object.
    pub offset: String,
    /// Value in the first set.
    pub a: u32,
    /// Value in the second set.
    pub b: u32,
    /// Ranking score.
    pub score: u32,
    /// Why it ranks so.
    pub reason: String,
}

/// The automatic analysis of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Analysis {
    /// One sentence on what the data says.
    pub verdict: String,
    /// The presence matrix of the stack objects.
    pub presence: diff::Presence,
    /// The matrix as a text table.
    pub presence_table: Vec<String>,
    /// The five best candidate fields.
    pub best: Vec<Best>,
    /// Closed against open, on the full captures.
    pub state_diff: Option<diff::Report>,
    /// Duchess against Ironeye.
    pub hero_diff: Option<diff::Report>,
}

fn pick<'a>(caps: &[&'a CaptureRecord], labels: &[String]) -> Vec<&'a CaptureRecord> {
    caps.iter()
        .copied()
        .filter(|c| labels.contains(&c.label))
        .collect()
}

/// Renders the presence matrix as aligned text lines.
pub fn render_presence(p: &diff::Presence) -> Vec<String> {
    if p.rows.is_empty() {
        return vec!["(no stack-resident Antique object was seen in any capture)".to_owned()];
    }
    let short = |k: &str| k.strip_prefix("stack:").unwrap_or(k).to_owned();
    let width = p
        .rows
        .iter()
        .map(|r| short(&r.key).len())
        .max()
        .unwrap_or(0);
    let mut lines = Vec::new();
    let head: Vec<String> = p.labels.clone();
    lines.push(format!("{:width$}  {}", "object", head.join("  ")));
    for r in &p.rows {
        let cells: Vec<String> = r
            .cells
            .iter()
            .map(|c| {
                format!(
                    "{:>w$}",
                    format!("{}/{}", c.present, c.of),
                    w = c.label.len()
                )
            })
            .collect();
        lines.push(format!("{:width$}  {}", short(&r.key), cells.join("  ")));
    }
    lines
}

/// The automatic analysis: state diff (closed = titre, hold, hold_again; open =
/// every other captured label), hero diff Duchess against Ironeye, presence
/// matrix, five best candidates and a verdict sentence. Pure.
pub fn analyze(captures: &[CaptureRecord], hints: &diff::Hints) -> Analysis {
    let all: Vec<&CaptureRecord> = captures.iter().collect();
    let heap: Vec<&CaptureRecord> = captures.iter().filter(|c| c.kind == "heap").collect();
    let mut labels: Vec<String> = Vec::new();
    for c in captures {
        if !labels.contains(&c.label) {
            labels.push(c.label.clone());
        }
    }
    let closed: Vec<String> = labels
        .iter()
        .filter(|l| CLOSED_LABELS.contains(&l.as_str()))
        .cloned()
        .collect();
    let open: Vec<String> = labels
        .iter()
        .filter(|l| !CLOSED_LABELS.contains(&l.as_str()))
        .cloned()
        .collect();
    let presence = diff::presence(&all);
    let state_diff = (!closed.is_empty() && !open.is_empty())
        .then(|| {
            diff::diff(
                &pick(&heap, &closed),
                &pick(&heap, &open),
                &diff::Hints::default(),
            )
        })
        .filter(|r| r.captures_a > 0 && r.captures_b > 0);
    let one = |l: &str| vec![l.to_owned()];
    let hero_diff = (labels.iter().any(|l| l == "equip_duchess")
        && labels.iter().any(|l| l == "equip_ironeye"))
    .then(|| {
        diff::diff(
            &pick(&heap, &one("equip_duchess")),
            &pick(&heap, &one("equip_ironeye")),
            hints,
        )
    })
    .filter(|r| r.captures_a > 0 && r.captures_b > 0);

    let mut best: Vec<Best> = Vec::new();
    for (from, report) in [("state", &state_diff), ("hero", &hero_diff)] {
        let Some(r) = report else { continue };
        for o in &r.objects {
            let name = o
                .key
                .clone()
                .unwrap_or_else(|| format!("{}@{}", o.class, o.address));
            for c in &o.candidates {
                best.push(Best {
                    from: from.to_owned(),
                    object: name.clone(),
                    offset: c.offset.clone(),
                    a: c.a,
                    b: c.b,
                    score: c.score,
                    reason: c.reason.clone(),
                });
            }
        }
    }
    best.sort_by_key(|b| std::cmp::Reverse(b.score));
    best.truncate(5);

    let verdict = verdict(&presence, &closed, &open, &best);
    Analysis {
        verdict,
        presence_table: render_presence(&presence),
        presence,
        best,
        state_diff,
        hero_diff,
    }
}

fn verdict(p: &diff::Presence, closed: &[String], open: &[String], best: &[Best]) -> String {
    if p.rows.is_empty() {
        return "No stack-resident Antique object was found on any screen, so the live screen object is not on the thread stacks either. Please send the report anyway.".to_owned();
    }
    let seen = |row: &diff::PresenceRow, labels: &[String]| {
        row.cells
            .iter()
            .filter(|c| labels.contains(&c.label))
            .any(|c| c.present > 0)
    };
    let in_all = |row: &diff::PresenceRow, labels: &[String]| {
        !labels.is_empty()
            && row
                .cells
                .iter()
                .filter(|c| labels.contains(&c.label))
                .all(|c| c.present == c.of && c.of > 0)
    };
    let equip: Vec<String> = open
        .iter()
        .filter(|l| l.starts_with("equip_"))
        .cloned()
        .collect();
    let only_open: Vec<&diff::PresenceRow> = p
        .rows
        .iter()
        .filter(|r| seen(r, open) && !seen(r, closed))
        .collect();
    if let Some(r) = only_open.iter().find(|r| in_all(r, &equip)) {
        return format!(
            "GOOD: the stack object {} is present on every equip screen and absent at the title and the hold. That is a usable 'relic screen open' signal{}.",
            r.key,
            if best.is_empty() {
                ""
            } else {
                "; candidate fields are listed above"
            }
        );
    }
    if !only_open.is_empty() {
        return format!(
            "PARTIAL: {} stack object(s) appear only while a screen is open (for example {} in: {}), but none is present on every equip screen.",
            only_open.len(),
            only_open[0].key,
            only_open[0].seen_in
        );
    }
    "No signal: stack objects exist, but they are present on closed screens too (or on none of the open ones).".to_owned()
}

// ---------------------------------------------------------------------------
// The engine
// ---------------------------------------------------------------------------

/// How a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Every step was handled.
    Completed,
    /// The maintainer quit.
    Quit,
    /// The input closed (the terminal went away).
    InputClosed,
    /// The game or mod disconnected and did not come back.
    Disconnected,
    /// The game never connected.
    NeverConnected,
}

/// Answers the maintainer gave.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Answers {
    /// `Did the game stutter or freeze at any capture?`
    pub stutter: Option<String>,
}

/// A running session.
pub struct Session<'a, B: Backend, I: Io> {
    /// The mod link.
    pub backend: B,
    /// The terminal.
    pub io: I,
    steps: &'a [Step],
    name: &'static str,
    dir: PathBuf,
    link_dir: Option<PathBuf>,
    hints: diff::Hints,
    results: Vec<StepResult>,
    answers: Answers,
    game: Option<GameInfo>,
    started: SystemTime,
    started_at: Instant,
    heap_done: bool,
}

impl<'a, B: Backend, I: Io> Session<'a, B, I> {
    /// A session over `steps` that writes into `dir` (created if needed).
    /// `link_dir` is where `nr-mod.log` is copied from, `hints` carry the
    /// hero numbers and vessel ids for the hero diff.
    pub fn new(
        name: &'static str,
        steps: &'a [Step],
        backend: B,
        io: I,
        dir: PathBuf,
        link_dir: Option<PathBuf>,
        hints: diff::Hints,
    ) -> Self {
        Session {
            backend,
            io,
            steps,
            name,
            dir,
            link_dir,
            hints,
            results: Vec::new(),
            answers: Answers::default(),
            game: None,
            started: SystemTime::now(),
            started_at: Instant::now(),
            heap_done: false,
        }
    }

    /// The per-step results so far.
    pub fn results(&self) -> &[StepResult] {
        &self.results
    }

    /// Waits for the game to connect; `true` when it did. Prints a reminder
    /// every 30 s.
    fn wait_for_game(&mut self, announce: bool) -> bool {
        if self.backend.game().is_none() && announce {
            self.io.say(
                "Waiting for the game: start it with: me3 launch --game nightreign -p nr-mod-test",
            );
        }
        let mut waited = 0u64;
        loop {
            if let Some(g) = self.backend.game() {
                self.io.say(&format!(
                    "Connected: game {}, mod {}.",
                    if g.game_version.is_empty() {
                        "?"
                    } else {
                        &g.game_version
                    },
                    g.mod_version
                ));
                self.game = Some(g);
                return true;
            }
            if waited >= CONNECT_WAIT_MS {
                return false;
            }
            self.io.sleep(200);
            waited += 200;
            if waited.is_multiple_of(30_000) {
                self.io.say("Still waiting for the game...");
            }
        }
    }

    /// Runs the whole session. Returns how it ended; the report is on disk.
    pub fn run(&mut self) -> Outcome {
        if let Err(e) = std::fs::create_dir_all(&self.dir) {
            self.io
                .say(&format!("cannot create {}: {e}", self.dir.display()));
        }
        if !self.wait_for_game(true) {
            self.io
                .say("The game never connected. Nothing was captured.");
            return Outcome::NeverConnected;
        }
        self.write_all(true);
        let total = self.steps.len();
        let mut outcome = Outcome::Completed;
        for (i, step) in self.steps.iter().enumerate() {
            match self.run_step(i + 1, total, step) {
                StepEnd::Next => {}
                StepEnd::Quit => {
                    outcome = Outcome::Quit;
                    break;
                }
                StepEnd::Closed => {
                    outcome = Outcome::InputClosed;
                    break;
                }
                StepEnd::Disconnected => {
                    outcome = Outcome::Disconnected;
                    break;
                }
            }
            self.write_all(true);
        }
        if self.results.iter().any(|r| r.status == "captured")
            && self.answers.stutter.is_none()
            && matches!(outcome, Outcome::Completed | Outcome::Quit)
        {
            let a = self
                .io
                .ask("Did the game stutter or freeze at any capture? (y/n) ")
                .map(|s| s.trim().to_lowercase());
            self.answers.stutter = a.filter(|s| !s.is_empty());
        }
        self.write_all(outcome != Outcome::Completed);
        self.print_summary(outcome);
        outcome
    }

    fn run_step(&mut self, n: usize, total: usize, step: &Step) -> StepEnd {
        let begun = Instant::now();
        self.io.say("");
        self.io.say(&format!("[{n}/{total}] {}", step.instruction));
        let mut result = StepResult {
            label: step.label.to_owned(),
            status: "skipped".to_owned(),
            attempts: 0,
            seconds: 0.0,
            stack_keys: Vec::new(),
            threads: 0,
            objects: 0,
            note: None,
            error: None,
        };
        let prompt = "Press Enter here when the game shows it (s = skip, q = quit) ";
        let end = 'ask: {
            let Some(line) = self.io.ask(prompt) else {
                result.status = "not_reached".to_owned();
                break 'ask StepEnd::Closed;
            };
            let line = line.trim();
            match line.to_lowercase().as_str() {
                "q" => {
                    result.status = "not_reached".to_owned();
                    break 'ask StepEnd::Quit;
                }
                "s" => {
                    self.io.say("Skipped.");
                    break 'ask StepEnd::Next;
                }
                _ => {
                    if step.asks_name && !line.is_empty() {
                        result.note = Some(line.to_owned());
                    }
                    match self.capture_step(step, &mut result) {
                        CaptureEnd::Done => {
                            result.status = "captured".to_owned();
                            break 'ask StepEnd::Next;
                        }
                        CaptureEnd::Skip => {
                            result.status = "skipped".to_owned();
                            break 'ask StepEnd::Next;
                        }
                        CaptureEnd::Quit => {
                            result.status = "failed".to_owned();
                            break 'ask StepEnd::Quit;
                        }
                        CaptureEnd::Disconnected => {
                            result.status = "failed".to_owned();
                            break 'ask StepEnd::Disconnected;
                        }
                    }
                }
            }
        };
        result.seconds = begun.elapsed().as_secs_f64();
        self.results.push(result);
        end
    }

    /// Captures for one step, with retry, skip and reconnect prompts.
    fn capture_step(&mut self, step: &Step, result: &mut StepResult) -> CaptureEnd {
        loop {
            result.attempts += 1;
            match self.capture_all(step.label, result) {
                Ok(()) => {
                    result.error = None;
                    return CaptureEnd::Done;
                }
                Err(BackendError::Disconnected) => {
                    self.io.say("The game or the mod disconnected.");
                    result.error = Some("disconnected".to_owned());
                    let Some(a) = self
                        .io
                        .ask("Press Enter to wait for it to come back, q to quit ")
                    else {
                        return CaptureEnd::Disconnected;
                    };
                    if a.trim().eq_ignore_ascii_case("q") {
                        return CaptureEnd::Disconnected;
                    }
                    if !self.wait_for_game(false) {
                        self.io.say("It did not come back.");
                        return CaptureEnd::Disconnected;
                    }
                }
                Err(BackendError::Timeout) => {
                    self.io.say(
                        "Problem: the mod did not answer in time (is the game frozen or paused?).",
                    );
                    result.error = Some("timeout".to_owned());
                    let Some(a) = self
                        .io
                        .ask("Press Enter to try again, s = skip this screen, q = quit ")
                    else {
                        return CaptureEnd::Quit;
                    };
                    match a.trim().to_lowercase().as_str() {
                        "q" => return CaptureEnd::Quit,
                        "s" => return CaptureEnd::Skip,
                        _ => {}
                    }
                }
            }
        }
    }

    fn capture_all(&mut self, label: &str, result: &mut StepResult) -> Result<(), BackendError> {
        if self.backend.game().is_none() {
            return Err(BackendError::Disconnected);
        }
        let mut keys: Vec<String> = Vec::new();
        let mut threads = 0;
        for i in 0..STACK_SCANS {
            if i > 0 {
                self.io.sleep(SCAN_GAP_MS);
            }
            let c = self.backend.capture(label, "stack")?;
            threads = threads.max(c.threads);
            for k in c.stack_keys {
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
        }
        if !self.heap_done {
            self.io
                .say("Scanning memory (about 5 s), the game may stutter briefly...");
        }
        let c = self.backend.capture(label, "heap")?;
        self.heap_done = true;
        threads = threads.max(c.threads);
        for k in c.stack_keys {
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
        result.objects = c.objects;
        result.threads = threads;
        result.stack_keys = keys;
        self.io.say(&format!(
            "captured: {} stack hit{}, {} thread{} ({} stack scans, {} objects, {} ms)",
            result.stack_keys.len(),
            if result.stack_keys.len() == 1 {
                ""
            } else {
                "s"
            },
            threads,
            if threads == 1 { "" } else { "s" },
            STACK_SCANS,
            c.objects,
            c.millis
        ));
        Ok(())
    }

    fn analysis(&self) -> Analysis {
        analyze(&self.backend.captures(), &self.hints)
    }

    /// Writes `report.json`, `README.txt` and the `nr-mod.log` copy.
    fn write_all(&mut self, partial: bool) {
        let analysis = self.analysis();
        let report = self.report_json(&analysis, partial);
        let write = |name: &str, bytes: &[u8]| {
            let _ = std::fs::write(self.dir.join(name), bytes);
        };
        write(
            "report.json",
            serde_json::to_string_pretty(&report)
                .unwrap_or_default()
                .as_bytes(),
        );
        write(
            "README.txt",
            readme(&self.dir, self.name, partial).as_bytes(),
        );
        if let Some(log) = self.link_dir.as_ref().map(|d| d.join("nr-mod.log"))
            && let Ok(bytes) = std::fs::read(&log)
        {
            write("nr-mod.log", &bytes);
        }
    }

    fn report_json(&self, a: &Analysis, partial: bool) -> Value {
        let started = self
            .started
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        json!({
            "session": self.name,
            "partial": partial,
            "tool_version": env!("CARGO_PKG_VERSION"),
            "started_utc": format_utc(started),
            "elapsed_seconds": self.started_at.elapsed().as_secs_f64(),
            "game": self.game.as_ref().map(|g| json!({
                "game_version": g.game_version,
                "mod_version": g.mod_version,
            })),
            "steps": self.results,
            "answers": self.answers,
            "verdict": a.verdict,
            "presence_table": a.presence_table,
            "best_candidates": a.best,
            "presence": a.presence,
            "state_diff": a.state_diff,
            "hero_diff": a.hero_diff,
            "hints": {
                "ha": self.hints.hero_a, "hb": self.hints.hero_b,
                "va": self.hints.vessel_a, "vb": self.hints.vessel_b,
            },
        })
    }

    fn print_summary(&mut self, outcome: Outcome) {
        let a = self.analysis();
        self.io.say("");
        self.io.say(match outcome {
            Outcome::Completed => "Session finished.",
            Outcome::Quit => "Session stopped (partial report written).",
            Outcome::InputClosed => "Input closed (partial report written).",
            Outcome::Disconnected => "The game disconnected (partial report written).",
            Outcome::NeverConnected => "The game never connected.",
        });
        self.io.say("");
        self.io
            .say("Where the stack objects were seen (captures with the object / captures):");
        for l in &a.presence_table {
            self.io.say(&format!("  {l}"));
        }
        if a.best.is_empty() {
            self.io.say("");
            self.io.say("No candidate fields (no word was constant in each set and different between them).");
        } else {
            self.io.say("");
            self.io.say("Best candidate fields:");
            for b in &a.best {
                self.io.say(&format!(
                    "  [{}] {} +{}: {} -> {} ({}, score {})",
                    b.from, b.object, b.offset, b.a, b.b, b.reason, b.score
                ));
            }
        }
        self.io.say("");
        self.io.say(&format!("Verdict: {}", a.verdict));
        self.io.say("");
        let folder = self
            .dir
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let parent = self
            .dir
            .parent()
            .map_or_else(|| ".".to_owned(), |p| p.display().to_string());
        self.io
            .say(&format!("Everything is in: {}", self.dir.display()));
        self.io.say("To send it, pack it with:");
        self.io
            .say(&format!("  tar czf session.tar.gz -C {parent} {folder}"));
        self.io
            .say("and send session.tar.gz (or the whole folder).");
    }
}

enum StepEnd {
    Next,
    Quit,
    Closed,
    Disconnected,
}

enum CaptureEnd {
    Done,
    Skip,
    Quit,
    Disconnected,
}

fn readme(dir: &Path, name: &str, partial: bool) -> String {
    format!(
        "Nightreign relic optimizer: guided `{name}` session\n\
         ===================================================\n\n\
         {}\
         What to send back: this whole folder, packed with\n\n  \
         tar czf session.tar.gz -C {} {}\n\n\
         and then send session.tar.gz.\n\n\
         Contents:\n\
         - report.json        what happened at each screen, the automatic analysis\n  \
                              (verdict, presence table, best candidate fields) and the diffs\n\
         - capture-<label>-<n>.bin  raw memory of the game's dialog objects (read-only copies)\n\
         - nr-mod.log         the mod's own log (copied from the mod's folder when found)\n\n\
         Nothing in here changes the game or your save. The captures contain only\n\
         copies of the game's dialog objects and thread-stack memory around them.\n",
        if partial {
            "This report is PARTIAL: the session did not finish (it was stopped or\ninterrupted). It is still useful, send it.\n\n"
        } else {
            ""
        },
        dir.parent()
            .map_or_else(|| ".".to_owned(), |p| p.display().to_string()),
        dir.file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
    )
}

/// `YYYY-MM-DDThh:mm:ssZ` for Unix seconds (UTC).
pub fn format_utc(unix_secs: u64) -> String {
    let (y, m, d, hh, mm, ss) = civil(unix_secs);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

/// `YYYYmmdd-HHMMSS` for Unix seconds (UTC), for folder names.
pub fn stamp_utc(unix_secs: u64) -> String {
    let (y, m, d, hh, mm, ss) = civil(unix_secs);
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

fn civil(unix_secs: u64) -> (i64, u32, u32, u64, u64, u64) {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

// ---------------------------------------------------------------------------
// Real terminal and mod link
// ---------------------------------------------------------------------------

/// stdin and stdout.
pub struct StdIo;

impl Io for StdIo {
    fn say(&mut self, text: &str) {
        println!("{text}");
    }
    fn ask(&mut self, prompt: &str) -> Option<String> {
        print!("{prompt}");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line),
        }
    }
    fn sleep(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// The real mod link; captures are saved straight into the session folder.
pub struct LinkBackend {
    link: ModLink,
    dir: PathBuf,
}

impl Backend for LinkBackend {
    fn game(&self) -> Option<GameInfo> {
        let s = self.link.state();
        if !s.connected {
            return None;
        }
        s.mod_info.map(|m| GameInfo {
            game_version: m.game_version,
            mod_version: m.mod_version,
        })
    }

    fn capture(&mut self, label: &str, kind: &str) -> Result<CaptureSummary, BackendError> {
        let started = Instant::now();
        match capture_once(&self.link, Some(&self.dir), label, kind) {
            Ok((rec, saved)) => Ok(CaptureSummary {
                stack_keys: capture_stack_keys(&rec),
                threads: rec
                    .snapshot
                    .notes
                    .iter()
                    .filter(|n| n.starts_with("thread "))
                    .count(),
                objects: rec.snapshot.objects.len(),
                bytes: rec.snapshot.objects.iter().map(|o| o.bytes.len()).sum(),
                millis: started.elapsed().as_millis() as u64,
                saved: saved.ok().map(|p| p.display().to_string()),
            }),
            Err(CaptureError::NotConnected) => Err(BackendError::Disconnected),
            Err(CaptureError::Timeout) => {
                if self.link.state().connected {
                    Err(BackendError::Timeout)
                } else {
                    Err(BackendError::Disconnected)
                }
            }
        }
    }

    fn captures(&self) -> Vec<CaptureRecord> {
        self.link.captures()
    }
}

/// Parsed `nr-app session ...` command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionArgs {
    /// Session name (`screen`).
    pub name: String,
    /// `--link-dir`: the folder of `nr_mod.dll`.
    pub link_dir: Option<PathBuf>,
    /// `--save`: a save file, for the vessel ids of the hero diff.
    pub save: Option<PathBuf>,
    /// `--out`: where the session folder goes (default: the current folder).
    pub out: PathBuf,
    /// `--link-port`.
    pub link_port: u16,
    /// `--help`.
    pub help: bool,
}

/// Usage of the session command.
pub const SESSION_USAGE: &str = "\
nr-app session screen [--link-dir DIR] [--save FILE] [--out DIR]

Guided session: start the game as the program tells you, then press Enter at
each screen it names. It captures read-only data from the game and writes one
folder with a report to send back.

  --link-dir DIR  the folder of nr_mod.dll (where the mod reads nr-link.json
                  and writes nr-mod.log); default: nr-optimizer/mod/ in the
                  config directory
  --save FILE     your NR0000.sl2 / NR0000.co2, for the vessel ids of the hero
                  comparison (optional)
  --out DIR       where the session folder is created (default: here)
  --link-port N   loopback port for the mod link (default: a free one)
";

impl SessionArgs {
    /// Parses the arguments after `session`.
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<SessionArgs, String> {
        let mut it = args.into_iter();
        let mut out = SessionArgs {
            name: String::new(),
            link_dir: None,
            save: None,
            out: PathBuf::from("."),
            link_port: 0,
            help: false,
        };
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
                "--link-dir" => out.link_dir = Some(value("--link-dir")?.into()),
                "--save" => out.save = Some(value("--save")?.into()),
                "--out" => out.out = value("--out")?.into(),
                "--link-port" => {
                    let v = value("--link-port")?;
                    out.link_port = v.parse().map_err(|_| format!("invalid port `{v}`"))?;
                }
                "-h" | "--help" => out.help = true,
                name if !name.starts_with('-') && out.name.is_empty() => out.name = name.to_owned(),
                other => return Err(format!("unknown argument `{other}`\n\n{SESSION_USAGE}")),
            }
        }
        if out.name.is_empty() && !out.help {
            return Err(format!("which session? try `screen`\n\n{SESSION_USAGE}"));
        }
        if !out.name.is_empty() && out.name != "screen" {
            return Err(format!("unknown session `{}` (known: screen)", out.name));
        }
        Ok(out)
    }
}

/// Hints for the hero diff (Duchess = 4, Ironeye = 3) with the heroes' current
/// vessel ids from profile 0 of `save`, when it can be read. Silent otherwise.
pub fn hints_from_save(save: Option<&Path>) -> diff::Hints {
    let mut hints = diff::Hints {
        hero_a: Some(4),
        hero_b: Some(3),
        ..diff::Hints::default()
    };
    let Some(path) = save else { return hints };
    let Ok(bytes) = std::fs::read(path) else {
        return hints;
    };
    let Ok(container) = nr_core::save::container::Container::from_bytes(bytes) else {
        return hints;
    };
    let Some(profile) = container
        .entry(0)
        .and_then(|e| nr_core::save::profile::Profile::parse(e).ok())
    else {
        return hints;
    };
    let vessel = |h: u8| {
        profile
            .heroes
            .iter()
            .find(|x| x.hero_type == h)
            .map(|x| x.cur_vessel_id)
    };
    hints.vessel_a = vessel(4);
    hints.vessel_b = vessel(3);
    hints
}

/// Runs `nr-app session ...`. Returns the process exit code: `0` unless the
/// game never connected (or the session could not start).
pub fn run_cli(args: SessionArgs) -> i32 {
    if args.help {
        print!("{SESSION_USAGE}");
        return 0;
    }
    let link_dir = args.link_dir.clone().or_else(|| {
        let a = crate::cli::Args::parse(Vec::<String>::new()).ok()?;
        crate::cli::link_dir(&a, |k| std::env::var_os(k).map(PathBuf::from))
    });
    let Some(link_dir) = link_dir else {
        eprintln!("error: no config directory for the mod link; pass --link-dir");
        return 2;
    };
    let path = ModLinkConfig::link_path_in(&link_dir);
    let mut config = ModLinkConfig::new(&path, env!("CARGO_PKG_VERSION"));
    config.port = args.link_port;
    let started = std::fs::create_dir_all(&link_dir)
        .map_err(|e| format!("cannot create {}: {e}", link_dir.display()))
        .and_then(|()| ModLink::start(config).map_err(|e| e.to_string()));
    let link = match started {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: mod link not started: {e}");
            return 2;
        }
    };
    println!(
        "Mod link: listening on 127.0.0.1:{}; link file {}",
        link.port(),
        path.display()
    );
    if args.link_dir.is_none() {
        println!(
            "The mod reads {LINK_FILE_NAME} from the folder of nr_mod.dll: copy it there, or run again with --link-dir <folder of nr_mod.dll>."
        );
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = args
        .out
        .join(format!("session-{}-{}", args.name, stamp_utc(secs)));
    let backend = LinkBackend {
        link,
        dir: dir.clone(),
    };
    let mut session = Session::new(
        "screen",
        SCREEN_STEPS,
        backend,
        StdIo,
        dir,
        Some(link_dir),
        hints_from_save(args.save.as_deref()),
    );
    match session.run() {
        Outcome::NeverConnected => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen_api::diff::Hints;
    use nr_proto::{CapturedObject, ObjectsSnapshot};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    /// Scripted terminal: answers in order, records everything printed.
    struct FakeIo {
        input: VecDeque<String>,
        out: Rc<RefCell<Vec<String>>>,
        slept: u64,
    }

    impl FakeIo {
        fn new(input: &[&str]) -> (Self, Rc<RefCell<Vec<String>>>) {
            let out = Rc::new(RefCell::new(Vec::new()));
            (
                FakeIo {
                    input: input.iter().map(|s| s.to_string()).collect(),
                    out: out.clone(),
                    slept: 0,
                },
                out,
            )
        }
    }

    impl Io for FakeIo {
        fn say(&mut self, text: &str) {
            self.out.borrow_mut().push(text.to_owned());
        }
        fn ask(&mut self, prompt: &str) -> Option<String> {
            self.out.borrow_mut().push(format!("> {prompt}"));
            self.input.pop_front()
        }
        fn sleep(&mut self, ms: u64) {
            self.slept += ms;
        }
    }

    /// Fake mod: an equip stack object exists on the `open` labels.
    struct FakeBackend {
        connected_after: u32,
        polls: RefCell<u32>,
        open: Vec<&'static str>,
        caps: RefCell<Vec<CaptureRecord>>,
        /// Errors to return for the next captures, in order.
        errors: RefCell<VecDeque<BackendError>>,
    }

    impl FakeBackend {
        fn new(open: &[&'static str]) -> Self {
            FakeBackend {
                connected_after: 0,
                polls: RefCell::new(0),
                open: open.to_vec(),
                caps: RefCell::new(Vec::new()),
                errors: RefCell::new(VecDeque::new()),
            }
        }
    }

    impl Backend for FakeBackend {
        fn game(&self) -> Option<GameInfo> {
            let mut p = self.polls.borrow_mut();
            *p += 1;
            if *p <= self.connected_after {
                return None;
            }
            Some(GameInfo {
                game_version: "1.03.3.0".into(),
                mod_version: "0.1.0".into(),
            })
        }

        fn capture(&mut self, label: &str, kind: &str) -> Result<CaptureSummary, BackendError> {
            if let Some(e) = self.errors.borrow_mut().pop_front() {
                return Err(e);
            }
            let n = self
                .caps
                .borrow()
                .iter()
                .filter(|c| c.label == label)
                .count() as u32
                + 1;
            let mut objects = vec![];
            let key = "stack:AntiqueEquipDialog:t5:+0x1060";
            if self.open.contains(&label) {
                let flag = u32::from(label == "equip_ironeye");
                let mut bytes = vec![0u8; 0x40];
                bytes[0x10..0x14].copy_from_slice(&(4 - flag).to_le_bytes());
                objects.push(CapturedObject {
                    class: "AntiqueEquipDialog".into(),
                    address: 0x7ffe_0000_1000,
                    expected: 0x40,
                    bytes,
                    key: Some(format!("{key}#obj")),
                });
            }
            if kind == "heap" {
                let mut bytes = vec![0u8; 0x40];
                bytes[0x20..0x24].copy_from_slice(&7u32.to_le_bytes());
                objects.push(CapturedObject {
                    class: "AntiqueEquipDialog".into(),
                    address: 0x6283288,
                    expected: 0x40,
                    bytes,
                    key: None,
                });
            }
            let rec = CaptureRecord {
                seq: 1,
                label: label.into(),
                n,
                kind: kind.into(),
                taken_unix: 0,
                snapshot: ObjectsSnapshot {
                    hero_byte: Some(4),
                    objects,
                    notes: vec!["thread 5 start rva 0x1 stack 0x1-0x2 hits []".into(); 3],
                },
            };
            let keys = crate::screen_api::capture_stack_keys(&rec);
            let summary = CaptureSummary {
                stack_keys: keys,
                threads: 3,
                objects: rec.snapshot.objects.len(),
                bytes: 0,
                millis: 5,
                saved: None,
            };
            self.caps.borrow_mut().push(rec);
            Ok(summary)
        }

        fn captures(&self) -> Vec<CaptureRecord> {
            self.caps.borrow().clone()
        }
    }

    const OPEN: [&str; 6] = [
        "equip_duchess",
        "equip_ironeye",
        "equip_hero3",
        "vessels_duchess",
        "all_presets",
        "save_preset_name",
    ];

    fn session<'a>(
        backend: FakeBackend,
        io: FakeIo,
        dir: &Path,
        steps: &'a [Step],
    ) -> Session<'a, FakeBackend, FakeIo> {
        Session::new(
            "screen",
            steps,
            backend,
            io,
            dir.join("session-screen-test"),
            None,
            Hints {
                hero_a: Some(4),
                hero_b: Some(3),
                ..Hints::default()
            },
        )
    }

    #[test]
    fn full_session_captures_every_step_and_writes_the_report() {
        let tmp = tempfile::tempdir().unwrap();
        let mut input = vec!["", "", "", "", "Ranger", "", "", "", ""];
        input.push("n");
        let (io, out) = FakeIo::new(&input);
        let mut s = session(FakeBackend::new(&OPEN), io, tmp.path(), SCREEN_STEPS);
        assert_eq!(s.run(), Outcome::Completed);
        assert_eq!(s.results().len(), 9);
        assert!(s.results().iter().all(|r| r.status == "captured"));
        let hero3 = &s.results()[4];
        assert_eq!(hero3.note.as_deref(), Some("Ranger"));
        assert_eq!(hero3.stack_keys.len(), 1);
        assert!(s.results()[0].stack_keys.is_empty());
        // 3 stack scans + 1 heap capture per step, 300 ms apart.
        assert_eq!(s.backend.caps.borrow().len(), 36);
        assert_eq!(s.io.slept, 9 * 2 * SCAN_GAP_MS);

        let text = out.borrow().join("\n");
        assert!(text.contains("Connected: game 1.03.3.0"));
        assert!(text.contains("[1/9] Be on the TITLE screen"));
        assert!(text.contains("[9/9] Close all menus"));
        assert!(text.contains("Press Enter here when the game shows it (s = skip, q = quit)"));
        assert!(text.contains("captured: 0 stack hits, 3 threads"));
        assert!(text.contains("captured: 1 stack hit, 3 threads"));
        assert_eq!(text.matches("Scanning memory (about 5 s)").count(), 1);
        assert!(text.contains("Did the game stutter or freeze at any capture? (y/n)"));
        assert!(text.contains("GOOD: the stack object stack:AntiqueEquipDialog:t5:+0x1060"));
        assert!(text.contains("tar czf session.tar.gz -C"));
        assert!(text.contains("session-screen-test"));

        let dir = tmp.path().join("session-screen-test");
        let report: Value =
            serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
        assert_eq!(report["partial"], false);
        assert_eq!(report["answers"]["stutter"], "n");
        assert_eq!(report["game"]["game_version"], "1.03.3.0");
        assert_eq!(report["steps"].as_array().unwrap().len(), 9);
        assert!(report["verdict"].as_str().unwrap().starts_with("GOOD"));
        assert_eq!(
            report["presence"]["rows"][0]["seen_in"],
            "equip_duchess, equip_ironeye, equip_hero3, vessels_duchess, all_presets, save_preset_name"
        );
        // The hero diff found the planted hero field (4 against 3).
        let best = &report["best_candidates"][0];
        assert_eq!((best["a"].clone(), best["b"].clone()), (4.into(), 3.into()));
        assert!(
            std::fs::read_to_string(dir.join("README.txt"))
                .unwrap()
                .contains("tar czf")
        );
    }

    #[test]
    fn skip_and_quit_keep_a_partial_report() {
        let tmp = tempfile::tempdir().unwrap();
        // titre captured, hold skipped, equip_duchess captured, then quit.
        let (io, out) = FakeIo::new(&["", "s", "", "q", "y"]);
        let mut s = session(FakeBackend::new(&OPEN), io, tmp.path(), SCREEN_STEPS);
        assert_eq!(s.run(), Outcome::Quit);
        let statuses: Vec<_> = s.results().iter().map(|r| r.status.as_str()).collect();
        assert_eq!(statuses, ["captured", "skipped", "captured", "not_reached"]);
        let text = out.borrow().join("\n");
        assert!(text.contains("Skipped."));
        assert!(text.contains("Session stopped (partial report written)."));
        let report: Value = serde_json::from_slice(
            &std::fs::read(tmp.path().join("session-screen-test/report.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(report["partial"], true);
        assert_eq!(report["answers"]["stutter"], "y");
        assert_eq!(report["steps"].as_array().unwrap().len(), 4);
        assert!(
            std::fs::read_to_string(tmp.path().join("session-screen-test/README.txt"))
                .unwrap()
                .contains("PARTIAL")
        );
    }

    #[test]
    fn the_report_is_written_after_every_step() {
        // Input ends right after the first capture: closing the terminal (or
        // Ctrl+C) leaves the report of the finished steps.
        let tmp = tempfile::tempdir().unwrap();
        let (io, _) = FakeIo::new(&[""]);
        let mut s = session(FakeBackend::new(&OPEN), io, tmp.path(), SCREEN_STEPS);
        assert_eq!(s.run(), Outcome::InputClosed);
        let report: Value = serde_json::from_slice(
            &std::fs::read(tmp.path().join("session-screen-test/report.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(report["partial"], true);
        assert_eq!(report["steps"][0]["status"], "captured");
        assert_eq!(report["steps"][1]["status"], "not_reached");
    }

    #[test]
    fn timeouts_offer_retry_skip_and_quit() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&OPEN);
        // The first capture times out; Enter retries and it works.
        backend.errors.borrow_mut().push_back(BackendError::Timeout);
        let (io, out) = FakeIo::new(&["", "", "", "", "n"]);
        let mut s = session(backend, io, tmp.path(), &SCREEN_STEPS[..3]);
        assert_eq!(s.run(), Outcome::Completed);
        let text = out.borrow().join("\n");
        assert!(text.contains("the mod did not answer in time"));
        assert!(text.contains("Press Enter to try again, s = skip this screen, q = quit"));
        assert_eq!(s.results()[0].attempts, 2);
        assert_eq!(s.results()[0].status, "captured");
        assert_eq!(s.results()[1].attempts, 1);

        let tmp = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&OPEN);
        backend.errors.borrow_mut().push_back(BackendError::Timeout);
        let (io, _) = FakeIo::new(&["", "s", "q"]);
        let mut s = session(backend, io, tmp.path(), &SCREEN_STEPS[..2]);
        s.run();
        assert_eq!(s.results()[0].status, "skipped");
        assert_eq!(s.results()[0].error.as_deref(), Some("timeout"));

        let tmp = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&OPEN);
        backend.errors.borrow_mut().push_back(BackendError::Timeout);
        let (io, _) = FakeIo::new(&["", "q"]);
        let mut s = session(backend, io, tmp.path(), &SCREEN_STEPS[..2]);
        assert_eq!(s.run(), Outcome::Quit);
        assert_eq!(s.results()[0].status, "failed");
    }

    #[test]
    fn a_disconnect_offers_to_wait_and_resumes() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&OPEN);
        backend
            .errors
            .borrow_mut()
            .push_back(BackendError::Disconnected);
        let (io, out) = FakeIo::new(&["", "", "n"]);
        let mut s = session(backend, io, tmp.path(), &SCREEN_STEPS[..1]);
        assert_eq!(s.run(), Outcome::Completed);
        let text = out.borrow().join("\n");
        assert!(text.contains("The game or the mod disconnected."));
        assert!(text.contains("Press Enter to wait for it to come back, q to quit"));
        assert_eq!(text.matches("Connected: game").count(), 2);
        assert_eq!(s.results()[0].status, "captured");
        assert_eq!(s.results()[0].attempts, 2);
    }

    #[test]
    fn a_disconnect_that_does_not_recover_ends_with_a_partial_report() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&OPEN);
        backend
            .errors
            .borrow_mut()
            .push_back(BackendError::Disconnected);
        let (io, out) = FakeIo::new(&["", "q"]);
        let mut s = session(backend, io, tmp.path(), &SCREEN_STEPS[..2]);
        assert_eq!(s.run(), Outcome::Disconnected);
        assert!(
            out.borrow()
                .join("\n")
                .contains("The game disconnected (partial report written).")
        );
        assert!(tmp.path().join("session-screen-test/report.json").exists());
    }

    #[test]
    fn waiting_for_the_game_prints_the_launch_command_and_gives_up() {
        let tmp = tempfile::tempdir().unwrap();
        let mut backend = FakeBackend::new(&OPEN);
        backend.connected_after = 3;
        let (io, out) = FakeIo::new(&["q"]);
        let mut s = session(backend, io, tmp.path(), SCREEN_STEPS);
        assert_eq!(s.run(), Outcome::Quit);
        let text = out.borrow().join("\n");
        assert!(text.contains(
            "Waiting for the game: start it with: me3 launch --game nightreign -p nr-mod-test"
        ));
        assert!(text.contains("Connected: game 1.03.3.0, mod 0.1.0."));
        assert!(s.io.slept >= 400);

        // Never connects: exit outcome and no report.
        let tmp = tempfile::tempdir().unwrap();
        let mut backend = FakeBackend::new(&OPEN);
        backend.connected_after = u32::MAX;
        let (io, out) = FakeIo::new(&[]);
        let mut s = session(backend, io, tmp.path(), SCREEN_STEPS);
        assert_eq!(s.run(), Outcome::NeverConnected);
        assert!(
            out.borrow()
                .join("\n")
                .contains("The game never connected.")
        );
        assert!(!tmp.path().join("session-screen-test/report.json").exists());
    }

    #[test]
    fn analysis_verdicts() {
        let mk = |labels: &[&'static str], open_keys: &[&'static str]| {
            let mut b = FakeBackend::new(open_keys);
            for l in labels {
                b.capture(l, "stack").unwrap();
                b.capture(l, "heap").unwrap();
            }
            b.captures()
        };
        // Nothing on stacks.
        let caps = mk(&["titre", "hold", "equip_duchess"], &[]);
        let a = analyze(&caps, &Hints::default());
        assert!(a.verdict.starts_with("No stack-resident"));
        assert!(a.presence_table[0].starts_with("(no stack-resident"));
        // Only on open equip screens.
        let caps = mk(
            &["titre", "hold", "equip_duchess", "equip_ironeye"],
            &["equip_duchess", "equip_ironeye"],
        );
        assert!(
            analyze(&caps, &Hints::default())
                .verdict
                .starts_with("GOOD")
        );
        // Only on one of two equip screens.
        let caps = mk(
            &["titre", "equip_duchess", "equip_ironeye"],
            &["equip_duchess"],
        );
        assert!(
            analyze(&caps, &Hints::default())
                .verdict
                .starts_with("PARTIAL")
        );
        // Also on a closed screen.
        let caps = mk(&["titre", "equip_duchess"], &["titre", "equip_duchess"]);
        assert!(
            analyze(&caps, &Hints::default())
                .verdict
                .starts_with("No signal")
        );
    }

    #[test]
    fn presence_table_is_aligned_text() {
        let caps = {
            let mut b = FakeBackend::new(&["equip_duchess"]);
            for l in ["titre", "equip_duchess"] {
                b.capture(l, "stack").unwrap();
            }
            b.captures()
        };
        let a = analyze(&caps, &Hints::default());
        let words = |l: &str| l.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(
            words(&a.presence_table[0]),
            ["object", "titre", "equip_duchess"]
        );
        assert_eq!(
            words(&a.presence_table[1]),
            ["AntiqueEquipDialog:t5:+0x1060", "0/1", "1/1"]
        );
        // The columns line up under their headers.
        let head = &a.presence_table[0];
        let row = &a.presence_table[1];
        assert_eq!(head.len(), row.len());
        assert_eq!(head.find("equip_duchess").unwrap() + 13, row.len());
    }

    #[test]
    fn args_parse() {
        let p = |a: &[&str]| SessionArgs::parse(a.iter().map(|s| s.to_string()));
        let a = p(&["screen", "--link-dir", "/l", "--save=/s", "--out", "/o"]).unwrap();
        assert_eq!(
            (a.name.as_str(), a.link_dir, a.save, a.out),
            ("screen", Some("/l".into()), Some("/s".into()), "/o".into())
        );
        assert_eq!(p(&["screen"]).unwrap().out, PathBuf::from("."));
        assert!(p(&[]).is_err());
        assert!(p(&["nope"]).unwrap_err().contains("unknown session"));
        assert!(p(&["screen", "--bad"]).is_err());
        assert!(p(&["screen", "--out"]).is_err());
        assert!(p(&["--help"]).unwrap().help);
    }

    #[test]
    fn utc_formatting() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(stamp_utc(1_796_385_900), "20261204-120500");
        assert_eq!(stamp_utc(951_782_400), "20000229-000000");
    }

    #[test]
    fn unreadable_save_gives_default_hints_silently() {
        let h = hints_from_save(None);
        assert_eq!((h.hero_a, h.hero_b, h.vessel_a), (Some(4), Some(3), None));
        let h = hints_from_save(Some(Path::new("/does/not/exist")));
        assert_eq!(h.vessel_b, None);
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("junk.sl2");
        std::fs::write(&f, b"not a save").unwrap();
        assert_eq!(hints_from_save(Some(&f)).vessel_a, None);
    }

    #[test]
    fn steps_are_the_documented_nine() {
        let labels: Vec<_> = SCREEN_STEPS.iter().map(|s| s.label).collect();
        assert_eq!(
            labels,
            [
                "titre",
                "hold",
                "equip_duchess",
                "equip_ironeye",
                "equip_hero3",
                "vessels_duchess",
                "all_presets",
                "save_preset_name",
                "hold_again"
            ]
        );
        assert!(SCREEN_STEPS[4].asks_name && SCREEN_STEPS[7].optional);
    }
}
