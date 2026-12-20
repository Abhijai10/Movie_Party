# A2 — Measured performance and resilience

**Verdict: conditional go for the measured local changes.** Paused native
render polling consumes less CPU and the Home/eager JS graph is smaller.
The existing playback, startup, encode and bundle budgets remain unchanged.
This is not sign-off for a packaged app, simultaneous hardware calls, remote
WAN performance, installed browser integrations, Windows, or a multi-hour
release soak.

## 1. Baseline and comparison method

- Start: `ab9b199f029e6aa3c5c3825d027e34e34b7a8b3f`. MacBook Air
  `Mac14,2` (M2, 8 GiB, macOS 27.2.1), T7 checkout and media/cache
  artifacts, Rust 1.98.0 debug integration binaries, pnpm 11.10.0 production
  Vite build, repo-staged libmpv, normal CALayer presentation. Timed work was
  serialized with other project compiles. Application startup was not faked
  by launching an installed owner app.
- Same owned synthetic fixture throughout: 1920×1080 H.264, 30 fps, 480
  frames/16 s, one AAC tone track, 1,235,846 bytes; SHA-256
  `9be6019f7bdb60ad6a9a7952b918ce5c15a0912f2fd1734de8268f325490d3d0`.
  The repository's AVFoundation Swift generator was compiled with `-O`
  for fixture generation only. The initial interpreter run was stopped and
  the short wrong-argument output was not used. The easy-to-compress
  synthetic pattern does not certify complex high-bitrate customer media.
- Archived baseline executables on T7 before production edits. Initial
  strict baseline: 3/3 passes at 30.0 fps, 0 steady and decoder drops,
  343–502 ms startup, ~58% of one core, ~147 MiB peak. Then interleaved three
  before/candidate pairs (AB, BA, AB) without relaxing a budget; re-ran the
  ultimately retained source after discarding the QoS experiment. Time to
  first native frame is not time to open the packaged product. Neither
  OS caches nor background system services were artificially reset.

| What was measured | Interleaved baseline | Interleaved candidate | Interpretation |
|---|---:|---:|---|
| Paused render CPU (% of one core; three runs) | 2.00 / 2.05 / 2.07 | 1.22 / 1.31 / 1.52 | Median 2.05→1.31, about 36% relative or 0.74 percentage points; one pending frame each. |
| 1080p delivered steady fps, unchanged 27.0 floor | 30.0 / 30.0 / 30.1 | 30.0 / 30.1 / 30.0 | No steady/decoder drops in these cases. One startup drop per run is recorded. |
| First decoded/rendered frame ms (3 s gate) | 502 / 380 / 646 | 390 / 384 / 369 | All pass. These few runs do not prove a cold-start latency win. |
| Peak playback RSS MiB | 147 / 147 / 135 | 147 / 147 / 146 | No material change; pause samples include nondeterministic allocator reclamation. |
| Eager production JS (raw / gzip) | 762,897 / 228,237 B | 704,655 / 212,666 B | −58,242 raw bytes (7.63%); −15,571 gzip bytes. Artifact graph, not installed UI paint. |
| All JS, including deferred chunks | 762,897 B | 765,890 B | +2,993 B due to splitting; unchanged 778,240 B aggregate ceiling still passes. |

The display loop's historical `frame_cost_us` text was mislabeled as a
percentile; its existing calculation is elapsed sum divided by frame count.
Corrected the label to **mean** without changing measurement math or gates.

## 2. Native rendering

The renderer used to fetch libmpv's video width and height—and potentially
resize its buffer—before checking whether a new frame was available, even on
the idle five-millisecond polling path. It now checks the renderer's update
flag before querying/resizing and still pumps mpv events every tick. Older
libmpv builds lacking the optional update function use the original probe.
The unchanged `bgr0` descriptor no longer allocates a new CString per frame.
The direct first-frame path, aspect/stride, CALayer and Windows GDI paths,
overlay order and media scheduler were not changed.

We measured the existing Core Graphics presentation copy, but rejected
reworking buffer ownership, hardware decode or introducing a second
renderer. In the first baseline series, the median display mean was
~129 μs against ~17.4 ms in rendering, far under 1% of combined measured
frame work. Merely allowing [Core Graphics to retain supplied storage](https://developer.apple.com/documentation/coregraphics/cgdataprovider/init(datainfo:data:size:releasedata:))
would move responsibility for buffer lifetime through the compositor and
does not establish whole-app gains. No changes to macOS Core Graphics FFI
or Windows presentation shipped.

## 3. Frontend

Settings and Discover are now guarded, lazy-loaded screen modules. The
loading surface uses the existing visual vocabulary. A chunk or screen
render failure can return to Home without taking down the global room shell
and call layer. The two new chunk files are 43,861 and 17,374 B; the eager
entry is the only initial JS in this build, with no static JS preload
additional to it. Loading a secondary screen for the first time incurs its
local chunk read. CSS (157,445 B), largest asset (40,404 B), Safari target
and aggregate CI thresholds are unchanged. Did not add a second renderer,
remove animations or guess at expensive React components. No live browser
or React commit/paint timing was permitted, so no FPS or time-to-interactive
claim is made for React.

## 4. Backend and transport

- The production runtime's fixture generated a snapshot in a median 0.002 ms
  empty (2,183-byte JSON) and 0.017 ms at the bounded chat ceiling
  (95,357-byte JSON); median debug JSON serialization was 0.098 and 2.336 ms.
  These are local snapshots/serialization, not mutex contention under
  hardware devices, IPC decode or React rerender time. We left snapshot
  ordering, full event/ACK semantics and capture transitions unchanged.
- Baseline 1/4/16 MiB loopback upload tests remained above the existing
  80 Mbps gate; 4/16 MiB measured 526/624 Mbps in the first recorded run.
  Five fresh authenticated reconnects had 10 ms median/11 ms max. This is not
  a shaped last-mile/Tailscale estimate.
- Added a real local-file downlink (32 MiB, four ordinary chunk requests in
  flight) plus concurrent authenticated control RTT probes, and a concurrent
  upload/probe measurement. The tests assert actual byte/packet completion,
  overlapping probes, and bounded settlement, not a guessed p95 threshold.
  The fixture's bytes are synthetic; it is not an Internet/DRM source.
- Lowering bulk stream priority using [Quinn's send-stream API](https://docs.rs/quinn/latest/quinn/struct.SendStream.html#method.set_priority)
  was tested and **reverted**. Interleaved medians of run medians (before →
  candidate): upload control 25.22→27.24 ms, downlink control 1.681→0.936 ms;
  worst observed upload tail 64.18→90.46 ms, median downlink run maximum
  36.88→38.33 ms. That mixed result does not justify changing scheduling.
  The final tree does not contain the priority experiment. No synthetic
  bandwidth clamp, dropped ACKs, QUIC changes or priority claims shipped.

## 5. Failure isolation and recovery

The exact local suite rechecked ordinary loopback dropout/rejoin, stale and
repeated commands/ACKs, source ownership switches, interrupted media and
lost-cache recovery, encoder cancel/timeout/low-space refusal, isolated
SQLite restart behavior, directed call signaling, and remote pairing
revocation. Existing real libmpv tests cover native decode, CALayer,
captions, file/range sources, EOF/episode transition and source/rendition
fallback. P1 tests exercise authorized direct byte ranges on separate local
origins; not public Internet. P2 and P3's staged player/website limitations
remain. Application termination of the installed app, a real renderer or
browser crash, actual SSD exhaustion, connected cameras/microphones and
live third-party accounts were not attempted. No recovery or permission
checks were bypassed to produce a green fixture.

## 6. Resource and soak

Eight real disposable rooms created/joined/left on loopback. Every exact
owned UDP binding was reusable within the test's three-second bound,
chat history remained capped and cleared between rooms, no profiles or
system key store were accessed. Baseline median create/join/release was
2.87/14.25/313.63 ms; fresh/reopened fake-environment constructor+SQLite was
21.91/1.57 ms, not actual app boot or account persistence. The preview is a
short native playback soak only, not a multi-hour session with real calls.
Physical WebView count, tracked system capture after sleep, GPU/WindowServer
usage, WAN congestion, long file-descriptor/memory behavior, installed
macOS/Windows resize/fullscreen and true browser failure still need the
appropriate owner-operated or hosted environment.

## 7. Final gates

- Final representative 1080p/30 libmpv traces (8 s each): all three
  delivered 30.0 steady fps and had no steady or decoder drops. Native
  first frames arrived at 2828/2541/2604 ms, including 2762/2482/2536 ms
  measured in surface attach before the changed render loop. Peak RSS was
  ~250 MiB. These slower separate passes are retained even though the
  unchanged 3000 ms gate passed. Do not use the earlier 343–502 ms
  baseline or interleaved candidate series as a universal startup figure.
- Native encode: AVFoundation 1080p→720p completed 16.0 s of video in
  3.65 s (4.39× the 1× real-time floor); one audio stream and the original
  timeline preserved. Its size was 223% of this simple source, not a viable
  savings result; the actual rendition selection guard remains intact.
- Strict 60 s local playback soak: 572 samples, 29.6 fps delivered in
  steady playback, zero steady or decoder drops, three EOF restarts,
  one initial dropped frame; 251 MiB peak, 250→169 MiB first/last quarter
  medians. No evidence of memory growth in this minute. Timing logs do
  not expose usable audio/video PTS on this fixture, so A/V drift was
  not measured. Final separate paused sample: 1.00% of one core across
  643 polls/one frame; 241.7→241.7 MiB within the run.
- Frozen offline pnpm 11.10.0 install; strict ESLint, TypeScript and
  production build; 865 Vitest tests passed across 76 files. Original
  aggregate gate: 747.9/760 KiB JavaScript, 153.8/160 KiB CSS and
  39.5/128 KiB largest other asset. Same browser targets, no changes to
  security policy, CI, authentication, transport or dependency locks.

- After the complete workspace test, fresh matched 5 s runs from the same
  scratch directory used immutable archived baseline and exact final
  executables (AB, BA, AB, same media and budgets). First-frame ms were
  406/349/336 vs 376/353/335 (medians 349→353 ms). Surface attach ms were
  365/291/280 vs 304/292/290. Peak RSS was 146/146/146 vs 146/146/145 MiB;
  56–58% of one core and 29.9–30.1 steady FPS across the runs, no steady
  or decoder drops. All six passed. This did not reproduce a systematic
  A2 startup or memory regression; the separately observed higher
  results remain important and the reason for that variability was not
  isolated. No changes were made to the 3 s startup guard, memory/CPU,
  frame-drop or 90% FPS thresholds.
- Rust format check and locked all-target/all-feature workspace Clippy
  with warnings denied passed. The locked serial workspace test passed
  **1,576 tests**, 0 failed, 16 ignored in 28 harness results. Fifteen
  ignored browser-dependent tests were not run; the separately run one-minute
  soak is not the ignored multi-hour workload. Windows-only integration
  had zero eligible tests on this Mac. The workspace link repeats the
  existing example's duplicate embedded-Info.plist warning; strict Clippy
  was clean.
- Recheck entry points: `pnpm install --offline --frozen-lockfile`,
  `pnpm lint`, `pnpm test --maxWorkers=1`, `pnpm build`, and the
  unchanged workflow bundle check. Rust: `cargo fmt --all --check`,
  `cargo clippy --workspace --locked --all-targets --all-features -- -D warnings`
  and `cargo test --locked --workspace -- --test-threads=1`. Set
  `MP_PERF_MEDIA` to the genuine fixture for an explicit run of
  `plays_representative_media_within_budget`,
  `a2_paused_native_renderer_reports_idle_cost` and
  `a_real_encode_of_representative_media_reports_its_cost`.
  For the short independent soak, run `sustained_playback_is_bounded`
  with `--ignored`, `MP_PERF_SOAK_MINUTES=1` and `MP_PERF_SOAK_STRICT=1`.
  Resource instrumentation lives in `a2_runtime_profile` and
  `performance_certification`; the ordinary unconfigured workspace
  execution does not certify the optional media measurements.

## Open acceptance and future measurement

- Cold/warm packaged startup, live React rendering/effects, active hardware
  calls/reactions during playback, dynamic camera allocation on a measured
  constrained link and simultaneous three-way transfer/heartbeat/call tail
  latency were not measured. No runtime QoS or queue redesign is claimed.
- Physical Internet providers/embeds and cross-device Tailscale were not
  tested. The unrestricted native webpage path remains unavailable and
  Windows presentation/fallback needs a Windows device. Do not equate native
  player verification with installed resize, full screen, accessibility or
  caption acceptance for every platform.
- Do not mark the failure matrix complete: full embedded/browser process
  crashes, real camera peer failure, disk exhaustion during a live write,
  catastrophic databases, installed termination and sleep/wake need isolated
  device-level acceptance. The short soak cannot prove absence of long-run
  process, track, cache, renderer or socket growth; the exact per-room
  socket regression only proves disposal of the owned localhost bindings.
- Hosted jobs were not dispatched. This scope does not claim completion of
  the subsequent UI, release, remote or integrated playback prompts.
