# Windows memory read performance and late apply answers

Status: accepted (maintainer request after a friend's Windows run). Verified on that Windows machine after the change (see "Result on Windows").

## Context

A friend's run on Windows 11 (Ryzen 5 5600X, 16 GB RAM with 1.8 GB free, CPU load 76 %, Defender real-time on, the game started through me3 with other mods) showed:

* `relics: scan took 25779 ms (table read 31 ms, objects read 25747 ms, 1212 reads, chunk send 0 ms)`; a second scan 22467 ms for 1484 reads. About 17 to 21 ms per small read of a relic object. The 40 KB table read took 31 ms.
* `probe: took 330-520 ms` on every pass, about 20 reads, the same ~20 ms per read.
* A real apply took 31164 ms because `apply_inner` scanned the whole inventory before writing. The app waits 30 s, so the UI said "no answer" although the apply happened. The second apply was refused only after 31.7 s ("an earlier apply can still be undone").
* A read-only benchmark on the script's own memory (a small 16 MB region): `VirtualQuery` 0.0422 ms per call, `ReadProcessMemory` (248 bytes) 0.0010 ms per call.
* The app log showed `GET /api/state -> 200 in 1100-2400 ms` on every poll (two `tasklist` spawns per call: the game-running check and the Easy Anti-Cheat check).

On Linux/Proton everything is instant (Wine emulates `VirtualQuery` cheaply), so the slowness was invisible there.

## Hypothesis (not proven)

`ReadProcessMemory` is fast (1 us). `VirtualQuery` was already 40 times slower than usual on a small region. Our working hypothesis is that its cost grows with the size of the committed region it describes (it walks pages until the attributes change), and that the relic objects live in huge heap regions, so each query costs about 20 ms. The mod made one `VirtualQuery` per read and two reads per object. This is inferred from one benchmark and the log; no run has shown which call is slow in the game.

## Decision

* **Region cache.** `ProcessReader` keeps up to 64 region verdicts (`base`, `end`, `ok`) filled by `VirtualQuery` and consulted first. A verdict never covers more than the query reported. The cache is cleared at the start of every tick, probe pass, relic scan and apply (`MemoryReader::reset`, a defaulted method of the existing trait). A failed `ReadProcessMemory` drops the entries it touched. Guard pages, uncommitted and unreadable regions are still never read; a region found bad is cached as bad.
* **Counters.** The reader counts calls and nanoseconds spent in `VirtualQuery` and in `ReadProcessMemory`; the slow-step log lines end with `(vq <n> calls <ms> ms, rpm <n> calls <ms> ms)`, so the next run shows which call was slow.
* **One read per object.** The relic scan reads `OBJ_LEN` bytes per object and takes the vtable from the first 8 bytes; if that read fails it falls back to an 8-byte vtable read, as before, so objects near a region end are classified the same.
* **Apply without a rescan.** The driver keeps the object addresses of the last relic scan. An apply uses them only to *locate* the requested relics, when the scan is at most 60 s old, every requested handle is in it, and a 16-byte read of each object still shows the relic vtable and the same handle. Otherwise it scans the whole inventory as before. The vessel locate, the current-state read, the write gates, the per-store `VirtualQuery`/guard checks, the read-back and the rollback are unchanged. Dry run and real apply share the path.
* **Cheap `/api/state`.** On Windows the process list comes from a Toolhelp snapshot (`CreateToolhelp32Snapshot`, `windows-sys` which the workspace already uses for the mod; now also a `cfg(windows)` dependency of `nr-core`) instead of `tasklist`. The game-running and EAC answers of `/api/state` are cached for 5 s. A real apply or undo asks the EAC check afresh, and the save apply path asks the game probe afresh. A check taking 300 ms or more logs `app: process list check took <ms> ms`, at most once a minute.
* **Late answers.** On `mod_timeout` the app no longer implies that nothing happened: the 504 says the request may still be processed. The app remembers the request, keeps a late `ApplyResult`/`UndoResult` and shows it through `GET /api/mod/last-apply`; the page polls it every 2 s for up to 120 s. The default wait stays 30 s.

## Consequences

* A cached "ok" verdict can be stale within one operation: if pages become a guard page or are freed between the query and a later read of the same region, `ReadProcessMemory` is used on them. A freed page makes it return an error (safe, the entry is dropped); a page that became a guard page would lose its guard bit. The window is one scan or apply (the cache is cleared at their start), against one query before each read before. The writes still check their own page with `VirtualQuery` immediately before each store.
* An apply that reuses a scan can locate a relic that moved or was freed only if the verification passes; the verification re-reads every object it relies on, so a mismatch falls back to the full scan.
* The app's UI can show the outcome of an apply that finished after the app gave up.

## Result on Windows

The same friend ran the new `nr_mod.dll` and `nr-app.exe` (log `nr-mod.log`, session 21:57-22:11, Windows 11, same machine and mods). The slow-step lines are written only at 200 ms or more (`SLOW_PROBE`, `SLOW_RELICS`), so a missing line means faster than 200 ms:

* The relic scan (596 relics, 5120 slots) finished in the same second as the character load; no `relics: scan took` line was written. Before: 22 to 26 s.
* No `probe: took` line in the whole session (the previous sessions had one per pass, 262 to 522 ms). Every probe pass is under 200 ms.
* 12 real applies answered ok in 54 to 155 ms (10 more were refused by design while an earlier apply was still undoable, each answered in under 120 ms) (about 60 to 130 ms when the old scan, more than 60 s old, had to be redone: `apply: scanning the inventory again`). One apply that reused a 32 s old scan: `relics located from the scan of generation 1 (32399 ms old), 6 verified`, 54 ms. Before: 31 s.
* Undo answered in 40 ms. Replace-after-refusal worked; applies were tried on all 10 heroes.

So the full rescan itself now costs about 100 ms, where it was 22 s. The `vq`/`rpm` counters did not appear because nothing was slow, so which of the two calls was the expensive one is still not measured; the region-cache hypothesis is consistent with the result but not proven by a counter. The Toolhelp snapshot latency of `/api/state` was not measured either.

## Not verified

* The exact split between `VirtualQuery` and `ReadProcessMemory` before the change (the counters did not fire after it).
* Verified on the host: unit tests (region cache, one-read fallback, inventory reuse and its fallbacks, TTL cache, late answer over HTTP) and the Windows cross-build and clippy.
