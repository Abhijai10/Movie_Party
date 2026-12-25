# Architecture overview

## M40B packaging boundary
0.9.13 staged artifact identity is the exact build SHA and protocol 1.0, compiled into the desktop. Ordinary macOS runtime has an explicit sibling/system-only native dependency closure and verifies it *before* the application resource seal. Package extraction repeats real closure, embedded identity, phone assets and code signature checks. Windows stages an explicit official LGPL x64 payload and verifies extracted installer contents. Artifact directories are immutable; all GitHub workflows are staging-only read-only, with independent owner-held manifest authority and complete-set offline public gate. Remote arbitrary Web Cinema remains deferred; no additional player or remote embedded network authority. See [release engineering](M40B_RELEASE_ENGINEERING.md).

Movie Party is a Tauri 2 desktop application: a React/TypeScript UI, a Rust core
that owns every decision that matters, and SQLite for durable local state. There is
no backend service. Two installed copies talk to each other over a QUIC transport
on a Tailscale network.

```
┌──────────────────────────────┐        ┌──────────────────────────────┐
│ React UI (Vite, TS)          │        │ other device: same app       │
│  views, cinema overlay       │        │                              │
│         │ invoke/events      │        │                              │
│ ┌───────▼──────────────────┐ │        │                              │
│ │ Rust core (Tauri cmds)   │ │        │                              │
│ │  app_runtime  ─ room FSM │ │        │                              │
│ │  sync         ─ clock,   │ │        │                              │
│ │                 drift    │ │        │                              │
│ │  playback     ─ adapters │ │◄──────►│  QUIC over Tailscale         │
│ │  media        ─ transfer │ │        │                              │
│ │                 + cache  │ │        │                              │
│ │  providers    ─ Chrome / │ │        │                              │
│ │                 companion│ │        │                              │
│ │  storage      ─ SQLite   │ │        │                              │
│ └──────────────────────────┘ │        │                              │
└──────────────────────────────┘        └──────────────────────────────┘
```

## Layers and what owns what

| Layer | Owns | Must not do |
| --- | --- | --- |
| `src/` React | Rendering, local view state, user intent | Decide playback truth, hold secrets, talk to the network directly |
| `src-tauri/src/app_runtime` | Room lifecycle, host authority, command surface exposed to the UI | Decode media or contain provider-specific parsing |
| `sync` | Clock calibration, projected position, drift guard, consensus, hysteresis | Know which player it is driving |
| `playback` | One contract (`contract.rs`), one generation-scoped room session (`session.rs`, `runtime.rs`), adapters per player (`adapter.rs`) | Decide the room clock or let two paths issue the same command |
| `media` | Range server, chunk transfer, cache, libmpv handle | Encode policy about who may play |
| `providers` | Source identity, route discovery, readiness and capability enforcement | Speak to the UI directly or imply support from metadata |
| `companion` | Native-messaging bridge (`stdio`), manifest/auth, extension protocol | Hold provider credentials or widen access |
| `storage` | SQLite schema, migrations, retention | Be called from the UI without a command |

The rule that keeps the design coherent: the **Rust core is the single
synchronization authority**. The UI renders state it is given. Adapters report facts
and accept commands; they never invent a position. Where a player cannot do
something (rate, seekable ranges, capture), the contract says `Unsupported` rather
than simulating it.


## Revised cinema direction (prompt #08)

This is the current product direction. It supersedes earlier decisions to
make browser playback the primary cinema, not their evidence about what
actually worked. [The #08 decision and acceptance plan](P08_REVISED_MASTER_REPORT.md)
defines what is still unimplemented or unverified.

- **Prefer in-app playback when supported and authorized.** Preserve local
  libmpv and the supported in-app YouTube route while implementing authorized
  direct media and owner-permitted embeddable sites. Finish these routes before
  relying on subscription integration. An accepted URL or a successful
  metadata lookup is not proof of playable media.
- **One cinema, one authority.** The React cinema sends user intent and
  consumes snapshots. Rust's existing `AppRuntime` and `sync` own the room's
  authority, clock and canonical playback decisions. A room's
  `playback::RoomPlayback` runs these through a single `PlaybackAdapter` at a
  time per local generation. Engines decode, execute supported actions and
  report observed outcomes; an adapter or web view never owns consensus or a
  second clock. Source exchange stays generation- and identity-bound. A
  transport receipt is not proof that a pause, seek or load actually happened.
- **Keep room features independent of the player.** Membership, chat,
  reactions, and the #07 room-scoped call stay in the existing room/app
  lifecycle. A change of presentation keeps that room and its cinema controls;
  it does not create a second party, resurrect retired capture or imply a
  participant has a different title or episode. Ghost hides local social UI;
  Privacy also stops local camera and microphone until explicitly re-enabled.
- **External playback is opt-in compatibility.** Offer Chrome, Edge or Safari
  only where the chosen fallback is actually supported. Say explicitly that
  the movie is playing outside the app. Never auto-launch the owner's browser,
  use the owner's everyday profile or make an external launch appear to be
  in-app. Disallow or report unavailable when no lawful supported route exists.
- **Provider control and consent remain intact.** Use supported official
  integrations where available or the provider's own login in a permitted
  isolated session. Keep provider authentication inside that boundary; no
  provider passwords, cookies, authorization headers or DRM keys in Movie
  Party data, traffic or diagnostics. Embedded playback must be allowed by
  the service/content owner; do not circumvent its playback/DRM, origin,
  subscription or region restrictions.
- **Keep local-first infrastructure.** Keep Tauri, React, Rust, SQLite, QUIC,
  WebRTC, libmpv and Tailscale. Any future dependency replacement needs a
  measured, documented reason. No paid server, cloud backend, hosted relay or
  added TURN infrastructure. Continue using the external SSD workspace.

This is not a playback-route cutover. After A1, `store_launched_generic_link`
still installs a managed browser-backed `GenericWeb` route; that name does
not make it an embedded renderer. The existing host and guest browser
launch edges are an open product gap, not acceptance of automatic fallback.

## A1: runtime ownership and receipt boundaries

See [ADR-0010](architecture/adr/ADR-0010-room-playback-ownership.md) and
[the A1 implementation/acceptance report](A1_REPORT.md). Room creation,
membership, communications, persistence and background work retain their
domain owners. Canonical operations stay with the Rust synchronization
coordinator; the current adapter alone receives a generation-stamped
playback receipt. Browser lifecycle is transferred through an owned
provider-session interface, not copied into the chooser or scheduled room
worker. Playback capability derives from a real attached adapter; early
snapshots are unattached/loading, never playable because of a room label.

## M39: consolidated room/source ownership (actual and target)

The [M39 architecture and performance report](M39_ARCHITECTURAL_CONSOLIDATION.md)
contains the before/after and incremental target diagrams, production-path
inventory and exact local evidence. Create, join, deliberate local or remote
room end use one retirement boundary (`room_lifecycle.rs`). The current renderer
still has one RoomPlayback authority. Native local presentation/quality
observations bind their exact player (`media_owner.rs`), while periodic guest
work binds the authenticated client (`guest_workers.rs`). Explicit provider
preparation is preserved, not inherited from an old room. Neither call capture
nor periodic status measurements need to take a decoder mutex under the room
lock; the native poll consumes one coalesced listening-volume target. Clear
finite HLS remains a guarded native byte source, not arbitrary in-app web
navigation. The remaining synchronous native surface/command boundaries,
storage commit hotspots and unverified platform/product gates are documented,
not represented as a wider release approval.

## Group calls, rendition switching and the companion (M19C–M20B)

Three subsystems added after the two-person cinema share the same authority rule:

- **`src/call/peerMesh.ts`** (frontend) keeps one `RTCPeerConnection` and one remote
  stream per authorised member; the local microphone/camera is captured once and
  shared through per-peer senders. Offers, answers and ICE are addressed per peer id,
  duplicate and stale-generation messages are dropped, glare is resolved by the
  deterministic tie-break, and a failed pair is renegotiated without touching the
  others. Leaving closes every connection and stops every local track. Camera
  startup is gated on measured capacity (ADR-0008); voice is the baseline.
- **`src-tauri/src/playback/rendition.rs` + `app_runtime/rendition_switch.rs`** make
  a quality change one room transaction: prepare on every device, commit at the
  captured position, abort on refusal/timeout with the original session intact. The
  switch id is the dedupe key, so a late reply or a stale abort cannot move the
  wrong room. Adaptive quality stays opt-in, and samples are drained from the player
  loop rather than only while a settings panel is open.
- **`src-tauri/src/media/encode.rs`** drives the OS `avconvert` encoder as a
  supervised subprocess: consent, source fingerprint, safe output path (never the
  original), cancellation, timeout, disk quota, progress and an output that libmpv
  must decode before it is offered.

The phone companion is the same rule from the other side:
`src-tauri/mobile-web/app.js` is a control surface that only displays what the
authoritative runtime answers. Pairing creates a device credential with a capability
set; the page never receives media, invitation codes or desktop-private fields, and
revocation is enforced at the actual effect boundary. Protocol 2 orders locked
projections by desktop instance and monotonic revision and binds immutable tap-time
operation IDs to the device grant, room/role and relevant source. A typed matched
receipt is required before confirming an effect. The bounded receipt window cannot
evict a live admissible ID to accept a fresh one. Restarting the listener retires
prior intents without discarding durable device credentials. Global Watchlist
mutations deliberately do not inherit a room scope.

The host projects its versioned shared-control policy over the existing authenticated
join/heartbeat responses. Guest control requests must echo the current approved
revision and the already-established canonical source key; the host rechecks both
under the real operation lock. Absence of the additive fields on older peers means
host-only, not authority inferred from a previous grant. No extra server, network
listener or browser path is introduced.

## Boundaries

- **UI ↔ core**: Tauri commands in, serialised events out. Long-running work is
  cancellable and stamped with a generation so a late answer from an old room
  cannot overwrite the current one.
- **Core ↔ other device**: QUIC streams for control and media, authenticated with
  device identities; the host's commands are canonical.
- **Core ↔ external browser**: only a selected, supported compatibility route.
  The existing managed-browser or companion transport carries observations and
  allowed intent over its established boundaries. The transport authorizes
  nothing on its own and cannot supply an account or provider entitlement.
- **Core ↔ disk**: SQLite with explicit migrations; the database is never touched by
  the UI layer.

## Storage

One local SQLite database holds identity, preferences, friendships, pending
invitations, schedules, watchlist, continue-watching and permitted conversation
history. Migrations run in place on first launch after an upgrade and are refused
rather than half-applied. Room traffic stays on authorized peer transports.
Supported service integrations may make their own authorized requests without
copying provider authentication material into app storage, logs or peer traffic.

## Why this shape

- The cinema must not stutter because React re-rendered: timing lives in Rust.
- A room must survive a player that lies or dies: every adapter answers through one
  contract, so a broken provider is reported, not guessed at.
- The product must work for two people with no server and no bill: Tailscale
  provides reachability, QUIC provides transport, and there is nothing to host.

See `docs/architecture/adr/` for the decisions taken to get here, including
ADR-0006 (unified playback engine) and ADR-0005 (branch consolidation).

## Readiness is scoped; the playback coordinator still owns time
The player or provider adapter supplies media evidence. The authenticated connection sends the matching source and intent revision to the host; a current seat receives an acknowledgment, not authority over the clock. Group playback requires current eligible seats and receipts for the scheduled operation. Direct-link preparation rechecks its captured room, decoder attempt and playback operation before swapping the active decoder. See [synchronized playback correctness](M36A_PLAYBACK_CORRECTNESS.md).

## Guest movie cache persistence
The Local Perfect receiver stores a versioned, source-bound sparse cache. The OS lease, payload/digest/availability ordering, verified-on-read chunks, non-replacing stage promotion, legacy migration and existing demand-driven repair are described in [the cache durability contract](M36B_CACHE_DURABILITY.md). This does not add a downloader or modify the playback clock.

## Scoped playback and call ownership
A YouTube preview may retain a physical iframe across promotion while its logical selection changes. Driver changes, native attachments, commands and acknowledgments remain scoped to the initiating room and lease. The existing WebRTC mesh binds each pair to an exact physical connection, negotiates lanes before capture, and reports a device active only after an actual track arrives. The watch clock remains independent of the call. [Design, tests and limits](M36C_COMMUNICATION_LIFECYCLE.md).


The source transition boundary additionally withdraws retired episode and
rendition serving/Ready projections before announcing a fully staged exact
episode manifest. The additive content-only episode binding is validated on
the named authenticated guest request; old unbound announcements are held
rather than guessed. A genuine finished episode may stage the next source,
but every fresh source still requires its own actual Ready consensus. Native
rendition publication and its exact applied-switch identity now share one
lock/transaction; the host's separate commit acknowledgement remains
mandatory before resumed playback.
