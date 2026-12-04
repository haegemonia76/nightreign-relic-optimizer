//! A stand-in for the in-game mod, to try the app's "Apply in game" UI without
//! the game: it uses the real mod-side link client, reads `nr-link.json` the app
//! wrote, announces itself, reports a hero and a loaded character (no relic
//! inventory, so a real save's relics cannot be translated: the app refuses
//! with "wait for the inventory"; the UI paths up to there can be tried), and
//! answers every apply request with a made-up plan.
//!
//! ```sh
//! cargo run -p nr-app --example fake_mod -- <link dir or nr-link.json> \
//!     [--hero N] [--closed] [--answer ok|error|silent] [--delay-ms N]
//! ```
//!
//! `--demo-screen` makes it answer the guided session's stack and object
//! requests (`nr-app session screen`) with a scripted equip-screen object that
//! exists only on steps 3 to 8 (4 requests per step), and the shown hero in a
//! word of it (Duchess 4, Ironeye 3, a third hero 2).
//!
//! `--inventory` also sends an empty relic inventory, so the app accepts a
//! build whose six slots are all empty (`relics: [0,0,0,0,0,0]`) and forwards
//! it, which is enough to try apply, refusal and timeout paths without game
//! memory.
//!
//! `--hero N` is the hero_type (1-10) the fake game shows (default 3),
//! `--closed` reports the relic list as closed, `--answer` is how apply
//! requests are answered (default `ok`; `silent` never answers, which makes
//! the app time out). `--delay-ms N` waits N milliseconds before every
//! answer: longer than the app's apply wait (30 s) it makes the app time out
//! and then exercises `GET /api/mod/last-apply` and the UI's late-answer
//! message (tests shorten the wait with `ModIntegration::apply_timeout`). It never touches any file but reading the link file.

use std::path::PathBuf;
use std::time::Duration;

use nr_mod::link::{AppMessage, Link, LinkConfig, ModMessage};

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let target: PathBuf = args
        .next()
        .ok_or("usage: fake_mod <link dir or nr-link.json> [--hero N] [--closed] [--answer ok|error|silent] [--delay-ms N]")?
        .into();
    let (mut hero, mut open, mut answer) = (3u8, true, "ok".to_owned());
    let (mut demo, mut requests, mut inventory) = (false, 0u64, false);
    let mut delay = Duration::ZERO;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--hero" => {
                hero = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--hero needs a number")?;
            }
            "--closed" => open = false,
            "--demo-screen" => demo = true,
            "--inventory" => inventory = true,
            "--delay-ms" => {
                delay = Duration::from_millis(
                    args.next()
                        .and_then(|v| v.parse().ok())
                        .ok_or("--delay-ms needs a number")?,
                );
            }
            "--answer" => answer = args.next().ok_or("--answer needs a value")?,
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    let link_file = if target.is_dir() {
        target.join(nr_proto::LINK_FILE_NAME)
    } else {
        target
    };
    let link = Link::start(LinkConfig::new(
        vec![link_file],
        "0.0.0-fake",
        "1.03.3.0",
        "fake-build-hash",
    ));
    eprintln!("fake mod: hero {hero}, relic list open: {open}, answers: {answer}");
    let mut announced = false;
    let mut pending = false;
    loop {
        if link.is_connected() && !announced {
            eprintln!("fake mod: connected");
            link.send(ModMessage::Hero {
                hero_type: Some(hero),
            });
            link.send(ModMessage::Screen {
                relic_list_open: open,
                hero_type: Some(hero),
            });
            link.send(ModMessage::Probe {
                snapshot: nr_proto::ProbeSnapshot {
                    game_data_man_ok: true,
                    hero_type: Some(hero),
                    character_loaded: Some(true),
                    ..Default::default()
                },
            });
            if inventory {
                for chunk in nr_proto::RelicsSnapshot::default().to_chunks(1) {
                    link.send(chunk);
                }
            }
            announced = true;
        } else if !link.is_connected() {
            announced = false;
        }
        for message in link.poll() {
            let capture = match &message {
                AppMessage::StackRequest { request_id } => Some((*request_id, false)),
                AppMessage::ObjectsRequest { request_id, .. } => Some((*request_id, true)),
                _ => None,
            };
            if let (true, Some((id, heap))) = (demo, capture) {
                let step = requests / 4;
                requests += 1;
                eprintln!(
                    "fake mod: {} request {id} (step {})",
                    if heap { "object" } else { "stack" },
                    step + 1
                );
                let mut objects = Vec::new();
                if (2..=7).contains(&step) {
                    let shown = match step {
                        3 => 3u32,
                        4 => 2,
                        _ => 4,
                    };
                    let mut bytes = vec![0u8; 0x200];
                    bytes[0x10..0x14].copy_from_slice(&shown.to_le_bytes());
                    objects.push(nr_proto::CapturedObject {
                        class: "AntiqueEquipDialog".into(),
                        address: 0x7ffe_0000_1000 + requests * 0x40,
                        expected: 0x200,
                        bytes,
                        key: Some("stack:AntiqueEquipDialog:t1234:+0x1060#win".into()),
                    });
                }
                if heap {
                    objects.push(nr_proto::CapturedObject {
                        class: "AntiqueEquipDialog".into(),
                        address: 0x6283288,
                        expected: 0x80,
                        bytes: vec![7; 0x80],
                        key: None,
                    });
                }
                let snapshot = nr_proto::ObjectsSnapshot {
                    hero_byte: Some(4),
                    objects,
                    notes: vec![
                        "stack scan: 3 threads, 640 KiB read, 0 hits, 180 us".into(),
                        "thread 1234 start rva 0x5a2f10 stack 0x7ffe00000000-0x7ffe00100000 hits []".into(),
                        "thread 1301 start rva 0x6b0020 stack 0x7ffe00200000-0x7ffe00300000 hits []".into(),
                        "thread 1302 start 0x7ff800001000 stack 0x7ffe00400000-0x7ffe00500000 hits []".into(),
                    ],
                };
                for m in snapshot.to_messages(id) {
                    link.send(m);
                }
                continue;
            }
            if let AppMessage::Apply {
                request_id,
                hero_type,
                vessel_id,
                relics,
                dry_run,
                ..
            } = message
            {
                eprintln!(
                    "fake mod: apply #{request_id}: hero {hero_type}, vessel {vessel_id}, relics {relics:08x?}, dry run: {dry_run}"
                );
                let reply = match answer.as_str() {
                    "ok" => Some(None),
                    "error" => Some(Some("apply is not implemented in this fake".to_owned())),
                    _ => None,
                };
                if let Some(error) = reply {
                    std::thread::sleep(delay);
                    pending |= error.is_none() && !dry_run;
                    link.send(ModMessage::ApplyResult {
                        request_id,
                        ok: error.is_none(),
                        error: error.clone(),
                        dry_run,
                        plan: error.is_none().then(|| nr_proto::ApplyPlan {
                            hero_type,
                            vessel_id,
                            old_relics: [0; 6],
                            new_relics: relics,
                            old_current_vessel: Some(vessel_id),
                            new_current_vessel: vessel_id,
                            mechanism: "fake".into(),
                            steps: vec![],
                        }),
                        undo_available: pending,
                    });
                }
            } else if let AppMessage::Undo { request_id, .. } = message {
                let ok = std::mem::take(&mut pending);
                link.send(ModMessage::UndoResult {
                    request_id,
                    ok,
                    error: (!ok).then(|| "there is nothing to undo".to_owned()),
                    plan: None,
                    undo_available: false,
                });
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
