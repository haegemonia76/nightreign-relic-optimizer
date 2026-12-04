//! In-game mod (see ADR 0007).
//!
//! Loaded by me3 as a plain native DLL. Entry flow: the loader calls `DllMain`
//! (Windows only), which does no real work under the loader lock: it only
//! spawns an init thread. That thread runs [`init`]. Every entry point catches
//! panics so the host game never crashes because of the mod.

pub mod apply;
pub mod gaitem;
pub mod guard;
pub mod link;
pub mod log;
pub mod probe;
pub mod screen;
pub mod signatures;

/// Mod initialisation, run on the init thread (never under the loader lock).
///
/// Steps run in this order; each later slice appends its step here and a step
/// that refuses must stop the chain (fail closed):
///
/// 1. log the start line (this slice);
/// 2. EAC guard (`guard`): prove the me3 host is present and EAC is absent;
/// 3. signature layer (`signatures`): locate game structures, check the build;
/// 4. local link (`link`): connect to the app on `127.0.0.1`;
/// 5. read-only probe (`probe`): starts after the link, reads only once the
///    app is connected.
///
/// The log path must have been set with [`log::set_dll_path`] beforehand,
/// otherwise nothing is written.
pub fn init() {
    log::info("init: started");
    #[cfg(windows)]
    if !entry::run_steps() {
        log::warn("init: stopped, the mod stays inert");
    }
}

#[cfg(windows)]
mod entry {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;
    use std::panic::catch_unwind;
    use std::path::PathBuf;
    use std::ptr;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{BOOL, CloseHandle, HMODULE, MAX_PATH, TRUE};
    use windows_sys::Win32::System::LibraryLoader::{
        DisableThreadLibraryCalls, GetModuleFileNameW,
    };
    use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
    use windows_sys::Win32::System::Threading::CreateThread;

    /// Path of the module `hinst`, or `None` if it cannot be resolved.
    fn module_path(hinst: usize) -> Option<PathBuf> {
        let mut buf = vec![0u16; MAX_PATH as usize];
        loop {
            // SAFETY: `buf` is valid for `buf.len()` u16 writes.
            let n =
                unsafe { GetModuleFileNameW(hinst as HMODULE, buf.as_mut_ptr(), buf.len() as u32) }
                    as usize;
            if n == 0 {
                return None;
            }
            if n < buf.len() {
                return Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
            }
            if buf.len() >= 32_768 {
                return None;
            }
            let new_len = buf.len() * 2;
            buf.resize(new_len, 0);
        }
    }

    /// Records the module path for the log (first call wins).
    fn record_path(hinst: usize) {
        if let Some(path) = module_path(hinst) {
            crate::log::set_dll_path(path);
        }
    }

    /// Process-lifetime holder of the link to the app.
    static LINK: Mutex<Option<crate::link::Link>> = Mutex::new(None);

    /// Steps after the start line: guard, build check, link. Returns `false`
    /// when a step refuses; nothing later in the chain has run then.
    pub(super) fn run_steps() -> bool {
        use crate::{guard, link, log, signatures};
        // 1. EAC guard: the first thing, before anything touches the game.
        if let guard::Verdict::Refuse(_) = guard::check(&|l| log::info(l)) {
            return false;
        }
        // 2. Game build gate, on the exe file on disk (the hash covers the file).
        let Some(exe) = module_path(0) else {
            log::warn("build: cannot resolve the game executable path");
            return false;
        };
        let bytes = match std::fs::read(&exe) {
            Ok(b) => b,
            Err(e) => {
                log::warn(&format!("build: cannot read {}: {e}", exe.display()));
                return false;
            }
        };
        let image = match signatures::Image::from_file(&bytes) {
            Ok(i) => i,
            Err(e) => {
                log::warn(&format!("build: not a PE image: {e}"));
                return false;
            }
        };
        if let Err(e) = signatures::verify_build(&image) {
            log::warn(&format!("build: refused: {e}"));
            return false;
        }
        let build = match signatures::GameBuild::from_image(&image) {
            Ok(b) => b,
            Err(e) => {
                log::warn(&format!("build: {e}"));
                return false;
            }
        };
        log::info(&format!(
            "build: known build, sha256 {}",
            build.sha256_hex()
        ));
        // 3. Local link to the app (loopback only, own thread).
        let Some(dll) = crate::log::dll_path() else {
            return false;
        };
        let dir = dll.parent().map(PathBuf::from).unwrap_or_default();
        let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
        let candidates = link::link_candidates(&dir, appdata.as_deref());
        let listed = link::describe_paths(&candidates);
        let mut cfg = link::LinkConfig::new(
            candidates,
            env!("CARGO_PKG_VERSION"),
            image.file_version().unwrap_or_default(),
            build.sha256_hex(),
        );
        cfg.log = log::info;
        if let Ok(mut slot) = LINK.lock() {
            *slot = Some(link::Link::start(cfg));
        }
        log::info(&format!(
            "link: started; looks for the link file in (newest wins): {listed}"
        ));
        // 4. Read-only memory probe; it only starts once the link exists and
        //    waits for a connected app before touching game memory.
        crate::probe::spawn(LinkTransport);
        true
    }

    /// Connects the probe to the process-wide link.
    struct LinkTransport;

    impl crate::probe::Transport for LinkTransport {
        fn connected(&self) -> bool {
            LINK.lock()
                .ok()
                .is_some_and(|g| g.as_ref().is_some_and(|l| l.is_connected()))
        }

        fn take_requests(&self) -> crate::probe::Requests {
            let mut out = crate::probe::Requests::default();
            let Ok(guard) = LINK.lock() else {
                return out;
            };
            let Some(link) = guard.as_ref() else {
                return out;
            };
            // Other app messages (`Refuse`, `Welcome`) have no consumer here.
            let now = std::time::Instant::now();
            for inbound in link.poll_timed() {
                let age = inbound.age(now);
                let mut note = |kind: &'static str, id: Option<u64>| {
                    out.received.push(crate::probe::Received { kind, id, age });
                };
                match inbound.message {
                    crate::link::AppMessage::ProbeRequest => {
                        note("probe", None);
                        out.probe = true;
                    }
                    crate::link::AppMessage::RelicsRequest => {
                        note("relics", None);
                        out.relics = true;
                    }
                    crate::link::AppMessage::StackRequest { request_id } => {
                        note("stack", Some(request_id));
                        out.stack = Some(request_id)
                    }
                    crate::link::AppMessage::ObjectsRequest {
                        request_id,
                        max_per_object,
                    } => {
                        note("objects", Some(request_id));
                        out.objects = Some((request_id, max_per_object))
                    }
                    crate::link::AppMessage::ScreenRequest { request_id, dump } => {
                        note("screen", Some(request_id));
                        out.screen = Some((request_id, dump))
                    }
                    crate::link::AppMessage::Apply {
                        request_id,
                        hero_type,
                        vessel_id,
                        relics,
                        dry_run,
                        replace,
                        confirmed,
                    } => {
                        note("apply", Some(request_id));
                        out.ops
                            .push(crate::probe::ApplyOp::Apply(crate::apply::ApplyRequest {
                                request_id,
                                hero_type,
                                vessel_id,
                                relics,
                                dry_run,
                                confirmed,
                                replace,
                            }))
                    }
                    crate::link::AppMessage::Undo {
                        request_id,
                        confirmed,
                    } => {
                        note("undo", Some(request_id));
                        out.ops
                            .push(crate::probe::ApplyOp::Undo(request_id, confirmed))
                    }
                    _ => {}
                }
            }
            out
        }

        fn send(&self, snapshot: nr_proto::ProbeSnapshot) {
            if let Ok(guard) = LINK.lock()
                && let Some(link) = guard.as_ref()
            {
                link.send(crate::link::ModMessage::Probe { snapshot });
            }
        }

        fn send_messages(&self, chunks: Vec<crate::link::ModMessage>) {
            if let Ok(guard) = LINK.lock()
                && let Some(link) = guard.as_ref()
            {
                for chunk in chunks {
                    link.send(chunk);
                }
            }
        }
    }

    /// Init thread body: runs outside the loader lock.
    unsafe extern "system" fn init_thread(param: *mut c_void) -> u32 {
        let hinst = param as usize;
        if let Err(payload) = catch_unwind(|| {
            record_path(hinst);
            crate::init();
        }) {
            crate::log::warn(&format!(
                "init: panicked: {}",
                crate::log::panic_message(&*payload)
            ));
        }
        0
    }

    /// Windows loader entry point. Only spawns the init thread on attach and
    /// logs on detach; never panics across the FFI boundary.
    ///
    /// # Safety
    /// Called by the Windows loader with its documented arguments.
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn DllMain(
        hinst: HMODULE,
        reason: u32,
        _reserved: *mut c_void,
    ) -> BOOL {
        let _ = catch_unwind(|| match reason {
            DLL_PROCESS_ATTACH => {
                // SAFETY: `hinst` is this module; we do not need thread
                // attach/detach notifications.
                unsafe { DisableThreadLibraryCalls(hinst) };
                // SAFETY: `init_thread` has the required signature and takes
                // the module handle by value.
                let handle = unsafe {
                    CreateThread(ptr::null(), 0, Some(init_thread), hinst, 0, ptr::null_mut())
                };
                if !handle.is_null() {
                    // SAFETY: handle was just returned by CreateThread; the
                    // thread keeps running after the handle is closed.
                    unsafe { CloseHandle(handle) };
                }
            }
            DLL_PROCESS_DETACH => {
                record_path(hinst as usize);
                crate::log::info("detach: clean unload");
            }
            _ => {}
        });
        TRUE
    }
}
