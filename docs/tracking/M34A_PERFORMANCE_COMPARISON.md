# M34A — measured performance, with limits

Machine: Apple Mac14,2 / M2, 8 GiB RAM, T7 workspace/cache, macOS, one Rust
worker, Rust 1.98.0 and pnpm 11.10.0. Baseline source
`41f1a2c9a7c0171843992081e6219cc999b92482`; baseline probe-only (no changed
runtime) and candidate use the same checked-in `m34a_metrics` probe shape,
same serial operations and JSON serializer. Local logs record observations
with no owner media, browser account, physical camera/mic, signing material
or other user sessions accessed.

## Measured wins only

| Metric | Baseline | Candidate | Verdict |
|---|---:|---:|---|
| Short room state: 96 ordinary chat entries and 16 signaling records | 20,787 bytes | 20,787 bytes | unchanged |
| Long synthetic room with repeated ordinary negotiations, same chat | 480 retained signaling records; 140,562 bytes | latest 256 retained in order; 82,777 bytes | **41.1% less serialized data** for this fixture |
| Long room `snapshot()` + serde JSON, median of five batches of 400 | 1,903,440 µs (1,901,007–1,924,055) | 1,115,479 µs (1,111,263–1,117,492) | **41.4% less combined work** in the local debug fixture |
| Size × existing playback UI cadence of up to 5 Hz (long snapshot) | 702,810 bytes/s | 413,885 bytes/s | computed projection, not a measured desktop bus trace |
| Settings playing while encoding | two independently scheduled 1 s readers for the same advanced state | one 1 s reader; no overlapping read, ignores closed-panel replies | removed duplicate poll path. Callback schedule verified in fixture; not a measured app frame-rate result |
| Optional local WebRTC stats reads | every 4 s | Balanced/Cinematic every 4 s; Low every 8 s | 15 → 7.5 reads/min theoretically in Low; not a benchmark of the codec or capture |
| Frontend aggregate build (JS / CSS / largest ancillary) | 755.4 / 153.6 / 39.5 KiB | 758.8 / 153.9 / 39.5 KiB | existing 760/160/128 KiB caps are fixed; bundle size is a budget check, not a claimed optimization |

The signal UI window is bounded, but still immediately publishes authoritative
commands and security-relevant state. The renderer's tail handling already
accepts a slid window; capture, peer membership, stream relevance and wire
authorization rules are unchanged. Short-room comparison is an important
control: the workload reduction does not come from serializing a toy app.

## Non-regression readings, not claimed improvements

Played the same authorized generated 1920×1080 / 30 FPS / 16 s H.264/audio
fixture used for A2, SHA-256
`9be6019f7bdb60ad6a9a7952b918ce5c15a0912f2fd1734de8268f325490d3d0`,
with bundled libmpv and native CALayer. Eight seconds sampled per run.
No other agent ran a timed workload alongside these readings; the system
load readings are included because the host is shared. Strict budgets
remained enabled throughout.

| Metric | Exact #17 baseline, serial repeat | Candidate, serial | Interpretation |
|---|---:|---:|---|
| 1-minute aggregate load | 7.01 | 2.89 | different host conditions; CPU and latency must not be sold as rollout gains |
| Real startup/attach | **495 / 423 ms** | **516 / 452 ms** | both under existing 3,000 ms threshold. Earlier baseline launch missed at **6,601 / 6,528 ms** (load 5.65); retained here, not explained by aggregate load alone |
| Steady delivery / source | 30.0 / 30.0 FPS | 30.0 / 30.0 FPS | same, above unchanged 90% floor |
| Drops (total / steady / decoder) | 1 / 0 / 0 | 1 / 0 / 0 | unchanged |
| Playing CPU / RSS median, peak | 58% of one core / 146, 147 MiB | 58% / 146, 147 MiB | unchanged under this sample |
| Native render/display mean µs per frame | 17,469 / 211 | 17,489 / 125 | variance; no render-path optimization claimed |
| Paused CPU / RSS at start→end | 1.64% / 140.6→140.6 MiB | 1.47% / 140.7→140.7 MiB | both bounded for this fixture; no claim on entire idle desktop |
| Local QUIC uploads (1/4/16 MiB) | 488 / 525 / 578 Mbps | 481 / 521 / 598 Mbps | normal loopback throughput, not WAN certification or a speed win |
| Local reconnect p50/max (5 cases) | 11 / 12 ms | 12 / 12 ms | no gain; existing flow still works |
| Local idle → overlapping control RTT median | 0.200 → 30.475 ms | 0.195 → 40.671 ms | overlapping latency worsened in this sample; kept explicit, no network resource scheduling change claimed |
| Hardware-assisted authorized encode | earlier same A2 fixture: 3.65 s for 16.0 s, 4.39× | 3.67 s, 4.36× | both above the unchanged 1× floor; input audio and the same 16 s timeline preserved |

Commands: exact working-tree local `cargo test --locked --offline --lib
m34a_snapshot_construction_and_serialization_probe -- --ignored --nocapture
--test-threads=1`; production performance test binary (same test on baseline
and candidate) using `MP_PERF_MEDIA` above, `MP_PERF_ASSERT_BUDGETS=1` and
`MP_PERF_SECONDS=8` with `plays_representative_media_within_budget`,
`a2_paused_native_renderer_reports_idle_cost` and
`quic_transport_goodput_and_reconnect_are_measured`. The candidate encode
uses `a_real_encode_of_representative_media_reports_its_cost`. All fixtures
live on the designated SSD.

## Open measurements

- No installed desktop app, system browser, account or physical device was
  launched. The managed frontend fixture below provides paint, root-commit
  and owned-process measurements, not installed startup or complete OS
  process accounting. Real GPU/compositor attribution, per-component render
  attempts, call codec bandwidth/CPU, paired devices, system sleep and
  cross-platform setup remain unmeasured. No automated fake equivalence.
- Source proof only: the current movie never pays for animated Silk underneath
  it; Balanced/Low remove repeated blur from its overlays, Low suppresses
  ambient animation and decorative Home auto-rotation, and the OS's
  reduced-motion preference still applies. No browser timing claim from CSS
  declarations. Player quality/model, platform decode selection and bitrate
  policy are not changed by the performance select.
- The foreground call cursor handles a sliding snapshot tail, but a
  suspended renderer that misses more than 256 records before its next
  read will not replay the evicted history. Long-running multi-device
  recovery through that extreme case remains unmeasured; normal bounded
  tail ordering is covered, and no stronger acceptance is claimed.
- Sparse-cache, file hashing, renderer/range/transfer/call/listener teardown
  were traced and exercised by existing owned tests. Raw cache disk-space
  growth under real long-haul usage, memory while connected to real devices
  and the independent multi-hour soak are unmeasured. No target-cache or
  user-dataset cleanup was attempted.

## Follow-up: real built shell, event commits, idle, and native room turnover

This measures the exact compiled frontend from the original baseline
`41f1a2c9a7c0171843992081e6219cc999b92482` and audited candidate
`3b33e042c82e94dc7b3de3125c6ae0c158b9d16b`, not an imitation of the
UI. Rebuilt the baseline from an isolated Git archive with its Vite config
and the same already-pinned dependencies (manifest and lockfile unchanged
between the two SHAs); reused the audited candidate build. Neither was
packaged or installed. Entry asset names: baseline `index-CyA9FmIU.js`
and `index-CpzU1BIS.css`; candidate `index-sHtOvVS_.js` and
`index-BlWEFug9.css`. Reported aggregate browser-offline test scope:
one existing managed Playwright WebKit 27.2 process at a time, an anonymous
1280×800 reduced-motion context with a fresh HTTP cache for each trial,
loopback only, synthetic regular Tauri IPC replies, no actual Tailscale
or provider access. Host load was approximately `5.14/4.94/4.59` then
`5.14/4.95/4.62`. Forward A-B-B-A-A-B and reverse B-A-A-B-B-A both ran
fully, for **six observations per version**. No unbound IPC or uncaught
page errors appeared in either series. Browser launch/connect overhead
separately was 505.19 and 235.65 ms, one process launch per series, not
Movie Party's launch time.

| Measured field | Baseline | Candidate | Interpretation |
|---|---:|---:|---|
| Browser first contentful paint (may be the HTML splash) | 38 ms median (28–158 ms) | 45 ms (29–169 ms) | Mixed small samples, not a startup gain |
| First real Home DOM | 60 ms (56–200 ms) | 61.5 ms (54–142 ms) | Similar medians; renderer/fixture only |
| Home after two animation frames | 118.5 ms (114–470 ms) | 123 ms (113–237 ms) | Visual-ready proxy only, not a paint/compositor timestamp |
| React production root startup commits, settled after 0.5 s | 3 on every trial | 4 on every trial | One additional boot commit; no decrease claimed |
| React commits over 8 s calm Home idle | 0 in each series | 0 in each series | No idle React updates in this window |
| 12 fresh revisions at 5 Hz / 12 same-revision duplicates | 12 / 0 | 12 / 0 | Actual production listener unchanged; no invented render-count win |
| Browser process-tree count at boot and during idle | 2 | 2 | Owned browser PID and descendants only; no owner/system or unattributed XPC processes counted |
| Idle CPU (% of one core), forward / reverse | 5.23% / 6.22% | 5.72% / 4.23% | Eight seconds each; directions disagree, no optimization claim |
| Browser-tree RSS over forward / reverse idle | 121.44→121.22 / 123.48→123.34 MiB | 122.88→122.75 / 122.09→121.88 MiB | No growth in these brief samples; not whole-app RAM or leak evidence |

The first navigation after launching WebKit was much slower in both orders,
including 158 and 169 ms paint and 470 and 237 ms Home frame proxies. Both
results remain included. Timing covers the full real production frontend
assets with a fake native contract, not the native renderer, a live call,
render durations on individual components or the standalone app process.
The Home boot's extra commit was observed consistently, but no new product
defect or narrow optimization was established from six samples.

Separately reused the exact prebuilt Rust `a2_runtime_profile` integration
binary for `a2_repeated_owned_rooms_release_their_socket_and_measure_snapshot_cost`.
Eight real isolated host/guest room creates, joins and leaves ran serially;
the test verified loopback UDP rebind on every teardown, the production
chat-history limit on the first populated room, and no prior chat after
leave. It passed in 3.48 s. Candidate-only cold/warm runtime constructor +
SQLite **37.85/2.04 ms**, median create/join/UDP-release
**2.71/13.25/314.48 ms**. Native snapshot empty/full chat fixture
**2,195/95,370 bytes**. This is an eight-room bounded check, not a
multi-hour tailnet/call/cache/installed soak. The earlier 480-signal
serialization fixture and sampled real reconnect telemetry remain their
own observations.

Reproduction: archive the above SHAs on the test SSD; build each with its
pinned Vite config and locked dependencies, or reuse those exact compiled
assets. Set `TMPDIR`, `PLAYWRIGHT_BROWSERS_PATH` and `MP_PLAYWRIGHT_MODULE`
to existing controlled test locations on T7. Run
`node scripts/profile-m34a-shell.mjs /absolute/baseline/dist /absolute/candidate/dist`
and repeat with `--reverse`. Use managed WebKit only, never an installed
browser/owner profile. Existing Rust test can be run with `cargo test
--locked --offline --test a2_runtime_profile
a2_repeated_owned_rooms_release_their_socket_and_measure_snapshot_cost
-- --exact --nocapture --test-threads=1`; give it its own local temp path
and no active timing benchmark. Reports intentionally do not infer absolute
installed startup, session behavior after OS suspension, full WebKit
process ownership, actual codec data, or cache/memory behavior over hours.
