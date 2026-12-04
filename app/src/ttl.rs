//! A short-lived cache for the process-list checks behind `GET /api/state`.
//!
//! The UI polls `/api/state` every few seconds; the game-running and Easy
//! Anti-Cheat answers it carries come from the process list, which can be slow
//! on a loaded Windows machine. [`CachedCheck`] keeps the last answer for
//! [`PROCESS_CHECK_TTL`]; a caller that needs a fresh answer (a real apply) uses
//! [`CachedCheck::fresh`], which also refreshes the cache. A check that takes
//! [`SLOW_CHECK`] or longer is logged, at most once a minute.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::applog;

/// How long a process-list answer is reused.
pub const PROCESS_CHECK_TTL: Duration = Duration::from_secs(5);
/// A check taking this long or longer is logged.
pub const SLOW_CHECK: Duration = Duration::from_millis(300);
/// The slow-check line is written at most this often.
pub const SLOW_LOG_EVERY: Duration = Duration::from_secs(60);

/// One value and when it was stored. Pure: time is passed in.
#[derive(Debug)]
pub struct TtlCache<T> {
    ttl: Duration,
    slot: Option<(Instant, T)>,
}

impl<T: Clone> TtlCache<T> {
    /// An empty cache whose entries live `ttl`.
    pub fn new(ttl: Duration) -> Self {
        Self { ttl, slot: None }
    }

    /// The stored value when it is younger than the TTL at `now`.
    pub fn get(&self, now: Instant) -> Option<T> {
        let (at, v) = self.slot.as_ref()?;
        (now.saturating_duration_since(*at) < self.ttl).then(|| v.clone())
    }

    /// Stores `value` as of `now`.
    pub fn put(&mut self, now: Instant, value: T) {
        self.slot = Some((now, value));
    }
}

/// Rate limit of the slow-check line. Pure: time is passed in.
#[derive(Debug, Default)]
pub struct SlowLog {
    last: Option<Instant>,
}

impl SlowLog {
    /// The line to write for a check that took `took` at `now`, or `None`
    /// when it was fast or a line was written less than a minute ago.
    pub fn note(&mut self, now: Instant, took: Duration) -> Option<String> {
        if took < SLOW_CHECK {
            return None;
        }
        if self
            .last
            .is_some_and(|l| now.saturating_duration_since(l) < SLOW_LOG_EVERY)
        {
            return None;
        }
        self.last = Some(now);
        Some(format!(
            "app: process list check took {} ms",
            took.as_millis()
        ))
    }
}

struct Inner<T> {
    cache: TtlCache<T>,
    slow: SlowLog,
}

/// A process-list check with a TTL cache and the slow-check log.
pub struct CachedCheck<T> {
    inner: Mutex<Inner<T>>,
}

impl<T: Clone> CachedCheck<T> {
    /// A cache with the standard TTL.
    pub fn new() -> Self {
        Self::with_ttl(PROCESS_CHECK_TTL)
    }

    /// A cache with the given TTL.
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            inner: Mutex::new(Inner {
                cache: TtlCache::new(ttl),
                slow: SlowLog::default(),
            }),
        }
    }

    /// The cached answer, or the result of `probe` (then cached).
    pub fn get(&self, probe: impl FnOnce() -> T) -> T {
        self.get_logged(probe, applog::info)
    }

    /// Always runs `probe` and refreshes the cache.
    pub fn fresh(&self, probe: impl FnOnce() -> T) -> T {
        self.fresh_logged(probe, applog::info)
    }

    fn get_logged(&self, probe: impl FnOnce() -> T, log: impl Fn(&str)) -> T {
        if let Some(v) = self.lock().cache.get(Instant::now()) {
            return v;
        }
        self.fresh_logged(probe, log)
    }

    fn fresh_logged(&self, probe: impl FnOnce() -> T, log: impl Fn(&str)) -> T {
        // The probe runs without the lock: a slow process list must not block
        // the other check.
        let started = Instant::now();
        let v = probe();
        let done = Instant::now();
        let mut inner = self.lock();
        inner.cache.put(done, v.clone());
        let line = inner.slow.note(done, done.duration_since(started));
        drop(inner);
        if let Some(line) = line {
            log(&line);
        }
        v
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner<T>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl<T: Clone> Default for CachedCheck<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn an_entry_lives_for_the_ttl_and_not_longer() {
        let t0 = Instant::now();
        let mut c = TtlCache::new(Duration::from_secs(5));
        assert_eq!(c.get(t0), None);
        c.put(t0, 7);
        assert_eq!(c.get(t0 + Duration::from_millis(4999)), Some(7));
        assert_eq!(c.get(t0 + Duration::from_secs(5)), None);
        c.put(t0 + Duration::from_secs(6), 8);
        assert_eq!(c.get(t0 + Duration::from_secs(7)), Some(8));
    }

    #[test]
    fn the_slow_line_needs_300_ms_and_comes_once_a_minute() {
        let t0 = Instant::now();
        let mut s = SlowLog::default();
        assert_eq!(s.note(t0, Duration::from_millis(299)), None);
        assert_eq!(
            s.note(t0, Duration::from_millis(412)).as_deref(),
            Some("app: process list check took 412 ms")
        );
        // Another slow one within the minute stays quiet; a fast one never counts.
        assert_eq!(
            s.note(t0 + Duration::from_secs(59), Duration::from_secs(2)),
            None
        );
        assert!(
            s.note(t0 + Duration::from_secs(60), Duration::from_millis(300))
                .is_some()
        );
    }

    #[test]
    fn get_reuses_the_answer_and_fresh_bypasses_and_refreshes() {
        let c = CachedCheck::with_ttl(Duration::from_secs(3600));
        let calls = Cell::new(0);
        let probe = |v: bool| {
            calls.set(calls.get() + 1);
            v
        };
        let log = |_: &str| {};
        assert!(!c.get_logged(|| probe(false), log));
        assert!(!c.get_logged(|| probe(true), log), "served from the cache");
        assert_eq!(calls.get(), 1);
        assert!(c.fresh_logged(|| probe(true), log), "bypass");
        assert!(
            c.get_logged(|| probe(false), log),
            "the bypass refreshed it"
        );
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn a_zero_ttl_never_caches_and_a_slow_probe_is_logged() {
        let c = CachedCheck::with_ttl(Duration::ZERO);
        let lines = RefCell::new(Vec::new());
        let log = |l: &str| lines.borrow_mut().push(l.to_owned());
        let n = Cell::new(0);
        for _ in 0..2 {
            c.get_logged(
                || {
                    n.set(n.get() + 1);
                    std::thread::sleep(Duration::from_millis(310));
                    n.get()
                },
                log,
            );
        }
        assert_eq!(n.get(), 2);
        assert_eq!(lines.borrow().len(), 1, "once a minute at most");
        assert!(lines.borrow()[0].starts_with("app: process list check took 3"));
    }
}
