//! Check every signature and the build gate against a real `nightreign.exe`,
//! offline. Usage:
//!
//! ```text
//! cargo run -p nr-mod --release --example verify_signatures -- [path/to/nightreign.exe]
//! ```
//!
//! Without an argument the path is `$NR_GAME_DIR/nightreign.exe`. Exit code 0
//! only if the build is known and every signature and vtable is unique and, when
//! pinned, at its reference address.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use nr_mod::signatures::{
    GameBuild, Image, KNOWN_BUILDS, SIGNATURES, VTABLES, find_unique, find_vtable, verify_build,
};

fn main() -> ExitCode {
    let path = match std::env::args_os().nth(1) {
        Some(p) => PathBuf::from(p),
        None => match std::env::var_os("NR_GAME_DIR") {
            Some(dir) => PathBuf::from(dir).join("nightreign.exe"),
            None => {
                eprintln!("usage: verify_signatures <path to nightreign.exe> (or set NR_GAME_DIR)");
                return ExitCode::from(2);
            }
        },
    };
    let t = Instant::now();
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("cannot read {}: {e}", path.display());
            return ExitCode::from(2);
        }
    };
    println!(
        "file: {} ({} bytes, read in {:.2?})",
        path.display(),
        data.len(),
        t.elapsed()
    );
    let image = match Image::from_file(&data) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("not a usable PE image: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut failures = 0usize;

    let t = Instant::now();
    match GameBuild::from_image(&image) {
        Ok(b) => println!(
            "build: version {} size {} sha256 {} (hashed in {:.2?})",
            b.file_version.as_deref().unwrap_or("unknown"),
            b.size,
            b.sha256_hex(),
            t.elapsed()
        ),
        Err(e) => {
            println!("build: {e}");
            failures += 1;
        }
    }
    match verify_build(&image) {
        Ok(()) => {
            let known: Vec<_> = KNOWN_BUILDS.iter().map(|k| k.version).collect();
            println!("build check: OK (known: {})", known.join(", "));
        }
        Err(e) => {
            println!("build check: REFUSED: {e}");
            failures += 1;
        }
    }

    for s in SIGNATURES {
        let t = Instant::now();
        let r = find_unique(&image, s);
        let dt = t.elapsed();
        match r {
            Ok(m) => {
                let mut note = String::new();
                if s.expected_rva.is_some_and(|e| e != m.rva)
                    || (s.expected_target.is_some() && s.expected_target != m.target)
                {
                    note = " MOVED (differs from reference build)".into();
                    failures += 1;
                }
                let target = m.target.map_or(String::new(), |t| format!(" -> {t:#x}"));
                println!(
                    "sig  {:<28} unique   rva {:#010x}{target}{note}  [{dt:.2?}]",
                    s.name, m.rva
                );
            }
            Err(e) => {
                println!("sig  {:<28} FAILED: {e}  [{dt:.2?}]", s.name);
                failures += 1;
            }
        }
    }

    for v in VTABLES {
        let t = Instant::now();
        let r = find_vtable(&image, v.class);
        let dt = t.elapsed();
        match r {
            Ok(rva) => {
                let mut note = "";
                if v.expected_rva.is_some_and(|e| e != rva) {
                    note = " MOVED (differs from reference build)";
                    failures += 1;
                }
                println!(
                    "vtbl {:<28} unique   rva {rva:#010x}{note}  [{dt:.2?}]",
                    v.name
                );
            }
            Err(e) => {
                println!("vtbl {:<28} FAILED: {e}  [{dt:.2?}]", v.name);
                failures += 1;
            }
        }
    }

    if failures == 0 {
        println!(
            "all {} signatures and {} vtables OK",
            SIGNATURES.len(),
            VTABLES.len()
        );
        ExitCode::SUCCESS
    } else {
        println!("{failures} check(s) failed");
        ExitCode::FAILURE
    }
}
