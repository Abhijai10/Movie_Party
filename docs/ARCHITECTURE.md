# Architecture overview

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
| `playback` | One contract (`contract.rs`), one coordinator (`session.rs`, `runtime.rs`), adapters per player (`adapter.rs`) | Let two paths issue the same command |
| `media` | Range server, chunk transfer, cache, libmpv handle | Encode policy about who may play |
| `providers` | Provider identity, tab discovery, readiness, per-provider adapters, gated capture | Speak to the UI directly |
| `companion` | Native-messaging bridge (`stdio`), manifest/auth, extension protocol | Hold provider credentials or widen access |
| `storage` | SQLite schema, migrations, retention | Be called from the UI without a command |

The rule that keeps the design coherent: the **Rust core is the single
synchronization authority**. The UI renders state it is given. Adapters report facts
and accept commands; they never invent a position. Where a player cannot do
something (rate, seekable ranges, capture), the contract says `Unsupported` rather
than simulating it.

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
revocation is enforced on the next command. A poll that started before a newer state
arrived cannot overwrite it, and a command from an older pairing cannot apply to a
newer one.

## Boundaries

- **UI ↔ core**: Tauri commands in, serialised events out. Long-running work is
  cancellable and stamped with a generation so a late answer from an old room
  cannot overwrite the current one.
- **Core ↔ other device**: QUIC streams for control and media, authenticated with
  device identities; the host's commands are canonical.
- **Core ↔ browser**: managed Chromium through its debugging protocol; an existing
  browser through the companion's native-messaging bridge and an HMAC-signed
  protocol over loopback. The bridge itself authorises nothing.
- **Core ↔ disk**: SQLite with explicit migrations; the database is never touched by
  the UI layer.

## Storage

One local SQLite database holds identity, preferences, friendships, pending
invitations, schedules, watchlist, continue-watching and permitted conversation
history. Migrations run in place on first launch after an upgrade and are refused
rather than half-applied. Nothing leaves the device except what the two peers
exchange in a room.

## Why this shape

- The cinema must not stutter because React re-rendered: timing lives in Rust.
- A room must survive a player that lies or dies: every adapter answers through one
  contract, so a broken provider is reported, not guessed at.
- The product must work for two people with no server and no bill: Tailscale
  provides reachability, QUIC provides transport, and there is nothing to host.

See `docs/architecture/adr/` for the decisions taken to get here, including
ADR-0006 (unified playback engine) and ADR-0005 (branch consolidation).
