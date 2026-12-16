# M27B — Call Capture, Sender and Peer-Mesh Lifecycle Hardening

Date: 2026-12-16 (IST). Branch `main` (per M27A; no new branches). Audited and
changed the live call path: `src/call/peerMesh.ts`, `src/call/callSession.ts`,
`src/call/mediaDevices.ts`, `src/call/webrtc.ts` and `src/views/CinemaView.tsx`,
plus the Rust/QUIC sender-authorization boundary reused by call signaling
(`src-tauri/src/network/quic.rs`, `src-tauri/src/call/mod.rs`).

## 1. Audit verification against current HEAD

Every finding was re-checked against the tree before editing (no finding was
taken on trust from the earlier audit):

| Finding | State on HEAD | Action |
|---|---|---|
| Camera/mic re-enable only toggled `track.enabled`; a privacy release did not stop hardware capture | **Reproduced in `peerMesh.ts`** (`applyCameraTier` only released on the F29 toggle path; a pending `setPreferences` acquisition could still install a stream after release/close) | Fixed: generation-owned capture (`captureGeneration`), deferred acquisitions stopped on supersede/close/abort |
| Replacement camera not attached to the right `RTCRtpSender` after release | **Reproduced** (release stopped the track and `addTrack`-less re-enable left the sender null) | Fixed: per-kind sender map; `replaceTrack(null)` on release, `replaceTrack(newTrack)` on re-enable on the same sender |
| Audio-only call could acquire camera | **Partially reproduced** (acquisition gate existed for capacity, but a voice-only swap or `applyCameraTier` could request video) | Fixed: `VOICE_ONLY` forces audio-only acquisition and strips any returned video track |
| ICE candidate before remote description | **Reproduced** (`addIceCandidate` rejected and was swallowed) | Fixed: bounded pre-remote-description queue (`MAX_PENDING_CANDIDATES = 32`), flushed after `setRemoteDescription` |
| Stale/duplicate signals | **Reproduced** (timestamp-only dedupe dropped same-timestamp signals; no session retirement) | Fixed: `seenSignals` bounded dedupe on type+data, per-peer `peerSessions` with `MAX_RETIRED_SESSIONS = 8`, generation metadata, stale diagnostics |
| Silent async catches in signaling | **Reproduced** (broad `catch {}` around offer/answer/ICE/`replaceTrack`) | Fixed: explicit `MP-CALL-017` (`replaceTrack` refused) and `MP-CALL-018` (invalid payload/ICE/signaling step) per-pair state with safe SDP-free diagnostics |
| Unbounded renegotiation | **Reproduced in `callSession.ts` re-offer path; mesh had one restart but no re-poke limit** | Fixed: `RENEGOTIATE_WINDOW_MS` / `RENEGOTIATE_LIMIT` per-link budget → `MP-CALL-013` |
| Signals before reconciliation / for removed members | **Reproduced** (dropped or applied to a stale link) | Fixed: bounded pre-reconcile buffer (`MAX_PENDING_SIGNALS_PER_PEER = 32`, `MAX_PENDING_SIGNAL_PEERS = 32`), dropped on member removal |
| Unauthorized member creating a connection over QUIC | **Not reproduced as a gap** — `validate_authenticated_sequence` enforces the authenticated sender and the `CallSignalLedger` refuses untargeted/unknown-target signals | Verified by existing Rust tests; no code change needed |
| Abort/close during initial acquisition | **Reproduced** (`CinemaView` had no signal to abort `startPeerMesh`) | Fixed: `AbortSignal` passed from `CinemaView` and aborted in effect cleanup; pre-aborted start stops the stream |
| `removeTrack` re-enable / `replaceTrack` failure | **Reproduced** (`replaceTrack` rejection was swallowed; swap stopped the working track before the replacement attached) | Fixed: attach-before-release ordering in `callSession.ts`; rollback stops the fresh track and reports `onDeviceLost`; mesh surfaces `MP-CALL-017` |

## 2. Production code paths changed

- `src/call/peerMesh.ts` — capture ownership generations and abort; per-kind
  `RTCRtpSender` tracking; bounded pending ICE, signal buffer and session
  retirement; session/generation metadata on every payload; same-timestamp
  signaling preserved; per-pair `MP-CALL-013`/`MP-CALL-017`/`MP-CALL-018`
  failures; `VOICE_ONLY` camera gate; `setPreferences` / `applyCameraTier`
  race-safe swaps with `replaceTrack` failure reporting.
- `src/call/callSession.ts` — acquire paths separate device failure from
  `replaceTrack` failure; a refused replacement releases the fresh track and
  reports `onDeviceLost`; device swap attaches the new track before stopping
  the working one; teardown check helper (`isTornDown`) used across awaits.
- `src/views/CinemaView.tsx` — passes an `AbortController` signal into
  `startPeerMesh` and aborts it in lifecycle cleanup.
- `src/call/mediaDevices.ts`, `src/call/webrtc.ts` — audited; no change needed
  (constraints helpers already clamp and report `MP-CALL-001`/`MP-CALL-002`).
- Rust: audited `src-tauri/src/network/quic.rs` and `src-tauri/src/call/mod.rs`;
  no code change needed (sender authorization and signal ledger already enforce
  the boundary).

## 3. Regression tests added (existing files only)

`src/call/peerMesh.test.ts` (+14 tests, 30 total in file):

- acquisition resolving after `close()` is discarded and stopped;
- two racing device swaps: obsolete acquisition stopped, newer wins;
- swap installs new tracks on existing senders of every pair;
- failed `replaceTrack` surfaces as `MP-CALL-017` with a safe diagnostic;
- camera release detaches via `replaceTrack(null)` and re-enable reuses the
  same sender (no extra sender, no renegotiation);
- `VOICE_ONLY` strips returned video and ignores camera toggles;
- voice-only device swap never adds a camera;
- pre-aborted start stops the initial acquisition and opens no connections;
- externally ended track revokes capture, detaches senders and blocks restore;
- repeated `RENEGOTIATE` pokes hit `MP-CALL-013` after the window budget;
- signals before reconcile are buffered and applied in order (ICE before
  offer flushed after remote description);
- buffered signals for a member never seated are dropped;
- `ANSWER` with no local offer is ignored and duplicate answers applied once;
- signals from a retired session are ignored after a restart.

`src/call/callSession.test.ts` (+2 tests, 30 total in file):

- a device swap whose `replaceTrack` is refused keeps the working camera,
  stops the fresh track, reverts preferences and reports `onDeviceLost`;
- a re-acquire whose `replaceTrack` is refused rolls back (fresh track
  stopped, removed from `localStream`, camera reported off).

## 4. Verification run this batch (exact commands and results)

- `npx tsc --noEmit` — exit 0.
- `npx eslint src/call src/views/CinemaView.tsx` — exit 0, no warnings.
- `npx vitest run` — 62 files passed, 764 tests passed, 0 failed
  (baseline before edits: 74 passed in the call/group-call subset).
- `npm run build` — exit 0 (`tsc --noEmit && vite build`, built in 2.65 s;
  chunk-size warning only).
- `cargo test --lib --offline call::` (from `src-tauri`, writable T7
  `CARGO_HOME`) — 21 passed, 0 failed.
- `cargo test --lib --offline rejects_duplicate_or_stale_authenticated_sequence`
  — 1 passed.
- `cargo test --lib --offline rejects_requests_before_authentication` — 1 passed.
- `cargo test --lib --offline an_unauthenticated_peer_never_receives_room_events`
  — 1 passed.

Not run: full Rust lib suite (1382 tests), Playwright/browser matrix, encode
budget gate, release build and physical two-device call. Visual check of
`CinemaView` is BLOCKED by the project Keychain/browser rule (no installed
browser or built-in browser tool on this Mac); the call-strip behaviour is
covered at the contract and unit level.

## 5. Git state and remaining blockers

- Initial SHA this batch: `ee43073e360ab38703bbfb1df7a91493a70db5b5`.
- Commits: see `git log` on `main` after this batch; grouped as implementation
  + tests, call-session hardening + tests, and docs.
- Push: attempted once; `GITHUB_TOKEN`/`GH_TOKEN` unset and the Keychain helper
  is forbidden by project rule, so the push is expected to fail with
  `terminal prompts disabled`. All commits remain local on `main`.
- Unchanged external blockers: MP-120 (Windows artifact), MP-121 (CI/RC workflow
  execution), MP-122 (public-key commit, owner action), MP-123 (installed-app
  acceptance), MP-084 (browser matrix), MP-086 (Safari), physical two-device
  acceptance (R-202/R-203).
