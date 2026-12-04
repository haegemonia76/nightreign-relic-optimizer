//! `GET /api/mod/screen[?label=<text>&dump=1&scan=0&clear=1]`: labelled
//! observations of the relic screen's dialog objects (issue #28).
//!
//! Each call (unless `scan=0`) asks the mod for a fresh read-only scan and
//! appends it, under `label`, to the session's list, so one session can take
//! `label=title`, `label=hold`, `label=relic_screen_hero3`, ... and compare the
//! instance counts of every dialog class across them. The scan takes a few
//! seconds (see `docs/mod-probe.md`); the call waits for it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use crate::api::{ApiError, AppState};
use crate::modlink::{CaptureRecord, ScreenObservation};

pub mod diff;

/// How long a capture call waits (the mod scans first when it has no addresses).
const CAPTURE_WAIT: Duration = Duration::from_secs(40);

/// How long a stack scan call waits (the scan itself takes milliseconds).
const STACK_WAIT: Duration = Duration::from_secs(10);

/// How long a call waits for the mod's scan.
const SCAN_WAIT: Duration = Duration::from_secs(20);

/// Count of one class in one observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LabelCount {
    /// The observation's label.
    pub label: String,
    /// Instances found.
    pub count: u32,
    /// The scan covered everything (a 0 from an incomplete scan is no proof).
    pub complete: bool,
}

/// Counts of one class across all observations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClassSummary {
    /// Class name.
    pub class: String,
    /// One entry per observation, in order.
    pub counts: Vec<LabelCount>,
    /// One line, for example `AntiqueEquipDialog: title 0, hold 0, relic 1`.
    pub text: String,
}

/// Compares the instance counts of every class across `observations`. Pure.
pub fn summarise(observations: &[ScreenObservation]) -> Vec<ClassSummary> {
    let mut order: Vec<String> = Vec::new();
    for o in observations {
        for c in &o.snapshot.classes {
            if !order.contains(&c.class) {
                order.push(c.class.clone());
            }
        }
    }
    order
        .into_iter()
        .map(|class| {
            let counts: Vec<LabelCount> = observations
                .iter()
                .map(|o| LabelCount {
                    label: o.label.clone(),
                    count: o
                        .snapshot
                        .classes
                        .iter()
                        .find(|c| c.class == class)
                        .map_or(0, |c| c.count),
                    complete: o.snapshot.scan.complete,
                })
                .collect();
            let parts: Vec<String> = counts
                .iter()
                .map(|c| {
                    format!(
                        "{} {}{}",
                        c.label,
                        c.count,
                        if c.complete { "" } else { " (incomplete scan)" }
                    )
                })
                .collect();
            ClassSummary {
                text: format!("{class}: {}", parts.join(", ")),
                class,
                counts,
            }
        })
        .collect()
}

/// Percent-decodes a query value (`+` is a space).
fn decode(v: &str) -> String {
    let bytes = v.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len()
                && bytes[i + 1].is_ascii_hexdigit()
                && bytes[i + 2].is_ascii_hexdigit() =>
            {
                let h = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("00");
                out.push(u8::from_str_radix(h, 16).unwrap_or(b'?'));
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == key).then(|| decode(v))
    })
}

fn flag(query: &str, key: &str) -> bool {
    matches!(param(query, key).as_deref(), Some("1" | "true"))
}

/// A label as a file name part: letters, digits, `-` and `_` only.
fn file_label(label: &str) -> String {
    let l: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if l.is_empty() { "unlabelled".into() } else { l }
}

/// The capture as a file: a text header per object (`class address expected
/// length`) followed by that many raw bytes and a newline, after a first line
/// naming the label, number and hero byte.
pub fn encode_capture_bin(rec: &CaptureRecord) -> Vec<u8> {
    let mut out = format!(
        "NRCAP1 label={} n={} kind={} hero_byte={:?}\n",
        rec.label, rec.n, rec.kind, rec.snapshot.hero_byte
    )
    .into_bytes();
    for o in &rec.snapshot.objects {
        let key = o.key.as_deref().map_or(String::new(), |k| format!(" {k}"));
        out.extend_from_slice(
            format!(
                "{} {:#x} {} {}{key}\n",
                o.class,
                o.address,
                o.expected,
                o.bytes.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&o.bytes);
        out.push(b'\n');
    }
    out
}

fn save_capture(dir: &Path, rec: &CaptureRecord) -> Result<PathBuf, String> {
    let path = dir.join(format!("capture-{}-{}.bin", file_label(&rec.label), rec.n));
    std::fs::write(&path, encode_capture_bin(rec))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

fn capture_json(c: &CaptureRecord, raw: bool) -> Value {
    json!({
        "seq": c.seq,
        "label": c.label,
        "n": c.n,
        "kind": c.kind,
        "taken_unix": c.taken_unix,
        "stack_keys": stack_keys(c),
        "hero_byte": c.snapshot.hero_byte,
        "notes": c.snapshot.notes,
        "objects": c.snapshot.objects.iter().map(|o| json!({
            "class": o.class,
            "address": format!("{:#x}", o.address),
            "key": o.key,
            "expected": o.expected,
            "read": o.bytes.len(),
            "hex": raw.then(|| nr_proto::to_hex(&o.bytes)),
        })).collect::<Vec<_>>(),
    })
}

/// The keys of the stack-resident hits of a capture (without the `#obj` /
/// `#win` suffix), in order.
fn stack_keys(c: &CaptureRecord) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for o in &c.snapshot.objects {
        if let Some(k) = &o.key {
            let k = k.rsplit_once('#').map_or(k.as_str(), |(b, _)| b).to_owned();
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
    }
    keys
}

fn labels(query: &str, key: &str) -> Vec<String> {
    param(query, key)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

fn pick<'a>(all: &'a [CaptureRecord], wanted: &[String]) -> Vec<&'a CaptureRecord> {
    all.iter().filter(|c| wanted.contains(&c.label)).collect()
}

fn opt_num<T: std::str::FromStr>(query: &str, key: &str) -> Result<Option<T>, ApiError> {
    match param(query, key) {
        None => Ok(None),
        Some(s) if s.is_empty() => Ok(None),
        Some(s) => s
            .parse()
            .map(Some)
            .map_err(|_| ApiError::bad(format!("`{key}` must be a number"))),
    }
}

/// Why [`capture_once`] gave no capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureError {
    /// No mod is connected.
    NotConnected,
    /// The mod did not answer in time (or disconnected while waiting).
    Timeout,
}

/// One capture of `kind` (`heap` or `stack`) under `label`: asks the mod,
/// waits, stores it in `link` and, when `dir` is given, saves
/// `capture-<label>-<n>.bin` there. Shared by the HTTP endpoints and the
/// guided session.
pub fn capture_once(
    link: &crate::modlink::ModLink,
    dir: Option<&Path>,
    label: &str,
    kind: &str,
) -> Result<(CaptureRecord, Result<PathBuf, String>), CaptureError> {
    let requested = if kind == "stack" {
        link.request_stack()
    } else {
        link.request_objects()
    };
    let id = requested.ok_or(CaptureError::NotConnected)?;
    let wait = if kind == "stack" {
        STACK_WAIT
    } else {
        CAPTURE_WAIT
    };
    let snapshot = link.wait_objects(id, wait).ok_or(CaptureError::Timeout)?;
    let label = if label.is_empty() {
        "unlabelled"
    } else {
        label
    };
    let rec = link.record_capture(label, kind, snapshot);
    let saved = match dir {
        Some(dir) => save_capture(dir, &rec),
        None => Err("no directory to save to".to_owned()),
    };
    Ok((rec, saved))
}

/// The keys of the stack-resident hits of a capture (see `/api/mod/screen/stack`).
pub fn capture_stack_keys(c: &CaptureRecord) -> Vec<String> {
    stack_keys(c)
}

impl AppState {
    /// `GET /api/mod/screen/capture?label=<x>[&raw=1&n=<k>&clear=1]`: reads the
    /// dialog objects found by the mod's last scan (it scans first when it has
    /// none), stores the capture under `label` (several per label are fine),
    /// writes `capture-<label>-<n>.bin` next to the link file and returns a
    /// summary. With `raw=1` nothing is captured: the stored captures of
    /// `label` (or capture number `n` of it) are returned with their bytes as
    /// hex. With `clear=1` all stored captures are dropped.
    pub fn mod_screen_capture(&self, query: &str) -> Result<Value, ApiError> {
        let label = param(query, "label").unwrap_or_default();
        if label.chars().count() > 64 {
            return Err(ApiError::bad("`label` must be at most 64 characters"));
        }
        let Some(link) = self.modlink.link.as_ref() else {
            return Ok(json!({
                "status": "no_link",
                "message": "the app did not start the mod link (see /api/state, `mod`)",
            }));
        };
        if flag(query, "clear") {
            link.clear_captures();
            return Ok(json!({"status": "cleared", "captures": []}));
        }
        if flag(query, "raw") {
            let n: Option<u32> = opt_num(query, "n")?;
            let all = link.captures();
            let rows: Vec<Value> = all
                .iter()
                .filter(|c| (label.is_empty() || c.label == label) && n.is_none_or(|n| c.n == n))
                .map(|c| capture_json(c, true))
                .collect();
            return Ok(json!({"status": "raw", "captures": rows}));
        }
        self.take_capture(&label, "heap")
    }

    /// `GET /api/mod/screen/stack?label=<x>`: the fast mode. Asks the mod for a
    /// scan of the thread stacks only (a few MiB, well under 50 ms in the
    /// mod), stores the result as a capture of kind `stack` under `label`
    /// (the keyed stack-resident objects with their memory), saves it like
    /// [`AppState::mod_screen_capture`] and returns the hit keys, the per-thread
    /// notes and the presence matrix of all stored captures.
    pub fn mod_screen_stack(&self, query: &str) -> Result<Value, ApiError> {
        let label = param(query, "label").unwrap_or_default();
        if label.chars().count() > 64 {
            return Err(ApiError::bad("`label` must be at most 64 characters"));
        }
        if self.modlink.link.is_none() {
            return Ok(json!({
                "status": "no_link",
                "message": "the app did not start the mod link (see /api/state, `mod`)",
            }));
        }
        self.take_capture(&label, "stack")
    }

    /// Requests a capture of `kind` from the mod, waits for it, stores and
    /// saves it. `heap` is the full capture, `stack` the fast stack scan.
    fn take_capture(&self, label: &str, kind: &str) -> Result<Value, ApiError> {
        let Some(link) = self.modlink.link.as_ref() else {
            return Ok(json!({"status": "no_link"}));
        };
        let dir = self.modlink.link_file.as_deref().and_then(Path::parent);
        let (rec, saved) = match capture_once(link, dir, label, kind) {
            Ok(done) => done,
            Err(CaptureError::NotConnected) => {
                return Ok(json!({
                    "status": "mod_not_connected",
                    "message": "the in-game mod is not connected",
                }));
            }
            Err(CaptureError::Timeout) => {
                return Ok(json!({
                    "status": "timeout",
                    "message": "the mod did not answer the capture in time (still connected? see nr-mod.log)",
                }));
            }
        };
        let saved = saved.map(|p| p.display().to_string());
        let all = link.captures();
        let refs: Vec<&CaptureRecord> = all.iter().collect();
        let presence = diff::presence(&refs);
        Ok(json!({
            "status": "ok",
            "stack_hits": stack_keys(&rec).len(),
            "stack_keys": stack_keys(&rec),
            "thread_notes": rec.snapshot.notes,
            "presence": presence,
            "presence_table": presence.table,
            "capture": capture_json(&rec, false),
            "saved": saved.as_ref().ok(),
            "save_error": saved.as_ref().err(),
            "stored": all.iter().map(|c| json!({
                "seq": c.seq, "label": c.label, "n": c.n,
                "objects": c.snapshot.objects.len(),
                "bytes": c.snapshot.objects.iter().map(|o| o.bytes.len()).sum::<usize>(),
            })).collect::<Vec<_>>(),
        }))
    }

    /// `GET /api/mod/screen/diff?closed=<labels>&open=<labels>[&hero_a=<label>
    /// &hero_b=<label>&ha=<n>&hb=<n>&va=<vessel>&vb=<vessel>]`: finds words
    /// constant within the closed set and within the open set but different
    /// between them (state flag candidates), and, with `hero_a`/`hero_b`, words
    /// constant within each of two labelled relic-screen sets that differ
    /// between them (candidates for the displayed hero; `ha`/`hb` are the hero
    /// numbers, `va`/`vb` their current vessel ids, all optional hints).
    pub fn mod_screen_diff(&self, query: &str) -> Result<Value, ApiError> {
        let Some(link) = self.modlink.link.as_ref() else {
            return Ok(json!({
                "status": "no_link",
                "message": "the app did not start the mod link (see /api/state, `mod`)",
            }));
        };
        let all = link.captures();
        let (closed, open) = (labels(query, "closed"), labels(query, "open"));
        let (hero_a, hero_b) = (labels(query, "hero_a"), labels(query, "hero_b"));
        if (closed.is_empty() || open.is_empty()) && (hero_a.is_empty() || hero_b.is_empty()) {
            return Err(ApiError::bad(
                "give `closed` and `open` label lists, and/or `hero_a` and `hero_b`",
            ));
        }
        let state = (!closed.is_empty() && !open.is_empty()).then(|| {
            diff::diff(
                &pick(&all, &closed),
                &pick(&all, &open),
                &diff::Hints::default(),
            )
        });
        let hints = diff::Hints {
            hero_a: opt_num(query, "ha")?,
            hero_b: opt_num(query, "hb")?,
            vessel_a: opt_num(query, "va")?,
            vessel_b: opt_num(query, "vb")?,
        };
        let hero = (!hero_a.is_empty() && !hero_b.is_empty())
            .then(|| diff::diff(&pick(&all, &hero_a), &pick(&all, &hero_b), &hints));
        let mut summary = Vec::new();
        let used: Vec<String> = [&closed[..], &open[..], &hero_a[..], &hero_b[..]].concat();
        let used_caps = pick(&all, &used);
        let presence = diff::presence(&used_caps);
        if !presence.rows.is_empty() {
            summary.push("stack objects, captures where seen (key: label present/of):".to_owned());
            summary.extend(presence.table.iter().map(|l| format!("  {l}")));
        }
        if let Some(r) = &state {
            summary.push(format!(
                "open vs closed ({} vs {} captures): {}",
                r.captures_b,
                r.captures_a,
                if r.summary.is_empty() {
                    "no candidates".to_owned()
                } else {
                    String::new()
                }
            ));
            summary.extend(r.summary.iter().map(|l| format!("  {l}")));
        }
        if let Some(r) = &hero {
            summary.push(format!(
                "hero shown ({} vs {} captures): {}",
                r.captures_a,
                r.captures_b,
                if r.summary.is_empty() {
                    "no candidates".to_owned()
                } else {
                    String::new()
                }
            ));
            summary.extend(r.summary.iter().map(|l| format!("  {l}")));
        }
        Ok(json!({
            "status": "ok",
            "stored": all.len(),
            "presence": presence,
            "presence_table": presence.table,
            "summary": summary,
            "state_diff": state,
            "hero_diff": hero,
        }))
    }

    /// `GET /api/mod/screen`. See the module docs for the parameters.
    pub fn mod_screen(&self, query: &str) -> Result<Value, ApiError> {
        let label = param(query, "label").unwrap_or_default();
        if label.chars().count() > 64 {
            return Err(ApiError::bad("`label` must be at most 64 characters"));
        }
        let Some(link) = self.modlink.link.as_ref() else {
            return Ok(json!({
                "status": "no_link",
                "message": "the app did not start the mod link (see /api/state, `mod`)",
                "observations": [],
                "summary": [],
            }));
        };
        if flag(query, "clear") {
            link.clear_observations();
        }
        let mut status = "listed";
        let mut message = Value::Null;
        let mut latest = Value::Null;
        if param(query, "scan").as_deref() != Some("0") && !flag(query, "clear") {
            match link.request_screen(flag(query, "dump")) {
                None => {
                    status = "mod_not_connected";
                    message = json!("the in-game mod is not connected");
                }
                Some(id) => match link.wait_screen(id, SCAN_WAIT) {
                    Some(snapshot) => {
                        let label = if label.is_empty() {
                            "unlabelled"
                        } else {
                            &label
                        };
                        latest = json!(link.record_observation(label, snapshot));
                        status = "ok";
                    }
                    None => {
                        status = "timeout";
                        message = json!(
                            "the mod did not answer the scan in time (still connected? see nr-mod.log)"
                        );
                    }
                },
            }
        }
        let observations = link.observations();
        Ok(json!({
            "status": status,
            "message": message,
            "observation": latest,
            "summary": summarise(&observations),
            "observations": observations,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nr_proto::{ScreenClass, ScreenScanInfo, ScreenSnapshot};

    fn obs(label: &str, equip: u32, preset: u32, complete: bool) -> ScreenObservation {
        let class = |name: &str, count| ScreenClass {
            class: name.into(),
            count,
            addresses: vec![],
            stack_hits: 0,
            stack_addresses: vec![],
            stack_keys: vec![],
            dump: None,
            words: vec![],
        };
        ScreenObservation {
            seq: 1,
            label: label.into(),
            taken_unix: 0,
            snapshot: ScreenSnapshot {
                classes: vec![
                    class("AntiqueEquipDialog", equip),
                    class("AntiqueStandPresetDialog", preset),
                ],
                scan: ScreenScanInfo {
                    complete,
                    ..ScreenScanInfo::default()
                },
                ..ScreenSnapshot::default()
            },
        }
    }

    #[test]
    fn summary_lines_compare_counts_across_labels() {
        let s = summarise(&[
            obs("title", 0, 0, true),
            obs("hold", 0, 0, true),
            obs("relic_screen", 1, 0, true),
            obs("preset_dialog", 1, 1, false),
        ]);
        assert_eq!(s.len(), 2);
        assert_eq!(
            s[0].text,
            "AntiqueEquipDialog: title 0, hold 0, relic_screen 1, preset_dialog 1 (incomplete scan)"
        );
        assert_eq!(s[1].counts[3].count, 1);
        assert!(!s[1].counts[3].complete);
        assert!(summarise(&[]).is_empty());
    }

    #[test]
    fn query_values_are_decoded() {
        assert_eq!(
            param("label=relic%20screen+3&dump=1", "label").as_deref(),
            Some("relic screen 3")
        );
        assert!(flag("label=x&dump=1", "dump"));
        assert!(!flag("label=x", "dump"));
        assert_eq!(param("label=100%", "label").as_deref(), Some("100%"));
        assert_eq!(param("a=1", "label"), None);
    }

    mod handler {
        use super::*;
        use crate::api::{GameData, WeightsInfo};
        use crate::modlink::{ModLink, ModLinkConfig};
        use nr_core::gamedata::regulation::Regulation;
        use nr_core::gamedata::speffect::EffectValues;
        use nr_core::gamedata::texts::Texts;
        use nr_core::locate::Located;
        use nr_core::weights::WeightProfile;
        use nr_proto::{AppMessage, LINK_FILE_NAME, ModMessage, PROTOCOL_VERSION};
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpStream;
        use std::time::Instant;

        fn app() -> AppState {
            let (weights, _) = WeightProfile::builtin(None).unwrap();
            let data = Ok(GameData {
                regulation: Regulation::default(),
                texts: Texts::default(),
                values: EffectValues::build(&Regulation::default()),
            });
            AppState::new(
                Located::default(),
                data,
                weights,
                WeightsInfo::default(),
                Box::new(|| false),
            )
        }

        #[test]
        fn statuses_and_a_labelled_session() {
            assert_eq!(app().mod_screen("").unwrap()["status"], "no_link");
            assert_eq!(
                app()
                    .mod_screen(&format!("label={}", "x".repeat(65)))
                    .unwrap_err()
                    .status,
                400
            );

            let dir = tempfile::tempdir().unwrap();
            let mut st = app();
            let path = dir.path().join(LINK_FILE_NAME);
            let link = ModLink::start(ModLinkConfig::new(&path, "app-test")).unwrap();
            let port = link.port();
            let token = link.token().to_owned();
            st.modlink.attach(link, path);
            // Connected app without a mod.
            assert_eq!(
                st.mod_screen("label=a").unwrap()["status"],
                "mod_not_connected"
            );

            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut w = s.try_clone().unwrap();
            let mut r = BufReader::new(s);
            let send = |w: &mut TcpStream, m: &ModMessage| {
                w.write_all(&nr_proto::encode(m).unwrap()).unwrap();
            };
            send(
                &mut w,
                &ModMessage::Hello {
                    protocol: PROTOCOL_VERSION,
                    mod_version: "m".into(),
                    game_version: "g".into(),
                    build_hash: "h".into(),
                    token,
                },
            );
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let t0 = Instant::now();
            while !st.modlink.link.as_ref().unwrap().state().connected {
                assert!(t0.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(5));
            }

            // A fake mod answering each request with a scripted equip count.
            let answers = std::thread::spawn(move || {
                for equip in [0u32, 1] {
                    let mut l = String::new();
                    r.read_line(&mut l).unwrap();
                    let AppMessage::ScreenRequest { request_id, dump } =
                        nr_proto::decode_app(l.as_bytes()).unwrap()
                    else {
                        panic!("not a screen request")
                    };
                    assert_eq!(dump, equip == 1, "dump flag passed through");
                    send(
                        &mut w,
                        &ModMessage::ScreenScan {
                            request_id,
                            snapshot: obs("", equip, 0, true).snapshot,
                        },
                    );
                }
            });
            let v = st.mod_screen("label=hold").unwrap();
            assert_eq!(v["status"], "ok");
            assert_eq!(v["observation"]["label"], "hold");
            let v = st.mod_screen("label=relic%20screen&dump=1").unwrap();
            answers.join().unwrap();
            assert_eq!(v["observations"].as_array().unwrap().len(), 2);
            assert_eq!(
                v["summary"][0]["text"],
                "AntiqueEquipDialog: hold 0, relic screen 1"
            );
            // scan=0 only lists; clear=1 empties.
            let v = st.mod_screen("scan=0").unwrap();
            assert_eq!(
                (
                    v["status"].clone(),
                    v["observations"].as_array().unwrap().len()
                ),
                ("listed".into(), 2)
            );
            let v = st.mod_screen("clear=1").unwrap();
            assert_eq!(v["observations"].as_array().unwrap().len(), 0);
        }

        #[test]
        fn captures_are_stored_saved_diffed_and_returned_raw() {
            let dir = tempfile::tempdir().unwrap();
            let mut st = app();
            assert_eq!(
                st.mod_screen_capture("label=a").unwrap()["status"],
                "no_link"
            );
            assert_eq!(st.mod_screen_diff("closed=a").unwrap()["status"], "no_link");
            let path = dir.path().join(LINK_FILE_NAME);
            let link = ModLink::start(ModLinkConfig::new(&path, "app-test")).unwrap();
            let (port, token) = (link.port(), link.token().to_owned());
            st.modlink.attach(link, path);
            assert_eq!(
                st.mod_screen_capture("label=a").unwrap()["status"],
                "mod_not_connected"
            );
            assert_eq!(st.mod_screen_diff("").unwrap_err().status, 400);

            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut w = s.try_clone().unwrap();
            let mut r = BufReader::new(s);
            let send = |w: &mut TcpStream, m: &ModMessage| {
                w.write_all(&nr_proto::encode(m).unwrap()).unwrap();
            };
            send(
                &mut w,
                &ModMessage::Hello {
                    protocol: PROTOCOL_VERSION,
                    mod_version: "m".into(),
                    game_version: "g".into(),
                    build_hash: "h".into(),
                    token,
                },
            );
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let t0 = Instant::now();
            while !st.modlink.link.as_ref().unwrap().state().connected {
                assert!(t0.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(5));
            }
            // Flag word at offset 0x10: 0 while closed, 1 while open.
            let flags = [0u32, 0, 1, 1];
            let answers = std::thread::spawn(move || {
                for flag in flags {
                    let mut l = String::new();
                    r.read_line(&mut l).unwrap();
                    let AppMessage::ObjectsRequest { request_id, .. } =
                        nr_proto::decode_app(l.as_bytes()).unwrap()
                    else {
                        panic!("not an objects request")
                    };
                    let mut bytes = vec![0u8; 0x40];
                    bytes[0x10..0x14].copy_from_slice(&flag.to_le_bytes());
                    let snap = nr_proto::ObjectsSnapshot {
                        hero_byte: Some(4),
                        objects: vec![nr_proto::CapturedObject {
                            class: "AntiqueEquipDialog".into(),
                            address: 0x6283288,
                            expected: 0x40,
                            bytes,
                            key: None,
                        }],
                        notes: vec![],
                    };
                    for m in snap.to_messages(request_id) {
                        send(&mut w, &m);
                    }
                }
            });
            for label in ["hold", "hold", "relic list", "relic list"] {
                let v = st
                    .mod_screen_capture(&format!("label={}", label.replace(' ', "%20")))
                    .unwrap();
                assert_eq!(v["status"], "ok", "{v}");
            }
            answers.join().unwrap();
            // Files: the label is made file safe, the number counts per label.
            for f in [
                "capture-hold-1.bin",
                "capture-hold-2.bin",
                "capture-relic_list-1.bin",
                "capture-relic_list-2.bin",
            ] {
                let bin = std::fs::read(dir.path().join(f)).unwrap();
                assert!(bin.starts_with(b"NRCAP1 label="), "{f}");
                assert!(bin.windows(3).any(|w| w == b"\n\x00\x00"));
            }
            let bin = std::fs::read(dir.path().join("capture-relic_list-1.bin")).unwrap();
            let header = b"AntiqueEquipDialog 0x6283288 64 64\n";
            let at = bin.windows(header.len()).position(|w| w == header).unwrap() + header.len();
            assert_eq!(&bin[at + 0x10..at + 0x14], &1u32.to_le_bytes());

            let v = st.mod_screen_diff("closed=hold&open=relic%20list").unwrap();
            assert_eq!(v["stored"], 4);
            let d = &v["state_diff"]["objects"][0];
            assert_eq!(d["candidates"][0]["offset"], "0x10");
            assert_eq!(d["candidates"][0]["score"], 100);
            assert!(
                v["summary"][1]
                    .as_str()
                    .unwrap()
                    .contains("best +0x10: 0 -> 1")
            );
            assert_eq!(v["hero_diff"], Value::Null);
            // Hero mode needs both label lists.
            let v = st
                .mod_screen_diff("hero_a=hold&hero_b=relic%20list&ha=4&hb=x")
                .unwrap_err();
            assert_eq!(v.status, 400);
            let v = st
                .mod_screen_diff("hero_a=hold&hero_b=relic%20list&ha=0&hb=1")
                .unwrap();
            assert_eq!(
                v["hero_diff"]["objects"][0]["candidates"][0]["offset"],
                "0x10"
            );

            // Raw retrieval and clearing.
            let v = st
                .mod_screen_capture("raw=1&label=relic%20list&n=2")
                .unwrap();
            let caps = v["captures"].as_array().unwrap();
            assert_eq!(caps.len(), 1);
            assert_eq!(caps[0]["objects"][0]["read"], 64);
            assert_eq!(caps[0]["objects"][0]["hex"].as_str().unwrap().len(), 128);
            let v = st.mod_screen_capture("clear=1").unwrap();
            assert_eq!(v["status"], "cleared");
            assert_eq!(
                st.mod_screen_diff("closed=hold&open=x").unwrap()["state_diff"]["objects"]
                    .as_array()
                    .unwrap()
                    .len(),
                0
            );
        }

        #[test]
        fn stack_mode_stores_keyed_captures_and_reports_the_presence_matrix() {
            let dir = tempfile::tempdir().unwrap();
            let mut st = app();
            assert_eq!(st.mod_screen_stack("label=a").unwrap()["status"], "no_link");
            let path = dir.path().join(LINK_FILE_NAME);
            let link = ModLink::start(ModLinkConfig::new(&path, "app-test")).unwrap();
            let (port, token) = (link.port(), link.token().to_owned());
            st.modlink.attach(link, path);
            assert_eq!(
                st.mod_screen_stack("label=a").unwrap()["status"],
                "mod_not_connected"
            );
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut w = s.try_clone().unwrap();
            let mut r = BufReader::new(s);
            let send = |w: &mut TcpStream, m: &ModMessage| {
                w.write_all(&nr_proto::encode(m).unwrap()).unwrap();
            };
            send(
                &mut w,
                &ModMessage::Hello {
                    protocol: PROTOCOL_VERSION,
                    mod_version: "m".into(),
                    game_version: "g".into(),
                    build_hash: "h".into(),
                    token,
                },
            );
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let t0 = Instant::now();
            while !st.modlink.link.as_ref().unwrap().state().connected {
                assert!(t0.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(5));
            }
            let key = "stack:AntiqueEquipDialog:t5:+0x1060";
            // First answer: nothing on the stacks (hold); then the object (open).
            let answers = std::thread::spawn(move || {
                for open in [false, true] {
                    let mut l = String::new();
                    r.read_line(&mut l).unwrap();
                    let AppMessage::StackRequest { request_id } =
                        nr_proto::decode_app(l.as_bytes()).unwrap()
                    else {
                        panic!("not a stack request")
                    };
                    let objects = if open {
                        vec![nr_proto::CapturedObject {
                            class: "AntiqueEquipDialog".into(),
                            address: 0x7ffe_0000_1000,
                            expected: 0x200,
                            bytes: vec![0; 0x200],
                            key: Some(format!("{key}#win")),
                        }]
                    } else {
                        vec![]
                    };
                    let snap = nr_proto::ObjectsSnapshot {
                        hero_byte: Some(4),
                        objects,
                        notes: vec!["stack scan: 1 threads, 0 KiB read".into()],
                    };
                    for m in snap.to_messages(request_id) {
                        send(&mut w, &m);
                    }
                }
            });
            let v = st.mod_screen_stack("label=hold").unwrap();
            assert_eq!(v["status"], "ok");
            assert_eq!(v["stack_hits"], 0);
            assert_eq!(v["capture"]["kind"], "stack");
            assert_eq!(v["presence"]["rows"].as_array().unwrap().len(), 0);
            let v = st.mod_screen_stack("label=equip_duchess").unwrap();
            answers.join().unwrap();
            assert_eq!(v["stack_keys"][0], key);
            assert_eq!(v["thread_notes"][0], "stack scan: 1 threads, 0 KiB read");
            assert_eq!(v["presence"]["rows"][0]["seen_in"], "equip_duchess");
            assert_eq!(
                v["presence_table"][0],
                format!("{key}: hold 0/1, equip_duchess 1/1")
            );
            // The capture file carries the key in the object header line.
            let bin = std::fs::read(dir.path().join("capture-equip_duchess-1.bin")).unwrap();
            assert!(bin.starts_with(b"NRCAP1 label=equip_duchess n=1 kind=stack"));
            let hdr = format!("AntiqueEquipDialog 0x7ffe00001000 512 512 {key}#win\n");
            assert!(bin.windows(hdr.len()).any(|w| w == hdr.as_bytes()));
            // The diff response leads with the matrix.
            let v = st
                .mod_screen_diff("closed=hold&open=equip_duchess")
                .unwrap();
            assert!(
                v["summary"][0]
                    .as_str()
                    .unwrap()
                    .contains("captures where seen")
            );
            assert!(v["summary"][1].as_str().unwrap().contains(key));
        }
    }
}
