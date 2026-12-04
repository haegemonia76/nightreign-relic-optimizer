//! `nr-app`: local relic optimizer serving its UI on 127.0.0.1.

use std::process::ExitCode;

use nr_app::cli::{Args, USAGE, run};

fn main() -> ExitCode {
    // `nr-app session <name> ...`: a guided, terminal-only session (no server).
    let mut argv = std::env::args().skip(1);
    if argv.next().as_deref() == Some("session") {
        return match nr_app::session::SessionArgs::parse(argv) {
            Ok(a) => ExitCode::from(nr_app::session::run_cli(a) as u8),
            Err(e) => {
                eprintln!("{e}");
                ExitCode::from(2)
            }
        };
    }
    let args = match Args::parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    if args.help {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    eprintln!("nightreign-relic-optimizer {}", env!("CARGO_PKG_VERSION"));
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
