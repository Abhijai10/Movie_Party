# Dependency and ownership map — Movie Party A0

Read-only map at local `0cbb58d0dfc65ffe6df3a0abd3be4cb2cb66ae29`.
The [current audit](CURRENT_ARCHITECTURE_AUDIT.md) gives workflow transitions;
the [failure register](FAILURE_MODE_REGISTER.md) distinguishes facts from
operational hypotheses. This map describes dependencies that exist, not a
proposal to delete, replace or run any module.

## Repository and platform entry points

| Entry / module family | Context | Starts and is owned by | Owned resources / stop | Interfaces, inward dependencies and error direction |
|---|---|---|---|---|
| `src-tauri/src/main.rs` → `lib.rs::run`, single-instance, deep link, app lifecycle | Rust/Tauri app process | OS application bootstrap; setup is the top-level composition root | AppRuntime, pending links, native video state, playback-advanced state, browser operation gate; run exit closes managed browser with bounded fallback; process exits other process-lifetime owners | Tauri command registry, OS open events, runtime snapshots. Build failure to stderr; command failures into typed Result / snapshot error; no app boot declared without Tauri. |
| `src/main.tsx`, `src/app`, `Shell`, `views`, `home`, `overlays`, `components`, `config`, assets/CSS | Main React WebView | Tauri main window loads index and React; AppShell arbitrates local screen state against runtime snapshot | App tree, screen-intent fences, dialogs, native surface target, motion state, timers/hooks; clean up on unmount/route loss. App-level call/audio and YouTube survive appropriate views. | Depend on `backend` wrappers and presentation projections. UI may request, not prove transport or grant host power; visible error boundary, boot or command notices. |
| `src/backend`, `hooks/useAppSnapshot`, `src/sync`, `src/playback`, `src/types` | TypeScript IPC client and projections | React AppShell subscribes/reads once; views invoke the bridge | One process-revision watermark in live hook; event registration, per-screen intents, local derived playback/personalization. Command and event status leave by same ordered ingest. | `backend/appRuntime.ts` type/command surface; IPC converts typed errors. No direct SQLite, QUIC, native decoder or consensus access. Fixed metadata feed requests are the narrow UI network dependency, not room authority. TS sync projections aren't a second authority. |
| `app_runtime.rs` + `app_runtime/*` | Rust per-process orchestration | Tauri manages one AppRuntime → shared RuntimeInner | Mutable AppRuntimeState and independently gated transaction/session handles. Creates and cancels room operations, emits snapshots, owns active host/client, renderer and background worker references. | UI commands, mobile normalized actions, friend/QUIC callbacks and provider observations converge here. Depends downward on playback, sync, media, network, storage and scoped submodules. Errors return to callers, emit refusal/status, or affect ready state, not a guaranteed peer result. |
| `sync/{clock,consensus,local,policy,state_machine}`, `room`, `protocol`, `app_runtime/roster` | Rust host authority and peer projection | AppRuntime opens canonical room/transport; associates local and remote seats | Per-room LocalSyncCoordinator, monotonic anchors, consensus/ready state, outbound canonical event/receipt association. Discard/replace on room teardown or role/source change. | Command decisions → runtime adapter and owner-only peer fields; runtime-supplied clocks/observations → coordinator. Protocol and invite validators don't depend on React or embedded sites. `sync/simulator` is deterministic evidence, not a live authority. |
| `playback/{contract,adapter,session,runtime,registry,view}` | Rust execution/normalization | Runtime installs native or remote route; per-room `RoomPlayback` owns one session/backend | Capabilities, command ids and generations, pending outcomes/events. Route retirement clears pending state; native/presentation handle may exist separately while staged. | Traits/events deliver accepted, applied, unsupported, superseded, refused or timeout; does not decide room clock. Registry descriptors/exports do not mean the registry object owns production player state. |
| `playback/{commands,advanced,measure,pip,subtitles,rendition}`, `media/{quality,encode,transcode}`, `encode` | Rust desktop preferences / measurement / local renditions | Tauri advanced state + active room/explicit encode request | Preferences and samples, derived tiers, encode job and staged candidate file; cancellation/deadlines/withdrawal and ownership cleanup. The real encoder observes an authorized local input, not provider playback. | Observations and manual/adaptive intent enter current room/rendition transaction. Keep failure/refusal separate from fast-path “under test”; no duplicate clocks. |
| `media/{manifest,transfer,cache,stream,local_perfect,sharing,shared_stream}`, `guest_media_tx`, `rendition_switch` | Rust host/guest local-source IO | Host room owns manifest/served source; guest owned claim stages cache/worker/range/live player | Sparse cache, bitmap/progress and transfers on guest, range listener on loopback, served native source on host. Lease/Drop/shutdown release old task/range/scratch; persisted file retention is separate. | QUIC carries range-demanded media chunks of the expected source; decoder sees a local fixture-style path/loopback presentation; error surfaces missing/corrupt/incomplete media or scoped retry. |
| `media/player/*`, native video surface state | Rust + OS layer, libmpv dependency | Tauri creates the surface holder; Cinema view requests attach/resize/detach; player installed by owned source preparation | Native host handles, live libmpv context and render/poll workers, remembered source and playhead. Resize presentation only; detach tears down native context; committed replacement/leave retires worker and old player. | Called from adapter for canonical transport actions and native/presentation functions for surface/track/volume setup; errors report player failure and do not synthesize readiness. |
| `network/{quic,tailscale,friend_channel,bandwidth,diagnostics}`, `tailscale_access`, `resilience` | Rust + configured Tailscale CLI/network and peer app | AppRuntime host/listener or guest join; scheduling/friend listener process setup; external Tailscale is not owned | QUIC host/server, authenticated guest/client and room liveness tasks; bounded readiness/heartbeat/reconnect. Distinguish app-owned socket/process from Tailscale daemon. | Protocol validators, scoped room messages, chunk service, owner-specific reachability. Missing/offline path and expired sessions report state, never reconfigure an unrequested network. |
| `friends`, `app_runtime/friendship`, `deep_link_queue`, `src/invites`, `src/onboarding`, `app_runtime/onboarding`, `onboarding` | OS link intent, TS review and Rust exchange | Tauri native URL ingress and startup process listener; UI invokes explicit acceptance/setup actions | Bounded pending/recent native link queue, signed invitation identity and durable trust/acceptance rows; process-lived friend exchange listener; per-screen polling/intents released on route loss. | Native main-window queue gate and review commands lead to runtime plus storage and configured transport. Invalid, declined, expired and pending reciprocal states are distinct. |
| `providers/{mod,content,selection,sync,playback,generic,generic_source}`, `provider_chooser` / `provider_room` / `provider_playback`, `src/providers` | Rust setup, React discovery, local or remote provider renderer surfaces | Explicit intent/route from UI or current managed guest behavior; room sets source descriptor | Selected title/episode, observation context, browser/tab/session and guest ACK watch tasks, ephemeral metadata discovery. Dropped app route or eventual session choice retires the watch; documented consent boundaries stay intact. | Picker and metadata against fixed service endpoints are not authorization; descriptor → selection observation → ready ACK → canonical operation. Live route conditions affect verdict, no fabricated success. |
| `providers/chrome`, `process.rs`, browser preference runtime | Rust owned external browser/process integration | Tauri installs launcher closure and browser-operation gate; chooser/room explicitly or historically implicitly uses it | Child process/tree, app-isolated managed profile/session, latest selected observation and owned watcher. Runtime moves closure/launch outside state when implemented; drop/shutdown scope is managed resources, not owner's ordinary browser. | Browser observations translated to source/command results. Helper prefs are route choices only. Actual provider eligibility and installed compatibility remain platform-specific. |
| `providers/youtube`, `app_runtime/youtube.rs`, `src/youtube` | Tauri child iframe controlled by app + official embed | AppShell installs `YoutubeRuntime`; Rust grants attachment for active selected identity | App-owned loopback iframe lease/bridge and frontend owner, observers/heartbeat, pending commands; `youtube_detach`, lost heartbeat, route replacement and unmount retire lease. | Production frontend checks same owned iframe sender/origin and backend lifecycle/context. Real device/browser behavior requires separate evidence; errors go through playback report/UI. |
| `companion-host`, `companion/{host,stdio}`, `app_runtime/companion`, `extension`, `safari` | Native helper, browser extension worker/popup, desktop bridge and Safari scaffolding | User-selectable companion setup; browser launches registered host/helper when permitted | Owned desktop loopback bridge/pairing/link state; browser's opted-in tab observations and bounded command settlement; unlink/stop/disconnect/lease loss retire authority. Safari containing-app source is not a signed installation. | Native messaging boundary, capability and selected document/source identifiers; supported control/report only. IPC code and manifest do not prove a viable live platform. No ability to grant room truth. |
| `mobile/{mod,http}`, `app_runtime/mobile`, `src-tauri/mobile-web`, `src/mobile` / settings | Rust private HTTP listener plus phone browser | Desktop Phone remote Start binds own address; user pairs and grants specific controls | Owned listener, bounded connection workers/queue, short-lived pairing code, device-grant epochs and bounded request cache, browser theme/paired local state. Desktop Stop joins listener; revoke/narrow invalidates effect authority. | Bundled assets, `/api/pair`, `/api/state`, `/api/command`; private host/origin and device authorization separated from ordinary room commands; projected data only, no movie bytes or host reassignment. |
| `call`, `src/call`, `RoomCallAudio`, `overlays/CallTile`, `privacy` | Rust signaling policy + WebRTC in app WebView and peer | Shell's room-call hook authorizes lifespan; explicit user media selection only | One local opt-in capture, peer connections/senders and audio sinks, per-room/signal ownership. Abort, replace/close on lease change, last seat, permission withdrawal or Privacy; Ghost only hides local visuals. | Rust validates member/gen/scoped signaling, WebRTC reports real track/connection states; no provider engine dependency. A room connection is not proof microphone or camera works. |
| `chat`, `src/chat`, `social`, `app_runtime/social`, `watchlist`, `continue_watching`, scheduling and `src/social` | Rust room/app data + TS presentation | App/room starts feature; scheduling/preload and notifications installed at app setup; view opens current projection | Bounded chat/reaction rings and UI bubbles, durable permitted history/preferences/playlists/schedules, cancellable preload and episode tasks. End/replacement retires room; durable rows remain local. | Host/chat ACK and declarative peer batches, public/selected source id before resume, SQLite-backed schedule state, room ownership checks. These features do not render or decide playback independently. |
| `storage/{sqlite,search,social}`, `identity`, `secure`, `notifications`, `telemetry`, `capture` | Rust local persistence and OS adapters | Runtime init DB, explicit opt-in operations, platform-backed adapters selected by build/OS | WAL/foreign-key SQLite connection, versioned atomic migration steps, metadata, own device identity storage boundary, local notifications/telemetry; capture is a limited diagnostic/feature state, not generalized streaming. Dispose process-owned resources on exit/drop; unavailable operations don't create substitutes. | Durable I/O is below UI/runtime; system key storage is accessed only by app identity implementation, not provider accounts. No claims about actual OS credentials or hardware capture were evaluated. |

Production Rust namespace inventory: `main, lib, app_runtime, call, capture,
chat, companion, continue_watching, deep_link_queue, encode, friends,
identity, media, mobile, network, notifications, onboarding, playback,
privacy, process, protocol, providers, resilience, room, scheduling, secure,
social, storage, sync, tailscale_access, telemetry, watchlist`. This includes
inline tests inside production files; it is not a count of compiled feature
variants. Frontend includes provisioning, release/diagnostics presentation and
shared styles/assets; standalone `src/test-ui` routes are fixtures, not
product entry points. Platform-specific manifests, Safari Swift scaffold,
companion executable and Rust-bundled mobile assets were treated separately.

## Control, data and lifecycle dependencies

| Path | Actual direction / authority | Resource life and failure implication |
|---|---|---|
| AppShell UI → `backend/appRuntime.ts` → `lib.rs::run` command registration | 182 registered commands:  advanced playback/streams; app metadata/prereqs; navigation/invites; room/source/playback; chat and calls; browser choice/setup/provider observation; companion; phone; friends/onboarding/Tailscale; schedule/social/library/retention. Read-only adapters and mutating commands aren't the same trust tier. | Commands/events share a process revision in the main AppShell hook, but scoped asynchronous requests still need an operation identity. `useAppSnapshot` doesn't merge separate independently mutable results by topic. |
| Runtime → Rust sync → playback execution → observed state → projection | Host grants canonical clock and allowed room operations. `RoomPlayback` holds a local adapter, shared native player and adapter-specific fallback/transport. | On callback the remote route checks a command and generation; room-level source/episode data is checked separately. Adapter and provider readiness, internal clock and React snapshot use different lifetimes; deleting one because it has a similar name is unsafe. |
| Local File → manifest/source → host QUIC stream → guest sparse cache → loopback range → libmpv | The file is owned/consented on host; guest receipts are tied to exact source identity; tauri's native layer presents decoded frames. | No CDN/server path. On route replace discard exact stage or retire handles; retained cache is separate durable content from part-room transfer. |
| Companion / provider / YouTube observations → runtime | Readiness/command capability comes from observed selected source; destination resolver and embed sessions don't grant transport authorization. Phone's own projection is never a provider page. | Generation/source checks must span browser, observer and adapter callback; late event/refusal doesn't mean current room changed. Stale projection/false Ready is a product concern, grounded in separate evidence. |
| DB/identity and native IPC | Main shell can request app operations but Rust owns room/session/identity authorization. Own device secret storage and provider account boundary are separate. Phone and companion have narrower adapters. | Device migration/DB/refusal does not imply adopting another device identity or changing an account. Local logs remain diagnostics, not clipboard/session dumps. |

### Locks, scheduling and bounds (observed, not a global order proof)

- Confirmed edges: runtime `state` → native player mutex in
  `attach_native_video_surface` and `detach_native_video_surface`;
  `state` → player through `dispatch_player_command` /`sync_player_snapshot`;
  `state` → coordinator/provider authority in portions of
  `complete_provider_report`; `state` → SQLite connection for pending
  schedule projection and in portions of leave/retention. Distinguish
  structural serialization from a measured duration or deadlock.
- The mobile commit gate protects authorization against competing mobile
  commits. Its source documents gate → runtime state and explicitly does not
  acquire that gate during desktop leave; the effect rechecks the current
  room. Rendition and guest-media transaction gates serialize specific
  operations, not the whole process. `guest_media_tx` uses generation,
  connection/source context and RAII to stage before installing handles.
- Managed browser setup holds a dedicated `ChromeOperations` lock, and
  background launch/CDP observation can take the owned session out, work
  outside the runtime mutex, and reinsert only for the current generation.
  Do not infer a reverse lock order from this one path or claim every
  production call site follows it. No lock trace or timing study ran in A0.
- Bounded examples: `PendingDeepLinks` (16 pending, 32 recent); contracted
  pending play outcomes (32), `RoomPlayback` recorded events (64) and
  `PlaybackSession` default event cap (256); finite guest reconnect backoff;
  bounded mobile worker queue/request records and chat/reaction history. Note
  retention and wait policy, not merely capacity: eviction and terminal
  result must still make sense for the current command. Phone/browser
  pollers, peer heartbeat, provider selection, player/render event and
  scheduler workers have separate owners; an indefinite process helper is
  not evidence of unbounded queue memory. Projected vectors still have copy
  costs; there is no fresh resource measurement in this audit.
- Lifetimes differ: app owns scheduler, invitation listener, persisted DB and
  browser setup state; room teardown aborts current media/network/watchers;
  frontend hook lease quits on scope loss; phone/companion start/stop governs
  its own listener. The documented one-hour parked friend listener owner
  does not visibly monitor for address changes while a bind is working.

### Inventory method and what not to infer

At baseline a read-only TypeScript AST walk of 122 non-test/non-fixture
frontend JS/TS files found 249 resolved local static value-import/re-export
edges (excluded 56 type-only declarations). No cyclic strongly connected
component in that graph; the three unresolved imports were already-existing
logo/style asset references. `backend/appRuntime.ts` has 31 direct
value-importers, `CinemaButton` 22, and `SilkBackground` 13. This identifies
where a contract move scales, not where every import is undesirable. Dynamic
loads, native/IPC callbacks, TS/CSS asset loading, Rust nested feature
conditions and logical bidirectional calls are outside that graph.

`app_runtime.rs` is 20,903 physical lines including tests; `lib.rs` 2,556,
`AppShell.tsx` 1,553, `backend/appRuntime.ts` 2,656. The architectural
cost is evidenced by shared state between disk/transport/native operations,
duplicated projections, and the 31 UI imports across a central IPC bridge,
not by the line count alone. No package removal is justified by a text search:
platform-gated features, build scripts, resource imports and Rust re-exports
need positive reachability evidence. `AdapterRegistry` constructor had only
in-repo fixture use in the surveyed tree; `pending_operations` had declaration,
initialization and clears but no producer in the surveyed runtime file.
Treat both as design debt pending focused disposition, not production purge.
