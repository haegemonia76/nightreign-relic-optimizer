//! A stand-in for the in-game mod, to try the app's "Apply in game" UI without
//! the game: it uses the real mod-side link client, reads `nr-link.json` the app
//! wrote, announces itself, reports a hero and the relic screen, and answers
//! every apply request.
//!
//! ```sh
//! cargo run -p nr-app --example fake_mod -- <link dir or nr-link.json> \
//!     [--hero N] [--closed] [--answer ok|error|silent]
//! ```
//!
//! `--demo-screen` makes it answer the guided session's stack and object
//! requests (`nr-app session screen`) with a scripted equip-screen object that
//! exists only on steps 3 to 8 (4 requests per step), and the shown hero in a
//! word of it (Duchess 4, Ironeye 3, a third hero 2).
//!
//! `--hero N` is the hero_type (1-10) the fake game shows (default 3),
//! `--closed` reports the relic list as closed, `--answer` is how apply
//! requests are answered (default `ok`; `silent` never answers, which makes
//! the app time out). It never touches any file but reading the link file.

use std::path::PathBuf;
use std::time::Duration;

use nr_mod::link::{AppMessage, Link, LinkConfig, ModMessage};

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let target: PathBuf = args
        .next()
        .ok_or("usage: fake_mod <link dir or nr-link.json> [--hero N] [--closed] [--answer ok|error|silent]")?
        .into();
    let (mut hero, mut open, mut answer) = (3u8, true, "ok".to_owned());
    let (mut demo, mut requests) = (false, 0u64);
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
        link_file,
        "0.0.0-fake",
        "1.03.3.0",
        "fake-build-hash",
    ));
    eprintln!("fake mod: hero {hero}, relic list open: {open}, answers: {answer}");
    let mut announced = false;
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
                    link.send(ModMessage::ApplyResult {
                        request_id,
                        ok: error.is_none(),
                        error,
                    });
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
