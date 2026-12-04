//! App side of the local link to the in-game mod (ADR 0007, slice 3). Pure std.
//!
//! [`ModLink::start`] binds a loopback-only listener (`127.0.0.1`, an ephemeral
//! port unless one is configured), writes the link file (`nr-link.json`, see
//! [`nr_proto::LinkFile`]) atomically next to the mod DLL with a random per-run
//! token, and serves **one mod connection at a time** on a background thread.
//! The token only guards against other local processes talking to the app by
//! accident or curiosity; it is not strong authentication (anything running as
//! the same user can read the file).
//!
//! A connection must start with `Hello` within the handshake timeout; a wrong
//! token or protocol version gets a `Refuse` and the connection is closed. A
//! stalled or silent peer is dropped after the idle timeout, which frees the
//! slot for the next connection. Oversize and malformed lines are dropped
//! (many in a row close the connection); unknown message types get a `Refuse`
//! but keep the connection.
//!
//! # Wiring (slice #30, `server.rs` / `api.rs`)
//!
//! Start one `ModLink` at app start with the link path next to the DLL, keep it
//! in the server state, and from the handlers use:
//! * [`ModLink::state`] for the connection, current hero and relic screen
//!   (serialisable for the UI);
//! * [`ModLink::send_apply`] then [`ModLink::wait_apply_result`] for "Apply in game".

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nr_proto::{
    AppMessage, Frame, FrameReader, LINK_FILE_NAME, LinkFile, ModMessage, ObjectsAssembler,
    ObjectsSnapshot, PROTOCOL_VERSION, ProbeSnapshot, ProtoError, RelicsAssembler, RelicsSnapshot,
    ScreenSnapshot,
};
use serde::Serialize;

use crate::applog;

/// Consecutive undecodable lines after which a connection is closed.
const MAX_CONSECUTIVE_BAD: u32 = 16;
/// Maximum unclaimed apply outcomes kept.
const MAX_FINISHED: usize = 64;
/// Most unanswered requests whose send time is remembered for the log.
const MAX_SENT: usize = 64;

/// Settings of the listener.
#[derive(Debug, Clone)]
pub struct ModLinkConfig {
    /// Where to write the link file (next to the mod DLL, name [`LINK_FILE_NAME`]).
    pub link_path: PathBuf,
    /// TCP port on 127.0.0.1; 0 picks a free one.
    pub port: u16,
    /// App version sent in `Welcome`.
    pub app_version: String,
    /// Time a new connection has to send a valid `Hello`.
    pub handshake_timeout: Duration,
    /// A connected mod that sends nothing for this long is dropped (the mod pings every 5 s).
    pub idle_timeout: Duration,
    /// Socket poll granularity (also the latency of queued applies).
    pub tick: Duration,
}

impl ModLinkConfig {
    /// Defaults for `link_path`: ephemeral port, 3 s handshake, 15 s idle.
    pub fn new(link_path: impl Into<PathBuf>, app_version: impl Into<String>) -> Self {
        Self {
            link_path: link_path.into(),
            port: 0,
            app_version: app_version.into(),
            handshake_timeout: Duration::from_secs(3),
            idle_timeout: Duration::from_secs(15),
            tick: Duration::from_millis(20),
        }
    }

    /// Default link file path inside `dll_dir`.
    pub fn link_path_in(dll_dir: &Path) -> PathBuf {
        dll_dir.join(LINK_FILE_NAME)
    }
}

/// Identity the mod announced in `Hello`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModInfo {
    /// Mod version.
    pub mod_version: String,
    /// Game version.
    pub game_version: String,
    /// Game executable build hash.
    pub build_hash: String,
}

/// Relic screen state reported by the mod.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ScreenState {
    /// Whether the relic list is open.
    pub relic_list_open: bool,
    /// Hero shown, when known.
    pub hero_type: Option<u8>,
}

/// Latest known state of the mod, safe to read from API handlers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ModState {
    /// A verified mod is connected.
    pub connected: bool,
    /// Identity of the connected mod.
    pub mod_info: Option<ModInfo>,
    /// Current hero reported by the mod.
    pub hero_type: Option<u8>,
    /// Latest relic screen state.
    pub screen: Option<ScreenState>,
    /// Latest memory probe sent by the mod.
    pub probe: Option<ProbeSnapshot>,
    /// Number of probes received on this connection (lets a caller wait for a
    /// newer one even when its content is unchanged).
    pub probe_count: u64,
    /// Latest relic inventory sent by the mod (assembled from chunks).
    pub relics: Option<RelicsSnapshot>,
    /// Number of complete relic inventories received on this connection.
    pub relics_count: u64,
    /// The mod holds an undo snapshot of an in-game apply (from the latest
    /// apply or undo answer on this connection).
    pub undo_available: bool,
}

/// One labelled relic-screen scan the maintainer took in a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScreenObservation {
    /// Running number, from 1.
    pub seq: u64,
    /// The label given with the request (`title`, `hold`, ...).
    pub label: String,
    /// Unix seconds when the scan result arrived.
    pub taken_unix: u64,
    /// What the mod found.
    pub snapshot: ScreenSnapshot,
}

/// One labelled capture of the dialog objects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaptureRecord {
    /// Running number over the whole session, from 1.
    pub seq: u64,
    /// The label given with the request.
    pub label: String,
    /// Which capture of this label this is, from 1.
    pub n: u32,
    /// `heap` (the pooled objects plus the stack hits) or `stack` (the fast
    /// stack-only scan).
    pub kind: String,
    /// Unix seconds when the capture arrived.
    pub taken_unix: u64,
    /// The objects.
    pub snapshot: ObjectsSnapshot,
}

/// Most labelled captures kept (each is up to about 0.5 MiB).
const MAX_CAPTURES: usize = 60;

/// Most labelled observations kept.
const MAX_OBSERVATIONS: usize = 100;
/// Most unclaimed scan results kept.
const MAX_SCREENS: usize = 8;

/// Result of an apply request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApplyOutcome {
    /// Whether the apply (or dry run) succeeded.
    pub ok: bool,
    /// Failure description.
    pub error: Option<String>,
    /// The request was a dry run (nothing written).
    pub dry_run: bool,
    /// What was, or in a dry run would be, written.
    pub plan: Option<nr_proto::ApplyPlan>,
    /// The mod holds an undo snapshot.
    pub undo_available: bool,
}

impl ApplyOutcome {
    /// A failure without a plan.
    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            dry_run: false,
            plan: None,
            undo_available: false,
        }
    }
}

/// Errors of the app side link.
#[derive(Debug)]
pub enum ModLinkError {
    /// No verified mod connection at the moment.
    NotConnected,
    /// Socket or link file failure.
    Io(io::Error),
}

impl std::fmt::Display for ModLinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConnected => f.write_str("the in-game mod is not connected"),
            Self::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ModLinkError {}

impl From<io::Error> for ModLinkError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Default)]
struct Inner {
    state: ModState,
    outgoing: VecDeque<AppMessage>,
    pending: HashSet<u64>,
    /// Answers not yet taken, with the time they arrived.
    finished: HashMap<u64, (ApplyOutcome, Instant)>,
    next_id: u64,
    relics_asm: RelicsAssembler,
    screens: HashMap<u64, ScreenSnapshot>,
    observations: Vec<ScreenObservation>,
    obs_seq: u64,
    objects_asm: ObjectsAssembler,
    objects: HashMap<u64, ObjectsSnapshot>,
    captures: Vec<CaptureRecord>,
    /// Kind and send time of requests still waiting for an answer, for the
    /// latency in the log.
    sent: HashMap<u64, (&'static str, Instant)>,
}

impl Inner {
    /// Remembers that request `id` of `kind` was queued and logs it.
    fn note_sent(&mut self, id: u64, kind: &'static str) {
        if self.sent.len() >= MAX_SENT
            && let Some(&oldest) = self.sent.keys().min()
        {
            self.sent.remove(&oldest);
        }
        self.sent.insert(id, (kind, Instant::now()));
        applog::info(&format!("mod link: queued {kind} id={id}"));
    }

    /// The kind and the milliseconds since request `id` was queued, once.
    fn take_sent(&mut self, id: u64) -> Option<(&'static str, u128)> {
        self.sent
            .remove(&id)
            .map(|(kind, at)| (kind, at.elapsed().as_millis()))
    }
}

struct Shared {
    inner: Mutex<Inner>,
    results: Condvar,
    stop: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// The listener and its state. Dropping it stops the thread and removes the
/// link file (when it is still ours).
pub struct ModLink {
    shared: Arc<Shared>,
    port: u16,
    token: String,
    link_path: PathBuf,
    thread: Option<JoinHandle<()>>,
}

impl ModLink {
    /// Binds, writes the link file and starts serving.
    pub fn start(config: ModLinkConfig) -> Result<Self, ModLinkError> {
        let listener = TcpListener::bind(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), config.port))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let token = generate_token();
        write_link_file(
            &config.link_path,
            &LinkFile {
                host: Ipv4Addr::LOCALHOST.to_string(),
                port,
                token: token.clone(),
            },
        )?;
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner::default()),
            results: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let server = Server {
            shared: shared.clone(),
            token: token.clone(),
            config: config.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("nr-modlink".into())
            .spawn(move || server.run(listener))?;
        Ok(Self {
            shared,
            port,
            token,
            link_path: config.link_path,
            thread: Some(thread),
        })
    }

    /// The loopback port in use.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The per-run token written to the link file.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Snapshot of the mod state.
    pub fn state(&self) -> ModState {
        self.shared.lock().state.clone()
    }

    /// Queues an apply request for the connected mod and returns its id.
    /// `hero_type` and `vessel_id` come from the optimiser, `relics` are game
    /// handles; the mod re-validates. `replace` lets it drop a pending undo
    /// snapshot. `confirmed` is the user's one-time acknowledgement (ADR
    /// 0014): the mod refuses a real apply without it.
    pub fn send_apply(
        &self,
        hero_type: u8,
        vessel_id: u32,
        relics: [u32; 6],
        dry_run: bool,
        replace: bool,
        confirmed: bool,
    ) -> Result<u64, ModLinkError> {
        let mut inner = self.shared.lock();
        if !inner.state.connected {
            return Err(ModLinkError::NotConnected);
        }
        inner.next_id += 1;
        let request_id = inner.next_id;
        inner.pending.insert(request_id);
        inner.note_sent(request_id, "apply");
        inner.outgoing.push_back(AppMessage::Apply {
            request_id,
            hero_type,
            vessel_id,
            relics,
            dry_run,
            replace,
            confirmed,
        });
        Ok(request_id)
    }

    /// Queues an undo request for the connected mod and returns its id; the
    /// answer is taken like an apply result. `confirmed` as for an apply.
    pub fn send_undo(&self, confirmed: bool) -> Result<u64, ModLinkError> {
        let mut inner = self.shared.lock();
        if !inner.state.connected {
            return Err(ModLinkError::NotConnected);
        }
        inner.next_id += 1;
        let request_id = inner.next_id;
        inner.pending.insert(request_id);
        inner.note_sent(request_id, "undo");
        inner.outgoing.push_back(AppMessage::Undo {
            request_id,
            confirmed,
        });
        Ok(request_id)
    }

    /// Asks the connected mod to scan for the relic screen's dialogs; returns
    /// the request id, `None` when no mod is connected.
    pub fn request_screen(&self, dump: bool) -> Option<u64> {
        let mut inner = self.shared.lock();
        if !inner.state.connected {
            return None;
        }
        inner.next_id += 1;
        let request_id = inner.next_id;
        inner.note_sent(request_id, "screen");
        inner
            .outgoing
            .push_back(AppMessage::ScreenRequest { request_id, dump });
        Some(request_id)
    }

    /// Waits up to `timeout` for the scan result of `request_id` and takes it.
    /// `None` on timeout or when the mod disconnects.
    pub fn wait_screen(&self, request_id: u64, timeout: Duration) -> Option<ScreenSnapshot> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.shared.lock();
        loop {
            if let Some(s) = inner.screens.remove(&request_id) {
                return Some(s);
            }
            if !inner.state.connected {
                return None;
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            inner = self
                .shared
                .results
                .wait_timeout(inner, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    /// Asks the connected mod to capture the dialog objects of its last scan;
    /// returns the request id, `None` when no mod is connected.
    pub fn request_objects(&self) -> Option<u64> {
        let mut inner = self.shared.lock();
        if !inner.state.connected {
            return None;
        }
        inner.next_id += 1;
        let request_id = inner.next_id;
        inner.note_sent(request_id, "objects");
        inner.outgoing.push_back(AppMessage::ObjectsRequest {
            request_id,
            max_per_object: 0,
        });
        Some(request_id)
    }

    /// Asks the connected mod for a fast scan of the thread stacks only (the
    /// answer is an object capture); returns the request id, `None` when no mod
    /// is connected.
    pub fn request_stack(&self) -> Option<u64> {
        let mut inner = self.shared.lock();
        if !inner.state.connected {
            return None;
        }
        inner.next_id += 1;
        let request_id = inner.next_id;
        inner.note_sent(request_id, "stack");
        inner
            .outgoing
            .push_back(AppMessage::StackRequest { request_id });
        Some(request_id)
    }

    /// Waits up to `timeout` for the capture of `request_id` and takes it.
    /// `None` on timeout or when the mod disconnects.
    pub fn wait_objects(&self, request_id: u64, timeout: Duration) -> Option<ObjectsSnapshot> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.shared.lock();
        loop {
            if let Some(s) = inner.objects.remove(&request_id) {
                return Some(s);
            }
            if !inner.state.connected {
                return None;
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            inner = self
                .shared
                .results
                .wait_timeout(inner, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    /// Stores a labelled capture (oldest dropped beyond a cap) and returns it.
    pub fn record_capture(
        &self,
        label: &str,
        kind: &str,
        snapshot: ObjectsSnapshot,
    ) -> CaptureRecord {
        let mut inner = self.shared.lock();
        inner.obs_seq += 1;
        let n = inner.captures.iter().filter(|c| c.label == label).count() as u32 + 1;
        let rec = CaptureRecord {
            seq: inner.obs_seq,
            label: label.to_owned(),
            n,
            kind: kind.to_owned(),
            taken_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            snapshot,
        };
        if inner.captures.len() >= MAX_CAPTURES {
            inner.captures.remove(0);
        }
        inner.captures.push(rec.clone());
        rec
    }

    /// All labelled captures of this session, oldest first.
    pub fn captures(&self) -> Vec<CaptureRecord> {
        self.shared.lock().captures.clone()
    }

    /// Forgets all labelled captures.
    pub fn clear_captures(&self) {
        self.shared.lock().captures.clear();
    }

    /// Appends a labelled observation (oldest dropped beyond a cap) and
    /// returns it.
    pub fn record_observation(&self, label: &str, snapshot: ScreenSnapshot) -> ScreenObservation {
        let mut inner = self.shared.lock();
        inner.obs_seq += 1;
        let obs = ScreenObservation {
            seq: inner.obs_seq,
            label: label.to_owned(),
            taken_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            snapshot,
        };
        if inner.observations.len() >= MAX_OBSERVATIONS {
            inner.observations.remove(0);
        }
        inner.observations.push(obs.clone());
        obs
    }

    /// All labelled observations of this session, oldest first.
    pub fn observations(&self) -> Vec<ScreenObservation> {
        self.shared.lock().observations.clone()
    }

    /// Forgets all labelled observations.
    pub fn clear_observations(&self) {
        let mut inner = self.shared.lock();
        inner.observations.clear();
        inner.obs_seq = 0;
    }

    /// Asks the connected mod for a fresh relic inventory; the answer arrives
    /// as [`ModState::relics`]. `false` when no mod is connected.
    pub fn request_relics(&self) -> bool {
        let mut inner = self.shared.lock();
        if !inner.state.connected {
            return false;
        }
        inner.outgoing.push_back(AppMessage::RelicsRequest);
        true
    }

    /// Asks the connected mod for a fresh probe; the answer arrives as
    /// [`ModState::probe`]. `false` when no mod is connected.
    pub fn request_probe(&self) -> bool {
        let mut inner = self.shared.lock();
        if !inner.state.connected {
            return false;
        }
        inner.outgoing.push_back(AppMessage::ProbeRequest);
        true
    }

    /// Takes the outcome of `request_id` if it has arrived. A mod disconnect
    /// resolves all pending requests as failed.
    pub fn take_apply_result(&self, request_id: u64) -> Option<ApplyOutcome> {
        self.take_apply_answer(request_id).map(|(o, _)| o)
    }

    /// Like [`ModLink::take_apply_result`], with the time the answer arrived
    /// (a late answer is still stored here after the app stopped waiting).
    pub fn take_apply_answer(&self, request_id: u64) -> Option<(ApplyOutcome, Instant)> {
        self.shared.lock().finished.remove(&request_id)
    }

    /// Whether request `request_id` is still waiting for the mod's answer.
    pub fn apply_pending(&self, request_id: u64) -> bool {
        self.shared.lock().pending.contains(&request_id)
    }

    /// Waits up to `timeout` for the outcome of `request_id` and takes it.
    pub fn wait_apply_result(&self, request_id: u64, timeout: Duration) -> Option<ApplyOutcome> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.shared.lock();
        loop {
            if let Some((o, _)) = inner.finished.remove(&request_id) {
                return Some(o);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            inner = self
                .shared
                .results
                .wait_timeout(inner, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    /// Stops the listener and waits for the thread.
    pub fn shutdown(mut self) {
        self.stop_and_cleanup();
    }

    fn stop_and_cleanup(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
            let ours = std::fs::read(&self.link_path)
                .ok()
                .and_then(|b| LinkFile::parse(&b).ok())
                .is_some_and(|f| nr_proto::token_eq(&f.token, &self.token));
            if ours {
                let _ = std::fs::remove_file(&self.link_path);
            }
        }
    }
}

impl Drop for ModLink {
    fn drop(&mut self) {
        self.stop_and_cleanup();
    }
}

/// 128 random bits as hex. `RandomState` keys come from the OS random source,
/// each instance has distinct keys; the hashed time and pid add nothing
/// security-wise but make collisions impossible in the unlikely absence of it.
pub fn generate_token() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut out = String::with_capacity(32);
    for salt in 0u64..2 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(now);
        h.write_u32(std::process::id());
        h.write_u64(salt);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// Writes the link file atomically (temporary file in the same directory,
/// fsync, rename) with owner-only permissions where supported.
pub fn write_link_file(path: &Path, link: &LinkFile) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&tmp)?;
        f.write_all(&serde_json::to_vec(link).map_err(io::Error::other)?)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

struct Server {
    shared: Arc<Shared>,
    token: String,
    config: ModLinkConfig,
}

impl Server {
    fn run(self, listener: TcpListener) {
        while !self.shared.stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, peer)) => {
                    let mut end = End::default();
                    let result = self.serve(stream, &mut end);
                    match (end.since, result) {
                        (Some(since), result) => {
                            let reason = match result {
                                Err(e) => format!("i/o error: {e}"),
                                Ok(()) => end.reason,
                            };
                            applog::info(&format!(
                                "mod link: mod disconnected after {} s: {reason}",
                                since.elapsed().as_secs()
                            ));
                        }
                        (None, Err(e)) => applog::warn(&format!(
                            "mod link: connection from {peer} failed before the handshake: {e}"
                        )),
                        (None, Ok(())) => {}
                    }
                    self.disconnect();
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(self.config.tick)
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    fn disconnect(&self) {
        let mut inner = self.shared.lock();
        inner.state = ModState::default();
        inner.relics_asm = RelicsAssembler::default();
        inner.screens.clear();
        inner.objects.clear();
        inner.objects_asm = ObjectsAssembler::default();
        inner.outgoing.clear();
        let pending: Vec<u64> = inner.pending.drain().collect();
        inner.sent.clear();
        if !pending.is_empty() {
            applog::warn(&format!(
                "mod link: {} pending request(s) failed because the mod disconnected: ids {:?}",
                pending.len(),
                pending
            ));
        }
        for id in pending {
            finish(&mut inner, id, ApplyOutcome::failed("mod disconnected"));
        }
        drop(inner);
        self.shared.results.notify_all();
    }

    /// Serves one connection. `end` tells the caller how a connected session
    /// ended (the `Ok` cases carry no reason of their own).
    fn serve(&self, stream: TcpStream, end: &mut End) -> io::Result<()> {
        let peer = stream
            .peer_addr()
            .map_or_else(|_| "?".to_owned(), |a| a.to_string());
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(self.config.tick))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut writer = stream.try_clone()?;
        let mut reader = FrameReader::new(stream);

        // Handshake.
        let deadline = Instant::now() + self.config.handshake_timeout;
        let info = loop {
            if self.shared.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                applog::warn(&format!(
                    "mod link: dropped {peer}: no hello within {} s",
                    self.config.handshake_timeout.as_secs()
                ));
                return Ok(());
            }
            match reader.next_frame() {
                Ok(Some(Frame::Line(line))) => match nr_proto::decode_mod(&line) {
                    Ok(ModMessage::Hello {
                        protocol,
                        mod_version,
                        game_version,
                        build_hash,
                        token,
                    }) => {
                        if !nr_proto::token_eq(&token, &self.token) {
                            return refuse(&mut writer, "bad token");
                        }
                        if protocol != PROTOCOL_VERSION {
                            return refuse(
                                &mut writer,
                                &format!(
                                    "protocol mismatch: app speaks {PROTOCOL_VERSION}, mod {protocol}"
                                ),
                            );
                        }
                        break ModInfo {
                            mod_version,
                            game_version,
                            build_hash,
                        };
                    }
                    Ok(_) => return refuse(&mut writer, "expected hello"),
                    Err(ProtoError::UnknownType(t)) => {
                        return refuse(&mut writer, &format!("unknown message type {t:?}"));
                    }
                    Err(_) => return refuse(&mut writer, "invalid hello"),
                },
                Ok(Some(Frame::Oversize)) => return refuse(&mut writer, "oversize line"),
                Ok(None) => {
                    applog::info(&format!("mod link: {peer} closed before the hello"));
                    return Ok(());
                }
                Err(e) if nr_proto::is_timeout(&e) => {}
                Err(e) => return Err(e),
            }
        };
        send(
            &mut writer,
            &AppMessage::Welcome {
                protocol: PROTOCOL_VERSION,
                app_version: self.config.app_version.clone(),
            },
        )?;
        applog::info(&format!(
            "mod link: mod connected: peer={peer} mod_version={} game_version={} build_hash={} protocol={PROTOCOL_VERSION}",
            info.mod_version, info.game_version, info.build_hash
        ));
        end.since = Some(Instant::now());
        {
            let mut inner = self.shared.lock();
            inner.state = ModState {
                connected: true,
                mod_info: Some(info),
                hero_type: None,
                screen: None,
                probe: None,
                probe_count: 0,
                relics: None,
                relics_count: 0,
                undo_available: false,
            };
        }

        // Session.
        let mut last_rx = Instant::now();
        let mut bad = 0u32;
        while !self.shared.stop.load(Ordering::Relaxed) {
            let queued: Vec<AppMessage> = self.shared.lock().outgoing.drain(..).collect();
            for m in &queued {
                send(&mut writer, m)?;
            }
            if last_rx.elapsed() > self.config.idle_timeout {
                end.reason = format!(
                    "the mod was silent for more than {} s",
                    self.config.idle_timeout.as_secs()
                );
                return Ok(());
            }
            match reader.next_frame() {
                Ok(Some(Frame::Line(line))) => {
                    last_rx = Instant::now();
                    match nr_proto::decode_mod(&line) {
                        Ok(m) => {
                            bad = 0;
                            self.handle(m, &mut writer)?;
                        }
                        Err(ProtoError::UnknownType(t)) => {
                            bad = 0;
                            send(
                                &mut writer,
                                &AppMessage::Refuse {
                                    reason: format!("unknown message type {t:?}"),
                                },
                            )?;
                        }
                        Err(_) => bad += 1,
                    }
                }
                Ok(Some(Frame::Oversize)) => {
                    last_rx = Instant::now();
                    bad += 1;
                }
                Ok(None) => {
                    end.reason = "the mod closed the connection".to_owned();
                    return Ok(());
                }
                Err(e) if nr_proto::is_timeout(&e) => {}
                Err(e) => return Err(e),
            }
            if bad >= MAX_CONSECUTIVE_BAD {
                end.reason = "too many invalid lines".to_owned();
                return refuse(&mut writer, "too many invalid lines");
            }
        }
        end.reason = "the app is stopping".to_owned();
        Ok(())
    }

    fn handle(&self, message: ModMessage, writer: &mut TcpStream) -> io::Result<()> {
        match message {
            ModMessage::Ping => send(writer, &AppMessage::Pong)?,
            ModMessage::Hello { .. } => {}
            ModMessage::ScreenScan {
                request_id,
                snapshot,
            } => {
                let mut inner = self.shared.lock();
                if let Some((kind, ms)) = inner.take_sent(request_id) {
                    applog::info(&format!(
                        "mod link: answer {kind} id={request_id} after {ms} ms"
                    ));
                }
                if inner.screens.len() >= MAX_SCREENS
                    && let Some(&oldest) = inner.screens.keys().min()
                {
                    inner.screens.remove(&oldest);
                }
                inner.screens.insert(request_id, snapshot);
                drop(inner);
                self.shared.results.notify_all();
            }
            m @ ModMessage::ObjectsCapture { .. } => {
                let mut inner = self.shared.lock();
                if let Some((id, done)) = inner.objects_asm.push(&m) {
                    if let Some((kind, ms)) = inner.take_sent(id) {
                        applog::info(&format!("mod link: answer {kind} id={id} after {ms} ms"));
                    }
                    if inner.objects.len() >= MAX_SCREENS
                        && let Some(&oldest) = inner.objects.keys().min()
                    {
                        inner.objects.remove(&oldest);
                    }
                    inner.objects.insert(id, done);
                    drop(inner);
                    self.shared.results.notify_all();
                }
            }
            m @ ModMessage::Relics { .. } => {
                let mut inner = self.shared.lock();
                if let Some(done) = inner.relics_asm.push(&m) {
                    inner.state.relics = Some(done);
                    inner.state.relics_count += 1;
                }
            }
            ModMessage::Probe { snapshot } => {
                let mut inner = self.shared.lock();
                inner.state.probe = Some(snapshot);
                inner.state.probe_count += 1;
            }
            ModMessage::Hero { hero_type } => self.shared.lock().state.hero_type = hero_type,
            ModMessage::Screen {
                relic_list_open,
                hero_type,
            } => {
                self.shared.lock().state.screen = Some(ScreenState {
                    relic_list_open,
                    hero_type,
                });
            }
            ModMessage::ApplyResult {
                request_id,
                ok,
                error,
                dry_run,
                plan,
                undo_available,
            } => self.finish_apply(
                request_id,
                ApplyOutcome {
                    ok,
                    error,
                    dry_run,
                    plan,
                    undo_available,
                },
            ),
            ModMessage::UndoResult {
                request_id,
                ok,
                error,
                plan,
                undo_available,
            } => self.finish_apply(
                request_id,
                ApplyOutcome {
                    ok,
                    error,
                    dry_run: false,
                    plan,
                    undo_available,
                },
            ),
        }
        Ok(())
    }
}

impl Server {
    /// Stores the answer to a pending apply or undo and wakes its waiter.
    fn finish_apply(&self, request_id: u64, outcome: ApplyOutcome) {
        let mut inner = self.shared.lock();
        let sent = inner.take_sent(request_id);
        applog::info(&format!(
            "mod link: answer {} id={request_id} ok={} undo_available={} after {} ms{}",
            sent.map_or("apply/undo", |(k, _)| k),
            outcome.ok,
            outcome.undo_available,
            sent.map_or_else(|| "?".to_owned(), |(_, ms)| ms.to_string()),
            outcome
                .error
                .as_deref()
                .map_or_else(String::new, |e| format!(", error: {e}"))
        ));
        if inner.pending.remove(&request_id) {
            inner.state.undo_available = outcome.undo_available;
            finish(&mut inner, request_id, outcome);
            drop(inner);
            self.shared.results.notify_all();
        }
    }
}

fn finish(inner: &mut Inner, id: u64, outcome: ApplyOutcome) {
    if inner.finished.len() >= MAX_FINISHED
        && let Some(&oldest) = inner.finished.keys().min()
    {
        inner.finished.remove(&oldest);
    }
    inner.finished.insert(id, (outcome, Instant::now()));
}

fn send(stream: &mut TcpStream, message: &AppMessage) -> io::Result<()> {
    let line = nr_proto::encode(message).map_err(io::Error::other)?;
    stream.write_all(&line)?;
    stream.flush()
}

/// How a connected session ended, for the disconnect line.
#[derive(Default)]
struct End {
    /// When the handshake completed; `None` if it never did.
    since: Option<Instant>,
    /// Why a session that ended without an I/O error ended.
    reason: String,
}

fn refuse(stream: &mut TcpStream, reason: &str) -> io::Result<()> {
    applog::warn(&format!(
        "mod link: refused {}: {reason}",
        stream
            .peer_addr()
            .map_or_else(|_| "a connection".to_owned(), |a| a.to_string())
    ));
    send(
        stream,
        &AppMessage::Refuse {
            reason: reason.to_owned(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    struct Fake {
        w: TcpStream,
        r: BufReader<TcpStream>,
    }

    impl Fake {
        fn connect(port: u16) -> Self {
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            Self {
                w: s.try_clone().unwrap(),
                r: BufReader::new(s),
            }
        }
        fn send(&mut self, m: &ModMessage) {
            self.w.write_all(&nr_proto::encode(m).unwrap()).unwrap();
        }
        fn raw(&mut self, b: &[u8]) {
            self.w.write_all(b).unwrap();
        }
        fn recv(&mut self) -> Option<AppMessage> {
            let mut l = String::new();
            match self.r.read_line(&mut l) {
                Ok(0) | Err(_) => None,
                Ok(_) => Some(nr_proto::decode_app(l.as_bytes()).unwrap()),
            }
        }
        fn hello(&mut self, protocol: u32, token: &str) {
            self.send(&ModMessage::Hello {
                protocol,
                mod_version: "m1".into(),
                game_version: "g1".into(),
                build_hash: "h1".into(),
                token: token.into(),
            });
        }
    }

    fn start(dir: &Path) -> ModLink {
        ModLink::start(ModLinkConfig::new(dir.join(LINK_FILE_NAME), "app-1")).unwrap()
    }

    fn until(mut f: impl FnMut() -> bool) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(5) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn welcomed(link: &ModLink) -> Fake {
        let mut f = Fake::connect(link.port());
        f.hello(PROTOCOL_VERSION, link.token());
        assert!(matches!(
            f.recv(),
            Some(AppMessage::Welcome { protocol: 1, .. })
        ));
        f
    }

    #[test]
    fn probe_snapshot_is_stored_and_requests_reach_the_mod() {
        let dir = tempfile::tempdir().unwrap();
        let link = start(dir.path());
        assert!(!link.request_probe(), "no mod connected yet");
        let mut f = welcomed(&link);
        assert!(until(|| link.state().connected));
        assert_eq!(link.state().probe, None);
        let first = ProbeSnapshot {
            game_data_man_ok: true,
            hero_type: Some(2),
            ..ProbeSnapshot::default()
        };
        f.send(&ModMessage::Probe {
            snapshot: first.clone(),
        });
        assert!(until(|| link.state().probe.as_ref() == Some(&first)));
        let second = ProbeSnapshot {
            notes: vec!["later".into()],
            ..ProbeSnapshot::default()
        };
        f.send(&ModMessage::Probe {
            snapshot: second.clone(),
        });
        assert!(until(|| link.state().probe.as_ref() == Some(&second)));
        assert!(link.request_probe());
        assert_eq!(f.recv(), Some(AppMessage::ProbeRequest));
        // A disconnect forgets the snapshot with the rest of the state.
        drop(f);
        assert!(until(|| link.state() == ModState::default()));
    }

    #[test]
    fn relic_chunks_are_assembled_and_requests_reach_the_mod() {
        let dir = tempfile::tempdir().unwrap();
        let link = start(dir.path());
        assert!(!link.request_relics(), "no mod connected yet");
        let mut f = welcomed(&link);
        assert!(until(|| link.state().connected));
        let snap = nr_proto::RelicsSnapshot {
            relics: (0..450)
                .map(|i| nr_proto::RelicEntry {
                    handle: 0xC000_0000 + i,
                    item_id: 1,
                    effects: [1, 2, 3],
                    curses: [u32::MAX; 3],
                    aux: [0; 4],
                })
                .collect(),
            slots_scanned: 5120,
            other_objects: 3,
            notes: vec![],
        };
        let chunks = snap.to_chunks(1);
        f.send(&chunks[0]);
        f.send(&chunks[1]);
        f.send(&ModMessage::Ping);
        assert_eq!(f.recv(), Some(AppMessage::Pong));
        assert_eq!(link.state().relics, None, "incomplete until the last chunk");
        f.send(&chunks[2]);
        assert!(until(|| link.state().relics.as_ref() == Some(&snap)));
        assert_eq!(link.state().relics_count, 1);
        assert!(link.request_relics());
        assert_eq!(f.recv(), Some(AppMessage::RelicsRequest));
        drop(f);
        assert!(until(|| link.state() == ModState::default()));
    }

    #[test]
    fn screen_requests_results_and_observations() {
        let dir = tempfile::tempdir().unwrap();
        let link = start(dir.path());
        assert_eq!(link.request_screen(false), None, "no mod connected yet");
        let mut f = welcomed(&link);
        assert!(until(|| link.state().connected));
        let id = link.request_screen(true).unwrap();
        assert_eq!(
            f.recv(),
            Some(AppMessage::ScreenRequest {
                request_id: id,
                dump: true
            })
        );
        let snap = ScreenSnapshot {
            relic_list_open: Some(true),
            ..ScreenSnapshot::default()
        };
        f.send(&ModMessage::ScreenScan {
            request_id: id,
            snapshot: snap.clone(),
        });
        assert_eq!(
            link.wait_screen(id, Duration::from_secs(5)),
            Some(snap.clone())
        );
        assert_eq!(
            link.wait_screen(id, Duration::from_millis(50)),
            None,
            "taken once"
        );
        // A mod that never answers times out.
        assert_eq!(link.wait_screen(id + 1, Duration::from_millis(50)), None);
        // Observations keep their order, survive a disconnect and can be cleared.
        link.record_observation("title", ScreenSnapshot::default());
        let second = link.record_observation("hold", snap);
        assert_eq!((second.seq, second.label.as_str()), (2, "hold"));
        drop(f);
        assert!(until(|| !link.state().connected));
        let labels: Vec<_> = link.observations().into_iter().map(|o| o.label).collect();
        assert_eq!(labels, ["title", "hold"]);
        link.clear_observations();
        assert!(link.observations().is_empty());
    }

    #[test]
    fn object_captures_are_assembled_and_stored_by_label() {
        let dir = tempfile::tempdir().unwrap();
        let link = start(dir.path());
        assert_eq!(link.request_objects(), None, "no mod connected yet");
        let mut f = welcomed(&link);
        assert!(until(|| link.state().connected));
        let id = link.request_objects().unwrap();
        assert_eq!(
            f.recv(),
            Some(AppMessage::ObjectsRequest {
                request_id: id,
                max_per_object: 0
            })
        );
        let snap = ObjectsSnapshot {
            hero_byte: Some(4),
            objects: vec![nr_proto::CapturedObject {
                class: "AntiqueEquipDialog".into(),
                address: 0x6283288,
                expected: 40_000,
                bytes: (0..40_000u32).map(|i| (i % 251) as u8).collect(),
                key: None,
            }],
            notes: vec!["n".into()],
        };
        for m in snap.to_messages(id) {
            f.send(&m);
        }
        assert_eq!(
            link.wait_objects(id, Duration::from_secs(5)),
            Some(snap.clone())
        );
        assert_eq!(
            link.wait_objects(id, Duration::from_millis(50)),
            None,
            "taken once"
        );
        let a = link.record_capture("hold", "heap", snap.clone());
        let b = link.record_capture("hold", "heap", snap.clone());
        let c = link.record_capture("relic_list", "heap", snap);
        assert_eq!((a.n, b.n, c.n), (1, 2, 1));
        assert_eq!(link.captures().len(), 3);
        assert_eq!(link.captures()[0].kind, "heap");
        assert_eq!(link.request_stack().map(|_| ()), Some(()));
        assert!(matches!(f.recv(), Some(AppMessage::StackRequest { .. })));
        link.clear_captures();
        assert!(link.captures().is_empty());
    }

    #[test]
    fn link_file_is_loopback_json_with_token() {
        let dir = tempfile::tempdir().unwrap();
        let link = start(dir.path());
        let bytes = std::fs::read(dir.path().join(LINK_FILE_NAME)).unwrap();
        let f = LinkFile::parse(&bytes).unwrap();
        assert_eq!(
            f.socket_addr().unwrap(),
            SocketAddr::new(Ipv4Addr::LOCALHOST.into(), link.port())
        );
        assert_eq!(f.token, link.token());
        assert_eq!(f.token.len(), 32);
        assert_ne!(generate_token(), generate_token());
        assert!(!dir.path().join("nr-link.json.tmp").exists());
        drop(link);
        assert!(!dir.path().join(LINK_FILE_NAME).exists());
    }

    #[test]
    fn hello_ok_then_state_ping_and_screen() {
        let dir = tempfile::tempdir().unwrap();
        let link = start(dir.path());
        let mut f = welcomed(&link);
        assert!(until(|| link.state().connected));
        assert_eq!(link.state().mod_info.unwrap().build_hash, "h1");
        f.send(&ModMessage::Ping);
        assert_eq!(f.recv(), Some(AppMessage::Pong));
        f.send(&ModMessage::Hero { hero_type: Some(4) });
        f.send(&ModMessage::Screen {
            relic_list_open: true,
            hero_type: Some(4),
        });
        assert!(until(|| link.state().screen.is_some()));
        let s = link.state();
        assert_eq!(s.hero_type, Some(4));
        assert_eq!(
            s.screen,
            Some(ScreenState {
                relic_list_open: true,
                hero_type: Some(4)
            })
        );
        drop(f);
        assert!(until(|| link.state() == ModState::default()));
    }

    #[test]
    fn wrong_token_and_protocol_mismatch_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let link = start(dir.path());
        let mut f = Fake::connect(link.port());
        f.hello(PROTOCOL_VERSION, "wrong");
        assert!(
            matches!(f.recv(), Some(AppMessage::Refuse { reason }) if reason.contains("token"))
        );
        assert_eq!(f.recv(), None);
        let mut f = Fake::connect(link.port());
        f.hello(PROTOCOL_VERSION + 1, link.token());
        assert!(
            matches!(f.recv(), Some(AppMessage::Refuse { reason }) if reason.contains("protocol"))
        );
        assert_eq!(f.recv(), None);
        let mut f = Fake::connect(link.port());
        f.send(&ModMessage::Ping);
        assert!(matches!(f.recv(), Some(AppMessage::Refuse { .. })));
        assert!(!link.state().connected);
        // The slot is free for a good mod afterwards.
        let _good = welcomed(&link);
    }

    #[test]
    fn oversize_invalid_and_unknown_lines() {
        let dir = tempfile::tempdir().unwrap();
        let link = start(dir.path());
        let mut f = welcomed(&link);
        let mut big = vec![b'a'; nr_proto::MAX_LINE_BYTES * 2];
        big.push(b'\n');
        f.raw(&big);
        f.raw(b"{not json\n");
        f.raw(b"{\"type\":\"teleport\"}\n");
        assert!(
            matches!(f.recv(), Some(AppMessage::Refuse { reason }) if reason.contains("teleport"))
        );
        f.send(&ModMessage::Hero { hero_type: Some(9) });
        f.send(&ModMessage::Ping);
        assert_eq!(f.recv(), Some(AppMessage::Pong));
        assert_eq!(link.state().hero_type, Some(9));
        for _ in 0..MAX_CONSECUTIVE_BAD {
            f.raw(b"junk\n");
        }
        assert!(matches!(f.recv(), Some(AppMessage::Refuse { .. })));
        assert_eq!(f.recv(), None);
    }

    #[test]
    fn apply_is_delivered_and_result_returned() {
        let dir = tempfile::tempdir().unwrap();
        let link = start(dir.path());
        assert!(matches!(
            link.send_apply(1, 2, [0; 6], true, false, false),
            Err(ModLinkError::NotConnected)
        ));
        let mut f = welcomed(&link);
        assert!(until(|| link.state().connected));
        let id = link
            .send_apply(3, 1000, [1, 2, 3, 4, 5, 6], true, true, false)
            .unwrap();
        assert_eq!(
            f.recv(),
            Some(AppMessage::Apply {
                request_id: id,
                hero_type: 3,
                vessel_id: 1000,
                relics: [1, 2, 3, 4, 5, 6],
                dry_run: true,
                replace: true,
                confirmed: false
            })
        );
        // A result for an unknown id is ignored.
        f.send(&ModMessage::ApplyResult {
            request_id: id + 99,
            ok: true,
            error: None,
            dry_run: false,
            plan: None,
            undo_available: false,
        });
        f.send(&ModMessage::ApplyResult {
            request_id: id,
            ok: false,
            error: Some("colour".into()),
            dry_run: true,
            plan: None,
            undo_available: true,
        });
        let out = link.wait_apply_result(id, Duration::from_secs(5)).unwrap();
        assert_eq!(
            out,
            ApplyOutcome {
                ok: false,
                error: Some("colour".into()),
                dry_run: true,
                plan: None,
                undo_available: true
            }
        );
        assert!(link.state().undo_available);
        assert_eq!(link.take_apply_result(id), None);
        // A disconnect fails what is still pending.
        let id2 = link
            .send_apply(3, 1000, [0; 6], false, false, true)
            .unwrap();
        drop(f);
        let out = link.wait_apply_result(id2, Duration::from_secs(5)).unwrap();
        assert!(!out.ok);
    }

    #[test]
    fn second_connection_waits_for_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let link = start(dir.path());
        let first = welcomed(&link);
        let mut second = Fake::connect(link.port());
        second.hello(PROTOCOL_VERSION, link.token());
        second
            .r
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        assert_eq!(second.recv(), None); // not served yet
        second
            .r
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        drop(first);
        assert!(matches!(second.recv(), Some(AppMessage::Welcome { .. })));
    }

    #[test]
    fn restart_writes_new_port_and_token() {
        let dir = tempfile::tempdir().unwrap();
        let a = start(dir.path());
        let (pa, ta) = (a.port(), a.token().to_owned());
        drop(a);
        let b = start(dir.path());
        let f = LinkFile::parse(&std::fs::read(dir.path().join(LINK_FILE_NAME)).unwrap()).unwrap();
        assert_eq!((f.port, f.token.as_str()), (b.port(), b.token()));
        assert_ne!(ta, b.token());
        let _ = pa;
    }

    /// End to end with the real mod client over loopback.
    mod with_mod_client {
        use super::*;
        use nr_mod::link::{AppMessage as A, Link, LinkConfig, ModMessage as M, Sleeper};
        use std::sync::atomic::AtomicBool;

        struct Quick;
        impl Sleeper for Quick {
            fn sleep(&self, _d: Duration, _stop: &AtomicBool) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn client(path: &Path) -> Link {
            let mut cfg = LinkConfig::new(vec![path.to_path_buf()], "mod-1", "game-1", "hash-1");
            cfg.tick = Duration::from_millis(5);
            Link::start_with(cfg, Quick)
        }

        #[test]
        fn hello_apply_result_and_reconnect_after_server_restart() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(LINK_FILE_NAME);
            let link = start(dir.path());
            let mod_side = client(&path);
            assert!(until(|| link.state().connected && mod_side.is_connected()));
            assert_eq!(link.state().mod_info.unwrap().game_version, "game-1");

            mod_side.send(M::Hero { hero_type: Some(6) });
            mod_side.send(M::Screen {
                relic_list_open: true,
                hero_type: Some(6),
            });
            assert!(until(|| link.state().screen.is_some()));

            let id = link.send_apply(6, 7, [9; 6], false, false, true).unwrap();
            let mut got = Vec::new();
            assert!(until(|| {
                got.extend(mod_side.poll());
                !got.is_empty()
            }));
            assert!(
                matches!(got[0], A::Apply { request_id, hero_type: 6, vessel_id: 7, dry_run: false, .. } if request_id == id)
            );
            mod_side.send(M::ApplyResult {
                request_id: id,
                ok: true,
                error: None,
                dry_run: false,
                plan: None,
                undo_available: false,
            });
            assert_eq!(
                link.wait_apply_result(id, Duration::from_secs(5)),
                Some(ApplyOutcome {
                    ok: true,
                    error: None,
                    dry_run: false,
                    plan: None,
                    undo_available: false
                })
            );

            // Server restart: new port and token, the mod re-reads the file
            // and its latest hero/screen state is replayed.
            drop(link);
            assert!(until(|| !mod_side.is_connected()));
            let link = start(dir.path());
            assert!(until(|| link.state().connected && mod_side.is_connected()));
            assert!(until(
                || link.state().hero_type == Some(6) && link.state().screen.is_some()
            ));
        }

        #[test]
        fn mod_refused_on_protocol_or_token_mismatch_keeps_retrying() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(LINK_FILE_NAME);
            let link = start(dir.path());
            // Corrupt the token in the file: the app refuses, the mod reports it.
            write_link_file(
                &path,
                &LinkFile {
                    host: "127.0.0.1".into(),
                    port: link.port(),
                    token: "bad".into(),
                },
            )
            .unwrap();
            let mod_side = client(&path);
            let mut refused = false;
            assert!(until(|| {
                refused |= mod_side
                    .poll()
                    .iter()
                    .any(|m| matches!(m, A::Refuse { reason } if reason.contains("token")));
                refused
            }));
            assert!(!mod_side.is_connected());
            // The app rewrites the right token; the mod picks it up.
            write_link_file(
                &path,
                &LinkFile {
                    host: "127.0.0.1".into(),
                    port: link.port(),
                    token: link.token().into(),
                },
            )
            .unwrap();
            assert!(until(|| mod_side.is_connected() && link.state().connected));
        }
    }
}
