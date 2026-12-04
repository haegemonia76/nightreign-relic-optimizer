//! The UI must never call the browser's own alert/confirm/prompt: every dialog
//! goes through `assets/dialog.js`.

use std::fs;
use std::path::Path;

/// Offending calls in `text`: a bare or `window.` call of the three functions.
/// `Dialog.confirm(` and identifiers such as `confirmApply(` are fine.
fn offences(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let b = line.as_bytes();
        for name in ["alert", "confirm", "prompt"] {
            let pat = format!("{name}(");
            let mut from = 0;
            while let Some(i) = line[from..].find(&pat) {
                let at = from + i;
                let prev = if at == 0 { b' ' } else { b[at - 1] };
                let word = prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'$';
                let window = line[..at].ends_with("window.");
                if window || (!word && prev != b'.') {
                    found.push(format!("line {}: {}", n + 1, line.trim()));
                }
                from = at + pat.len();
            }
        }
    }
    found
}

#[test]
fn assets_do_not_use_browser_dialogs() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mut bad = Vec::new();
    let mut seen = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == "dialog.js" || !(name.ends_with(".js") || name == "index.html") {
            continue;
        }
        seen += 1;
        for o in offences(&fs::read_to_string(&path).unwrap()) {
            bad.push(format!("{name} {o}"));
        }
    }
    assert!(seen >= 5, "assets not found");
    assert!(bad.is_empty(), "browser dialogs used:\n{}", bad.join("\n"));
}

#[test]
fn detector_flags_real_calls_only() {
    assert!(!offences("if (window.confirm('x')) {}").is_empty());
    assert!(!offences("alert('x');").is_empty());
    assert!(!offences("const v = prompt('x');").is_empty());
    assert!(offences("await Dialog.confirm({});").is_empty());
    assert!(offences("function confirmApply(ev) {}").is_empty());
}
