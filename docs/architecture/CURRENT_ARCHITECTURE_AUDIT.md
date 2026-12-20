# Current architecture audit — Movie Party A0 / prompt #09

Baseline: local `main` **`0cbb58d0dfc65ffe6df3a0abd3be4cb2cb66ae29`**, tree
`1c789c914c644fa0b635a020e17271beed356165` (through prompt #08).
A0 is an investigation, not a release approval. No source, configuration,
dependency, workflow, package, live account or installed app was changed.
No future prompt was started. The owner will push the local history at the end.

## Evidence and scope

- **Confirmed** = a directly inspected current production path or passing
  functional assertion, with the evidence type specified. A confirmed source
  finding need not be reproduced as a visible fault.
- **Probable** = a source-based operational consequence with no observed
  occurrence yet. **Design debt** = an existing boundary or maintenance cost,
  not necessarily a defect. **Unverified** = no sufficient evidence for the claim.
- Scope used the original #09, Library lines 682–768. Runtime paths were
  reconstructed from the shipped entry points and their main state transitions;
  a static inventory covered 127 Rust source files and 122 production frontend
  JS/TS modules and enumerated 182 registered commands. Names and graph
  extraction do not prove every OS path, callback ordering or dependency
  reachability. See [Dependency map](DEPENDENCY_MAP.md).
- No offensive tests, exploitation, protected-media access, browser launch,
  provider account, personal profile, credentials, camera/microphone use or
  Keychain access were undertaken. No live Tailscale session, phones, installed
  browsers/WebViews, Windows runner or hosted CI were exercised.

## Actual implementation

```text
macOS/Windows app open, cold argv, OS URL, second instance
             |
 Tauri run/setup ── PendingDeepLinks ── invite review in AppShellContent
   | DB + identity metadata | scheduler + friend exchange listener
   | configure native surface, playback-advanced, managed browser operations
   |
 React main/App -> AppShell -> screen views and one CinemaView
                         |-> useRoomCall / persistent RoomCallAudio -> peer WebRTC
                         |-> YoutubeRuntime -> app-owned loopback iframe bridge
                         |
                   Tauri IPC / pushed AppSnapshot
                         |
        Rust AppRuntime / RuntimeInner.state (room, state, owned handles)
      +------------------+-------------------+------------------------+
      | LocalSyncCoordinator + sync modules  | SQLite/storage        |
      | canonical commands, roster, clocks   | private phone HTTP   |
      +------------------+-------------------+-------> own mobile web |
                         |                 runtime state projection   |
              RoomPlayback (PlaybackSession + adapter)               |
               | native           | remote route                      |
         libmpv / OS surface   provider prep and observation          |
              |                | managed Chrome for generic/provider |
      host local / guest       | official YouTube bridge             |
      loopback range           + companion / Safari route             |
              |                  (desktop bridge, narrow capability)  |
      authenticated QUIC / configured Tailscale -> other runtime
      connects seats, distributes events and streams owned local chunks

 App-side provider discovery/selection: official metadata may describe offers;
 the observed eligible player on each seat, not a catalogue row, decides readiness.
```

Important distinctions: a route descriptor is not an open player; the Rust
coordinator is not the adapter/session; transport acceptance is not observed
command application; peer/phone permission is not host authority. Native video
is a platform surface attached to the React cinema, not a second React player.
The companion app and phone page are optional control surfaces and are not
alternate room coordinators.

## Actual workflow traces

Paths abbreviated here: **RT** = `src-tauri/src/app_runtime.rs`;
**IPC** = `src-tauri/src/lib.rs`; **Shell** = `src/components/AppShell.tsx`;
**runtime modules** = `src-tauri/src/app_runtime/`. The third column describes
the await/commit/receipt boundary; the last describes teardown or a failure
outcome, not unverified success.

| Workflow | User entry → selected actual source | Async / state owner / acknowledgment | Exit or failure |
|---|---|---|---|
| Startup and first launch | `src/main.tsx` → `app/App.tsx` → Shell; IPC `run/setup`; RT `init_db_at`; `FirstRunView` and onboarding commands | Native setup opens/migrates SQLite, restores device identity, installs process-lived workers and feeds cold argv/opened URLs into the native queue. UI subscribes before its initial snapshot read; first-run/setup routing owns prerequisites and Shell tracks local display routes. | A plain web preview does not mount the desktop shell. DB refusal is surfaced; frontend unmount unsubscribes. Prerequisite status isn't proof a peer can connect. |
| Friend invitation and deep link | `queue_opened_invite` → `deep_link_queue` → `useNativeInvites` / Shell `openJoinWithInvite`; `friendship.rs` preview/accept/retry | Native pushes one bounded queue projection; explicit review determines friend vs room. Preview does not accept. Acceptance uses the friend exchange and durable trust repository, including pending reciprocal delivery; native acknowledgment follows the UI decision. | Failed navigation leaves the invite in the queue; decline, expiry, reciprocal retry, unreachable device and pending acceptance remain distinguishable. Switching an active room preflights rather than treating a click as app-level consent to abandon it. |
| Local movie room creation | `CreatePartyView` → Shell `runOwnedCreate` → IPC `create_owned_party` → `creation_tx.rs::create_owned_local` / RT `create_local_party_checked` | Source inspection and staging precede publishing host resources; Tailscale/address, QUIC listener and source ownership are decided in Rust. The UI waits for prepared Lobby then `complete_owned_party` for the same request id. | Cancel/finally affect only that request; a failed source does not create a usable invitation; completed room teardown is separate. |
| Direct / generic link room | Same Shell entry with `PartyCreationRequest::Link`; IPC builds the current managed browser launch; RT `create_owned_generic`, `install_generic_link_locked` and generic-source IPC | Managed Chrome session is process-owned by the desktop. Link/title start is staged; eligible element selection publishes a versioned host source, with observer/command receipts across `GenericWeb`. Guest independently opens/confirms a compatible source. **This is not native direct URL decoding or a compatible in-app website renderer.** | Wrong/missing element or an unready browser is not playable; stale selection/cancel loses authority and only the owned resources are released. The future explicitly selected fallback is not implemented by #09. |
| YouTube room | Provider selection + Shell `YoutubeRuntime` → `youtube_driver`, `youtube_attach`, `youtube_event` (runtime module `youtube.rs`) | App-owned loopback bridge and embed lease, selected content generation and observed player events determine readiness and command completion. Coordinator stays in Rust. Adapter command handling differs from browser prep; no valid initial observation is not Ready. | Detach and replacement retire leases. Unsupported/refused embed is a genuine failure. Managed transport exists as compatibility, not evidence every video can play or has physical browser support. |
| Subscription provider selection / authentication | `StreamingPartySetup`/discovery and chooser → IPC `open_provider_browser` / `prepare_provider_content` → `provider_chooser.rs` and `provider_room.rs` | Operator uses genuine provider login in its route; metadata identifies offers, not access. Rust tracks content revision, source/episode observation, pause and guest acknowledgments. Managed Chromium uses an app-owned session; alternative existing-browser routes depend on companion and selection. Guest provider worker can launch a managed route after joining. | Login/gesture/access/region or unavailable/incorrect media does not prove playback. Managed browser closure and expired observations retract readiness; existing preparation is not an official in-app subscription integration. |
| Guest join and readiness | `JoinPartyView` → IPC `join_party` → RT `join_party` / `apply_host_event` / `apply_peer_event_from_session` → roster + `sync/local.rs` | Guest completes transport and host checks, installs current client/role and starts recovery/watch/selection as appropriate. Host observes authenticated seat and real readiness by source: buffer/player or confirmed selection; Ready event is separate from connection. | Stale peer/connection/generation does not own the new seat; guest can remain connected but not Ready. Explicit leave/room close retires old workers. |
| Play, pause, seek and drift | `CinemaControls` → IPC play/pause/seek → RT `host_play`, `host_pause`, `host_seek`; `on_guest_*_ready`, drift/position machinery and `dispatch_player_command` | Host canonical command, guest readiness/ACK, host-monotonic position and media identity feed `RoomPlayback::dispatch`. The adapter execution/observation is separate; remotes finish asynchronously and absolute room authority stays in the host. Drift corrections use the native wrapper or supported provider report path. | No adapter/unsupported action, buffering, refusal, timeout or stale generation isn't a success. The non-companion `finish_next` loss of normalized settlement is a source-confirmed gap (A0-01). |
| Local transfer / sparse playback | RT guest media fetch → `guest_media_tx`, `media/transfer`, `media/cache`, `media/stream/range_server` → actual native libmpv player | Manifest/source identity binds guest claim, sparse cache and demand worker; real chunks arrive over QUIC as the loopback range server requests them. The player observes ready/buffer independently of allocated bytes. M33A stage validates before publishing only the matching worker/player. | Dropped stage aborts its worker, closes owned range handle and removes its scratch; verified bytes may be retained per policy. Sparse-original rollback can require explicit canonical retry. |
| Rendition and episode transition | RT `prepare_rendition`/`apply_rendition` → `rendition_switch.rs`; `social.rs::advance_episode` / EOF auto-advance | Encode/preflight/stage under the exact source/switch claim. Host arms acknowledgments before canonical commit; each seat verifies before resume. Episode state uses host identity, exact ordinal/content and reused room lifetime. Old verdict echo regressions from #07 are covered. | Abort/retry retains old live resources if safe, cannot overwrite an unrelated newer playhead, and unresolved seats/recovery remain explicit. Real #07 rendition/episode evidence is historical, not a fresh A0 end-to-end run. |
| Video call initialization and renegotiation | Shell `useRoomCall` + `RoomCallAudio` → `peerMesh.ts` / `webrtc.ts` → IPC `submit_call_signal` + runtime generation | A single room lease reconciles seated peers from snapshots, routes per-peer offers/answers, observes media settings/capture results and keeps one opt-in local stream across routes. Runtime signals are not movie sync. | Abort late acquisitions, remove retired sends/peer elements, stop local tracks on explicit off, Privacy/last peer/exit. No solo hardware acquisition. Actual hardware, audio and pair negotiation were not exercised in A0. |
| Chat and reactions | `useRoomChat`, `roomChat.ts`, Cinema overlays; IPC `send_chat_message`, `send_reaction`; RT and authenticated QUIC | Local pending chat send is not confirmation; same-room host relay/dedup, guest reply, confirmed snapshot and UI ordering place a message once. Reactions use rate/bounded history; display is not playback authority. | Room change retires pending UI; refused or uncertain sends do not become a second local insert. Hidden social display is independent of data policy. |
| Ghost and Privacy | `CinemaControls` More, `CinemaView::setSocialMode`, scoped keys and exit → RT `set_ghost_mode_for_session` / `set_privacy_mode_for_session` | Ghost controls this device's visible social state, not capture. Privacy stops local capture before the acknowledgment and fences old device callbacks. Runtime snapshot confirms mode; explicit re-enable only. | Leaving Privacy does not auto-enable capture; prior Ghost behavior remains independent. Cinema mode exits and carried Lobby/Ready exit affordance stay available. |
| Phone pair, revoke and commands | `MobileCompanionSettings` → native `mobile_*` → `app_runtime/mobile.rs` serving the shipped HTML/CSS/JS | Explicit Start binds the private listener, code/expiry and per-device permission; phone renders state. Authenticate/reserve by request, room and grant; dispatch through runtime and recheck at effect/response; return actual outcome/projected state. | Turn Off joins the owned listener; revoke/narrow blocks a stale request according to actual grant. The phone does not decode movies. Supported real mobile pairing remains unverified. |
| Host or guest disconnect/reconnect | QUIC event/heartbeat → RT `spawn_guest_heartbeat`, `spawn_reconnect_worker`, `reconnect_guest_transport` | Liveness separates peer seat availability from app exit. Guest retry is capped; reauthenticates the invite endpoint, replaces client only for the currently owned room, reacquires canonical source/readiness. Host decides playback recovery. | Timeout yields paused/reconnecting or terminal error; no automatic new host after process crash. A permanent advertised-IP change is not proven to recover from existing credentials alone. |
| Leave, end party, app exit | Shell confirm/retention → IPC `leave_party` → RT `leave_party_if_current`; IPC `run` exit handler | Runtime records interrupted media, detaches adapter, notifies seats if host, aborts owned workers and shuts route/socket/cache; managed player/browser disposal is deferred outside core lock. Tauri exit explicitly closes owned browser process. | Old results cannot re-seat an abandoned room; retained guest cache remains subject to preference. Graceful and abrupt process/OS shutdown are distinct; not a verified multi-platform cleanup claim. |
| Continue Watching | Home Shell `resumeCandidate` → `continue_watching.rs`, SQLite, `provider_resume_candidate` and source-specific creation | Read durable prior position/source; local resume re-prepares existing file; provider restores vetted exact identity and requires selected observation/seek; ordinary link uses current generic flow where allowed. AppShell fences superseded frontend navigation. | Missing/moved local source or unavailable provider refuses; ambiguous or private streaming links are not silently reopened to replay an old credential. |

## Source-backed debt and discrepancies

- **A0-01, confirmed ordinary correctness defect:** `provider_playback.rs::complete_provider_report`
  calls `RoomPlayback::finish_next` for non-companion results. That method
  removes one pending envelope before `finish(id)` searches for it again.
  The normalized adapter outcome cannot settle through that call even when
  the higher-level provider room state progresses. Scope: normalized
  diagnostics/settlement, not a claim all playback currently fails.
- **A0-02, confirmed product gap:** `create_owned_party`'s Link arm launches
  managed Chrome; `provider_room::open_guest_provider_if_needed` also may
  launch the managed route upon host selection. They do not satisfy
  #08's actual in-app/direct and explicit-only fallback goal. The
  `GenericWeb` label is an adapter kind, not a rendering location.
- **A0-03/A0-04, confirmed lock exposures; latent delay unmeasured:**
  `attach_native_video_surface` holds runtime state while taking the live
  player lock and doing native attach. `snapshot_from_state` reads pending
  schedule information via the SQLite connection under state; room leave
  also reads retention and saves interrupted-view metadata while state
  is held. Normal native/disk work can serialize unrelated commands. This
  audit did not reproduce a deadlock or attribute #07 attach timing to it;
  #07's timing harness constructed the player directly.
- **A0-05, design debt:** `AdapterRegistry` is a descriptor/catalog plus a
  generic registry type referenced in its tests and exports; the runtime
  owns `RoomPlayback` directly. `set_route_without_adapter` and
  `PlaybackView::from_runtime` are live compatibility paths. Provider
  readiness, `SyncSnapshot`, room state and normalized playback view
  intentionally overlap but have differing meanings; don't delete
  projections or wire a second registry before mapping actual call sites.
- **A0-06/A0-07, gaps not proof of failure:** targeted playback command flows
  normalize canonical play/pause/seek; native attach, presentation and staged
  preflight legitimately use the lower player object. No second runtime sync
  authority was found by this mapping. Copied snapshot rings are bounded in
  several critical paths, but fairness under concurrent polling and provider/
  native cleanup is not proven. No frontend static value-import SCC was
  detected in the measured graph; logical coupling across IPC remains.
- **A0-08/A0-09, corrections to older architecture notes:** Cinema no longer
  owns the call mesh; `AppShell/useRoomCall` does. The selected companion can
  have a command/ack path; old “report-only” language no longer describes
  all paths. Safari scaffold/IPC routing does not prove a signed packaged
  integration. Scope and per-route states are in the
  [failure register](FAILURE_MODE_REGISTER.md), not silently promoted.
- **A0-24, confirmed documentation discrepancy:** the older blanket rule
  against React network access does not describe the fixed metadata request
  path in `src/home/tmdbFeed.ts` and permitted TMDB connect policy in
  `src-tauri/tauri.conf.json`. Metadata is a narrow discovery dependency, not
  access to room networking, credentials or provider entitlement.

## Baseline and result

Mac Apple Silicon / T7; Rust 1.98.0, Node 26.7.0, pnpm 11.10.0.
`pnpm install --offline --frozen-lockfile`, `pnpm lint`,
`pnpm test --maxWorkers=1` (**860 passed in 75 files**) and
`pnpm exec tsc --noEmit` passed. `cargo fmt --all --check` passed.
With local offline locked Cargo and one job, selected library suites passed:
`playback::session` 9, `playback::runtime` 16, `playback::registry` 5,
`sync::` 85, `m33b_` 3. The exact positive `test_host_guest_wiring`
passed on actual loopback QUIC with synthetic media, and
`bundled_libmpv_plays_pauses_seeks_real_video` passed on bundled headless
macOS libmpv with the committed owned fixture. **120 selected Rust passes**;
filtered tests are not passes or failures. No full workspace, browser, hosted,
Windows, provider, full timing/soak or physical-device run was claimed in A0.

The four deliverables are this audit, [Target](TARGET_ARCHITECTURE.md),
[Dependencies](DEPENDENCY_MAP.md), and [Failure register](FAILURE_MODE_REGISTER.md).
They recommend a staged sequence and why each change matters; none implements it.
The local commit SHA and checked tree belong in the indexed Downloads transcript,
not as a self-reference in this Git-tracked document.
