//! `GET /api/mod/screen[?label=<text>&dump=1&scan=0&clear=1]`: labelled
//! observations of the relic screen's dialog objects (issue #28).
//!
//! Each call (unless `scan=0`) asks the mod for a fresh read-only scan and
//! appends it, under `label`, to the session's list, so one session can take
//! `label=title`, `label=hold`, `label=relic_screen_hero3`, ... and compare the
//! instance counts of every dialog class across them. The scan takes a few
//! seconds (see `docs/mod-probe.md`); the call waits for it.

use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use crate::api::{ApiError, AppState};
use crate::modlink::ScreenObservation;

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

impl AppState {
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
    }
}
