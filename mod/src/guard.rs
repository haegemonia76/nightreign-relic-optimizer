//! Fail-closed launch guard (ADR 0007, risk 2).
//!
//! The mod may initialise only with positive proof that it runs under the
//! me3 host (`me3_mod_host.dll` is loaded in this process) and with no
//! anti-cheat indicator. Everything unknown refuses. The decision is a pure
//! function ([`evaluate`]) over [`Inputs`]; the Windows glue ([`collect`],
//! [`check`]) only gathers those inputs. Nothing here installs a hook.
//!
//! # Wiring (for `lib.rs`)
//!
//! Call it on the spawned init thread, never inside `DllMain`'s loader lock,
//! before any hook, memory read or socket is created:
//!
//! ```ignore
//! if let guard::Verdict::Refuse(_) = guard::check(&|line| log::info(line)) {
//!     return; // stay inert: no hooks, no memory reads, no socket
//! }
//! ```
//!
//! `check` already logs one line with the verdict through the callback.
//! Re-run it every time the link to the app is (re)established.
//!
//! # Evidence status
//!
//! The me3 host module name is VERIFIED (maintainer's me3 logs, ADR 0007
//! 1e). The anti-cheat indicators below come from the ADR: the bootstrapper
//! `start_protected_game.exe`, the `-anticheat_settings=` argument and
//! `EOS_ANTICHEAT_BOOTSTRAPPER_*` variables are VERIFIED as strings in the
//! bootstrapper; that they appear in the game process is INFERRED (ADR 2d:
//! UNKNOWN without running EAC). The `EasyAntiCheat*` module prefix is
//! INFERRED from the public EAC file names (`EasyAntiCheat_EOS.exe`,
//! `EasyAntiCheat_EOS_Setup.exe`). `EOSSDK-Win64-Shipping.dll` is neutral: it
//! also loads without EAC.

use std::fmt;

/// Module name that proves the process runs under the me3 host.
pub const HOST_MODULE: &str = "me3_mod_host.dll";
/// Image name of the EAC bootstrapper.
pub const EAC_BOOTSTRAPPER: &str = "start_protected_game.exe";
/// Prefix of EAC client/service module and image names.
pub const EAC_PREFIX: &str = "easyanticheat";
/// Command-line argument the bootstrapper passes to the game.
pub const EAC_CMDLINE_MARKER: &str = "-anticheat_settings";
/// Environment variable prefix set by the EAC bootstrapper.
pub const EAC_ENV_PREFIX: &str = "EOS_ANTICHEAT_";

/// One process in the ancestor chain.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessInfo {
    /// Image file name, e.g. `me3-launcher.exe`.
    pub name: String,
    /// Full image path when known.
    pub exe_path: Option<String>,
    /// Command line when known.
    pub cmdline: Option<String>,
}

/// Everything the guard looks at. Collected once per check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inputs {
    /// Ancestors of the current process, nearest parent first. May be
    /// empty when the parent already exited.
    pub parent_chain: Vec<ProcessInfo>,
    /// File names of the modules loaded in the current process.
    pub module_names: Vec<String>,
    /// Command line of the current process.
    pub command_line: String,
    /// Environment of the current process.
    pub env: Vec<(String, String)>,
}

/// Why initialisation is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// An ancestor process is the EAC bootstrapper (or an EAC image).
    EacParent(String),
    /// An EAC module is loaded in this process.
    EacModule(String),
    /// The command line carries an EAC marker.
    EacCommandLine,
    /// The environment carries an EAC variable (name).
    EacEnvironment(String),
    /// `me3_mod_host.dll` is not loaded: no proof of an me3 launch.
    NoHostModule,
    /// The inputs could not be collected (platform error text).
    CollectionFailed(String),
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::EacParent(n) => {
                write!(f, "started through Easy Anti-Cheat (ancestor process {n})")
            }
            Reason::EacModule(n) => write!(f, "Easy Anti-Cheat module loaded ({n})"),
            Reason::EacCommandLine => write!(f, "Easy Anti-Cheat argument on the command line"),
            Reason::EacEnvironment(n) => {
                write!(f, "Easy Anti-Cheat environment variable set ({n})")
            }
            Reason::NoHostModule => write!(
                f,
                "me3 host module ({HOST_MODULE}) not loaded: cannot prove an me3 launch"
            ),
            Reason::CollectionFailed(e) => write!(f, "could not inspect the process: {e}"),
        }
    }
}

/// Outcome of the guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Proven me3 launch and no anti-cheat indicator.
    Allow,
    /// Stay inert; the reason is for the log line.
    Refuse(Reason),
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Verdict::Allow => write!(
                f,
                "guard: allow (me3 host present, no anti-cheat indicator)"
            ),
            Verdict::Refuse(r) => write!(f, "guard: refuse, mod stays inert: {r}"),
        }
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn is_eac_image(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == EAC_BOOTSTRAPPER || n.starts_with(EAC_PREFIX)
}

/// Pure decision. Allow only when the host module is loaded and no EAC
/// indicator is found; anti-cheat signals are reported before a missing
/// host (they are the more specific finding).
pub fn evaluate(inputs: &Inputs) -> Verdict {
    for p in &inputs.parent_chain {
        let by_path = p.exe_path.as_deref().map(file_name);
        for n in std::iter::once(p.name.as_str()).chain(by_path) {
            if is_eac_image(file_name(n)) {
                return Verdict::Refuse(Reason::EacParent(n.to_owned()));
            }
        }
        if let Some(c) = &p.cmdline {
            let c = c.to_ascii_lowercase();
            if c.contains(EAC_BOOTSTRAPPER) || c.contains(EAC_CMDLINE_MARKER) {
                return Verdict::Refuse(Reason::EacParent(p.name.clone()));
            }
        }
    }
    for m in &inputs.module_names {
        if m.to_ascii_lowercase().starts_with(EAC_PREFIX) {
            return Verdict::Refuse(Reason::EacModule(m.clone()));
        }
    }
    let cl = inputs.command_line.to_ascii_lowercase();
    if cl.contains(EAC_CMDLINE_MARKER) || cl.contains(EAC_BOOTSTRAPPER) {
        return Verdict::Refuse(Reason::EacCommandLine);
    }
    for (k, _) in &inputs.env {
        if k.to_ascii_uppercase().starts_with(EAC_ENV_PREFIX) {
            return Verdict::Refuse(Reason::EacEnvironment(k.clone()));
        }
    }
    if !inputs
        .module_names
        .iter()
        .any(|m| m.eq_ignore_ascii_case(HOST_MODULE))
    {
        return Verdict::Refuse(Reason::NoHostModule);
    }
    Verdict::Allow
}

/// Collects the inputs of the current process and evaluates them, logging
/// the verdict through `log`. Any collection failure refuses.
#[cfg(windows)]
pub fn check(log: &dyn Fn(&str)) -> Verdict {
    let verdict = match collect() {
        Ok(inputs) => evaluate(&inputs),
        Err(e) => Verdict::Refuse(Reason::CollectionFailed(e)),
    };
    log(&verdict.to_string());
    verdict
}

/// Gathers [`Inputs`] for the current process (Toolhelp snapshots,
/// `GetCommandLineW`, the environment block).
#[cfg(windows)]
pub fn collect() -> Result<Inputs, String> {
    use std::collections::HashMap;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    let pid = unsafe { GetCurrentProcessId() };
    let procs = win::processes()?;
    let by_pid: HashMap<u32, &(u32, String)> = procs.iter().map(|(p, v)| (*p, v)).collect();
    let mut chain = Vec::new();
    let mut seen = vec![pid];
    let mut cur = pid;
    while let Some((ppid, _)) = by_pid.get(&cur) {
        // Stop at cycles (pid reuse) and at an exited parent.
        if *ppid == 0 || seen.contains(ppid) {
            break;
        }
        let Some((_, name)) = by_pid.get(ppid) else {
            break;
        };
        chain.push(ProcessInfo {
            name: name.clone(),
            exe_path: None,
            cmdline: None,
        });
        seen.push(*ppid);
        cur = *ppid;
    }
    Ok(Inputs {
        parent_chain: chain,
        module_names: win::modules(pid)?,
        command_line: win::command_line(),
        env: win::environment(),
    })
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
        Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Environment::{
        FreeEnvironmentStringsW, GetCommandLineW, GetEnvironmentStringsW,
    };

    fn wide(s: &[u16]) -> String {
        let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        String::from_utf16_lossy(&s[..n])
    }

    unsafe fn wide_ptr(p: *const u16) -> String {
        let mut n = 0;
        while unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
    }

    fn snapshot(flags: u32, pid: u32) -> Result<HANDLE, String> {
        let h = unsafe { CreateToolhelp32Snapshot(flags, pid) };
        if h == INVALID_HANDLE_VALUE {
            Err(format!(
                "CreateToolhelp32Snapshot failed (error {})",
                std::io::Error::last_os_error()
            ))
        } else {
            Ok(h)
        }
    }

    /// `(pid, (parent pid, image name))` for every process.
    pub type ProcessEntry = (u32, (u32, String));

    /// Every process in the system snapshot.
    pub fn processes() -> Result<Vec<ProcessEntry>, String> {
        let h = snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut out = Vec::new();
        let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = unsafe { Process32FirstW(h, &mut e) } != 0;
        while ok {
            out.push((e.th32ProcessID, (e.th32ParentProcessID, wide(&e.szExeFile))));
            ok = unsafe { Process32NextW(h, &mut e) } != 0;
        }
        unsafe { CloseHandle(h) };
        if out.is_empty() {
            return Err("empty process snapshot".into());
        }
        Ok(out)
    }

    /// Module file names of process `pid`.
    pub fn modules(pid: u32) -> Result<Vec<String>, String> {
        let h = snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid)?;
        let mut out = Vec::new();
        let mut e: MODULEENTRY32W = unsafe { std::mem::zeroed() };
        e.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut ok = unsafe { Module32FirstW(h, &mut e) } != 0;
        while ok {
            out.push(wide(&e.szModule));
            ok = unsafe { Module32NextW(h, &mut e) } != 0;
        }
        unsafe { CloseHandle(h) };
        if out.is_empty() {
            return Err("empty module snapshot".into());
        }
        Ok(out)
    }

    pub fn command_line() -> String {
        unsafe { wide_ptr(GetCommandLineW()) }
    }

    pub fn environment() -> Vec<(String, String)> {
        let block = unsafe { GetEnvironmentStringsW() };
        let mut out = Vec::new();
        if block.is_null() {
            return out;
        }
        let mut p = block as *const u16;
        loop {
            let s = unsafe { wide_ptr(p) };
            if s.is_empty() {
                break;
            }
            let len = s.encode_utf16().count();
            // Entries such as `=C:=C:\` start with `=`; split after it.
            if let Some(i) = s[1..].find('=') {
                out.push((s[..i + 1].to_owned(), s[i + 2..].to_owned()));
            }
            p = unsafe { p.add(len + 1) };
        }
        unsafe { FreeEnvironmentStringsW(block) };
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str) -> ProcessInfo {
        ProcessInfo {
            name: name.into(),
            ..Default::default()
        }
    }

    fn good() -> Inputs {
        Inputs {
            parent_chain: vec![p("me3-launcher.exe"), p("wineserver.exe")],
            module_names: vec![
                "nightreign.exe".into(),
                "ME3_Mod_Host.DLL".into(),
                "EOSSDK-Win64-Shipping.dll".into(),
            ],
            command_line: "nightreign.exe -offline".into(),
            env: vec![
                ("PATH".into(), "x".into()),
                ("EOS_USE_ANTICHEATCLIENTNULL".into(), "1".into()),
            ],
        }
    }

    fn with(f: impl FnOnce(&mut Inputs)) -> Inputs {
        let mut i = good();
        f(&mut i);
        i
    }

    #[test]
    fn table() {
        let cases: Vec<(&str, Inputs, Verdict)> = vec![
            ("allow", good(), Verdict::Allow),
            (
                "allow, orphaned (empty chain)",
                with(|i| i.parent_chain.clear()),
                Verdict::Allow,
            ),
            (
                "empty inputs",
                Inputs::default(),
                Verdict::Refuse(Reason::NoHostModule),
            ),
            (
                "no host module",
                with(|i| i.module_names.retain(|m| !m.to_lowercase().contains("me3"))),
                Verdict::Refuse(Reason::NoHostModule),
            ),
            (
                "host lookalike is not proof",
                with(|i| {
                    i.module_names = vec!["me3_mod_host.dll.bak".into(), "my3_mod_host.dll".into()]
                }),
                Verdict::Refuse(Reason::NoHostModule),
            ),
            (
                "eac parent",
                with(|i| i.parent_chain.push(p("Start_Protected_Game.EXE"))),
                Verdict::Refuse(Reason::EacParent("Start_Protected_Game.EXE".into())),
            ),
            (
                "eac parent by path only",
                with(|i| {
                    i.parent_chain.push(ProcessInfo {
                        name: "x.exe".into(),
                        exe_path: Some(r"C:\g\start_protected_game.exe".into()),
                        cmdline: None,
                    })
                }),
                Verdict::Refuse(Reason::EacParent("start_protected_game.exe".into())),
            ),
            (
                "eac parent by cmdline",
                with(|i| {
                    i.parent_chain.push(ProcessInfo {
                        name: "wine.exe".into(),
                        exe_path: None,
                        cmdline: Some(r"wine C:\g\start_protected_game.exe".into()),
                    })
                }),
                Verdict::Refuse(Reason::EacParent("wine.exe".into())),
            ),
            (
                "eac service as ancestor",
                with(|i| i.parent_chain.push(p("EasyAntiCheat_EOS.exe"))),
                Verdict::Refuse(Reason::EacParent("EasyAntiCheat_EOS.exe".into())),
            ),
            (
                "eac module",
                with(|i| i.module_names.push("EasyAntiCheat_EOS.dll".into())),
                Verdict::Refuse(Reason::EacModule("EasyAntiCheat_EOS.dll".into())),
            ),
            (
                "eac cmdline",
                with(|i| {
                    i.command_line = "nightreign.exe -ANTICHEAT_SETTINGS=settings.json".into()
                }),
                Verdict::Refuse(Reason::EacCommandLine),
            ),
            (
                "eac env",
                with(|i| {
                    i.env
                        .push(("eos_anticheat_bootstrapper_x".into(), "1".into()))
                }),
                Verdict::Refuse(Reason::EacEnvironment(
                    "eos_anticheat_bootstrapper_x".into(),
                )),
            ),
            (
                "mixed: eac and no host reports eac",
                Inputs {
                    parent_chain: vec![p("start_protected_game.exe")],
                    module_names: vec!["EasyAntiCheat_EOS.dll".into()],
                    ..Default::default()
                },
                Verdict::Refuse(Reason::EacParent("start_protected_game.exe".into())),
            ),
            (
                "mixed: host present but eac module",
                with(|i| {
                    i.module_names.push("easyanticheat.dll".into());
                    i.env.push(("EOS_ANTICHEAT_X".into(), "1".into()));
                }),
                Verdict::Refuse(Reason::EacModule("easyanticheat.dll".into())),
            ),
        ];
        for (name, input, want) in cases {
            assert_eq!(evaluate(&input), want, "case: {name}");
        }
    }

    #[test]
    fn neutral_signals_do_not_refuse() {
        let i = with(|i| {
            i.module_names.push("EOSSDK-Win64-Shipping.dll".into());
            i.env
                .push(("EOS_USE_ANTICHEATCLIENTNULL".into(), "1".into()));
        });
        assert_eq!(evaluate(&i), Verdict::Allow);
    }

    #[test]
    fn messages_are_human_readable() {
        for r in [
            Reason::EacParent("a".into()),
            Reason::EacModule("b".into()),
            Reason::EacCommandLine,
            Reason::EacEnvironment("c".into()),
            Reason::NoHostModule,
            Reason::CollectionFailed("d".into()),
        ] {
            assert!(Verdict::Refuse(r).to_string().starts_with("guard: refuse"));
        }
        assert!(Verdict::Allow.to_string().contains("allow"));
    }
}
