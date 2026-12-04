//! Mod side of the local link to the app (ADR 0007, slice 3). Pure std.
//!
//! The mod never blocks the game threads: [`Link::start`] spawns one
//! background thread that owns the socket. The game side only uses two
//! non-blocking calls:
//!
//! * [`Link::send`] queues a [`ModMessage`] for the app;
//! * [`Link::poll`] drains the [`AppMessage`]s received so far (`Apply` and
//!   `Refuse`; `Welcome` and `Pong` are consumed by the link itself).
//!
//! The thread reads the port and token from the first usable of the candidate
//! link files (next to the DLL, then `%APPDATA%\nr-optimizer\mod`; the most
//! recently modified wins, a stale one falls through to the next) on **every**
//! connection attempt, so an app restart (new port, new token) is picked up. It connects
//! only to `127.0.0.1`: a link file naming any other address is refused. The
//! token is a guard against other local processes poking the app, not strong
//! authentication. Reconnects use capped exponential backoff, resets after a
//! successful handshake, and the sleeper is injectable for tests. The latest
//! `Hero` and `Screen` state is replayed after each reconnect; other messages
//! sent while disconnected are dropped.
//!
//! # Wiring (for the DLL init, owned by `lib.rs`)
//!
//! After the guard has passed (fail closed) and the build hash is known, the init
//! thread does exactly one call and keeps the value alive for the process
//! lifetime:
//!
//! ```ignore
//! let link = link::Link::start(link::LinkConfig::new(
//!     link::link_candidates(&dll_dir, appdata.as_deref()),
//!     env!("CARGO_PKG_VERSION"),
//!     game_version,
//!     build_hash,
//! ));
//! // per frame / tick: for msg in link.poll() { ... }  link.send(ModMessage::Hero { .. });
//! ```

use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use nr_proto::{AppMessage, ModMessage};
use nr_proto::{Frame, FrameReader, LinkFile, MAX_LINK_FILE_BYTES, PROTOCOL_VERSION};

/// Capped exponential backoff: `base`, `2*base`, ... up to `max`.
#[derive(Debug, Clone)]
pub struct Backoff {
    base: Duration,
    max: Duration,
    attempt: u32,
}

impl Backoff {
    /// New backoff starting at `base`, never exceeding `max`.
    pub fn new(base: Duration, max: Duration) -> Self {
        Self {
            base,
            max,
            attempt: 0,
        }
    }

    /// Delay before the next attempt; advances the sequence.
    pub fn next_delay(&mut self) -> Duration {
        let factor = 1u32.checked_shl(self.attempt.min(20)).unwrap_or(u32::MAX);
        self.attempt = self.attempt.saturating_add(1);
        self.base.saturating_mul(factor).min(self.max)
    }

    /// Restarts the sequence (after a successful handshake).
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// Sleeping between connection attempts; injectable so tests do not wait.
pub trait Sleeper: Send + 'static {
    /// Sleeps for about `duration`, returning early once `stop` is set.
    fn sleep(&self, duration: Duration, stop: &AtomicBool);
}

/// Real sleeper: sleeps in short slices so shutdown stays responsive.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdSleeper;

impl Sleeper for StdSleeper {
    fn sleep(&self, duration: Duration, stop: &AtomicBool) {
        let end = Instant::now() + duration;
        while !stop.load(Ordering::Relaxed) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
    }
}

/// Configuration of the link.
#[derive(Debug, Clone)]
pub struct LinkConfig {
    /// Candidate link files written by the app, see [`link_candidates`].
    pub link_candidates: Vec<PathBuf>,
    /// Mod version sent in `Hello`.
    pub mod_version: String,
    /// Game version sent in `Hello`.
    pub game_version: String,
    /// Game executable build hash sent in `Hello`.
    pub build_hash: String,
    /// First reconnect delay.
    pub backoff_base: Duration,
    /// Reconnect delay cap.
    pub backoff_max: Duration,
    /// TCP connect timeout.
    pub connect_timeout: Duration,
    /// How long to wait for `Welcome` after `Hello`.
    pub handshake_timeout: Duration,
    /// Interval between `Ping`s; the session is dropped when the app stays
    /// silent for three intervals.
    pub ping_interval: Duration,
    /// Socket poll granularity (also the latency of queued sends).
    pub tick: Duration,
    /// Receives the link's own log lines (which file it uses, why none works).
    pub log: fn(&str),
}

impl LinkConfig {
    /// Defaults: backoff 500 ms to 30 s, ping every 5 s, no logging.
    /// `link_candidates` is searched again at every connection attempt.
    pub fn new(
        link_candidates: Vec<PathBuf>,
        mod_version: impl Into<String>,
        game_version: impl Into<String>,
        build_hash: impl Into<String>,
    ) -> Self {
        Self {
            link_candidates,
            mod_version: mod_version.into(),
            game_version: game_version.into(),
            build_hash: build_hash.into(),
            backoff_base: Duration::from_millis(500),
            backoff_max: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(3),
            handshake_timeout: Duration::from_secs(5),
            ping_interval: Duration::from_secs(5),
            tick: Duration::from_millis(20),
            log: |_| {},
        }
    }
}

/// Name of the app's default link folder under `%APPDATA%` (matches the app's
/// `<config dir>/nr-optimizer/mod`).
const APP_LINK_SUBDIR: [&str; 2] = ["nr-optimizer", "mod"];

/// Ordered candidate link files: next to the DLL, then the app's default
/// Windows location `<appdata>\nr-optimizer\mod\nr-link.json` when `appdata`
/// is known. Pure, no filesystem access.
pub fn link_candidates(dll_dir: &Path, appdata: Option<&Path>) -> Vec<PathBuf> {
    let mut out = vec![dll_dir.join(nr_proto::LINK_FILE_NAME)];
    if let Some(base) = appdata.filter(|p| !p.as_os_str().is_empty()) {
        let mut p = base.to_path_buf();
        p.extend(APP_LINK_SUBDIR);
        p.push(nr_proto::LINK_FILE_NAME);
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// The candidates that exist as files, most recently modified first (the app
/// rewrites its link file at every start, so the newest is the live one).
/// Equal modification times keep the candidate order.
pub fn existing_newest_first(candidates: &[PathBuf]) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, &PathBuf)> = candidates
        .iter()
        .filter_map(|p| {
            let meta = std::fs::metadata(p).ok().filter(|m| m.is_file())?;
            Some((meta.modified().unwrap_or(std::time::UNIX_EPOCH), p))
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|(_, p)| p.clone()).collect()
}

/// `a, b, c` for log lines.
pub fn describe_paths(paths: &[PathBuf]) -> String {
    let parts: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
    parts.join(", ")
}

/// Reads and validates the link file, returning the loopback address and token.
/// Refuses any non-`127.0.0.1` address.
pub fn read_link_file(path: &Path) -> Result<(SocketAddr, String), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("link file: {e}"))?;
    let mut bytes = Vec::new();
    io::Read::read_to_end(
        &mut io::Read::take(file, MAX_LINK_FILE_BYTES + 1),
        &mut bytes,
    )
    .map_err(|e| format!("link file: {e}"))?;
    let link = LinkFile::parse(&bytes).map_err(|e| e.to_string())?;
    let addr = link.socket_addr().map_err(|e| e.to_string())?;
    Ok((addr, link.token))
}

/// An app message with the moment the link thread read it from the socket.
#[derive(Debug, Clone, PartialEq)]
pub struct Inbound {
    /// The message.
    pub message: AppMessage,
    /// When the link thread received it.
    pub received_at: Instant,
}

impl Inbound {
    /// How long the message waited in the inbox at `now` (zero if `now` is
    /// earlier than the receive time).
    pub fn age(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.received_at)
    }
}

/// Handle to the background link. Dropping it stops the thread.
pub struct Link {
    inbox: Receiver<Inbound>,
    outbox: Sender<ModMessage>,
    connected: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Link {
    /// Starts the link thread with the real sleeper.
    pub fn start(config: LinkConfig) -> Self {
        Self::start_with(config, StdSleeper)
    }

    /// Starts the link thread with an injected sleeper.
    pub fn start_with(config: LinkConfig, sleeper: impl Sleeper) -> Self {
        let (in_tx, inbox) = mpsc::channel();
        let (outbox, out_rx) = mpsc::channel();
        let connected = Arc::new(AtomicBool::new(false));
        let last_error = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            config,
            sleeper,
            inbox: in_tx,
            outbox: out_rx,
            connected: connected.clone(),
            last_error: last_error.clone(),
            stop: stop.clone(),
            hero: None,
            screen: None,
            last_logged: None,
            connected_since: None,
            failures: 0,
        };
        let thread = std::thread::Builder::new()
            .name("nr-link".into())
            .spawn(move || worker.run())
            .ok();
        Self {
            inbox,
            outbox,
            connected,
            last_error,
            stop,
            thread,
        }
    }

    /// Queues a message for the app; never blocks. `Hello` is owned by the
    /// link and ignored here; `Hero`/`Screen` are remembered and replayed after
    /// a reconnect; anything else is dropped while disconnected.
    pub fn send(&self, message: ModMessage) {
        let _ = self.outbox.send(message);
    }

    /// Drains the messages received from the app since the last call, each
    /// with the time the link thread read it; never blocks.
    pub fn poll_timed(&self) -> Vec<Inbound> {
        let mut out = Vec::new();
        loop {
            match self.inbox.try_recv() {
                Ok(m) => out.push(m),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return out,
            }
        }
    }

    /// Like [`Link::poll_timed`] without the receive times.
    pub fn poll(&self) -> Vec<AppMessage> {
        self.poll_timed().into_iter().map(|i| i.message).collect()
    }

    /// Whether the handshake with the app is currently established.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// The most recent connection failure, for the mod's log.
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    /// Stops the thread and waits for it.
    pub fn shutdown(mut self) {
        self.stop_and_join();
    }

    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

struct Worker<S: Sleeper> {
    config: LinkConfig,
    sleeper: S,
    inbox: Sender<Inbound>,
    outbox: Receiver<ModMessage>,
    connected: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    hero: Option<ModMessage>,
    screen: Option<ModMessage>,
    last_logged: Option<String>,
    /// Start of the current connected session, for the disconnect line.
    connected_since: Option<Instant>,
    /// Consecutive rounds that ended without a connection.
    failures: u32,
}

/// Whether the `failures`-th consecutive failed round is logged as a
/// "still not connected" summary: the 5th, the 20th, then every 100th.
fn log_failure_count(failures: u32) -> bool {
    failures == 5 || failures == 20 || (failures > 0 && failures.is_multiple_of(100))
}

impl<S: Sleeper> Worker<S> {
    fn run(mut self) {
        let mut backoff = Backoff::new(self.config.backoff_base, self.config.backoff_max);
        while !self.stop.load(Ordering::Relaxed) {
            let result = self.session(&mut backoff);
            let was_connected = self.connected_since.take();
            self.connected.store(false, Ordering::Release);
            if let Some(since) = was_connected {
                let reason = match &result {
                    Ok(()) => "the mod is stopping".to_owned(),
                    Err(e) => e.clone(),
                };
                (self.config.log)(&format!(
                    "link: disconnected after {} s: {reason}",
                    since.elapsed().as_secs()
                ));
                self.last_logged = None;
                self.failures = 0;
            } else if let Err(e) = &result {
                self.failures = self.failures.saturating_add(1);
                self.log_once(format!("link: attempt failed: {e}"));
                if log_failure_count(self.failures) {
                    (self.config.log)(&format!(
                        "link: not connected after {} attempts, last error: {e}",
                        self.failures
                    ));
                }
            }
            if let Err(e) = result
                && let Ok(mut g) = self.last_error.lock()
            {
                *g = Some(e);
            }
            self.drain_outbox(None);
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            let delay = backoff.next_delay();
            self.sleeper.sleep(delay, &self.stop);
        }
        self.connected.store(false, Ordering::Release);
    }

    /// Remembers state messages and optionally writes everything to `stream`.
    fn drain_outbox(&mut self, mut stream: Option<&mut TcpStream>) -> bool {
        while let Ok(msg) = self.outbox.try_recv() {
            match &msg {
                ModMessage::Hello { .. } => continue,
                ModMessage::Hero { .. } => self.hero = Some(msg.clone()),
                ModMessage::Screen { .. } => self.screen = Some(msg.clone()),
                _ => {}
            }
            if let Some(s) = stream.as_deref_mut()
                && write_message(s, &msg).is_err()
            {
                return false;
            }
        }
        true
    }

    /// One round: tries the existing candidate link files, newest first, until
    /// one completes the handshake. A failure before the handshake (stale file,
    /// refused connection) falls through to the next candidate; the error kept
    /// is the newest file's.
    fn session(&mut self, backoff: &mut Backoff) -> Result<(), String> {
        let existing = existing_newest_first(&self.config.link_candidates);
        let mut first_error = None;
        for path in &existing {
            match self.session_at(path, backoff) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    if self.connected.load(Ordering::Acquire) {
                        return Err(e);
                    }
                    first_error.get_or_insert(e);
                }
            }
            if self.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
        }
        let list = describe_paths(&self.config.link_candidates);
        Err(first_error.unwrap_or_else(|| format!("link file: none of {list} exists")))
    }

    /// Logs `message` unless it is the one logged last (once per situation).
    fn log_once(&mut self, message: String) {
        if self.last_logged.as_deref() != Some(message.as_str()) {
            (self.config.log)(&message);
            self.last_logged = Some(message);
        }
    }

    fn session_at(&mut self, path: &Path, backoff: &mut Backoff) -> Result<(), String> {
        let (addr, token) = read_link_file(path)?;
        let mut stream = TcpStream::connect_timeout(&addr, self.config.connect_timeout)
            .map_err(|e| format!("connect {addr}: {e}"))?;
        let _ = stream.set_nodelay(true);
        stream
            .set_read_timeout(Some(self.config.tick))
            .and_then(|()| stream.set_write_timeout(Some(Duration::from_secs(5))))
            .map_err(|e| e.to_string())?;
        let mut reader = FrameReader::new(stream.try_clone().map_err(|e| e.to_string())?);

        write_message(
            &mut stream,
            &ModMessage::Hello {
                protocol: PROTOCOL_VERSION,
                mod_version: self.config.mod_version.clone(),
                game_version: self.config.game_version.clone(),
                build_hash: self.config.build_hash.clone(),
                token,
            },
        )
        .map_err(|e| format!("send hello: {e}"))?;

        // Handshake: the first valid frame must be Welcome or Refuse.
        let deadline = Instant::now() + self.config.handshake_timeout;
        let app_protocol = loop {
            if self.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("handshake timed out".into());
            }
            match reader.next_frame() {
                Ok(Some(Frame::Line(line))) => match nr_proto::decode_app(&line) {
                    Ok(AppMessage::Welcome { protocol, .. }) if protocol == PROTOCOL_VERSION => {
                        break protocol;
                    }
                    Ok(AppMessage::Welcome { protocol, .. }) => {
                        return Err(format!("app speaks protocol {protocol}"));
                    }
                    Ok(AppMessage::Refuse { reason }) => {
                        let _ = self.inbox.send(Inbound {
                            message: AppMessage::Refuse {
                                reason: reason.clone(),
                            },
                            received_at: Instant::now(),
                        });
                        return Err(format!("refused by app: {reason}"));
                    }
                    Ok(_) | Err(_) => return Err("unexpected handshake reply".into()),
                },
                Ok(Some(Frame::Oversize)) => return Err("oversize handshake reply".into()),
                Ok(None) => return Err("app closed during handshake".into()),
                Err(e) if nr_proto::is_timeout(&e) => {}
                Err(e) => return Err(format!("handshake read: {e}")),
            }
        };

        backoff.reset();
        self.connected.store(true, Ordering::Release);
        self.connected_since = Some(Instant::now());
        self.failures = 0;
        // Never the token. Not `log_once`: every reconnect is an event.
        (self.config.log)(&format!(
            "link: connected peer={addr} protocol={app_protocol} file={}",
            path.display()
        ));
        self.last_logged = None;
        if let Ok(mut g) = self.last_error.lock() {
            *g = None;
        }
        for msg in [self.hero.clone(), self.screen.clone()]
            .into_iter()
            .flatten()
        {
            write_message(&mut stream, &msg).map_err(|e| format!("send: {e}"))?;
        }

        let silence_limit = self.config.ping_interval * 3;
        let mut last_rx = Instant::now();
        let mut last_ping = Instant::now();
        while !self.stop.load(Ordering::Relaxed) {
            if !self.drain_outbox(Some(&mut stream)) {
                return Err("send failed".into());
            }
            if last_ping.elapsed() >= self.config.ping_interval {
                write_message(&mut stream, &ModMessage::Ping).map_err(|e| format!("send: {e}"))?;
                last_ping = Instant::now();
            }
            if last_rx.elapsed() > silence_limit {
                return Err("app stopped answering".into());
            }
            match reader.next_frame() {
                Ok(Some(Frame::Line(line))) => {
                    last_rx = Instant::now();
                    match nr_proto::decode_app(&line) {
                        Ok(AppMessage::Pong | AppMessage::Welcome { .. }) | Err(_) => {}
                        Ok(m) => {
                            let inbound = Inbound {
                                message: m,
                                received_at: Instant::now(),
                            };
                            if self.inbox.send(inbound).is_err() {
                                return Ok(());
                            }
                        }
                    }
                }
                Ok(Some(Frame::Oversize)) => last_rx = Instant::now(),
                Ok(None) => return Err("app closed the connection".into()),
                Err(e) if nr_proto::is_timeout(&e) => {}
                Err(e) => return Err(format!("read: {e}")),
            }
        }
        Ok(())
    }
}

fn write_message(stream: &mut TcpStream, message: &ModMessage) -> io::Result<()> {
    let line =
        nr_proto::encode(message).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    stream.write_all(&line)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[derive(Clone, Default)]
    struct FastSleeper(Arc<Mutex<Vec<Duration>>>);

    impl Sleeper for FastSleeper {
        fn sleep(&self, d: Duration, _stop: &AtomicBool) {
            self.0.lock().unwrap().push(d);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn backoff_doubles_caps_and_resets() {
        let mut b = Backoff::new(Duration::from_millis(500), Duration::from_secs(4));
        let seq: Vec<_> = (0..6).map(|_| b.next_delay().as_millis()).collect();
        assert_eq!(seq, [500, 1000, 2000, 4000, 4000, 4000]);
        b.reset();
        assert_eq!(b.next_delay(), Duration::from_millis(500));
        for _ in 0..200 {
            assert!(b.next_delay() <= Duration::from_secs(4));
        }
    }

    #[test]
    fn non_loopback_link_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("nr-link.json");
        for host in ["10.0.0.5", "0.0.0.0", "::1", "evil.example"] {
            std::fs::write(&p, format!(r#"{{"host":"{host}","port":9,"token":"t"}}"#)).unwrap();
            assert!(read_link_file(&p).is_err(), "{host}");
        }
        std::fs::write(&p, r#"{"port":9,"token":"t"}"#).unwrap();
        assert_eq!(
            read_link_file(&p).unwrap().0,
            "127.0.0.1:9".parse().unwrap()
        );
        assert!(read_link_file(&dir.path().join("missing.json")).is_err());
    }

    #[test]
    fn link_never_connects_for_non_loopback_file() {
        // A listener on loopback must see no connection when the file names
        // another address; the error is reported instead.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("nr-link.json");
        std::fs::write(
            &p,
            format!(r#"{{"host":"192.0.2.1","port":{port},"token":"t"}}"#),
        )
        .unwrap();
        let sleeper = FastSleeper::default();
        let link = Link::start_with(
            LinkConfig::new(vec![p.clone()], "m", "g", "h"),
            sleeper.clone(),
        );
        let t0 = Instant::now();
        while sleeper.0.lock().unwrap().len() < 3 && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(listener.accept().is_err());
        assert!(!link.is_connected());
        assert!(link.last_error().unwrap().contains("not 127.0.0.1"));
        let delays = sleeper.0.lock().unwrap().clone();
        assert_eq!(
            &delays[..3],
            [
                Duration::from_millis(500),
                Duration::from_secs(1),
                Duration::from_secs(2)
            ]
        );
    }

    fn write_link(path: &Path, port: u16, token: &str, age_secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!(r#"{{"port":{port},"token":"{token}"}}"#)).unwrap();
        let when = std::time::SystemTime::now() - Duration::from_secs(age_secs);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    #[test]
    fn candidates_are_dll_dir_then_appdata_and_skip_unset() {
        let dll = Path::new("/g/mod");
        assert_eq!(
            link_candidates(dll, None),
            [PathBuf::from("/g/mod/nr-link.json")]
        );
        assert_eq!(link_candidates(dll, Some(Path::new(""))).len(), 1);
        let both = link_candidates(dll, Some(Path::new("/u/AppData/Roaming")));
        assert_eq!(both[0], PathBuf::from("/g/mod/nr-link.json"));
        assert_eq!(
            both[1],
            Path::new("/u/AppData/Roaming/nr-optimizer/mod/nr-link.json")
        );
        assert_eq!(both.len(), 2);
    }

    #[test]
    fn selection_handles_only_a_only_b_both_and_none() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("dll").join("nr-link.json");
        let b = t.path().join("appdata").join("nr-link.json");
        let cands = vec![a.clone(), b.clone()];
        assert!(existing_newest_first(&cands).is_empty());
        write_link(&a, 1, "t", 0);
        assert_eq!(existing_newest_first(&cands), vec![a.clone()]);
        std::fs::remove_file(&a).unwrap();
        write_link(&b, 1, "t", 0);
        assert_eq!(existing_newest_first(&cands), vec![b.clone()]);
        write_link(&a, 1, "t", 100);
        write_link(&b, 1, "t", 10);
        assert_eq!(existing_newest_first(&cands), [b.clone(), a.clone()]);
        write_link(&a, 1, "t", 5);
        assert_eq!(existing_newest_first(&cands), [a, b]);
        // A directory with the file's name is not a candidate.
        let d = t.path().join("dir").join("nr-link.json");
        std::fs::create_dir_all(&d).unwrap();
        assert!(existing_newest_first(&[d]).is_empty());
    }

    static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

    #[test]
    fn stale_newest_falls_through_to_the_live_older_file_and_logs_once() {
        let t = tempfile::tempdir().unwrap();
        let live = t.path().join("a").join("nr-link.json");
        let stale = t.path().join("b").join("nr-link.json");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let dead = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        write_link(&live, port, "live-token", 100);
        write_link(&stale, dead, "stale-token", 1);
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut w = s.try_clone().unwrap();
            let mut r = BufReader::new(s);
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let hello = nr_proto::decode_mod(line.as_bytes()).unwrap();
            assert!(matches!(hello, ModMessage::Hello { ref token, .. } if token == "live-token"));
            w.write_all(
                &nr_proto::encode(&AppMessage::Welcome {
                    protocol: 1,
                    app_version: "a".into(),
                })
                .unwrap(),
            )
            .unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        let mut cfg = LinkConfig::new(vec![stale.clone(), live.clone()], "m", "g", "h");
        cfg.log = |m| LOG.lock().unwrap().push(m.to_owned());
        let link = Link::start(cfg);
        let t0 = Instant::now();
        while !link.is_connected() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(link.is_connected());
        server.join().unwrap();
        link.shutdown();
        let log = LOG.lock().unwrap().clone();
        // The stale file is not logged as a failure (the round succeeded);
        // the token never appears.
        assert_eq!(
            log[0],
            format!(
                "link: connected peer=127.0.0.1:{port} protocol=1 file={}",
                live.display()
            )
        );
        assert!(log.iter().all(|l| !l.contains("live-token")));
        assert!(!log.iter().any(|l| l.contains("attempt failed: connect")));
    }

    #[test]
    fn failure_summaries_are_logged_at_5_20_then_every_100() {
        let hits: Vec<u32> = (0..=300).filter(|&n| log_failure_count(n)).collect();
        assert_eq!(hits, [5, 20, 100, 200, 300]);
    }

    #[test]
    fn inbound_age_is_measured_from_the_receive_time() {
        let t0 = Instant::now();
        let m = Inbound {
            message: AppMessage::ProbeRequest,
            received_at: t0,
        };
        assert_eq!(
            m.age(t0 + Duration::from_millis(250)),
            Duration::from_millis(250)
        );
        assert_eq!(m.age(t0), Duration::ZERO);
    }

    #[test]
    fn poll_timed_stamps_messages_when_the_thread_read_them() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("nr-link.json");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        write_link(&file, listener.local_addr().unwrap().port(), "tok", 1);
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut w = s.try_clone().unwrap();
            let mut r = BufReader::new(s);
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            for m in [
                AppMessage::Welcome {
                    protocol: 1,
                    app_version: "a".into(),
                },
                AppMessage::StackRequest { request_id: 9 },
            ] {
                w.write_all(&nr_proto::encode(&m).unwrap()).unwrap();
            }
            std::thread::sleep(Duration::from_millis(400));
        });
        let before = Instant::now();
        let link = Link::start(LinkConfig::new(vec![file], "m", "g", "h"));
        let mut got = Vec::new();
        while got.is_empty() && before.elapsed() < Duration::from_secs(5) {
            got = link.poll_timed();
            std::thread::sleep(Duration::from_millis(5));
        }
        let polled_at = Instant::now();
        server.join().unwrap();
        link.shutdown();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].message, AppMessage::StackRequest { request_id: 9 });
        assert!(got[0].received_at >= before && got[0].received_at <= polled_at);
    }

    #[test]
    fn no_candidate_logs_the_list_once_and_reports_an_error() {
        let t = tempfile::tempdir().unwrap();
        let cands = vec![
            t.path().join("a").join("nr-link.json"),
            t.path().join("b").join("nr-link.json"),
        ];
        let sleeper = FastSleeper::default();
        let link = Link::start_with(LinkConfig::new(cands, "m", "g", "h"), sleeper.clone());
        let t0 = Instant::now();
        while sleeper.0.lock().unwrap().len() < 3 && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!link.is_connected());
        assert!(link.last_error().unwrap().contains("none of"));
        link.shutdown();
    }

    #[test]
    fn handshake_send_poll_against_minimal_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("nr-link.json");
        std::fs::write(&p, format!(r#"{{"port":{port},"token":"tok"}}"#)).unwrap();
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut w = s.try_clone().unwrap();
            let mut r = BufReader::new(s);
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let hello = nr_proto::decode_mod(line.as_bytes()).unwrap();
            assert!(
                matches!(hello, ModMessage::Hello { ref token, protocol: 1, .. } if token == "tok")
            );
            w.write_all(
                &nr_proto::encode(&AppMessage::Welcome {
                    protocol: 1,
                    app_version: "a".into(),
                })
                .unwrap(),
            )
            .unwrap();
            w.write_all(
                &nr_proto::encode(&AppMessage::Apply {
                    request_id: 5,
                    hero_type: 1,
                    vessel_id: 2,
                    relics: [1; 6],
                    dry_run: false,
                    replace: false,
                    confirmed: false,
                })
                .unwrap(),
            )
            .unwrap();
            line.clear();
            r.read_line(&mut line).unwrap();
            nr_proto::decode_mod(line.as_bytes()).unwrap()
        });
        let link = Link::start(LinkConfig::new(vec![p.clone()], "m", "g", "h"));
        let t0 = Instant::now();
        let mut got = Vec::new();
        while got.is_empty() && t0.elapsed() < Duration::from_secs(5) {
            got = link.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(got[0], AppMessage::Apply { request_id: 5, .. }));
        assert!(link.is_connected());
        link.send(ModMessage::ApplyResult {
            request_id: 5,
            ok: true,
            error: None,
            dry_run: false,
            plan: None,
            undo_available: false,
        });
        assert_eq!(
            server.join().unwrap(),
            ModMessage::ApplyResult {
                request_id: 5,
                ok: true,
                error: None,
                dry_run: false,
                plan: None,
                undo_available: false
            }
        );
    }
}
