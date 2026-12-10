# ADR-0006 — Unified Playback Engine Contract

Status: Accepted (M3A)
Date: 2026-12-09
Related: ADR-0001 (wire format), ADR-0005 (baseline selection), MASTER_PRD §Local Perfect, PROTOCOL_SPEC §player protocol

## Context

Movie Party plays media through four different engines that already work:

1. **Native libmpv** (`src-tauri/src/media/player/mod.rs`, trait `LocalPlayer`) — Local Perfect, host and guest, files, full command surface.
2. **Integrated YouTube** (`src-tauri/src/providers/youtube/`, `src/youtube/YoutubeRuntime.tsx`) — iframe player driven by the browser side, observed by the Rust YouTube adapter.
3. **Managed Chromium** (`src-tauri/src/providers/chrome/`) — CDP commands into provider pages (Netflix, Prime, JioHotstar) via `providers/sync.rs`.
4. **Companion extension** (`extension/`, `src-tauri/src/companion/`) — report-only observation of the user's own browser; `app_runtime/companion.rs` grants exactly `Capability::ReportPlayback`-class powers and nothing more.

Two more are on the roadmap: generic web media and a future Safari companion.

Every one of these speaks its own dialect (mpv properties, iframe postMessage, CDP, native-messaging frames). The sync coordinator (`src-tauri/src/sync/`, driven from `app_runtime.rs` and its `SyncSnapshot`) already speaks one language — `PLAYER_STATE`/`PLAY`/`PAUSE`/`SEEK` commits with positions in ms (`providers/sync.rs:660` maps those commit kinds onto provider actions) — but each new player re-implements the mapping, and each new mapping risks inventing a second synchronization authority.

M3A therefore establishes a single playback contract in Rust, with adapters, **without** touching the decoders or creating a competing coordinator.

## Decision

### 1. One contract, expressed in Rust, serialized on the wire

`src-tauri/src/playback/contract.rs` defines:

* `MediaId` — stable identity of the playing media (agrees with `MediaManifest.media_id`, `media/manifest/mod.rs:52`).
* `MediaSource` — `LocalFile { path }` or `Url { url }`.
* `AdapterKind` — the six technologies (`nativeLibmpv`, `youtubeEmbed`, `managedChromium`, `companionBrowser`, `genericWeb`, `safariCompanion`).
* `PlaybackLifecycle` — the authoritative per-player lifecycle: `Idle, Loading, Preparing, Ready, Playing, Paused, Buffering, Seeking, Ended, Disconnected, Failed`, with an explicit, tested transition table (`can_transition_to`). `Idle` is reachable from every loaded state (unload is always legal); `Ended`, `Failed` and `Disconnected` can only go back via `Loading`.
* `CommandEnvelope { id, generation, issued_at_host_mono_us, command }` and `PlaybackCommand { Load, Unload, Play, Pause, Seek, SetRate }`.
* `PlaybackEvent` with `PlaybackEventKind` — lifecycle, position, duration, buffer (`Option<u64>`; `None` = "this player cannot measure buffering"), seekable ranges, rate, media-loaded, ended, failed, capabilities, command-finished.
* `PlaybackFailure` with stable `MP-PLAYBACK-0xx` codes; `PlayerError` (`MP-MEDIA-*`) maps onto it (`failure_from_player_error`) without replacing the local codes.
* `CommandOutcome` — `Applied | Rejected | Unsupported | Cancelled | Superseded | TimedOut`. `Unsupported` and `Superseded` are first-class results; an adapter never silently ignores a command.
* `CapabilitySet` — sorted, deduplicated, serde-friendly. Capability discovery is declarative: an adapter never receives a command it did not advertise.

Wire shapes are camelCase and pinned by round-trip tests, so the same contract crosses the Tauri boundary (frontend) and the extension boundary (native messaging) unchanged — matching ADR-0001's serde-style.

### 2. Adapters wrap engines; engines keep decoding

`src-tauri/src/playback/adapter.rs`:

* `PlaybackAdapter` trait: `kind`, `capabilities`, `execute(envelope, generation)`, `drain()`, `lifecycle()`, `loaded_media()`.
* `LibMpvAdapter<P: LocalPlayer>` — forwards to the existing player trait. Local Perfect's mpv runtime, render loop, event watcher and resilience watchers are untouched; the adapter only normalizes observation and command results.
* `RemoteAdapter` — shared shape for players that live outside the process (YouTube iframe, managed Chromium, companion, generic web, Safari). It holds an optional command sink: before M3B/M3C plumbing connects a sink it answers `Unsupported` **honestly** instead of pretending, and `mark_disconnected()` models the transport loss the companion/Chromium watchers already detect.

### 3. Capability matrix is honest, sourced from the code

`src-tauri/src/playback/registry.rs` (`capabilities_for`, `descriptor`) declares per adapter:

| Adapter | Can | Cannot (not claimed) | Availability |
|---|---|---|---|
| NativeLibmpv | load/unload/play/pause/seek/rate + all reports | — | Available |
| YoutubeEmbed | play/pause/seek/rate + position/duration/buffer/readiness/eof | seekable ranges (iframe exposes loaded fraction only) | Available |
| ManagedChromium | play/pause/seek + position/duration/buffer/readiness/eof | rate (never verified on provider players) | Available |
| CompanionBrowser | report position/duration/readiness/eof/errors only | load/play/pause/seek — the extension is report-only by design (`app_runtime/companion.rs` granted capabilities) | Scaffolding |
| GenericWeb | full HTMLMediaElement surface | — | Scaffolding |
| SafariCompanion | same report-only set as companion | everything else | Unavailable (no Safari companion ships yet) |

`adapter_for_runtime(provider_mode, provider_id)` maps the existing runtime strings (`LOCAL_PERFECT` / `PROVIDER_SYNC`, provider ids `youtube`/`netflix`/`prime`/`jiohotstar` from `providers/content.rs`) onto a kind, so the contract can be observed in production without moving a single command.

### 4. Sessions: generation-guarded dispatch, not a new sync brain

`src-tauri/src/playback/session.rs` (`PlaybackSession`) provides:

* `begin(media, source)` — bumps `generation` on every (re)load, so commands and events from a replaced player are recognized as stale.
* `dispatch(adapter, command)` — capability gate → fresh `CommandId` → adapter execution → event ingest, returning `Unsupported`/`Superseded`/`Rejected` as values the coordinator can act on.
* `ingest(events)` — drops stale-generation callbacks, collapses duplicate lifecycle events, rejects lifecycle transitions the table forbids, and bounds the pending ring at `MAX_PENDING_EVENTS = 256` (a wedged adapter cannot grow memory without limit — the MP-050 lesson applied to playback).
* `end(adapter)` — unloads through the adapter and resets lifecycle.

**The sync coordinator does not move.** `PlaybackSession` has no clock, no drift model, no countdown and no consensus logic. `src-tauri/src/sync/` (clock calibration, drift correction, consensus, state machine) remains the only synchronization authority; the session only guarantees that exactly one generation of one player acts on its commands. This is the "do not create a second production synchronization system" requirement, enforced structurally.

### 5. Why the coordinator stays in Rust

* The clock model already lives there: `sync/clock.rs`, `sync/policy.rs` (drift bands and capability fallbacks), host-monotonic µs timestamps (`issued_at_host_mono_us` matches `SyncSnapshot`'s `host_mono_us` fields), and `sync/state_machine.rs` already encodes room-level authority.
* Browser surfaces (iframe, extension, CDP) are untrusted timing sources; the existing architecture already treats their reports as observations, not decisions (`providers/sync.rs` maps, never trusts). Moving authority to TypeScript or the extension would hand the clock to the least reliable participant.
* The frontend consumes snapshots (`src/backend/appRuntime.ts`), so playback state flows outward through the existing snapshot path with no new channel.

### 6. How commands cross boundaries (M3B/M3C wiring plan)

```
React/UI ──tauri invoke──▶ AppRuntime ──▶ sync coordinator (Rust, unchanged)
                                              │ issues CommandEnvelope
                                              ▼
                                        PlaybackSession.dispatch
                                              │
              ┌───────────────────────────────┼──────────────────────────┐
              ▼                               ▼                          ▼
        LibMpvAdapter                   RemoteAdapter(sink)        RemoteAdapter(sink)
              │                               │                          │
        LocalPlayer (mpv)          YouTube iframe postMessage      CDP / native messaging
```

* **Rust → libmpv:** direct trait call (already in-process).
* **Rust → YouTube:** the existing `youtube` runtime posts to the iframe; M3B installs a `connect()` sink that forwards `PlaybackCommand` and feeds observations back through `record()`.
* **Rust → managed Chromium:** the existing CDP action executor (`providers/sync.rs` actions) becomes the sink for `ManagedChromium`.
* **Rust → extension:** native-messaging frames already carry JSON; the contract types are serde-compatible, so companion frames can embed `PlaybackEvent` payloads. M3C wires this. The extension stays report-only: no `PlaybackCommand` is ever delivered to it.
* **React:** reads normalized state from snapshots; no direct player control is added.

## Alternatives considered

**A. Event-driven player interface in TypeScript (frontend owns adapters).**
Rejected: the authoritative clock, drift correction and consensus are Rust-side; a TS-side adapter layer would need every Rust commit mirrored over IPC and would create a second authority for command sequencing. It would also leave the companion extension, which does not run inside the webview, without a contract owner.

**B. Trait-object `Player` interface replacing `LocalPlayer` everywhere (big rewrite).**
Rejected for M3A: it would touch every call site in `app_runtime.rs` (13k lines) in one step, and the milestone explicitly forbids an unnecessary architectural rewrite. The chosen design lets `LibMpvAdapter` wrap the existing trait and migrates call sites adapter-by-adapter in M3B/M3C.

**C. Per-adapter sync logic (each player keeps its own coordinator).**
Rejected: this is exactly the competing-authority failure the milestone warns about; drift and hysteresis logic would be duplicated and would diverge (it already exists once, tested, in `sync/`).

## Migration sequence

**M3A (this ADR):** contracts, capability matrix, registry, sessions, tests. Production behavior unchanged — nothing in `app_runtime.rs` is rewired yet.

**M3B — wire the local path:**
1. When `app_runtime` opens a Local Perfect movie, construct `LibMpvAdapter` around the existing `LocalPlayer` instance and install it in `AdapterRegistry`.
2. Route coordinator commits (play/pause/seek/rate) through `PlaybackSession::dispatch` for the native adapter; keep the existing watcher tasks as the event source feeding `session.ingest`.
3. Map `SyncSnapshot.player` from `PlaybackSession` + adapter events instead of ad-hoc `PlayerSnapshot` copying (`app_runtime.rs:6150 sync_player_snapshot`).
4. Regression gate: existing Local Perfect tests (transfer, range server, real-media suite) must stay green; the session layer adds no new timing behavior.

**M3C — wire remote adapters:**
1. YouTube: install a sink on the `youtubeEmbed` adapter that forwards Play/Pause/Seek/SetRate through the existing iframe runtime; feed iframe observations through `record()`. YouTube keeps `SetRate`; no seekable-range claim.
2. Managed Chromium: the CDP action executor becomes the sink; provider observations (position/buffer polling that already exists) flow through `record()`.
3. Companion: feed companion reports through `record()` on the `companionBrowser` adapter. No command sink is ever installed — the capability matrix and the tests both pin it report-only.
4. Generic web and Safari stay scaffolding/declared until a real transport exists.
5. Remove any residual per-provider playback mapping in `providers/sync.rs` that the contract now covers — the mapping function at `providers/sync.rs:660` is the last thing to retire, and only after both M3B and M3C paths are green.

Each step is independently reversible: adapters are installed at runtime, so a rollback is "stop installing the adapter" with no schema or protocol change.

## Compatibility requirements

* `MP-MEDIA-*` error codes remain authoritative for local playback; `MP-PLAYBACK-*` codes are additive.
* `PROTOCOL_SPEC` `PLAYER_STATE`/`PLAY`/`PAUSE`/`SEEK` wire messages are unchanged; the contract is internal to the Rust host plus (later) serde-compatible frames to the extension.
* The extension's granted capabilities never grow; adding remote control would be a new ADR with explicit user-consent design.
* `SyncSnapshot`/`AppSnapshot` keep their field names; M3B maps the new session state into the existing snapshot so the frontend does not change.
* Room-level `RoomState` (`sync/state_machine.rs`) and player-level `PlaybackLifecycle` are different state machines; neither absorbs the other. Room states describe the party; lifecycle describes one player.

## Consequences

* One place to add a player: implement `PlaybackAdapter`, declare honest capabilities, register it.
* Unsupported operations surface as `Unsupported` results and are visible in diagnostics instead of being silently dropped.
* Tests for lifecycle rules, stale generations, duplicate events and bounded queues live next to the contract (`playback/contract.rs`, `playback/session.rs`, `playback/registry.rs`) — 40 tests as of this ADR.
* The riskiest assumption — "the existing coordinator can consume a generation-guarded session without behavior change" — is proven in M3B step 4 by the existing Local Perfect suites, before any remote adapter is touched.

## M3B — delivered (2026-12-10)

**Native adapter.** `playback/runtime.rs` (`RoomPlayback`) owns one
`PlaybackSession` per room and one installed adapter. `SharedPlayerHandle`
(`playback/adapter.rs`) presents the runtime's existing
`Arc<Mutex<dyn LocalPlayer>>` as a `LocalPlayer`, so `LibMpvAdapter` drives the
same live libmpv instance that renders, sets volume and reports diagnostics.
`app_runtime::dispatch_player_play/pause/seek` now funnel into
`RoomPlayback::dispatch`; `apply_drift_correction` (synchronization rate/seek)
uses the same path. No other code calls a `LocalPlayer` command method.

**Remote adapters.** `RemoteAdapter` gained deferred outcomes
(`CommandOutcome::Accepted` + `finish`), generation-stamped observations
(`record_at`) and the `PlaybackBackend` enum (native or remote behind one
trait). YouTube commits are delivered through the contract and settle through
`complete_provider_report`; managed-Chromium and generic-link commits are
delivered through `deliver_provider_action` and settle through `finish`.

**Route selection.** `ProviderCommitTarget` resolves the transport from the
room mode, never from a provider id. `GENERIC_LINK` is a first-class
`GenericWeb` route that builds commands with `generic_command_for_action`, and
`ProviderPollTarget` makes generic rooms poll position and buffer through
`generic_position_command`/`generic_buffer_command`. This fixes the defect where
a missing subscription provider id made every generic commit return early.

**Deviations from the M3A plan.** M3C item 4 said generic web stays scaffolding;
M3B moved it to `Available` because generic links are now driven by the existing
generic provider adapter over CDP, and the milestone asks for that route to
participate in commands, monitoring and errors. The companion adapter remains
report-only and a companion route is never installed as a command sink.

**Transitional code and removal conditions.** See the module docs of
`playback/runtime.rs`: the `PlaybackView::from_runtime` fallback (remove when
room creation installs the route before the first snapshot), the generation-0
`RemoteAdapter::record` (remove when adapter tests use `record_at`),
`set_route_without_adapter` (remove when the Chrome session installs together
with the route) and the transport indirection inside adapter sinks (remove when
those transports implement `PlaybackAdapter` directly).

**Rollback.** Stop installing adapters (`RoomPlayback::detach` on room end) and
restore the previous direct call sites; there is no schema, protocol or wire
change, so a rollback is code-only.

### M3B phased plan (as executed)

Each phase left the app building and the suite green; commits were kept small.

1. **Contract primitives** — `CommandOutcome::Accepted`, `PlaybackSession::replace_player/adopt_media/dispatch_capturing`, `SharedPlayerHandle`, `PlaybackBackend`. Gate: playback module tests (54). Rollback: revert the module, no call site depends on it yet.
2. **Coordinator** — `RoomPlayback` (dispatch funnel, generation-guarded route replacement, observation ingest, view projection) with 8 unit tests. Gate: `playback::` tests. Rollback: delete `playback/runtime.rs`.
3. **Native route** — `dispatch_player_play/pause/seek` and `apply_drift_correction` funnel through the coordinator; native route installed at media load. Gate: app_runtime tests (213), drift tests (3). Rollback: restore the direct `LocalPlayer` calls; `MP-MEDIA-*` texts unchanged so user-visible behaviour is identical.
4. **Provider and generic routes** — `ProviderCommitTarget`/`ProviderPollTarget` resolved from room mode, `deliver_provider_action` transport, generic command/poll wrappers. Gate: generic-link and provider-sync integration tests. Rollback: restore `dispatch_provider_commit`'s provider-id guard (generic commits stop executing again — the defect returns, nothing else changes).
5. **YouTube route** — commits enter the contract, reports settle them via `finish_next`. Gate: provider tests. Rollback: call `dispatch_selected_provider` directly as before.
6. **View and lifecycle** — snapshot projection from the live session with the derived fallback; `detach` on `leave_party`. Gate: full suite, clippy/fmt, browser 390/768/1440.

## M3C — delivered (2026-12-10)

**One decider, one executor.** `sync/policy.rs` decides *what* correction a
route needs (bands, hysteresis, rate memory, seek dedupe); `playback/runtime.rs`
owns command issuance and `sync/local.rs` still owns buffer-low and scheduled
start. `sync/drift.rs` — the old stateless M2 band mapper — is deleted. Its two
call sites in the player loop (record the correction, apply the correction)
each decided from the same inputs, so the two decisions could disagree; the
loop now makes exactly one decision per observation and passes it to both.

**Capability-aware bands.** `SyncCapabilities` is built from the registry's
`CapabilitySet`, so each adapter's honest matrix selects the verb: native,
YouTube and generic web get a rate nudge; managed Chromium (seek-only) gets a
seek and reports "rate change unsupported: seek correction"; a rate-only route
gets a larger rate resync and reports "seek unsupported: rate-only resync"; a
report-only route (companion, Safari) is never commanded. The standing
restriction is exposed in the snapshot as `playback.limitation`.

**Measured tuning, not constants.** Provisional bands are 100/500 ms. The
deterministic simulation in `policy.rs` (+40 ms/s guest skew, 12 ms jitter,
250 ms correction cadence) measured P95 **309 ms** for the provisional tuning
versus **266 ms** for the tuned 90/420 ms edges, with 16–19 rate commands per
600 ticks and zero resynchronization seeks in either run. Two findings from the
first measured run are now encoded: the old fixed 3% nudge cannot cancel a
40 ms/s skew (7.5 ms per tick against 10 ms), so the gentle nudge scales with
drift up to 8%; and a per-tick rate change is command churn, so a nudge within
1% of the active rate is suppressed.

**Provider paths join the same policy.** Provider guests now compare their
polled position with the canonical projection through the existing
host/calibration guard, rebuild the controller when the route changes, and
dispatch through `RoomPlayback` (managed Chromium seeks via CDP instead of
pretending to set a rate). A position jump over 10 s in one poll is an ad, a
page restart or a content change: the controller resets and nothing is
commanded. A route that reaches Playing again clears a stale `playback.error`;
autoplay-required rejections keep flowing through the existing
`PlayerCommandRejected` path. Unseekable rate-only routes are representable
(`SyncCapabilities::RATE_ONLY`) and no route currently declares itself one at
runtime — the registry matrix decides, dispatch enforces it.

**Runtime organization.** Extracted from `AppShell.tsx`:
`hooks/usePartyRevalidation.ts` (sleep/wake + online/offline listeners) and
`hooks/useUpcomingSchedules.ts` (schedule refresh, media-name cache, preload
progress) — the two effect clusters that had grown into the shell. No
behaviour change; `App.test.tsx` and the snapshot fixtures cover them.
`app_runtime.rs` keeps its orchestration role: the provider watch loop, the
native player loop and the commit paths stay together because they share one
lock and one lifecycle, and splitting them further would add indirection
without reducing races.

**Deleted legacy path.** `sync/drift.rs` and `sync::drift` were removed after
both call sites migrated; `correction_for_drift` has no remaining callers.
`set_route_without_adapter` stays: the window between room creation and browser
attachment is still real, so removing it would break provider rooms.

**Verification.** Cross-adapter contract tests in `playback/runtime.rs`
(every source receives the canonical commands; unsupported verbs are reported
and never sent; repeated commands deliver once each; out-of-order answers
settle once; teardown drops pending answers and the next route works; a
recovered route clears its failure). Deterministic policy simulation in
`sync/policy.rs`. Local Perfect is re-run by the M2A integration binaries.

**Rollback.** Restore `correction_for_drift` from git history, pass
`(drift, position)` to `record_drift_observation`/`apply_drift_correction`, and
inline the two hooks back into `AppShell.tsx`. No wire, schema or protocol
change; the snapshot only gains a nullable `playback.limitation`.

## M5B — delivered (2026-12-10): authorized subscription sync

**The session is per participant, always.** Netflix, Prime Video and JioHotstar
are driven through the same `RoomPlayback` contract as everything else, and the
thing being synchronized is a *plan*, never a *stream*: each device plays from
its own app-owned Chrome profile with its own sign-in, and only
`ProviderSelection` (provider, content id, canonical URL, title, public player
evidence) crosses the wire. That struct has no field for a cookie, token,
account or browser state, and `deny_unknown_fields` makes an added one a hard
error rather than a silent leak. There is no capture, no retransmission and no
DRM handling anywhere in the provider path; `ProviderShared` stays `false` with
its reason, so the capture experiment cannot be reached by accident.

**Affirmation of authority.** The Rust coordinator remains the only sync brain.
The host decides; guests report. `manual_sync` is the host's explicit way to
stop commanding the provider player without tearing the room down, and it is
part of the room's authoritative state, not a local preference:

* the mode travels with the `ProviderSelection` server event
  (`manual_sync`, `serde(default)`), so a guest that joins or reconnects learns
  it from the host, and an older host means "fully automatic", the safe
  direction;
* toggling it re-broadcasts the current selection, so an already-connected
  guest updates immediately instead of at the next content change;
* the guest never reads the flag from its own state to decide anything about the
  host. (Before this, the receive path rebuilt the descriptor with the guest's
  own local flag, so a host toggle never arrived.)

**Content identity, not position identity.** `providers/sync.rs` compares the
provider's content id and title; a mismatch surfaces as
`ProviderRuntimeError::ContentReplaced` / `MP-PROVIDER-008` and stops the room
instead of drift-correcting two different titles. A YouTube player whose
timeline differs but whose 11-character id matches is an advertisement or a
moving live window, not another film.

**Refusal is a state, not an error string.** A title the participant's own
account or region cannot play is `ProviderReadiness::AccessRestricted`
(`MP-PROVIDER-009`), produced by a per-adapter probe that reads the provider's
own error surface and normalizes it to `region` / `entitlement` / no answer.
Sign-in outranks a restriction (it is more actionable), real playback outranks
both, and an unknown or failed probe is never a restriction — an adapter bug
cannot block a title that plays fine.

**Roles at the boundary.** `snapshot_from_state` uppercases every role. The
TypeScript layer gates host-only controls on `"HOST"` and the call session on
`"GUEST"`; the runtime keeps `"Host"`/`"Guest"` internally, and until M5B the
translation was missing, so every host-only provider control (including the
manual-sync switch) was unreachable in a real session while the source-contract
fixtures, which hard-coded `"HOST"`, kept the suite green.

**Compatibility.** No `SELECTION_VERSION` bump: the new field is
`serde(default)` on an event whose payload already tolerates unknown keys, so a
mixed-version pair degrades to "host controls, guest reports" instead of
refusing to sync. The selection payload itself is unchanged.

**Verification.** `providers::` 122 passed / 0 failed, including
`access_restriction_is_its_own_readiness_state`,
`every_provider_has_an_access_probe`,
`guest_learns_the_hosts_manual_sync_mode_from_the_room_event`,
`snapshot_uppercases_roles_for_the_ui_boundary`, and
`content_replacement_is_detected_by_id_or_title`. The full library suite and the
frontend suite are the gate. Live two-account Netflix/Prime/Hotstar runs remain
`BLOCKED` and are recorded as such in `PROVIDER_VERIFICATION_CHECKLIST.md`.

**Rollback.** Drop `manual_sync` from the server event and the re-broadcast in
`set_provider_manual_sync`; revert `access_restriction` probes and the
`AccessRestricted` variant; restore `role.clone()` in the snapshot. Each is
independent and none touches the database or the wire version.
