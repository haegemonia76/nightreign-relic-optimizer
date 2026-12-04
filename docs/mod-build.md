# Building and loading the in-game mod

The mod (`mod/`, crate `nr-mod`) is a plain Windows DLL for `x86_64-pc-windows-msvc`, loaded by me3 as a native (ADR 0007). It is built on Linux with `cargo-xwin`. Use it offline or in co-op only, never with Easy Anti-Cheat running (see the README warning).

## Build

Prerequisites: `rustup` with the `x86_64-pc-windows-msvc` target and `cargo-xwin` with its MSVC sysroot cache already populated.

```sh
cargo xwin build --release --target x86_64-pc-windows-msvc --offline -p nr-mod
```

Drop `--offline` the first time if a dependency or the sysroot is not cached yet. The DLL is written to:

```
target/x86_64-pc-windows-msvc/release/nr_mod.dll
```

`.cargo/config.toml` links the C runtime statically, so the DLL imports only `kernel32.dll`, `ntdll.dll` and an `api-ms-win-core-synch` API set, and exports only `DllMain`. Check with `llvm-objdump -p target/x86_64-pc-windows-msvc/release/nr_mod.dll`.

The host build is unaffected: `cargo check -p nr-mod` and `cargo test -p nr-mod` run on Linux.

## Lint the Windows code

The `#[cfg(windows)]` code (DllMain, the ProcessWriter, the spawn path, the guard's process readers, the probe/screen/gaitem/apply readers) is not compiled on the host, so the host clippy does not see it. Lint it with the Windows target:

```sh
cargo xwin clippy --target x86_64-pc-windows-msvc --offline -p nr-mod --all-targets -- -D warnings
```

This is expected to finish with no warnings (VERIFIED with `cargo xwin clippy` on the maintainer's machine). Run it together with the host `cargo clippy -p nr-mod --all-targets -- -D warnings` before changing `mod/`.

## Add it to an me3 profile

Copy `nr_mod.dll` to a folder of your choice and add a `[[natives]]` entry to a copy of your me3 profile (single quotes avoid escaping backslashes; relative paths are relative to the profile):

```toml
[[natives]]
path = '<PATH-TO>/nr_mod.dll'
```

`load_early` is not needed. me3 does not require any export from a native, and its optional `initializer`/`finalizer` symbol settings are not used: leave them out. Launch the game through `me3 launch`, never through Steam's Play button or `start_protected_game.exe`.

## Read the log

The mod writes `nr-mod.log` in the same folder as the DLL, appending one line per event: UTC timestamp, level, crate version, process id, DLL path, message. Expected lines on a normal run:

```
<timestamp> INFO nr-mod <version> pid=<pid> module=<dll path> init: started
<timestamp> INFO nr-mod <version> pid=<pid> module=<dll path> detach: clean unload
```

If the file is missing, the DLL was not loaded (check me3's own log under `~/.local/share/me3/logs/<profile>/`) or the folder is not writable. The mod never crashes the game: every entry point catches panics and a failed log write is ignored.
