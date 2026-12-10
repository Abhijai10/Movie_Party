# M10A — Performance, Resource Usage and Scalability

Measurement-driven pass over the completed application. Every number below
comes from a command in this document; anything that could not be measured on
this machine is listed under "Not measured" with the command that would produce
it.

## Baseline (before any change)

| Measurement | Command | Result |
| --- | --- | --- |
| Rust unit tests | `cd src-tauri && cargo test --lib --offline -- --test-threads=1` | 918 passed / 0 failed / 5 ignored |
| Frontend tests | `npx vitest run --reporter=dot` | 581 passed |
| Bundle | `npx vite build` | 713.41 kB JS (214.22 kB gzip), `dist` 1.5 MB |
| Brand mark | `ls -l src/assets/logo_mark.png` | 522,617 B, 821x821 px, displayed at 20–64 px |
| Edge re-hash per 1 MiB chunk | release bench `verify_source_transfer` | **5.751 ms/call** |
| Cache chunk write, 4 GiB manifest | release bench `write_chunk` | 0.302 ms/chunk |
| Cache chunk write, 64 GiB manifest | release bench `write_chunk` | 2.365 ms/chunk |
| Cache availability scan | release bench `bytes_available()` | 1.5 µs (4 096 chunks) / 28.5 µs (65 536 chunks) |
| SQLite commit, `synchronous=FULL` | release bench, 400 chat inserts | 0.135 ms/commit |
| SQLite commit, `synchronous=NORMAL` | same bench, pragma applied | 0.204 ms/commit |

Benchmarks ran with `cargo test --release --lib -- --ignored --nocapture
--test-threads=1`; the benches were temporary and were removed once the numbers
were recorded, so the table is the record.

## Changes

### Media transfer and cache

- `media/transfer/mod.rs`: `chunk_touches_source_edges` — the 2 × 4 MiB
  fingerprint-edge re-hash now runs only for chunks that can change its verdict
  (the leading and trailing edge chunks) and until both edges verify. The
  cached bytes cannot change otherwise, so the verdict is memoised, not
  weakened. A 4 GiB film re-hashes **8 chunks instead of 4 096**: ~46 ms of
  blake3 instead of ~23.6 s at the measured 5.751 ms/call.
- `media/cache/mod.rs`: `bytes_available()` is an O(1) running total instead of
  an O(chunk_count) scan — **28.5 µs → under 0.05 µs** at 65 536 chunks
  (measured: 10 000 calls below timer resolution, versus 285 ms before).
- `media/cache/mod.rs`: each chunk persists its own byte of the chunk map
  instead of rewriting the whole bitmap (4 KiB at 4 GiB, 64 KiB at 64 GiB per
  chunk). The file is created at full length on open so a single `pwrite`
  keeps memory and disk in step — the reconnect path compares the two totals,
  which `local_perfect` pins. Chunk write time is dominated by the external
  SSD and varied 0.46–2.95 ms per 1 MiB across identical runs, so no speedup is
  claimed from this change; it removes an O(n) syscall per chunk and keeps the
  durability contract exactly.
- `app_runtime.rs`: transfer progress snapshots are throttled to one per 200 ms
  (`PROGRESS_EMIT_INTERVAL`) instead of one per chunk. At 20 chunks/s that is
  **40× fewer IPC messages and React renders** during a transfer; the final
  chunk and any completion still emit immediately. `cache_complete` now reads
  the O(1) byte total rather than rescanning the map.

### Native rendering

- `media/player/mpv_backend.rs`: the render loop pumped mpv events with a 10 ms
  blocking wait while holding the player lock — a third of every 30 ms tick.
  The pump is now non-blocking (`mpv_wait_event(handle, 0.0)`); the loop still
  ticks at 30 ms, so event latency is unchanged while the lock is held for
  microseconds. Frame allocation, the software render path and the
  `mpv_render_context_update` gate (no render when no new frame) were reviewed
  and left as they are.

### Browser integration

- `youtube/visibility.ts`, `youtube/YoutubeRuntime.tsx`: the 100 ms slot poll
  sent `visible` and re-sent the current command on every tick and allocated a
  new box object, so React re-rendered 10×/s for the whole film. Messages are
  now change-only with a 1 s heartbeat (`PLAYER_MESSAGE_HEARTBEAT_MS`), and an
  equal box no longer touches state: **200 → 20 messages per 10 s**, pinned by
  `visibility.test.ts`.

### Packaging

- `src/assets/logo_mark.png`: 821×821 / 522,617 B → 192×192 / 19,041 B (−96.4 %),
  which covers the 64 px display size at 3×. `dist` 1.5 MB → 1.0 MB.
- `.github/workflows/ci.yml`: bundle budget after `pnpm build` — 760 KiB JS,
  160 KiB CSS, 128 KiB per asset. Verified both ways: passes at 697.1 KiB JS,
  exits 1 on a 300 KiB asset.

## Decisions and rejected changes

- **SQLite `synchronous=NORMAL` rejected.** The two runs disagree (0.135 vs
  0.204 ms, then 1.023 vs 0.565 ms per commit), i.e. the difference is disk
  noise, not the pragma. Nothing changed.
- **Adaptive render cadence rejected.** Backing off to 100 ms when paused would
  delay the first frame after resume by up to 100 ms, which costs more in
  perceived responsiveness than it saves; the lock-hold fix above addresses the
  real cost.
- **Adaptive quality / transcoding rejected.** No benchmark here can show a
  benefit for authorised local media, and the request requires original quality
  by default.
- **Pipelined chunk transfer not attempted.** It needs a second device to
  measure a relayed link; changing the protocol without that measurement would
  be an unverified throughput claim.

## Not measured

Require the packaged app with real media and a second device:

- CPU, memory (RSS) and frame rate during playback, pause, seek and fullscreen;
- throughput over direct and Tailscale-relayed links, and reconnect latency;
- the effect of the non-blocking mpv event pump on pause/seek latency.

## Verification

- `cargo test --lib --offline -- --test-threads=1` — 920 passed / 0 failed /
  5 ignored (baseline 918, +2 new tests).
- `npx vitest run` — 584 passed (baseline 581, +3 new tests).
- `npx tsc --noEmit`, `npx eslint . --max-warnings 0`, `npx vite build` — clean.
- Browser check on `src/test-ui/youtube.html` at 390/768/1440 — no page or
  console errors, no overflow. The fixture does not attach a real player frame,
  so the poll change itself is pinned by the unit test rather than the browser.
