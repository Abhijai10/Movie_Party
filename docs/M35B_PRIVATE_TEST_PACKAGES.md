# Movie Party private engineering handoff · 0.9.10

**Conditional go for owner-operated Apple Silicon testing only.** Prompt #20 remains open for an exact-source Windows x64 installer. This is not a signed public release, physical acceptance, or prompt #21.

## Immutable source and engineering gate

- Initial and final application source: `d9e1d0a9b3f86b23eb655318c76b3efe98b998f0` (tree `40e60401b11356459720da17b656418ed9c81cfd`). Local and remote main were identical; no new production source, compiler feature, package version or dependency lock was changed for this build. Any subsequent documentation commit is not the build SHA.
- [Standard hosted CI #63](https://github.com/Abhijai10/Movie_Party/actions/runs/50750600798): all six jobs passed at this SHA, including Ubuntu frontend/visuals, macOS and Windows Rust, version parity, and both advisory checks. Ordinary CI does not stage the Apple native runtime or produce an installer.
- Verified 0.9.10 parity across the root package/Tauri manifests, Rust desktop and companion packages/lock entries, and Chromium extension manifest. About/Diagnostics contains the embedded version and short source `d9e1d0a9b3f8`; the desktop binary was not launched to inspect the UI.
- Official locked Tauri arm64 app build produced the real 17,965,840-byte executable, bundle ID `app.movieparty.desktop` and the `movieparty` deep link. Restaged the same compiled executable: all 17,930,528 bytes before the signature were identical after rebundling. The staging environment did not inject a personal TMDB token. Discovery metadata without user configuration is not certified.

## Private artifact inventory

| Target | File | Bytes | SHA-256 |
| --- | --- | ---: | --- |
| macOS arm64 | `Movie-Party-v0.9.10-d9e1d0a9b3f8-macos-aarch64.app.zip` | 16,645,127 | `4525451f8d3680dd025e335c84a6b76d7e410e08fb9c94cb1cc2384c2c3de7c1` |
| Chrome/Edge | `Movie-Party-Companion-v0.9.10-d9e1d0a9b3f8-Chrome-Edge.zip` | 23,025 | `1ecc2b4cd5f94326530416172fee55ff4a3ea3464db10ccd42050981a9d03e97` |
| Phone web remote | `Movie-Party-Mobile-Remote-v0.9.10-d9e1d0a9b3f8-private-web.zip` | 14,246 | `7b7501f381f587c43ab357fcfb4075cd91946eb4f6edad1d7ed8a20f8edadded` |

The tested packages and accompanying integrity files are under `~/Downloads/Movie Party - Final Testing/0.9.10-d9e1d0a9b3f8/`. The originals are under the checkout’s `release-artifacts/v0.9.10/d9e1d0a9b3f86b23eb655318c76b3efe98b998f0/`; they do not live in Vite output or a dependency cache. The Mac ZIP retains an executable app rather than an installer stub. The Chrome/Edge archive is unpacked, explicit opt-in only. The phone archive contains the existing authenticated remote web assets, not a phone movie player or APK/IPA.

## Native and bundle verification

- The already staged FFmpeg libraries pulled in a Homebrew X11 library. The initial bundle was withheld. Six FFmpeg arm64 dylibs were rebuilt from the pinned unmodified [FFmpeg n8.1 source archive](https://github.com/FFmpeg/FFmpeg/archive/refs/tags/n8.1.tar.gz), SHA-256 `dd308201bb1239a1b73185f80c6b4121f4efdfa424a009ce544fd00bf736bb2e`. The existing recipe’s codec, protocol and subtitle options were retained; the isolated recipe uses a local install prefix and adds only `--disable-xlib`. The macOS Cocoa/VideoToolbox path does not use X11. FFmpeg stayed LGPL (no GPL enablement). The existing libmpv binary and its other dependencies were retained. Dependency inspection on all 13 arm64 dylibs found only sibling loaders and system libraries, with no Homebrew X11.
- The stage omitted the empty tracked runtime `.gitkeep` placeholder before signing, because Tauri otherwise seals it and the clean ZIP intentionally omits it. The production checkout was not changed. The archived extraction retained the signed resource seal and passed deep/strict `codesign` verification, executable-mode, expected-resource and clean-content checks.
- Isolated actual-library smoke loaded the bundled libmpv and all six bundled FFmpeg libraries as shown by the dynamic loader, not a Homebrew fallback. It decoded the 320 × 240 H.264 fixture and loaded/selected four real subtitle formats (.srt, .ass, .ssa, .vtt). This validates subtitle track demux/selection, not physical rendering or language/accessibility acceptance. Probe uses the [upstream libmpv 0.41 client API](https://github.com/mpv-player/mpv/blob/v0.41.0/include/mpv/client.h).
- Five existing real-native/guarded-source tests using the unchanged product-runtime code and explicitly loaded packaged libmpv passed: the three `direct_webm_` cases (including first frame/seek, and two-runtime room/chat/call/rejoin), the MP4 preroll/seek/rate/EOF case, and two independent MP4 runtimes. No browser/profile, native device capture, private account or physical peer was used.
- Each exported phone HTML/CSS/JavaScript file matched both the exact checkout asset and its raw byte sequence compiled into the actual new desktop executable. The Chrome/Edge package is lockstep version and validated files/imports; the same real desktop Mach-O has the native messaging path. Actual browser registration, provider playback and device pairing are not claimed.

## Integrity and open gates

| Area | Disposition |
| --- | --- |
| Mac package authenticity | App bundle is ad-hoc signed, not Developer ID signed or notarized. Strict verification validates the seal, not the author. Respect the OS decision; never disable security checks. |
| Checksums and signing | `SHA256SUMS` validates all delivered files, excluding itself; each destination was checked against its originals. An owned tampered archive copy failed against its original checksum. No release manifest signature was created: private signing authority not available/authorized. Tracked public verification fingerprint: `f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9`; the public key alone does not authenticate these files. |
| Windows x64 | No same-SHA hosted installer exists from standard CI. Run the existing private [RC test workflow](https://github.com/Abhijai10/Movie_Party/actions/workflows/rc-build.yml) only when authorized and when remote main is still exactly the build SHA; it runs its own release gates and publishes workflow artifacts only, never a release. Read exact run and job results, then verify PE/NSIS architecture, embedded source/version, packaged native runtime, licence notices, native host and deep-link resources, and the provider's SHA-256/provenance. An ordinary Windows Rust pass does not fill this gate. |
| Safari | No containing app or extension was built. The exact full-Xcode readiness check before the App Store update returned exit 69 (no diagnostic, not proof of any one cause). The update must finish before a read-only recheck; actual Apple extension signing/capabilities remain separately authorized. No template, fake package, credentials, or Apple security workaround. |
| Physical acceptance | Normal OS installation/launch, full movie and repeat session, real two-device/Tailscale audio-video and reconnect, browser/phone pairing, actual entitled providers, Safari, and Windows physical run remain owner-operated. See PHYSICAL_ACCEPTANCE_CHECKLIST.md. |
| Follow-up | For future repeated packaging, ensure the normal Mac staging path disables unused X11 and excludes placeholders before sealing; this was verified in the isolated test-package stage only. Do not apply this handoff to other SHAs. |

Open START_HERE.md for the normal owner-operation order and verification commands. No tags, releases, pushes or workflow dispatches were performed for this private handoff.
