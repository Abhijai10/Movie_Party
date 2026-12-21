# Movie Party private engineering handoff · 0.9.10

**Conditional go for private owner testing on compatible Mac and Windows systems; no public release.** The exact-source Windows installer now exists. Safari signing, a signed release manifest and actual cross-device acceptance remain open. Packaging tooling changes after the app build do not change the candidate SHA.

## Immutable source and engineering gate

- Initial and final application source: `d9e1d0a9b3f86b23eb655318c76b3efe98b998f0` (tree `40e60401b11356459720da17b656418ed9c81cfd`). Local and remote main were identical; no new production source, compiler feature, package version or dependency lock was changed for this build. Any subsequent documentation commit is not the build SHA.
- [Standard hosted CI #63](https://github.com/Abhijai10/Movie_Party/actions/runs/50750600798): all six jobs passed at this SHA, including Ubuntu frontend/visuals, macOS and Windows Rust, version parity, and both advisory checks. Ordinary CI does not stage the Apple native runtime or produce an installer.
- Verified 0.9.10 parity across the root package/Tauri manifests, Rust desktop and companion packages/lock entries, and Chromium extension manifest. About/Diagnostics contains the embedded version and short source `d9e1d0a9b3f8`; the desktop binary was not launched to inspect the UI.
- Official locked Tauri arm64 app build produced the real 17,965,840-byte executable, bundle ID `app.movieparty.desktop` and the `movieparty` deep link. Restaged the same compiled executable: all 17,930,528 bytes before the signature were identical after rebundling. The staging environment did not inject a personal TMDB token. Discovery metadata without user configuration is not certified.

## Private artifact inventory

| Target | File | Bytes | SHA-256 |
| --- | --- | ---: | --- |
| macOS arm64 | `Movie-Party-v0.9.10-d9e1d0a9b3f8-macos-aarch64.app.zip` | 16,645,127 | `4525451f8d3680dd025e335c84a6b76d7e410e08fb9c94cb1cc2384c2c3de7c1` |
| Windows x64 (private, unsigned) | `Windows x64 - Private Test/Movie-Party-v0.9.10-d9e1d0a9b3f8-windows-x64-setup.exe` | 41,836,931 | `30d76172c55da7db9392f795cd5f2f32fc1bdc54c4a68aedaed9fee80a1a4af1` |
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
| Windows x64 | [Private RC #9](https://github.com/Abhijai10/Movie_Party/actions/runs/50764070731), retry: shared gate and Windows package job passed. Installer and provenance match the hosted ZIP and both embedded checksums; no Authenticode certificate. Read-only NSIS extraction verified 25,193,984-byte AMD64 movie-party.exe with version 0.9.10 and exact short source, 121,097,728-byte AMD64 mpv-2.dll, native-messaging registry and deep-link strings, and shipped native licence notices. Registry installation, clean first launch and playback are not proven on Windows. |
| Safari | Full SSD Xcode 26.6/SDK 26.5 generated the actual macOS app and extension targets. Both real Swift sources type-checked; all 11 shipped extension assets match. The updated helper prepares only those targets, corrects generated bundle IDs/version and fixes the previous unreferenced bridge. Converter warnings: no manifest icons; background module type support requires runtime confirmation. No owner-authorized Apple development/distribution signing team has been supplied for both targets. No signed extension is delivered; enablement, site permission and pairing remain unverified. |
| Physical acceptance | Normal OS installation/launch, full movie and repeat session, real two-device/Tailscale audio-video and reconnect, browser/phone pairing, actual entitled providers, Safari, and Windows physical run remain owner-operated. See PHYSICAL_ACCEPTANCE_CHECKLIST.md. |
| Follow-up | For future repeated packaging, ensure the normal Mac staging path disables unused X11 and excludes placeholders before sealing; this was verified in the isolated test-package stage only. Do not apply this handoff to other SHAs. |

Open START_HERE.md and the separate **PACKAGE_STATUS_ADDENDUM.md** in the private Downloads folder. The latter supersedes stale platform availability in the original, immutable handoff guides. No public release, automatic install, signing, or new workflow dispatch in this closeout.

## Packaging repair and verification after the original handoff

The separate hosted Mac RC archive job failed because zip changed to the bundle parent and resolved a relative staging destination from there. A regression recreated the same error. Anchoring the store before changing working directory fixed it: all five Mac archive tests passed; packaging the exact signed original under a workflow-style relative output produced 27 entries, passed strict signature and extraction verification, and reproduced the original SHA-256 byte for byte. No hosted rerun is claimed.

For a new Safari preparation only, set DEVELOPER_DIR to the approved full Xcode Developer directory and run `bash scripts/make-safari-extension.sh --prepare-only`. This does not sign or install. The converter creates a fresh project, references the real SwiftUI app and native handler in the right targets, embeds only the allowlisted Chrome/Edge-equivalent extension source, sets both bundle identifiers and the app version, and avoids loading the template storyboard. The project lists both targets with Xcode. Do not enable unsigned extensions. Normal signed construction is a separate owner-authorized process for both targets.

No runtime source, package identity, permissions, or product behavior was changed by these tooling repairs. Standard CI #63 remains evidence for the candidate, not the later tooling commit.
