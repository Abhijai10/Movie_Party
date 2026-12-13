# Supported platforms

What a release actually runs on today, and what has only been built. Anything not
listed here is unsupported — not "probably fine". The final release matrix with
per-surface verdicts is `docs/M22A_REPORT.md`.

## Operating systems

| Platform | Artifact | Status | Evidence |
| --- | --- | --- | --- |
| macOS 13+ (Apple Silicon) | `Movie Party.app` (zipped) and, from CI, `Movie Party_<version>_aarch64.dmg` | **Supported and built at the M22A commit** — ad-hoc signed, not notarized; Intel Macs are not supported (no `x86_64` runtime is staged) | M22A RC build: bundle, resources, embedded SHA, codesign and media surface inspected; see `docs/M22A_REPORT.md` |
| Windows 10/11 x64 | `Movie Party_<version>_x64-setup.exe` (NSIS, per-user install) | **Built by CI only, never exercised** — the M22A commit has no Windows artifact because this machine is macOS-only and the workflow dispatch token is absent | `build.yml`, `rc-build.yml`; no local evidence |
| Linux | none | Not supported | — |

Both artifacts are **unsigned** in the trust-chain sense: macOS builds are ad-hoc
signed but not notarized, Windows builds carry no Authenticode signature. That is
why the first launch asks you to confirm, and why downloads are accompanied by a
signed manifest and SHA-256 checksums (`docs/RELEASE_INTEGRITY.md`). Unsigned is
not a claim about safety in either direction.

## Browsers and the companion

| Browser | Provider path | Status |
| --- | --- | --- |
| Managed Chromium (bundled by the app) | Default for provider rooms | Implemented; YouTube live-verified on macOS 2026-10 (older commit), other providers built but never loaded against a real account; the ten-scenario matrix is BLOCKED on this Mac by the no-browser-launch rule |
| Google Chrome / Microsoft Edge (existing browser) | Opt-in companion, native messaging host registered by the app | Implemented; handshake, pairing and playback commands tested, no real provider account run |
| Safari 16.4+ (macOS) | Companion extension from a containing app built by `scripts/make-safari-extension.sh` | Private beta: compile errors fixed in M21, containing app not built here (needs Xcode), not notarized |
| Firefox | — | Not supported |

A companion tab is only read after you pick it, and the extension never reads
cookies, history or auth headers (`docs/COMPANION_SETUP.md`).

## Phones

| Surface | Status |
| --- | --- |
| Mobile companion (browser, same tailnet) | **Control-only beta.** Pairing, room status, play/pause/seek, chat, reactions, watchlist, schedule and revocation are implemented and exercised against a real HTTP server and the shipped `app.js`; no physical phone run |
| Phone movie playback | **Not supported** — outside the M14 scope; the phone never receives the media stream |
| Native mobile app | Not built |

## Network requirements

| Scenario | Needs Tailscale? |
| --- | --- |
| Two devices, either direction | **Yes.** Movie Party has no relay server, no TURN and no cloud backend; the devices must reach each other |
| Two windows on one machine (development, loopback tests) | No |
| Provider rooms | Tailscale between the two people, plus your own provider account and browser |
| Phone companion | Tailscale from the phone to the desktop |

Tailscale is a separate download the user installs and signs in to. Movie Party
never holds Tailscale API tokens, never widens ACLs and never exposes a public
port. See the setup section of the README.

## Media

Local playback decodes whatever the bundled libmpv runtime decodes, with no system
`mpv`/Homebrew dependency. DRM-protected files are not supported. Provider
playback happens in the provider's own player; Movie Party does not decrypt
anything and capture of DRM surfaces is gated off.

Optional transcoding uses the macOS `avconvert` backend that ships with the OS;
there is no bundled encoder, and the job is consent-gated, fingerprint-bound and
never overwrites the original (`MP-TRANSCODE-*` in the issue register).
