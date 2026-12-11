# Supported platforms

What a release actually runs on today, and what has only been built. Anything not
listed here is unsupported — not "probably fine".

## Operating systems

| Platform | Artifact | Status | Evidence |
| --- | --- | --- | --- |
| macOS 13+ (Apple Silicon) | `Movie Party_<version>_aarch64.dmg` | **Supported** — built and launched on this machine in M11B; Intel Macs are not supported (no `x86_64` runtime is staged) | Local release build + bundle inspection (M11B report) |
| Windows 10/11 x64 | `Movie Party_<version>_x64-setup.exe` (NSIS, per-user install) | **Built, not exercised** — CI produces the installer; no human has run a Windows build | `build.yml`, `release.yml` |
| Linux | none | Not supported | — |

Both artifacts are **unsigned**: macOS builds are ad-hoc signed but not notarized,
Windows builds carry no Authenticode signature. That is why the first launch asks
you to confirm, and why the download is accompanied by a signed manifest
(`docs/RELEASE_INTEGRITY.md`). Unsigned is not a claim about safety in either
direction.

## Browsers and the companion

| Browser | Provider path | Status |
| --- | --- | --- |
| Managed Chromium (bundled by the app) | Default for provider rooms | Implemented; YouTube live-verified on macOS 2026-10; other providers built but never loaded against a real account |
| Google Chrome / Microsoft Edge (existing browser) | Opt-in companion, native messaging host registered by the app | Implemented; handshake, pairing and playback commands tested, no real provider account run |
| Safari 16.4+ (macOS) | Companion extension from a containing app built by `scripts/make-safari-extension.sh` | Private beta: needs Xcode to build, not notarized |
| Firefox | — | Not supported |

A companion tab is only read after you pick it, and the extension never reads
cookies, history or auth headers (`docs/COMPANION_SETUP.md`).

## Network requirements

| Scenario | Needs Tailscale? |
| --- | --- |
| Two devices, either direction | **Yes.** Movie Party has no relay server and no cloud backend; the devices must reach each other |
| Two windows on one machine (development, loopback tests) | No |
| Provider rooms | Tailscale between the two people, plus your own provider account and browser |

Tailscale is a separate download the user installs and signs in to. Movie Party
never holds Tailscale API tokens, never widens ACLs and never exposes a public
port. See the setup section of the README.

## Media

Local playback decodes whatever the bundled libmpv runtime decodes, with no system
`mpv`/Homebrew dependency. DRM-protected files are not supported. Provider
playback happens in the provider's own player; Movie Party does not decrypt
anything and capture of DRM surfaces is gated off.
