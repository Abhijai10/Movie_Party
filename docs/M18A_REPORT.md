# M18A — the generic website workflow, finished

Completed 2026-12-12 on `integration/m0a-baseline`. This batch closes the M6B
gap: M6B stopped at a plan, so a `GENERIC_LINK` room could discover its own
player but never negotiated the source with the other participant. M6A's
discovery, capability checks and provider-ID-independent dispatch are unchanged.

## What was missing

1. No host-to-guest source message existed. `ProviderSelection` is built from
   `parse_content(provider, url)`, which only knows YouTube, Netflix, Prime and
   JioHotstar, so a generic room had nothing to publish and the guest had
   nothing to compare.
2. Nothing tied a command to the media element it was measured against, so a
   replaced element, a reload or an advertisement swap left stale commands able
   to target the new element.
3. There was no compatibility vocabulary at all: a page with no stable
   identifier, a different film and a live stream were all "not ready".

## What was built

### A versioned descriptor (`src-tauri/src/providers/generic_source.rs`)

`GenericSourceDescriptor` (version 1, `GENERIC_SOURCE_VERSION`) carries the room
id, a safe destination, a generation, an optional fingerprint, the title, the
reported duration, liveness, the host's measured capabilities and a manual-sync
flag. `validate` refuses another version, another room and a non-web destination.

Safety is structural, not a filter: `SafeDestination` keeps scheme, host, port
and a **digest of the path**, and drops the query string and fragment where
signed media URLs and tokens live. Media identity is a SHA-256 digest over the
canonical URL and the media pathname, so two sessions of the same film share a
fingerprint while their signed URLs differ. A test asserts a descriptor built
from `...?token=secret-signed-url` contains neither the token, the word cookie,
nor the media URL.

### Compatibility and readiness

`negotiate(host, guest)` returns one of exactly six states — `Verified`,
`MetadataMatchNeedsConfirmation`, `Mismatch`, `LiveUnseekable`,
`MissingPlayer`, `UnsupportedControl` — plus a timeline verdict and, only when
everything lines up, `AutomaticControl`. The rules, in order and pinned by
tests:

- duration never establishes identity; it is compared last and only to describe
  the timeline;
- two known different fingerprints are `Mismatch`, and `confirm()` refuses with
  `MP-GEN-008`, so a different movie cannot be clicked into readiness;
- identical durations with no identifier are a metadata match that needs an
  explicit confirmation, and confirming earns **limited** mode, never full
  automation;
- a verified pair whose durations differ by more than two seconds keeps its
  identity but drops to the labeled limited mode.

### Lifecycle and generations

`GenericSourceLifecycle` is the guest's state machine: `Idle → Offered →
Opened → Comparing → NeedsConfirmation / Ready / Limited / Mismatch /
Unavailable`. Every command passes `authorize(generation)`; a stale generation
is refused (`MP-GEN-005`). Replacement media, navigation, an advertisement
swap, temporary media loss and permission revocation each have their own
transition and test; a new generation always invalidates the guest's approval,
and navigation sends it back to the offer.

### Transport

Two control messages were added to the existing authenticated QUIC channel:
`GenericSourceGet` (228) and `GenericSourceSnapshot` (229). The descriptor is
stored in the same `ProviderRoomAuthority` that already holds room-scoped
provider state, so it cannot outlive its room. A peer that predates these
messages asks nothing and is never sent one; its requests fail as an unknown
type rather than a silent mismatch.

The guest polls it beside the existing provider-selection poll in
`provider_room.rs`. `receive_generic_source`, `approve_generic_source`,
`confirm_generic_source` and `publish_generic_source` are the runtime entry
points, exposed as Tauri commands and as `approve_generic_source`,
`confirm_generic_source`, `publish_generic_source` in `src/backend/appRuntime.ts`.

### UI

`src/providers/GenericSourcePanel.tsx`, mounted in the lobby, is the guest's
panel: it names the host's origin, states the verdict in one honest sentence
(with the evidence: fingerprint, minutes, live), offers exactly one action per
phase, and shows no confirmation button at all for a known mismatch. The host
sees the same descriptor it published, its generation and whether the room runs
in limited mode.

## HLS and websites

`website_support()` classifies a probe as `DirectMedia`, `NativeHls`,
`HlsUnsupported` or `PlayerUnsupported` from what *this* browser answered:
`canPlayType('application/vnd.apple.mpegurl')` and
`HTMLMediaElement.error.code === 4`. No script library was added. Chrome does
not play HLS natively, so on Chromium an HLS page is reported as
`HlsUnsupported` with the limitation line "this browser cannot play HLS without
a script library Movie Party does not bundle" and `automatable() == false`.
Safari's native HLS path is represented (`NativeHls`), but **was not verified on
a Safari build in this batch** — no Safari build exists (see the compatibility
matrix). Universal website support remains explicitly out of scope: a canvas
player, a closed shadow root, DRM and a source the browser refuses are all
reported as limitations, never as success.

**Approval request, not taken:** bundling a script HLS player (for example
`hls.js`, ~500 KB) would make Chromium HLS pages playable. It is a new
dependency, so it was not added; the request is recorded here and in the issue
register.

## Tests

| Area | Evidence |
|---|---|
| Descriptor, redaction, compatibility, lifecycle | 26 unit tests in `providers::generic_source` |
| Two participants over real loopback QUIC | `src-tauri/tests/generic_source_negotiation.rs` — 4 tests passed: the guest fetches the descriptor, negotiates `Verified`, approves and authorizes; an empty room serves `None`; a different fingerprint is `Mismatch` and cannot be confirmed or authorized; identical durations without an identifier stay `NeedsConfirmation` |
| Ten-scenario browser matrix | `src-tauri/src/providers/generic_browser_matrix.rs` — implemented, **not run to green here** (below) |

### The browser matrix did not run in this environment

All ten scenarios (real video, multiple elements, replacement, cross-origin
frames, direct media, HLS, advertisement, live-like, navigation, unsupported
players) drive a real headless Chrome against a real local HTTP server with
range support, through the product's own adapter commands. In this sandboxed
run every scenario failed at the same point:

```
navigate: Io("Resource temporarily unavailable (os error 35)")
```

The CDP page socket's five-second read times out against every launched Chrome
instance (Chrome starts, `DevToolsActivePort` appears, the page target exists,
then `Page.navigate` never answers). This is the same macOS
`O_NONBLOCK`-on-accepted-sockets behaviour recorded in `.mlai/CONVENTIONS.md`,
now on the client side of a loopback websocket. The scenarios are marked
`#[ignore]` with that reason so the suite stays truthful; run them with:

```
cd src-tauri && cargo test --lib generic_browser_matrix -- --ignored --test-threads=1
```

Nothing about the product's behaviour is claimed from them.

## Residual limitations

- R-10: the ten-scenario matrix is unrun in this environment (above).
- R-11: Safari native HLS is modelled, never exercised; there is no Safari build.
- R-12: Chromium HLS needs a bundled player library (approval requested).
- R-13: a guest that has no way to open the same URL is not navigated for it —
  the descriptor deliberately carries only an origin and a path digest, so the
  guest opens the page itself and then approves.
- Two-device physical verification was not performed; the loopback QUIC test is
  the transport evidence.

## Checks run on the final tree

Recorded in the batch commits; see `ISSUE_REGISTER.md` for MP-084..MP-086.
