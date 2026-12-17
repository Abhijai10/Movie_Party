# M28A — Rendition Transaction Idempotency and Adaptive Quality Safety

Date: 2026-12-16 (IST). Branch `main` (per M27A; no new branches). Batch base:
`8ea2f47` (M27B closeout). M25A commit acknowledgement, four-attempt retry,
token-owned transcode cancellation and post-encode consent checks are
preserved; no protocol field was removed or weakened.

## 1. Missing acknowledgement and idempotent commit replay

Reproduced: a guest applies a rendition commit, its acknowledgement is lost in
the transport, and the host re-sends the same commit. Before the fix the guest
entered the apply path again (restoring the playhead / restarting playback) or
raised `MP-RENDITION-001` because the prepared slot had been consumed.

Implemented in `src-tauri/src/app_runtime/rendition_switch.rs`:

- `guest_commit_rendition` checks the bounded applied-switch ledger first. A
  replay matching room generation, current media id and switch id
  re-acknowledges the same `(switch_id, media_id)` and returns without touching
  the player (no reload, seek, play or pause, and no stale-switch error).
- Applied state is a newest-last ledger capped at `MAX_APPLIED_RENDITION_SWITCHES`
  (8), deduplicated by media id + switch id, and scoped to the room generation.
  It is cleared by `bump_session_generation` (leave, eject, rejoin/new room
  session) together with the pending commit record and the prepare epoch.
- The host re-sends the pending commit to a seat on `PeerAuthenticated`
  (`pending_commit_for_device`), including after the four-attempt retry loop
  exhausted; `last_rendition_commit` retains the canonical switch id, media id,
  playhead position and play/pause state for reconnect discovery.

## 2. Stale asynchronous preparation ownership

Reproduced: a prepare result or host coordinator verdict completing after
abort, a superseding switch, room termination, media replacement or reconnect
could overwrite a newer prepared rendition, clear another switch's coordinator,
or write an error into an unrelated room.

Implemented:

- Guest acquires a capture epoch when starting preparation and records the
  connection, current media id and room generation. `apply_guest_prepare_result`
  rechecks generation, epoch and media identity before installing a result or
  replying; a stale result stops any tracks it acquired and is dropped silently
  rather than writing an error or sending a reply.
- Host `prepare_room_rendition` captures `(room_generation, source_media_id)`
  before the coordinator await and rechecks both afterwards. It only clears
  `rendition_switch` when it still owns that exact `Arc`; a stale verdict
  withdraws quietly, and a stale served rendition is only cleared when its
  media id matches (`clear_served_rendition`).
- `apply_rendition` rechecks generation and source media after encoding; a
  stale result withdraws its own offer, removes the encoded file and returns
  `MP-RENDITION-001` without replacing the served media.

## 3. Canonical reconciliation after retry exhaustion

`reconnect_guest_transport` now runs `reconcile_guest_canonical_media` after
authentication and before starting listeners/workers:

- It fetches the host's current canonical manifest (`fetch_local_media_manifest`),
  compares it with the locally loaded media id, and either confirms the match or
  stages/opens the canonical media through `guest_prepare_media(false)`.
  The reconnecting session also reads the host's canonical room state via the
  existing heartbeat (`heartbeat_room_state`) and keeps the guest in
  `RECONNECTING` with strict sync paused until host recovery; its room
  generation is the local session generation that scopes the applied-switch
  ledger, and the pending commit resend carries the authoritative playhead
  position and play/pause state.
- Success restores the playhead and clears a prior `MP-RENDITION-008` error.
  Failure restores the previously loaded media, sets an explicit recoverable
  error `MP-RENDITION-008 ... rejoin to recover the room's media`, and syncs
  the snapshot; it never leaves two different media sources playing silently.
- The canonical commit (media id, switch id, position, `was_playing`) is also
  re-sent on `PeerAuthenticated` while a seat still owes an acknowledgement.
  A guest that reconciled to the canonical media applies that resend through
  the same current-media path without needing a prepared slot and without a
  stale-switch error.
- Retry remains bounded at 4 attempts × 1.5 s; the host does not block the room
  on a disconnected seat after exhaustion and continues serving the committed
  rendition.

## 4. Real readiness and guest open-failure fallback

Readiness uses a capability/commit split (justified because the full file is
staged only when the commit is applied):

- Prepare proves capability: the announced manifest is readable, the media id
  matches, and the first chunk decodes/reads. It is not treated as playback
  readiness by itself; the production prepare path is not gated on a real
  player, and a test-only `rendition_preflight_hook` can inject a report.
- Commit runs the real player preflight (`preflight_open_rendition` →
  `inspect_open_local_player` and `validate_rendition_preflight`) after the
  staged file opens, before the guest applies the switch or sends an
  acknowledgement. It checks: open (`guest_prepare_media` error), error state,
  decode progress, video height matching the announced rendition, at least one
  audio track, a measured timeline matching the expected duration, a seek to
  10% landing near target, and playable buffer (play advances or buffer ahead
  observed within the 3 s budget). Any failed dimension returns
  `MP-RENDITION-007`.
- On preflight or open failure, `restore_guest_original_session` aborts the
  rendition transfer/player tasks, closes the rendition, reopens the original
  media from its sparse cache, restores the original playhead and surfaces an
  explicit `MP-RENDITION-007 ... original keeps playing` error. The original
  media identity is preserved and the host's original file is untouched.
- Existing host-open failure path (`a_failed_host_open_withdraws_the_offer_and_keeps_the_original_served`)
  still withdraws the offer and keeps the original served. Seek and pause while
  switching are covered by `commit_restores_a_paused_playhead_without_playing`
  and the replay test (no seek/play/pause on replay); partial transfer/cache
  exhaustion is covered by the starved-buffer preflight test.

## 5. MP-118 adaptive benefit guard

`src-tauri/src/media/quality.rs` adds `SwitchJustification` (`BandwidthSaving`
for adaptive mode, `ManualDecodeCost` for a manual tier), `BenefitAssessment`,
`assess_rendition_benefit` and `RenditionBenefitGuard`:

- Bitrates are timeline-normalised (`bytes × 8 × 1000 / duration_ms`), so
  duration differences cannot fake a saving. Adaptive switches require both
  ≥10% saving (`MP_118_MIN_SAVING_PERCENT`) and ≥250 kbps
  (`MP_118_MIN_SAVING_BPS`); an unmeasured duration or a larger lower-resolution
  rendition is rejected with `MP-QUALITY-118`.
- Rejected adaptive tiers are remembered for 10 minutes
  (`EFFECTIVE_RENDITION_REJECTION_TTL_MS`) so the same ineffective rendition is
  not encoded again; returning to the previous tier within 5 minutes
  (`TIER_OSCILLATION_COOLDOWN_MS`) is blocked.
- Manual decode-cost switches remain allowed with an explicit user-facing
  message that says the tier was chosen for decode cost and whether bandwidth
  also drops; it never claims a bandwidth win for a heavier stream.
- `playback/commands.rs` derives the justification from the quality mode,
  checks estimated benefit before encoding when duration is known, and checks
  measured encoded size/duration after encoding; a rejected encode is deleted
  and the transcode is finished under its token ownership. Original quality
  remains the default (`QualityTier::Original`, `note_original_tier_selected`)
  and no path writes to the original media.

## 6. Verification

Commands run in this batch (Rust env:
`CARGO_HOME=/Volumes/T7 Shield/PROJECTS/Movie_Party/target/tmp/m27a-cargo-home`,
T7 `TMPDIR`, `cargo test --offline`; serialized via `src-tauri/.cargo/config.toml`):

- `cargo fmt -- --check` — clean (exit 0).
- `cargo test --lib --offline` — **1383 passed; 0 failed; 15 ignored**, exit 0
  (final formatted code; 164 s).
- Focused suites: `app_runtime::rendition_switch::tests` 18 passed;
  `playback::rendition::tests` 12 passed; `media::quality::tests` 20 passed;
  `playback::commands::tests` 24 passed; `m20b_room_rendition_tests::a_failed_host_open_withdraws_the_offer_and_keeps_the_original_served` 1 passed;
  QUIC loopback `a_commit_acknowledgement_reaches_the_host_with_its_switch_and_media` 1 passed.

New tests are appended to existing test modules (no new test files):
`app_runtime/rendition_switch.rs` (+10 replay/ownership/reconnect/reconcile/open-failure/MP-118 cases over the batch),
`playback/rendition.rs` (+3 validation/inspection cases),
`media/quality.rs` (+3 MP-118 boundary/manual/guard cases).

### Performance budget and reused evidence

No new soak was run, per instruction to reuse applicable evidence; this batch
does not change playback pacing or encoder throughput. The existing budgets
remain enforced unchanged: 90% source-rate delivery at fixed threshold
(`src-tauri/tests/performance_certification.rs`, M26A `plays_representative_media_within_budget`
and M21B 30.0 fps p50 evidence) and the 1× realtime encode budget
(`src-tauri/src/media/encode.rs`, M24A/M25A evidence; `MP_PERF_MEDIA` ≥10 s
certification source rule). MP-118 only refuses extra encodes, so it cannot
increase successful encode work.

## 7. Open / limits

- A physical two-device reconnect is not exercised here: the project rule
  forbids launching the packaged app/browser or touching the macOS Keychain.
  Unit preflight and reconciliation tests use synthetic `LocalPlayer`/host-event
  fixtures; `rendition_real_player.rs` (§8) covers real bundled libmpv
  preflight, switch, fallback and reconnect on one machine over loopback.
- `restore_guest_original_session` serves cached original chunks without a
  transfer worker (the host now serves the rendition); if the original was only
  partially cached, later uncached ranges stall until reconciliation/rejoin.
  This is the safe explicit fallback, not silent dual-source playback.

## 8. Real-player verification (M28A follow-up)

`src-tauri/tests/rendition_real_player.rs` drives the real bundled
`libmpv.dylib` over a loopback QUIC room with a real H.264 source and a real
CALayer: loopback playback, rendition switch with host/guest resume at the
switched playhead, graceful fallback when the encoded rendition is removed
(original keeps playing; explicit `MP-QUALITY-005`/`MP-RENDITION` failure), and
an ordinary reconnect without a duplicate reload or backward jump.

### Fixture preparation and invocation

The P480 switch needs a real 480p rendition, and the guest preflight rejects a
rendition whose player reports zero audio tracks
(`playback/rendition.rs`, `validate_rendition_preflight`). The source clip
must therefore be at least 480 px tall, carry an audio track and last at least
4 s. The committed 320x240 fixture caps every tier to `Original` and cannot be
used. Supply a prepared clip through `MP_RENDITION_SOURCE` or prepare it at
the repo-relative default `target/tmp/m28a-verify/media/source_640x480_12s.mp4`;
a missing, short, too-small or silent clip fails loudly before the room starts:

    ./scripts/make-test-media-macos.sh 12 \
        target/tmp/m28a-verify/media/source_640x480_12s.mp4 \
        --width 640 --height 480 --with-audio
    cargo test --offline --test rendition_real_player

`scripts/make-test-media-macos.sh` forwards `--width`, `--height`, `--fps`
and `--bitrate` alongside `--with-audio`, and its post-write box checks grep
the file directly (the previous `strings -a | grep -q` tripped `pipefail` via
SIGPIPE on larger clips).

### Results (final code, T7 scratch, serialized)

- `MP_RENDITION_SOURCE=<T7>/media/regen_640x480_12s.mp4 cargo test --offline
  --lib --test rendition_real_player -- rendition` — lib: **41 passed; 0
  failed**, integration: **1 passed; 0 failed** (19.23 s), exit 0. The clip was
  regenerated with the documented command (`regen_640x480_12s.mp4`, 1227371
  bytes, 360 frames, 640x480 @ 30 fps + 440 Hz mono AAC audio). With
  `MP_RENDITION_SOURCE` unset the test resolves the repo-relative default
  fixture and passes; a missing or invalid clip fails loudly with the
  preparation instructions.
- Physical two-device acceptance (second machine, tailnet, hardware
  cameras/audio) is still separate and not claimed here.
