# Known limitations (V1 release candidate, M22A; final build M26B)

Written for the person deciding whether to hand this build to a beta tester. Each
line is a limitation we can point at in the code or in the tracking documents — not
a bug list, and not a promise that it will be fixed in V1. The release decision and
per-surface verdicts are in `docs/M26B_REPORT.md` (final build at `6532516f028f`);
`docs/M22A_REPORT.md` remains the first RC's record.

## Distribution and update

- **No automatic updater, by design.** Nothing downloads or replaces the executable.
  Updates are manual downloads checked against a signed release manifest and a
  SHA-256 file (`docs/RELEASE_INTEGRITY.md`); the app never phones home for a
  version. An unsigned auto-updater is deliberately not implemented.
- **No macOS notarization and no Windows Authenticode signature.** There are no
  Apple Developer ID or Windows code-signing credentials for this project. The
  first launch needs an explicit user confirmation; that is expected, not damage.
  The private-beta artifacts carry an ad-hoc macOS signature and no Windows
  signature. Installing the Windows build requires SmartScreen's *More info → Run
  anyway*; macOS requires right-click → Open once (or the documented `xattr`
  removal of the quarantine flag). Do not disable Gatekeeper or Defender
  system-wide.
- **No DMG on this machine.** `hdiutil` is blocked inside the agent sandbox, so the
  M22A candidate is distributed as a zipped `.app` plus checksums; the DMG is built
  by `release.yml` on GitHub Actions. Installing from the zip means unzipping into
  `/Applications` — the same bundle, without the disk-image step.
- **The Windows candidate was not rebuilt at the M22A commit.** This machine is
  macOS-only and the GitHub token needed to dispatch `rc-build.yml` is not
  present, so the Windows installer for the final SHA is a CI step, not a local
  artifact. Treat Windows as built-by-CI-but-unverified for this candidate.

## Platforms

- **Windows installers are built, never exercised.** No human has installed or run
  a Windows build of this version at any SHA. Treat Windows as untested.
- **Apple Silicon only.** No Intel macOS build and no Linux build; no `x86_64`
  libmpv runtime is staged.
- **Safari support is private beta** and needs Xcode to build the containing app.
  The handler's two compile errors were fixed in M21, but the containing app has
  not been built on this machine and no provider page has been driven through it.

## The core promise

- **Two-machine playback has not been observed at this SHA.** The pipeline is
  tested on loopback and with real media and a real libmpv surface on one machine
  (`docs/M2B_TWO_DEVICE_PROCEDURE.md` is the script for the real run). Until two
  people run it, "synchronized cinema" is automated-test evidence, not field
  evidence. The M21A acceptance rows are recorded BLOCKED for that reason.
- **Provider playback is not verified against real accounts** at this SHA. Netflix,
  Prime Video and JioHotstar adapters exist with automated coverage; the ten-scenario
  generic browser matrix is `#[ignore]`d because it needs a browser this project's
  testing rule forbids launching on the owner's Mac. The last live YouTube check
  predates this candidate.
- **No universal provider support.** A generic link is handled deliberately
  narrowly: one visible tab, refusal rather than guessing, no catalogue-vs-error
  inference (`docs/tracking/COMPATIBILITY_MATRIX.md`).

## Features deliberately gated off

- **Provider Shared (surface capture) is disabled** (`shared_available: false`). It
  needs explicit owner sign-off and would likely capture black frames under DRM.
- **No offline delivery.** A message, invitation or reminder reaches the other
  person only when both devices are reachable; the UI says "pending" rather than
  "sent".
- **No hosted notifications, relay, TURN or cloud backend.** Group calls are a
  peer mesh over the tailnet; there is no relay, so a pair that cannot reach each
  other directly cannot call.
- **Group video is capacity-gated.** Camera tiles appear only when the measured
  uplink and the movie bitrate allow them (ADR-0008); voice is the baseline.

## Behaviour you may notice

- Long text and heavy chat volumes are bounded by design: an oversized message is
  refused rather than silently truncated.
- A provider that plays inside a cross-origin frame reports `Unsupported` for seek
  and rate instead of pretending.
- A downgrade is unsupported: a newer database may have columns an older build does
  not understand.
- **The phone companion is control-only.** It shows room status, play/pause/seek,
  chat, reactions, watchlist and schedule controls; it does not play the movie.
  Pairing is per-device and revocable, and revocation takes effect on the next
  command.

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
`UNVERIFIED` or `BLOCKED`, with the reason. The release verdict in
`docs/M22A_REPORT.md` separates what is verified at this commit from what is
carried by earlier evidence and from what no run here could establish.
