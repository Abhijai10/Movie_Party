# M37B — Web Cinema platform/isolation gate: HOLD

## Decision

**Do not enable the arbitrary/remote Web Cinema route.** The attempted
macOS native child progressed beyond P2's feasibility into a draft
Cinema/Lobby integration, but the actual hostile native fixture found a
security boundary violation. No supported remote route, provider integration,
Windows acceptance or packaged-app acceptance is represented as completed.

The accepted production baseline is
`cf84b3ca8ced0a2b3402fbaeb219d980f379cd3e` (M37A), retained byte-for-byte.
The draft consumer UI/IPC/native build integration has been removed from the
production tree, having first been archived in the isolated T7 evidence
directory. It is not discarded and is not linked into a shipped app. Only the
test-only native candidate, its reproducible probes, and this report remain.
Original main, installed macOS/Windows packages, dependency locks, remote
services and provider accounts are unchanged. M37C is not started.

## 1. Exact original platform requirement

Prior P2 report and `WKWebViewFixture.swift` were inspected. The pinned actual
platforms are Tauri/runtime-wry 2.13.0, Wry 0.58.2, objc2-web-kit 0.3.2 and
webview2-com 0.39.1. P2's separate owned WebKit player proved native video but
specifically did not prove the product app's security/network boundary.
Reusing a raw Wry/Tauri webview with the main-shell identity or an unrestricted
external URL was rejected.

The experiment uses the actual WKWebView runtime (Apple Silicon M2 macOS
27.2.1) with a nonpersistent store, dedicated native sibling, own delegate and
content controller. It allocates lazily, uses a fixed custom document origin
and an app-owned data URI video, disables content JavaScript, inserts no Tauri
scripts or message handlers and exposes no filesystem/URL/import/HTTP proxy API.
A bounded native-only operation function runs in a separate content world.
It renders a repository-generated 92,203-byte H.264/AAC fixture in the browser
region; the sample is intentionally muted. Native capture is never enabled.
The candidate uses available macOS 11+ APIs under an availability guard and
denies media-capture requests under the macOS 12+ delegate. No existing minimum
OS target was raised.

Windows WebView2 was reviewed at the API level only, not compiled/run on this
Mac. Its consumer route stays disabled: an initial navigation check, origin
string, resource filter or no-host-object setting is not enough to infer
network safety. No Chromium bundle/Electron/new runtime dependency added.

## 2. Layout and product route investigation

The rejected draft explored the actual existing manual-website Lobby and
CinemaView, one main-window native sibling below the trusted React shell, typed
ownership by active room/generation/lease, explicit local-only sample, live
trusted-shell Play/Pause/Seek controls and preserving the existing room/call/chat
owner. There was no new shared synchronization authority, no remote URL input
and no broad capability. The shell's existing native surface code uses KVC;
the ordinary native experiment identified the correct `drawsBackground`
key used by pinned Wry 0.58.2, with original state restored on exact close.
This is a private platform API and insufficient for general OS compatibility;
its use in this candidate is fail-closed on exception. The child was previously
hidden during preroll; this prevented timely readiness. The corrected test
prerolls behind the still-opaque host and shows only after real media readiness.

The native candidate renders inside its own nonactivating test window beneath
a trusted shell WKWebView sibling; measured actual decoded pixels, pause/seek,
900×600→1100×720 window and child 1060×660 point bounds, no covering of shell.
This is **not the packaged Movie Party Cinema**. Actual Tauri UI layering,
DPI monitor transitions, OS fullscreen, keyboard/accessibility, real video call
and chat coexistence inside an approved packaged product were not executed.
The draft was not promoted after the security finding. Do not ship a
decorative screening sample as a replacement for the requested Web Cinema.

## 3. Strict isolation — decisive reproduced failure (blocking)

Native controls in the candidate:
- Only one exact synthetic GET document; no arbitrary local path, user-supplied
  markup, URL, page message, imported browser profile or credentials. Content
  JavaScript disabled, isolated native content world, zero Wry/Tauri scripts,
  no message handler, no remote Tauri capability changes.
- Nonpersistent data store, typed finite observation (no arbitrary script/input
  channel), deny-all content rule list with exceptions only for exact owned
  custom document and data video, restrictive CSP response and document,
  canceled invalid main/frame navigation, declined popup, canceled challenges,
  no downloads granted, denied media-capture callback.
- A malicious **test** document is inserted directly before rule compilation
  finishes, not through production IPC. It includes a script trying local
  fetch, Tauri IPC and microphone/camera, remote image/frame/stylesheet/prefetch,
  a forbidden custom scheme path and local file URL, and forbidden popup/normal
  link. All network targets are disposable loopback listeners controlled by
  the test, not real LAN/Tailscale services or user data. The injected script
  does not run; page-level IPC is absent; direct invocation of the native
  permission delegate returns Deny. That permission test does not physically
  activate a device. A test-only content-world evaluation uses real WebKit
  element activation to exercise the popup and navigation policies.
- **The TCP tripwire detected contact even when navigation is canceled.**
  Earlier header-only hostile run opened 2 connections; adding equivalent
  CSP to the document still opened 1. The stricter per-resource repeat found
  two actual TCP connections in both variants, one to the port unique to
  popup activation and one to the port unique to ordinary navigation
  activation. No HTTP request bytes were seen within the bounded recorder
  window, but a forbidden TCP connection is already a strict isolation
  failure. No claim of private data disclosure or a specific internal WebKit
  implementation cause; the contact is consistent with speculative connection
  setup before or alongside the navigation policy.

Neither CSP, content rules, canceled navigation nor disabled JavaScript is
an enforceable proof that an interactive arbitrary WebKit page cannot contact
private addresses. A top-level URL check or hostname-pattern rule cannot
prove resolved-address policy, redirects or all browser network mechanisms.
Do not relax the test to count HTTP only. The native candidate is **test-only**;
the remote route is unavailable in the product. No real private IP probing,
credential access, bypass, DRM work, arbitrary proxy or network policy change.

## 4. Resource ownership proof (test-only)

The experiment verifies one exact native child beneath the shell, no permanent
overlay occlusion, teardown after playback, repeated remount/release and
monotonic native expiry without JS cleanup. The final fixture also checks
retirement while rule compilation is outstanding and direct invocation of the
renderer-termination callback, preserving the shell. The latter is a simulated
callback, not a real WebKit crash. No OS application is killed. The measurements
are small owned sample, one Mac; no generalized provider or device claims.

## 5. Required evidence, resource/build checks and exact status

### Primary reproducible test results

`TMPDIR=<isolated T7 scratch> DEVELOPER_DIR=<existing SSD Xcode>/Contents/Developer
SDKROOT=<matching macOS SDK> scripts/check-m37b-web-cinema-macos.sh --allow-native-window <mode>`
uses the same test-only ObjC candidate in all modes. The initial compiler used
an incompatible default CLT SDK (unknown architecture in .tbd); selecting the
existing staged Xcode 26.5 SDK solved the linker error without changing global
Xcode or installing tooling. Each mode launches only its own nonactivating
window, generated media and eight distinct temporary loopback listeners.
**Visual fixture caution:** the owner reported intermittent display flashing
during concurrent visual testing after the executions had completed. Even a
nonactivating window and native transparency can disrupt composition; this
experiment is a plausible contributor, not a confirmed sole cause. All exact
fixture processes exited and a scoped process inspection showed none remain.
No owner app was closed. The rerun script now refuses to start unless explicitly
invoked with `--allow-native-window` after owner permission; no more unattended
visual runs. This guard was added after the recorded successful/failed runs.
It fails on **any** TCP contact, even without request bytes.

| Mode (final exact fixture) | Actual renderer evidence | Native wrapper RSS, before/active/after | Forbidden TCP | Exit |
| --- | --- | --- | --- | --- |
| immutable | 158 pixel byte values; 482 ms preroll; 6 sibling releases; 1060×660 points at 2x | 78,266,368 / 85,393,408 / 75,333,632 B | 0 | 0 |
| hostile (header + document CSP) | 158 pixel byte values; 480 ms preroll; 7 sibling releases; callback Deny | 77,201,408 / 84,574,208 / 51,462,144 B | **2**: popup + navigation, neither sent HTTP bytes during recorder window | **1** |
| hostile-header-only | 158 pixel byte values; 316 ms preroll; 7 sibling releases; callback Deny | 78,757,888 / 85,016,576 / 83,017,728 B | **2**: popup + navigation, neither sent HTTP bytes during recorder window | **1** |

All three observed actual clock, pause, seek, resized snapshot, subordinate
native child removal, watchdog expiry, early compiler cancellation without
late mount, and simulated failure callback retirement. Only the immutable
mode passes its isolated test; the two hostile modes intentionally remain
red and the security gate fails. The immutable source has no scripts, links,
iframes or user input, and exactly the bounded generated video. The
separate earlier immutable run yielded 302 ms preroll and zero contacts.
These are native wrapper RSS observations, not total WebKit-process memory,
WAN comparison, physical capture/device, fullscreen, readiness protocol or
release measurements. No user media/permissions were accessed.

### Production baseline and draft preservation

- The draft's native library compile succeeded (one offline Rust worker,
  3m06s). Initial TypeScript check passed. It is not a final product source
  gate; the candidate's security failure supersedes compile success.
- Draft production JS 780,411 B exceeded unchanged 778,240 B by 2,171 B;
  CSS 163,767 against 163,840 B. No relaxed budget or additional minifier
  change to camouflage a rejected product route.
- All **14 draft files** preserved in the isolated T7 evidence archive
  `movie-party-m36-checks/m37b-rejected-consumer-integration-draft`;
  tracked patch and full copies of tracked/untracked source are retained.
  SHA-256 of source inventory
  `60eac7a35128e7f1e4ccf19eed4cc98a5618e76930e7ea526f0f2b6e2e8def95`.
  This is experimental evidence, not a product, build or branch to install.
- Only our rejected experimental product edits were restored. Exact
  `git diff --exit-code cf84b3ca -- src src-tauri package.json pnpm-lock.yaml
  Cargo.lock vite.config.ts` shows no production difference. Existing
  manual website/direct/official embed behavior and source contracts remain.
  No new production IPC/capability/native link, no changed source/lock.
- Re-ran strict TypeScript, ESLint and **934/934 frontend tests** (88 files),
  and production Vite build after restoring source. All **12 release build
  artifacts identical byte-for-byte** to the accepted M37A output.
  JS 777,400/778,240 B (840 B margin), CSS 163,667/163,840 B (173 B margin).
  Existing M37A native suite 196/196 plus two benchmarks remains evidence
  for identical production source, not a new native acceptance of the
  rejected child. No package installed, no Windows/hosted CI/push. No
  unnecessary new native build while parallel projects consumed memory.

### Original prompt crosswalk

| Section | Disposition |
| --- | --- |
| Platform | Native macOS real video in exact native prototype; Windows API review only, not actual verification; HOLD |
| Layout | Native child/window bounds and controlled sibling shown, integrated draft preserved but not released; actual packaged social/fullscreen/accessibility gate remains HOLD |
| Isolation | **Actual forbidden TCP contact** in both hostile variants; no arbitrary or remote consumer path retained; HOLD |
| Ownership | Isolated lifetime tests/early cancel/expiry/failure callback pass; actual room and renderer lifecycle of packaged interactive route unverified; HOLD |
| Required evidence | Only controlled real-media native fixture, no packaged Movie Party or physical Windows proof; HOLD |

The reports describe exact platform limits instead of substituting a test
application or preview for the original product scope.

Full original M37B cannot be accepted: interactive native remote isolation
failed on the actual macOS runtime, same native verification not run on
Windows, and all packaged Cinema evidence remains outstanding. This is a
finite **HOLD**, not GO; no move to M37C.

## Smallest safe continuation (requires the gate, not a workaround)

1. Retain existing explicit manual website room, authorized direct MP4/WebM
   (native guarded M37A transport) and the existing official YouTube embed.
   These are distinct capabilities; no automatic switch to an external
   browser or false website/in-app claim. An approved provider's documented
   embedded playback interface may support a specific route, but does not
   authorize arbitrary pages, tokens or protected playback.
2. Before enabling an interactive remote native child, establish a genuinely
   enforceable process/OS-level default-deny network authority. A candidate is
   an isolated helper with no network entitlement and a **strictly finite
   native-owned resource interface**, but whether system WebKit's separate
   network process inherits such restrictions must be measured, not assumed.
   Official system proxy/filter hooks alone are not proof that preconnection,
   DNS, WebSocket/WebRTC or renderer-created traffic cannot escape. Do not
   create a general website proxy or change OS/tailnet security policy.
   Keep content and main IPC isolated; require exact approved origin/document,
   typed bounded message/command authority and no credential collection.
3. On Windows separately validate an isolated WebView2 identity with
   independent storage, no host objects/IPC, default-denied permissions,
   popup/download/navigation, filters for all relevant request source kinds
   and process-level private-network enforcement. Run the identical hostile
   tripwire matrix before any route is exposed. Require real Windows machine
   and verified packaging environment rather than a macOS API claim.
4. Re-run the owned negative gates with **zero TCP contacts**, including
   navigation/popups, frame and subresource types, DNS/redirect transitions,
   IPv4/IPv6, controlled private ranges, WebSocket/WebRTC and lifecycle
   boundaries in an expressly isolated permitted environment. Then integrate
   only a specifically authorized, supported adapter into actual Cinema and
   prove real packaged video pixels, clock, pause/seek, focus, short-window,
   DPI/fullscreen, call/chat and room teardown on each platform. Measure
   cold startup, sustained CPU/RSS and existing aggregate bundle limits.
   Only this evidence can close M37B and authorize the next prompt.

Primary references: pinned local Wry 0.58.2 WKWebView implementation;
[Apple content JavaScript policy](https://developer.apple.com/documentation/webkit/wkwebpagepreferences/allowscontentjavascript);
[Apple WKWebViewConfiguration](https://developer.apple.com/documentation/webkit/wkwebviewconfiguration);
[Apple WK native content worlds](https://developer.apple.com/videos/play/wwdc2020/10188/);
[Microsoft CoreWebView2 request events](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2);
[Microsoft WebView2 security guidance](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/security);
[Tauri capability boundary](https://v2.tauri.app/security/capabilities/).

**Deeper static native-isolation research:** [Architecture research and finite reopen gate](M37B_NATIVE_ISOLATION_ARCHITECTURE_RESEARCH.md). It adds authoritative WebKit startup, Apple platform permission, cross-process scene composition and Windows-version evidence while leaving this actual failing runtime evidence unchanged. M37B remains HOLD.
