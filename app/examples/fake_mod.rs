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
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--hero" => {
                hero = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--hero needs a number")?;
            }
            "--closed" => open = false,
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
