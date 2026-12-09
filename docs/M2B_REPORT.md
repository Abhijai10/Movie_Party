# M2B — Real Two-Device Playback and Synchronization Validation

Date: 2026-12-09 · Branch: `integration/m0a-baseline` · Baseline HEAD: `12efab6`

Scope: complete the Local Perfect experience on top of the M2A playback
pipeline — re-verify the sync control set in source, expose a privacy-safe
diagnostics panel usable in packaged builds, pin the provisional performance
targets in automated tests, and produce the reproducible two-device procedure.

**Decision: CONDITIONAL GO.** No second device exists in this environment, so
no row of the physical matrix was executed. Per the milestone's own acceptance
criteria this is reported as conditional, not a pass. Everything that can be
finished without a second device is finished and verified below; the physical
half is fully scripted in `docs/M2B_TWO_DEVICE_PROCEDURE.md` and needs one run
on two machines (macOS + Windows installers come from the Release workflow).

## Sync review — verified in source (no new defects found)

Every item on the milestone checklist was traced against the current code;
the M1/M2A fixes are present and regression-tested:

| Control | Where verified |
|---|---|
| Host-authoritative state | commits execute only via host-scheduled PLAY/Pause/Seek commits; guest commands route through host (`app_runtime.rs` sync path) |
| Clock calibration / offset | NTP-style `ClockSample` probes, quality grading, guest projection refuses uncalibrated clocks (ADV-01, `app_runtime.rs:5625`) |
| Invalid projected positions | projection clamped to duration (ADV-01 test at `app_runtime.rs`) |
| Stale committed playback | `committed_playback` cleared on session bump (AUD-02, `app_runtime.rs:3238`); operation ids never re-execute (`app_runtime.rs:600`) |
| Scheduled start / countdown | backend-scheduled commit + wall-clock handoff to the UI (`ReadyCheckView.tsx:44`) |
| Readiness consensus | `all_participants_ready` gates every commit |
| Pause / resume / repeated seek | `Seeking` → `ReadyConsensus` → re-scheduled play (`sync/simulator.rs:144`) |
| Drift hysteresis | `correction_for_drift` bands (ignore ≤ 250, rate ≤ 700, micro-seek ≤ 2 s, hard seek) |
| Buffer-low pauses | canonical BUFFER_LOW/RECOVERED path (`app_runtime.rs:6300`) |
| Recovery after interruption | reconnect → readiness → canonical re-anchor (simulator-tested; 800 ms measured) |
| Late join / rejoin | lobby re-entry resets sync state; fresh readiness for a new movie |
| Room end / second movie | ENDED → Back to Lobby resets state, media and (new in M2B) diagnostics |
| EOF | host-authoritative end-of-media; real-media test coverage (`real_eof_detection_test`) |
| Stale commands after leaving | session generation + operation-id guards; diagnostics reset on leave |

## Changed in M2B

1. **Diagnostics recording (backend)** — `src-tauri/src/app_runtime.rs`
   - `SyncSnapshot` gained `estimatedDriftMs`, `clockCalibrated`,
     `correctionCount`, `recentCorrections[]` (bounded ring of 8; numeric
     fields only — no media paths, URLs or credentials).
   - The player loop now records every drift estimate and applied correction
     via `record_drift_observation` (`app_runtime.rs`, next to
     `drift_correction_for_player`).
   - Correction history resets on leave-party, room end and session
     generation bump, so a second movie starts with fresh diagnostics.
   - Regression test `drift_observations_are_recorded_and_bounded` pins
     recording, the Ignore-not-counted rule and ring eviction.

2. **Diagnostics panel (frontend)** — packaged-build usable
   - `src/components/AppShell.tsx`: Alt+D toggles the panel in any session
     (persisted in localStorage); `?debug` still forces it in dev preview.
   - `src/components/DebugHud.tsx`: now shows Room, Media, Position, RTT,
     Path, Goodput, Guest buffer, Camera tier, Call, Strict, Clock
     calibration, Drift, Corrections and the newest applied correction.
   - `src/backend/appRuntime.ts`: snapshot type extended; test fixtures
     updated. Row builders `debugHudRows`/`lastCorrectionSummary` are pure
     and unit-tested in `src/app/App.test.tsx` (including a no-secrets scan).

3. **Performance targets pinned in tests** — `src-tauri/src/sync/simulator.rs`
   - `m2b_stable_connections_keep_p95_drift_within_250ms`: P95 drift vs the
     250 ms provisional target across two stable profiles.
   - `m2b_recovery_after_readiness_returns_within_five_seconds`: recovery
     after readiness returns vs the 5 s provisional target.
   - New simulator capability `recovery_time_after_readiness_returns`
     measures outage → readiness → canonical re-anchor through the real
     commit-lead path.

4. **Procedure doc** — `docs/M2B_TWO_DEVICE_PROCEDURE.md`: installer builds
   (Release workflow; local macOS fallback), Alt+D panel usage, the 8-row
   matrix with evidence table, threshold justification and the CONDITIONAL GO
   rule.

## Measured results (this run, all commands shown)

| Check | Command | Result |
|---|---|---|
| Rust lib | `CARGO_HOME=/tmp/cargo-home-update cargo test --lib --offline -- --test-threads=1` | **768 passed / 0 failed / 5 ignored** (132 s) |
| Integration (non-media) | `cargo test --offline --test dependency_audit … --test windows_native_surface_e2e -- --test-threads=1` | **91 passed / 0 failed** (11 binaries; `windows_native_surface_e2e` is Windows-gated, 0 tests on macOS) |
| Integration (real media) | `cargo test --offline --test real_audio_test … --test real_native_surface_e2e -- --test-threads=1` | **8 passed / 0 failed** (6 libmpv binaries) |
| Frontend | `npx vitest run` | **480 passed / 0 failed** |
| Types / lint | `npx tsc --noEmit` · `npx eslint . --max-warnings=0` | clean |
| Clippy / fmt | `cargo clippy --lib --offline -- -D warnings` · `cargo fmt --check` | clean |
| Preview | built-in browser check, phone/tablet/desktop widths | no page errors, no console errors, no overflow; "Movie Party" renders |

### Simulator measurements vs provisional targets

| Profile | P95 drift | Target |
|---|---|---|
| 10 ms RTT, no jitter/loss | **0 ms** | ≤ 250 ms |
| 50 ms RTT, 20 ms jitter, 1% loss | **81 ms** (max 121 ms) | ≤ 250 ms |
| Recovery after readiness returns (3 s outage) | **800 ms** | ≤ 5 s |

These are simulated-transport figures: they validate the control logic
(calibration, hysteresis, commit lead), not display-clock alignment of real
libmpv renders on two machines. The physical run samples live drift via the
Alt+D panel; if its distribution disagrees with these numbers, revise the
threshold with the recorded data, not silently.

## What remains for full GO (needs two real devices)

1. Execute `docs/M2B_TWO_DEVICE_PROCEDURE.md` rows 1–8 on macOS + Windows
   (or two Macs for the macOS half) and fill the evidence table.
2. Confirm packaged builds show the Alt+D panel and that drift/RTT/buffer
   samples behave like the simulator's on a real tailnet link.
3. Long-run items still tracked: MP-020 physical two-device class evidence,
   MP-051a upstream advisory, MP-052 gitleaks history rewrite (decision owner:
   you), Windows real-media CI.
