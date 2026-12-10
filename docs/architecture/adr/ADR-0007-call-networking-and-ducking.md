# ADR-0007 — Call Networking Over the Existing Tailnet, and Local Ducking

Status: Accepted (M8A)
Date: 2026-12-10
Related: ADR-0004 (Tailscale CLI env/term), ADR-0006 (unified playback engine), M8A report, `src/call/webrtc.ts`, `src/call/callSession.ts`, `src-tauri/src/call/ducking.rs`

## Context

Voice/video calls are peer-to-peer WebRTC inside the Tauri webview, signalled over the
application's existing QUIC room channel (`submit_call_signal` → `CallSignalLedger`).
Two constraints come from the product rather than from WebRTC:

1. **Tailscale is the network.** Every participant is on the same tailnet. No public
   STUN/TURN, no hosted signalling, no paid relay may become mandatory.
2. **The movie is the product.** A call must never be able to degrade playback
   authority, per-participant volume, or transfer priority.

The current peer connection is created with `iceServers: []` and `bundlePolicy:
"max-bundle"` (`src/call/webrtc.ts`), and gathering is non-trickle: the whole SDP is
published once gathering completes.

## Options

### A. Empty `iceServers`, host candidates over the tailnet (current, kept)

ICE gathers **host** candidates from every local interface, including the Tailscale
interface (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`). Both peers are routable to each
other on that interface, so a host candidate pair succeeds directly. When the tailnet
itself relays (DERP), it does so below the socket: WebRTC still sees a successful
UDP/TCP path between two tailnet addresses and cannot tell it apart from a direct LAN
path.

- Cost: zero infrastructure, zero configuration, no third party learns the call exists.
- Risk: connectivity is exactly as good as the tailnet is. If the two machines cannot
  reach each other on the tailnet, there is no fallback — by design.
- Risk: engines obfuscate host candidates with mDNS names (`*.local`) when media
  permission has not been granted; the peer may fail to resolve them. The app requests
  media at session start, which is when real addresses are exposed, and a denied
  permission now surfaces `MP-CALL-011` rather than a silent dead call.

### B. Add public STUN (`stun:stun.l.google.com:19302`)

Adds server-reflexive candidates, which is only useful when at least one peer is
reachable on a public address. Both peers sit behind Tailscale, so srflx candidates add
nothing a host candidate does not already provide, while leaking the call attempt to a
third party and adding a mandatory external dependency. Rejected.

### C. Self-hosted TURN inside the tailnet

A TURN server on a tailnet node would relay when direct pairs fail. It is technically
compatible with the locked architecture (no public service, no cost beyond a node that
already exists), but it duplicates a job Tailscale's own DERP relays already do at the
transport layer, and it adds an operational dependency on a node being up. Not adopted
now; recorded as the only sanctioned fallback if real two-device testing shows direct
tailnet pairs failing on a supported topology.

## Decision

Keep **A**. Do not add STUN/TURN, do not add a signalling service. Make the chosen path
observable instead of assumed: `summarizeIcePath` reads the realized candidate pair from
`getStats()` and reports candidate type, protocol, RTT, packets and whether the local
address is a Tailscale interface (`src/call/webrtc.ts`). The diagnostics surface can
then answer "did this call connect directly over the tailnet?" with a measurement
rather than a claim.

## Consequences

- **Honest limitation, stated in the product and the report:** calls work between
  devices that can reach each other on the tailnet. The app does not claim arbitrary
  internet connectivity outside Tailscale, and a call between two devices on unrelated
  networks without a shared tailnet is expected to fail.
- Restrictive networks: the tailnet carries the traffic, so a college/campus Wi-Fi that
  blocks arbitrary peer-to-peer UDP does not necessarily block the call, because the
  path is Tailscale's (UDP 41641, falling back to DERP over 443). This was reasoned
  from the architecture, not measured on such a network — the report says so.
- Non-trickle gathering means a call start waits for the full candidate set; the
  existing bounded wait keeps that from hanging a session.
- Recovery uses an ICE restart (`publishOffer({ iceRestart: true })`), which re-gathers
  over whatever interfaces exist *now* — the right behaviour when a laptop changes
  Wi-Fi networks or the tailnet reconnects.

## Ducking (same decision record, different concern)

Ducking lowers the movie while a conversation is audible. It is **local listening
state**, never a playback command: it does not enter `playback::contract`, cannot move
another participant's volume, and cannot be mistaken for a seek or pause. It applies
only when the adapter has an independent movie volume (native libmpv); browser-mixer
players report `supported: false` instead of a toggle that does nothing. Turning the
microphone off or leaving the room restores the listener's own volume immediately
(`src-tauri/src/call/ducking.rs`, `apply_movie_ducking` in `app_runtime.rs`).

## Rollback

Every part is additive and independently revertable:

1. `iceServers: []` and non-trickle gathering were not changed; if a future topology
   needs option C, it is a one-line addition to `createMoviePartyPeerConnection`.
2. Ducking is one boolean (`set_call_ducking`) whose default can be flipped without
   touching playback code; removing `apply_movie_ducking` restores a fixed volume.
3. The device-loss listener and device pickers fall back to previous behaviour when
   their storage or `enumerateDevices` is unavailable.
