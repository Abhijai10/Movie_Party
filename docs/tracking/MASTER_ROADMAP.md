# Movie Party — Master Implementation Roadmap (M0–M11)

**Status of this document:** created 2026-12-09 by batch M0A from branch
`integration/m0a-baseline` (commit `12efab6`). It is the master tracker the
master instructions require; every claim here links to evidence in
`docs/tracking/ISSUE_REGISTER.md`, `docs/tracking/PHYSICAL_VALIDATION_MATRIX.md`
or one of the audit reports listed at the bottom of this file.

**Active development branch (since M27A, 2026-12-16): `main`.** Movie Party
batches are reviewed one at a time and committed locally to `main`. The owner
will push the remaining commits at the end; do not push during these batches
or repeatedly dispatch hosted CI. The historical `integration/m0a-baseline`
branch remains provenance for earlier batches, not the development target.

**Current product direction:** a standalone, decentralized private cinema.
Use supported, authorized in-app playback first; external browsers are an
explicit compatibility fallback. Keep Tauri + React + TypeScript + Rust,
Tailscale + QUIC, local SQLite and the existing no-paid-infrastructure rule.
The [#08 decision](../P08_REVISED_MASTER_REPORT.md) supersedes older
browser-first product instructions; the historical V1 ladder below retains
its original evidence and numbering.

## Evidence classes used throughout

Every status below uses exactly one of:

- **IMPLEMENTED AND VERIFIED** — a check or physical run on this machine proves it.
- **IMPLEMENTED BUT NOT PHYSICALLY VERIFIED** — automated tests pass; no real
  device/account/browser has exercised it.
- **PARTIALLY IMPLEMENTED** — some paths work with evidence, others do not.
- **NOT IMPLEMENTED**
- **BLOCKED** — cannot proceed without something only the owner can provide
  (accounts, a second machine, signing credentials).

A passing build or a mocked test is never recorded as proof of real playback,
real synchronization, real browser compatibility or two-device communication.

## The milestone ladder

| ID | Name | Maps to PRD phases | Status | Definition of done (abridged) |
|---|---|---|---|---|
| **M0** | Foundation | 0 | IMPLEMENTED AND VERIFIED | App builds and runs on macOS; SQLite storage; identity; version 0.9.9 consistent. |
| **M1** | Local playback engine | 3, 4 | IMPLEMENTED AND VERIFIED | libmpv runtime plays real media; range server streams; `real_*` tests pass on macOS (Windows runtime unexercised). |
| **M2** | Networking & sync core | 1, 2, 7, 8 | IMPLEMENTED; PHYSICAL VALIDATION CONDITIONAL GO (M2B) | QUIC + Tailscale transport, sync state machine, drift guard, consensus — loopback-verified; sync controls re-audited and diagnostics panel + performance targets added in M2B; the two-device evidence run (`docs/M2B_TWO_DEVICE_PROCEDURE.md`) has not happened yet. |
| **M3** | Transfer, cache, scheduling, cinema UI, chat, privacy | 5, 6, 9–13 | PARTIALLY IMPLEMENTED | Automated tests green; transfer/cache verified on loopback; onboarding copy 30/51 rows unverified on humans. |
| **M4** | Calling & camera | 14, 15 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | Call transport on QUIC with automated coverage; no real two-person call observed. |
| **M5** | Managed Chrome + YouTube | 16, 18 | PARTIALLY IMPLEMENTED | Y1 live-verified on macOS (player detect, real currentTime, pause, seek); S1–S16 for YouTube flows need the remaining account checks. |
| **M6** | Subscription provider sync | 17, 19 | PARTIALLY IMPLEMENTED | Netflix/Prime/JioHotstar adapters exist with automated coverage; **no real provider page has ever been loaded** (S1–S16 BLOCKED). |
| **M7** | Provider Shared mode (capture) | 20, 21, 23, 24, 25 | GATED OFF, NOT IMPLEMENTED | Deliberately disabled (`shared_available: false`, `providers/sync.rs:316`); release rule §109 requires owner sign-off; Widevine capture likely black frames — see compatibility matrix. |
| **M8** | Resilience & network certification | 28, 29 | PARTIALLY IMPLEMENTED | Chaos/robustness suites pass on loopback; the 10 Mbps college-network certification (§29) has never been run. |
| **M9** | Cross-platform regression | 30 | PARTIALLY IMPLEMENTED | Windows build + full suite green in CI (2026-10-04 run, logged in the reconciliation report §8.1); **no human has used Windows builds**; macOS notarization absent. |
| **M10** | Personal beta & release | 31, 32 | BLOCKED | Blocked on: two-device validation, provider accounts, Apple Developer ID ($99/yr) for signing/notarization, updater decision. Release gates now block on version consistency (ADV-03 fix). |
| **M11** | Post-V1 backlog | 22, 26, 27, §112 | NOT IMPLEMENTED | Hardware encoding, automatic quality control, vBrowser R&D, V2 possibilities. Must not interfere with V1 completion (§111 out-of-scope list governs). |

## Post-V1 batches (M12–M15) and their actual state

No report was ever written under the names M12, M13 or M14, and the
letter-suffixed batches (M6B, M8B, M9B) left no document at all. Their claimed
outcomes are reconciled at capability level in `REQUIREMENTS_LEDGER.md` §2
rather than trusted from memory.

| Claimed ID | Work as executed | Where it lives | Actual state |
|---|---|---|---|
| M12 | Friends, watchlist and social screens (§23) | `friends/`, `watchlist/`, `social/` | IMPLEMENTED, AUTOMATED-ONLY |
| M13 | Calls; the final continuation closed signalling tests | `call/`, `src/call/` | PARTIALLY IMPLEMENTED — no real two-person call, group UI, measurement and reporting absent (R-040, R-130) |
| M14 | Companion bridge, mobile companion, Safari source | `companion*`, `mobile/`, `safari/` | PARTIALLY IMPLEMENTED — host binary now has a real entry-point test; no browser session, no phone run, Safari never built |
| M15 | Advanced media: quality policy, PiP, sharing, measurement, transcode | `media/quality.rs`, `playback/pip.rs`, `media/sharing.rs`, `media/transcode.rs` | PARTIALLY IMPLEMENTED — quality is policy-only (no consumer of the gate report), transcode has no production executor (MP-071) |
| M6B | Subscription adapters (Netflix/Prime/Hotstar) | `providers/{netflix,prime,hotstar}` | PARTIALLY IMPLEMENTED / BLOCKED — never loaded a real provider page (MP-021) |
| M8B / M9B | Resilience and cross-platform follow-ups | `resilience/`, Windows CI | AUTOMATED-ONLY — no 10 Mbps certification, no human Windows pass |

## Closure cycle (M16–M22)

The M0–M11 ladder above is the original plan. After M15 the owner defined a
targeted closure cycle for items that were left partially implemented,
superficially wired or unverified; it is not a rewrite and not an expansion.

| ID | Scope | Status | Evidence |
|---|---|---|---|
| **M16** | Playback track enumeration/selection and subtitle style applied to the live player (MP-055, MP-067) | IMPLEMENTED AND VERIFIED (single machine, real runtime) | `src-tauri/src/media/player/tracks.rs`; `real_native_surface_e2e::bundled_libmpv_reports_and_switches_real_tracks_through_production_player` drives the production player against the bundled `libmpv.dylib`; cinema TrackMenu + contract tests. Two-device independence with different subtitle languages per side outstanding |
| **M17** | In-app TMDB attribution (MP-066) and the non-portable `file:///` link (MP-006) | DONE | source-contract tests in `watchlistContracts.test.ts`; attribution copy on home wall and watchlist |
| **M18** | Test-media generator must reproduce the committed fixture (MP-009) | DONE | `fixture_properties::the_generator_declares_the_frame_rate_of_the_committed_fixture` (red at 15 fps, green at 30) |
| **M19** | Full repository gates on the final tree | DONE for this batch — results in `BATCH15_REPORT.md` | fmt, clippy, serialized `cargo test`, vitest, tsc, eslint, `npm run build` |
| **M20** | Tracker refresh, batch report, coherent commits, push | DONE for this batch | commits on `integration/m0a-baseline` |
| **M19A** | Repository gates, serial-suite honesty, episodic transition fix | DONE | `docs/M19A_REPORT.md`; four defects fixed, transition gate now covered |
| **M19B** | Readiness, roster, reconnect and capacity provenance | DONE | `docs/M19B_REPORT.md`; N-ary readiness names every blocker; buffering matched by device id (FF67ADB follow-up) |
| **M19C** | Group voice/video as a per-peer mesh | IMPLEMENTED, AUTOMATED-ONLY | `src/call/peerMesh.ts`; 15 roster render tests and mesh unit tests; no real multi-device call |
| **M20A** | Mobile companion production integration | IMPLEMENTED, AUTOMATED-ONLY | `docs/M20A_REPORT.md`; shipped `app.js` driven on a synthetic DOM; no physical phone |
| **M20B** | Advanced media execution: supervised `avconvert` job, room-wide rendition switch, runtime quality samples | IMPLEMENTED, AUTOMATED-ONLY | `src-tauri/src/media/encode.rs`, `playback/rendition.rs`, `app_runtime/rendition_switch.rs`; MP-QUALITY-007 removed |
| **M21A** | Real installed application and multi-device acceptance | BLOCKED (physical rows) | `docs/M21A_REPORT.md`; frozen `.app` verified, every two-device/browser row recorded BLOCKED |
| **M21B** | Whole-application performance certification and final security review | DONE (software pixel path) | `docs/M21B_REPORT.md`; budgets asserted, 180-minute soak row |
| **M22A** | Release-candidate closure: artifact, integrity, notices, docs, git | DONE, with named external blockers | `docs/M22A_REPORT.md` |
| **M23A** | Audit reconciliation and runtime repairs (cancel playback, key-store isolation) | DONE (automated) | `docs/M23A_REPORT.md` |
| **M23B** | Production dependency audit and report-inspection gate | DONE | `docs/M23B_REPORT.md` |
| **M24A** | Encode certification: smoke vs certification separated, 30 s 1080p release gate | DONE | `docs/M24A_REPORT.md`; no-exemption rule restored (`3bb4705`) |
| **M24B** | Schedule edit/delete convergence, phone retry idempotency | AUTOMATED-ONLY | `docs/M24B_REPORT.md`; R-205/R-206 |
| **M25A** | Advanced playback transactions: commit acks, token-owned encodes, consent recheck | DONE (automated) | `docs/M25A_REPORT.md`; MP-140–142 fixed |
| **M25B** | Browser matrix, Safari and provider compatibility review | DONE for source/gate; matrix execution BLOCKED on an authorized CI runner (MP-084) | `docs/M25B_REPORT.md` |
| **M26A** | Final performance certification and whole-application regression audit | DONE; 1080p30 gate 30.0/30 fps, 4K/A-V blocked rows named | `docs/M26A_REPORT.md` |
| **M26B** | Final verified build and release closure: candidate at `6532516f028f`, signed manifest, reconciliation, per-surface verdicts | DONE for build/integrity; CI, Windows, signing custody and owner acceptance BLOCKED on owner resources | `docs/M26B_REPORT.md` |
| **M27A** | Main-branch integration closure: branch audit, serialized test config committed, verified public key custody, batch record | DONE for integration on `main`; owner acceptance, CI/Windows artifacts and public-key commit remain owner actions | `docs/M27A_REPORT.md` |
| **M27B** | Call capture, camera/mic sender and peer-mesh lifecycle hardening; callSession replaceTrack rollback; signaling hygiene | DONE (automated, synthetic WebRTC; physical call and visual check BLOCKED) | `docs/M27B_REPORT.md`; MP-CALL-013/017/018 tests |
| **M29A** | Browser destination security, MP-084 real-browser matrix hardening, HLS case evaluation/labels, Safari audit, per-provider live validation matrix | BLOCKED (fixes/tests/docs complete; real CI run, Safari build and provider live runs owner-blocked) | `docs/M29A_REPORT.md`; MP-084/085/086 |

Items that remain owner decisions or physical gaps are not closed by this
cycle: MP-011 (telemetry control), MP-013 (Provider Shared sign-off), MP-020 /
MP-021 / MP-022 (two devices, provider accounts, human onboarding), MP-014
(notarization).

## Current position and the critical path

The single largest open risk is that **the core promise — two people watching
together — has never been observed on two machines**. Everything in M2/M8 is
loopback-tested only, by design of the test environment. The critical path is:

1. **M0 (this batch):** one baseline, every known issue tracked, no lost work.
2. **Two-device manual validation** — run `docs/ONBOARDING_MANUAL_CHECKLIST.md`
   rows O1–O51 and the physical validation matrix on two real Macs on a tailnet.
3. **M6 provider accounts** — sign in once each to Netflix, Prime Video,
   JioHotstar and settle S1–S16.
4. **M9/M10** — notarization decision and the release ladder.

## Why `integration/m0a-baseline` is the correct starting point

Measured 2026-12-09 (`git rev-list --left-right --count origin/main...HEAD`):

| Branch | Position | Verdict |
|---|---|---|
| `origin/main` = `0af3c54` | base | RC evidence recorded; everything here is contained in the codex branch (0 behind). |
| `codex/integrated-youtube-player` = `12efab6` | **6 ahead of main, 0 behind** | Superset of `main`: audit remediation (23 findings incl. 2 critical), protocol v2, QUIC auth gate, range-server hardening, ffmpeg network protocols, release-gate wiring. **Chosen as the baseline.** |
| `archive/freebuff-pre-canonical` = `2f1520f` | 1 ahead, 210 behind | Its only unique content is an early draft of two test files whose modern versions are 10× larger on the baseline; nothing to recover (ADR-0005). |
| Every other local branch | 0 ahead of main | Fully contained in the baseline's history. |

## Audit reports reconciled by this roadmap

- `docs/AUDIT_REMEDIATION_2026-10-28.md` (findings 1–23, incl. finding 23: ffmpeg had no network protocols)
- `POST_REMEDIATION_ADVERSARIAL_AUDIT.md` (ADV-01…ADV-07, AUD-08…AUD-16)
- `FINAL_MAIN_RECONCILIATION_AND_RC_BUILD_REPORT.md` (2026-10-04 reconciliation + CI log analysis)
- `PROVIDER_BASELINE_AUDIT.md` and `BATCH6_SUBSCRIPTION_PROVIDER_REPORT.md` (provider readiness)
- `docs/PROVIDER_VERIFICATION_CHECKLIST.md`, `docs/ONBOARDING_MANUAL_CHECKLIST.md` (physical matrices)
- `BATCH*_REPORT.md` files (historical batch evidence; superseded by this tracker as the *current* view)

## Change control

- Any change to the locked architectural decisions (PRD §114) requires an ADR in
  `docs/architecture/adr/` **before** code changes.
- New issues go into `ISSUE_REGISTER.md` with the next free `MP-###` id; never
  close one without naming its acceptance test and its evidence.
- This roadmap is updated at the end of every batch; batch reports remain as
  historical records and are never edited after the fact.
