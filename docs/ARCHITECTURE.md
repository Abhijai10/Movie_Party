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
