# ADR-0010: One room authority, one owned player, exact observed settlement

Status: adopted for A1 (prompt #10). Supersedes the transitional runtime advice
in [ADR-0006](ADR-0006-unified-playback-engine.md); it does not add a playback route.

## Context

A0 found a real settlement bug: the selected-provider path removed the next
pending command before asking the runtime to finish it. It also inferred an
adapter from room status before a player existed, labeled non-YouTube selected
provider effects as YouTube, and could let an old browser result update a new
source. A rewrite would put working local playback, transaction cancellation,
renditions and room-owned calling at unnecessary risk.

## Decision and invariants

- `LocalSyncCoordinator` is the canonical clock/decision owner. The host and
  guest scheduling handlers pass the exact committed operation ID through
  the transport handoff. `RoomPlayback` owns the existing `PlaybackSession`
  and one active adapter. It records the transport's local command ID and
  adapter generation, bounds outstanding receipts, and recognizes duplicate
  canonical commits in the current room.
- An accepted enqueue is not success. The original receipt settles at most
  once as applied, rejected, superseded, cancelled or timed out. A staged
  route is loading with no capabilities; an unattached projection cannot say
  it is playing merely because a room state says so. Existing specific
  provider/document readiness still gates commits.
- The provider factory converts the managed browser into an owned
  `ProviderSession`. Chooser and room code use this owner for observed
  destination, current content, capabilities, playback effects and cleanup.
  The current Chrome-only command/observer integrations are explicitly
  marked as legacy driver seams. Future approved WebView or companion
  transports should provide observations and exact receipts here, not run
  a second scheduler or reuse another transport's process or account.
- Browser effects follow prepare → effect → validated commit. Scope checks
  cover the room generation, browser generation, route and generic selection;
  selected-title transport also checks the chosen content and canonical
  operation. The iframe also checks its lease, sequence and command serial.
  Only the live browser owner may return the process handle. Drop runs outside
  the shared mutex. A native handle retained during transition is not a
  second active provider target.
- Keep the room's chat and call independence. AppShell continues to consume
  one monotonic snapshot reducer and one call owner. Leaving or Privacy may
  intentionally close capture; replacing a player or changing a view does
  not create a room or call. No extra timeline or high-frequency split was
  introduced without a rendering/serialization measurement.

## Worker boundaries and remaining work

| Work | Owner/identity | Retirement / remaining boundary |
| --- | --- | --- |
| Legacy provider command and poll | Room/browser/source, and adapter receipt for a command | Managed-handle borrow waits at most 8 s; accepted receipt deadline is 30 s and checked on dispatch, settlement and room sync. One poll handle is replaced/aborted. Owned process/driver has separate bounded teardown; already-started blocking IO finishes on the old handle. |
| Selected provider browser/YouTube | Room + selected title + canonical ID + adapter receipt; browser generation or iframe lease/serial | Browser borrow has a four-second window, companion verification uses up to nine seconds, iframe authorization expires in 500 ms and health drops after four seconds without an event. A dropped or replaced lease retires the current ticket. |
| QUIC, transfer and rendition | Existing room/peer/transfer or switch owner | Keep M33A transaction generation fences and bounded local transfer/link checks; an aggregate all-worker resource soak and uniform cancellation/join contract were not established here. |
| Native playback surface | Existing local player/native display owner | Preserve same-player, source checks, local media staging and local guard. Some platform surface attach and fast native operations still execute under state lock; a measured, isolated prepare/effect migration is separate. |
| Snapshot / persistence | AppRuntime projection / SQLite owns durable row | A pending guest schedule is projected after durable create/edit/delete/cancel, not a full SQLite list query in every snapshot. Existing infrequent schedule writes and other SQLite sites have not all been moved out of the state lock. |
| Scheduler / friend exchange / private phone | App, exchange or phone device rather than each screen | Existing explicit ownership remains. No new infrastructure, queues, grants or background services. |

A1 does not supply privileged or portable raw Chrome capabilities to future
adapters, implement P1–P3, or close the automatic-managed-browser product
gap. Preserve supported official/authorized routes and require explicit
fallback as described in the [P08 decision](../../P08_REVISED_MASTER_REPORT.md).
Do not promise provider or OS/device acceptance from mocked observations.

P1 subsequently adds an independent, verified progressive MP4 source to the
same native adapter and coordinator. Its restricted input, measurements,
refused modes, and remaining gates are in the
[P1 direct video report](../../P1_DIRECT_VIDEO_REPORT.md).

### P2 website boundary

The owned macOS WebKit proof does not promote an arbitrary website to a
playback adapter. A separately chosen **Website room (manual playback)** owns
only the existing room/social surfaces; it cannot vote playback Ready, hand
an external position to the coordinator, or infer a successful video launch
from a page. Browser handoff requires an explicit action and the typed address
stays local. See [P2 Web Cinema report](../../P2_WEB_CINEMA_REPORT.md).
