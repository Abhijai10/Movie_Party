# Known limitations (V1 release candidate)

Written for the person deciding whether to hand this build to a beta tester. Each
line is a limitation we can point at in the code or in the tracking documents — not
a bug list, and not a promise that it will be fixed in V1.

## Distribution and update

- **No automatic updater.** Nothing downloads or replaces the executable. Updates
  are manual downloads checked against a signed manifest
  (`docs/RELEASE_INTEGRITY.md`).
- **No macOS notarization and no Windows Authenticode signature.** There are no
  Apple Developer ID or Windows signing credentials for this project. The first
  launch needs an explicit user confirmation; that is expected, not damage.
- **No aggregated third-party licence bundle for crates and npm packages yet**
  (`docs/LICENCE_NOTICES.md`).
- **TMDB attribution is in the README, not in the app UI** (MP-066).

## Platforms

- **Windows installers are built, never exercised.** No human has installed or run
  a Windows build of this version. Treat Windows as untested by the V1 candidate.
- **Apple Silicon only.** No Intel macOS build and no Linux build.
- **Safari support is private beta** and needs Xcode to build the containing app.

## The core promise

- **Two-machine playback has not been observed** in this milestone's candidate. The
  pipeline is tested on loopback and with real media on one machine
  (`docs/M2B_TWO_DEVICE_PROCEDURE.md` is the script for the real run); until two
  people run it, "synchronized cinema" is automated-test evidence, not field
  evidence.
- **Provider playback is not verified against real accounts.** Netflix, Prime Video
  and JioHotstar adapters exist with automated coverage; no real provider page has
  been loaded end to end (S1–S16 BLOCKED). Only the YouTube path was live-verified,
  on one machine, in October.
- **No universal provider support.** A generic link is handled deliberately
  narrowly: one visible tab, refusal rather than guessing, no catalogue-vs-error
  inference (`docs/tracking/COMPATIBILITY_MATRIX.md`).

## Features deliberately gated off

- **Provider Shared (surface capture) is disabled** (`shared_available: false`). It
  needs explicit owner sign-off and would likely capture black frames under DRM.
- **No offline delivery.** A message, invitation or reminder reaches the other
  person only when both devices are reachable; the UI says "pending" rather than
  "sent".
- **No hosted notifications, relay or cloud backend.** Any feature that would need
  one is out of scope for V1.

## Behaviour you may notice

- Long text and heavy chat volumes are bounded by design: an oversized message is
  refused rather than silently truncated.
- A provider that plays inside a cross-origin frame reports `Unsupported` for seek
  and rate instead of pretending.
- A downgrade is unsupported: a newer database may have columns an older build does
  not understand.

## Performance evidence and its environment

- **Frame-rate numbers are from the software pixel path on a shared laptop.** The
  certification harness (`docs/M21B_REPORT.md`) renders into the real CALayer but
  uses software pixels, not the hardware video path of an installed window, and it
  ran while unrelated work loaded the 8-core machine. 1080p30 measures 28.6 fps
  delivered (95%) at the software ceiling; the hardware path and an idle machine
  remain unmeasured, and 1080p60/4K, real audio A/V drift, shaped 10 Mbps and
  Tailscale direct-vs-relayed comparisons are physical-validation rows, not claims.
- **Phone-control and group-call latency is exercised functionally, not timed on
  real devices.** No second device and no audio output exist on the certification
  machine.
- **A rendition can be larger than its source** (MP-118): an already-compressed
  source re-encoded at a lower tier can grow; adaptive/transcode defaults stay off
  and the job is consent- and fingerprint-gated.

## Evidence gaps recorded, not hidden

The issue register (`docs/tracking/ISSUE_REGISTER.md`) and the physical validation
matrix (`docs/tracking/PHYSICAL_VALIDATION_MATRIX.md`) list every row that is still
`UNVERIFIED` or `BLOCKED`, with the reason. The V1 verdict in
`docs/M11B_REPORT.md` is conditional for exactly those reasons.
