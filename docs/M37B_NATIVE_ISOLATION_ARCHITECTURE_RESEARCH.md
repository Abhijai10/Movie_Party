# M37B native isolation — deeper architecture research (HOLD)

**Owner decision:** Hold for full native-isolation research. M37B is still
open; the original interactive system-webview security gate must not be
redefined or skipped. Do not begin M37C or claim a production Web Cinema.

This is a bounded static research follow-up to
[M37B's native isolation evidence](M37B_WEB_CINEMA_ISOLATION_GATE.md), not a
new implementation or device test. The approved M37A production code remains
exactly `cf84b3ca8ced0a2b3402fbaeb219d980f379cd3e`, with local test/report
baseline `203cbdeb595caae29c98d55f7e371991bf09d9cd`.
No visible windows, OS permission/capability/filter/system policy changes,
signed helper, installed app, external provider session, network probe, proxy,
traffic interception or package build occurred in this pass.

## Decision summary

A supported **cross-process UI composition** mechanism exists on macOS,
but it does not solve WebKit's network privileges. Current upstream WebKit
explicitly checks that sandboxed UI clients can use networking services at
startup. A no-network helper is therefore **not an established supported
WKWebView solution**, even for immutable content. Apple also states that
ordinary Local Network privacy does not restrict WKWebView-originated
traffic. Our actual previous native test already proved two forbidden TCP
contacts (popup and ordinary navigation) despite CSP, content rules and
native navigation denial. No available application-level callback or
permission flag meets the exact network gate.

The strongest future native design combines a dedicated ordinary UI
extension (macOS) or a distinct AppContainer-bound WebView2 host (Windows)
with verified OS enforcement for the genuine networking processes. Such a
design requires separate explicitly authorized signing, system-policy
and isolated-platform testing; it is not currently implemented or approved.
The alternative that is usable without that expanded trust boundary is only
the existing native direct-file route and legitimate provider-specific
embeds. It is not the requested arbitrary interactive Web Cinema.

## 1. Exact macOS and current product context

- Actual host `sw_vers`: macOS **27.2.1**, build **26B131**; M2 Air 8 GB
  from the preceding verified hardware context. Staged SSD Xcode SDK
  MacOSX26.5. This research read public SDK headers, pinned source and
  authoritative documentation only; installed WebKit binary internals
  were not inspected or patched.
- Tauri/runtime-wry 2.13.0; Wry 0.58.2. `src-tauri/tauri.conf.json` does not
  override the existing default macOS minimum, signs ad hoc by default,
  and does not enable hardened runtime. No floor/signing/capability change
  proposed without owner approval.
- Accepted native Cinema uses libmpv, bounded native RGBA surface behind
  the trusted React webview, with AppKit CALayer on macOS and child HWND on
  Windows (`src-tauri/src/media/player/native_surface.rs`). The real
  room runtime uses authenticated QUIC and existing WebRTC mic/camera
  from the trusted shell. A network-disabled whole Tauri app would break
  those connections and existing user-approved capabilities.
- `src-tauri/capabilities/default.json` is scoped to the main window
  (`core:default` and fullscreen); no remote capability was added. Tauri
  documents that app-registered commands are broadly available by default
  to its windows/webviews, so a different child label alone is not the
  required isolation. An ordinary native child should not be registered
  as a Tauri remote invocation target at all. [Tauri capabilities](https://v2.tauri.app/security/capabilities/),
  [configuration](https://v2.tauri.app/reference/config/).
- Existing capabilities in `providers/sync.rs`: YouTube officially embedded;
  other subscription providers `EXTERNAL_ONLY`. M37A direct MP4/WebM uses
  approved bounded native fetch/validation. It explicitly does not load
  arbitrary webpage markup or protected/live adaptive formats.

## 2. macOS network boundary: evidence that ordinary alternatives fail

| Mechanism | What it genuinely does | Why it cannot close M37B |
| --- | --- | --- |
| WK navigation policies / CSP / content rules / disabled script | Scope document behavior and navigation, restrict many website resources | Actual prior hostile native fixture contacted two distinct forbidden loopback socket listeners before/alongside popup and navigation refusal; absence of HTTP bytes is not adequate. |
| App-bound domains | Restrict top-level navigation and privileged injection APIs | WebKit explicitly permits third-party embedded frames outside the app-bound set; not a comprehensive socket boundary. [WebKit App-Bound Domains](https://webkit.org/blog/10882/app-bound-domains/). |
| Custom scheme handler | Serve app-owned resources for new URL schemes | Apple expressly prohibits registering a handler for HTTPS, already handled by WebKit. It cannot act as an intercept-all network firewall. [WKWebView scheme handler](https://developer.apple.com/documentation/webkit/wkwebviewconfiguration/seturlschemehandler%28_%3Aforurlscheme%3A%29). |
| Per-data-store proxy config | An application-level routing override, public SDK macOS 14+, includes a no-failover configuration | No authoritative guarantee located for all browser network-service, DNS and other out-of-band traffic as a default-deny process enforcement contract; no arbitrary markup proxy or traffic routing change authorized. [WKWebsiteDataStore](https://developer.apple.com/documentation/webkit/wkwebsitedatastore/proxyconfigurations-cdc1), [ProxyConfiguration](https://developer.apple.com/documentation/network/proxyconfiguration). |
| SwiftUI `WebPage` configuration | New system WebKit wrapper; can control whether subresources load | Still WebKit, not independent OS connect policy. Loading no subresources cannot substitute for a compatible website's scripts, adaptive media or navigation. [loadsSubresources](https://developer.apple.com/documentation/webkit/webpage/configuration/loadssubresources). |
| Ordinary macOS Local Network privacy | OS TCP/UDP checks for qualifying local-network traffic since macOS 15 | Apple specifically excludes WKWebView-originated traffic from this permission and excludes VPN interfaces from its local-network definition. Extension state generally follows containment app. Changing the setting would not establish Web Cinema private/loopback/Tailscale safety and could disrupt existing authorized local calls. [TN3179](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy.md), sections Local network operations/App extension considerations. No changes made. |
| No-network App Sandbox helper | True OS-imposed capability restriction for directly responsible sandboxed process | Current upstream WebKit checks the sandboxed UI client's access to network services before auxiliary initialization. A no-network WKWebView helper is not a supported public contract; see exact finding below. |

### Source-level finding: WebKit startup rejects the desired minimal helper

Current Apple-maintained WebKit upstream
[`XPCServiceEntryPoint.mm`](https://raw.githubusercontent.com/WebKit/WebKit/main/Source/WebKit/Shared/EntryPointUtilities/Cocoa/XPCService/XPCServiceEntryPoint.mm)
lines 47–63 implements `XPCServiceInitializerDelegate::checkEntitlements`.
For a sandboxed macOS client, the check permits startup when the client has
the outgoing-network entitlement; without it, the code evaluates whether
the client can reach a system networking service and rejects initialization
if denied. The nearby FIXME explicitly identifies this as an outstanding
restriction for WebKit clients without networking. This is an authoritative
upstream implementation, not a claim that we inspected the installed closed
system runtime's exact execution. [Historical upstream bug 131942](https://bugs.webkit.org/show_bug.cgi?id=131942)
also documents requiring networking entitlement until a process can
guarantee it cannot access the network.

A process created by normal fork/exec under a sandbox inherits the host's
sandbox capabilities. A distinct bundled XPC service can have different
entitlements, but only its own process restrictions are documented; the
separate WebKit networking/renderer processes must still be accounted for.
[Apple sandbox violation debugging](https://developer.apple.com/documentation/security/discovering-and-diagnosing-app-sandbox-violations),
[Creating XPC services](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingXPCServices.html),
[network client entitlement](https://developer.apple.com/documentation/BundleResources/Entitlements/com.apple.security.network.client).

**Disposition:** do not add the networking entitlement or any networking
service exception to make an allegedly no-network helper work. Do not rely
on an undocumented SPI, alter WebKit, modify host system policy, or test this
on the owner's physical machine without new approval. A headless run that
only failed startup would not advance the product goal. A headless run that
loaded an inert document also would not prove all actual network
subprocesses cannot contact private addresses. No new headless executable
was built or launched in this pass.

## 3. Cross-process compositing: a supported macOS candidate, separate from egress

New concrete candidate found in authoritative docs/local SDK:
**ExtensionKit EXHostViewController** is an AppKit NSViewController that
hosts an extension-owned remote UI scene. The OS hosts the opaque scene
and provides scene-specific XPC activation/deactivation callbacks.
[EXHostViewController](https://developer.apple.com/documentation/extensionkit/exhostviewcontroller),
[Including extension-based UI](https://developer.apple.com/documentation/extensionkit/including-extension-based-ui-in-your-interface.md),
[ExtensionFoundation](https://developer.apple.com/documentation/extensionfoundation/adding-support-for-app-extensions-to-your-app.md).
The local SDK `EXHostViewController.h` verifies macOS 13 availability;
the modern programmatic extension-point definitions use macOS 26
(`AppExtensionPoint` in local public SDK Swift interface). Bundle-only
extension scope is the default, appropriate for this design, not
third-party-published extensions.

A distinct bundled ordinary UI extension, configured for a fixed authorized
source and a scene-owned native view, could in principle replace the
experimental in-process sibling and keep the parent Cinema controls,
social/call and coordination in the trusted Tauri process. Use only
exactly versioned typed scene operations/observations, bound to current room,
adapter and generation, no host-object bridge, no remote web message
authority, no room secret/call token or imported profile in the extension.
One active scene, lazy mount; revoke on source, room, scene or process
change and return to existing supported route only by explicit user action.

However, **Apple's Enhanced Security helper extension cannot present UI**:
the [Enhanced Security helper docs](https://developer.apple.com/documentation/xcode/creating-enhanced-security-helper-extensions.md)
separate headless processing from host presentation. Its restricted helper
template cannot simply be combined with a hosted interactive WKWebView
scene. A normal UI extension remains a promising layout/ownership mechanism
but does not resolve the no-network WebKit startup check or establish
network-service egress authority. It also implies separately bundled extension
targets, signing and version guards; original macOS floor must remain
unchanged unless explicitly approved.

Consider an offline decoder helper exposing only bounded authorized media
samples to the existing native renderer if product scope is later changed.
That can be a legitimate native media architecture without loading remote
web content, but it is not arbitrary interactive Web Cinema and is not
needed merely to duplicate the accepted M37A renderer.

### Avoid screenshot streaming and extra browser bundles

Apple's `WKWebView.takeSnapshot` returns a native image, not a documented
smooth continuous offscreen browser/video and accessibility interface.
[WKWebView snapshot](https://developer.apple.com/documentation/webkit/wkwebview/takesnapshot%28with%3Acompletionhandler%3A%29).
IOSurface supports secure cross-task surface sharing
[IOSurface Mach port](https://developer.apple.com/documentation/IOSurface/IOSurfaceCreateMachPort%28_%3A%29),
but no supported API was established to export a fully interactive generic
system-webview/compositor surface into a host process with bounded input,
audio/accessibility/IME and fullscreen behavior. Do not capture protected
streams or use screen capture in place of authorized playback.

Raw example costs, not benchmark results: 1080p RGBA is 8,294,400 bytes
per frame and ~498 MB/s at 60 fps for one full copy (249 MB/s at 30 fps).
4K RGBA is ~33 MB/frame and ~1.99 GB/s at 60 fps before GPU upload,
synchronization, allocations and duplicate copies. A separate always-on
browser/helper plus render loop and call mesh is unattractive on 8 GB RAM.
The previous small immutable native fixture measured ~85.4 MB wrapper RSS
while active, **not** aggregate WebKit-process memory or a live-provider
cost. Ordinary system remote composition, if supported and proven, is
preferable to app-owned snapshot loops. No frame transport prototype or
performance claim is made in this pass.

## 4. Future approved OS boundary: a finite design, not an installed policy

Apple's NetworkExtension content filter is a real OS networking boundary.
Local SDK NEFilterFlow.h provides `sourceAppAuditToken` (macOS 10.15) and
`sourceProcessAuditToken` (macOS 13); the latter can identify the system
process when it opens a connection on an app's behalf. Both can be absent.
Its modern `remoteFlowEndpoint` (macOS 15) may be null at the initial flow
decision. Local SDK NEFilterProviderConfiguration.h explicitly does not
support the browser-flow setting on macOS; socket/packet filtering is the
relevant kind. Sources:
[flow audit token](https://developer.apple.com/documentation/networkextension/nefilterflow/sourceprocessaudittoken),
[remote endpoint](https://developer.apple.com/documentation/networkextension/nefiltersocketflow/remoteendpoint),
[NEFilterDataProvider](https://developer.apple.com/documentation/networkextension/nefilterdataprovider),
[Network Extension setup](https://developer.apple.com/documentation/xcode/configuring-network-extensions),
[entitlement](https://developer.apple.com/documentation/BundleResources/Entitlements/com.apple.developer.networking.networkextension),
[WWDC macOS networking extensions](https://developer.apple.com/videos/play/wwdc2019/714/).

A future candidate would combine a distinct ordinary UI extension identity
with a separately authorized OS boundary that can identify both source app
and actual auxiliary networking process, reject unknown authority and
unknown/nonpermitted destination before any prohibited connection is
established, and preserve normal trusted-app networking. Never infer network
ownership from a popup URL or a shared WebKit process name. If the particular
renderer traffic cannot be isolated without a rule touching owner Safari,
Tailscale or other applications, the design fails. A filter disconnect,
failure, uninstall or disabled state must keep the new route unavailable.
Credential/DRM protections and host policy remain intact; no generic
rewriting/interception proxy or arbitrary website injection.

The filter would need a distinct signed system extension, appropriate
Apple Developer provisioning/entitlement, system authorization, isolated
validation environment and explicit owner permission for new security/network
configuration. The existing ad-hoc Movie Party bundle and limited host
permissions do not supply these requirements. No global filter, admin/system
extension, DNS/privacy, VPN setting or entitlement was installed or changed.
The owner's laptop should not acquire a new network-wide service merely to
run a watch-party application. An isolated lab environment is the prerequisite
for evaluating this option, not the current production Mac.

## 5. Windows is a distinct follow-on, not a macOS substitute

- Microsoft supports real kernel AppContainer network/resource isolation;
  without network capability an isolated application cannot access the
  network. [AppContainer isolation](https://learn.microsoft.com/en-us/windows/win32/secauthz/appcontainer-isolation),
  [launch an AppContainer](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer),
  [MSIX AppContainer](https://learn.microsoft.com/en-us/windows/msix/msix-container).
  Existing Tauri full-trust desktop + NSIS package is not this. Microsoft
  documents a UWP WebView2 host but not that all its auxiliary browser/network
  flows satisfy this exact absence-of-capability contract.
  [UWP WebView2](https://learn.microsoft.com/en-us/microsoft-edge/webview2/get-started/winui2).
  Test distinct helper identity, no network capability/host objects or
  browser sign-in, bounded typed owned resource access, separately provisioned
  storage. Do not assume a renderer sandbox constrains browser/network service.
- A separate WebView2 UDF and exclusive access config isolates runtime
  browser process groups/storage; not proof of separate kernel egress
  identity. [Process model](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/process-model),
  [exclusive UDF access](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2environmentoptions2).
  If a real OS boundary is required, WFP ALE authorizes connection creation
  and can identify application/user and relevant AppContainer package
  identity. [WFP ALE](https://learn.microsoft.com/en-us/windows/win32/fwp/application-layer-enforcement--ale-),
  [ALE connection fields](https://learn.microsoft.com/en-us/windows/win32/api/fwpsu/ne-fwpsu-fwps_fields_ale_auth_connect_v6).
  Admin/scoped policy and actual runtime identity proof are prerequisites;
  do not block all shared WebView2 executables or modify the user's OS.
- Latest docs distinguish local and loopback permissions. In exact cached
  `webview2-com-sys 0.39.1` (Cargo.lock), the changelog identifies SDK
  **1.0.3650.58**, earlier than the new **1.0.4402.50** permission docs. No
  matching LOCAL_NETWORK/LOOPBACK_NETWORK enum was found in pinned bindings.
  Official WebView2 flags documentation states that Local Network Access
  checking is disabled by default and the new permission model remains
  version-dependent. It scopes web-origin access, not demonstrated OS
  connect-before-packet enforcement. [New permissions release note](https://learn.microsoft.com/en-us/microsoft-edge/webview2/release-notes/sdk/1-0-4392-prerelease),
  [permission kinds](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/winrt/microsoft_web_webview2_core/corewebview2permissionkind?view=webview2-winrt-1.0.4402.50),
  [flags](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/webview-features-flags).
  No binding update, flag change or assumption about actual installed
  Windows runtime. Public-origin HTTP permission is not proof for all
  navigation/preconnect, WebRTC/UDP, DNS/private routes or failure cases.
- Official composition controller provides a root visual target inside
  a host visual tree and input interfaces. It does not prove seamless
  composition across an independently sandboxed app process. Microsoft
  warns cross-process native SetParent can force child-process DPI
  awareness resets; a separate overlaid window would be poor for focus,
  clipping, fullscreen and accessibility. [Composition controller](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2compositioncontroller),
  [SetParent DPI behavior](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setparent).
  Keep this research separate until Windows actual native device/packaging
  evidence; no Windows build, tools, policy or test performed.

## 6. Approved-source product paths and proposed re-open criteria

The existing native guarded clear direct-file path (M37A) is a real
user-facing in-app implementation; keep it and existing official YouTube
embed without silently choosing the browser. If a content owner formally
provides a finite clear direct rendition via an approved interface, a narrow
typed route can feed the existing checked native pipeline (bounded ranges,
identity/digest, one adapter, no untrusted HTML). That meets the actual
watch-party objective for those **authorized media assets**, not the exact
system-webview or arbitrary-website requirement. Do not add such a
replacement feature without owner scope change. Official YouTube player API
has specific embedding eligibility and behavior constraints
[API](https://developers.google.com/youtube/iframe_api_reference),
[requirements](https://developers.google.com/youtube/terms/required-minimum-functionality).
Vimeo's [official player SDK](https://developer.vimeo.com/player/sdk) and
[reference](https://developer.vimeo.com/player/sdk/reference) provide a
possible additional explicitly authorized embed, subject to actual native
egress gate and content-owner/domain privacy rules. No private-link/referrer
workaround or protected media use. Netflix's
[supported browser/device help](https://help.netflix.com/en/node/30081)
and Amazon's
[Prime Video agreement](https://digprjsurvey.amazon.com/csad/help/node/G202095490)
do not establish an authorized generic in-app embedded consumer API.
No provider-specific credentials or actual commercial content accessed.
Do not assert unverified support for Hotstar or other arbitrary websites.

**Reopen only with new explicit authorization, in order:**
1. Supply an expressly isolated disposable macOS research environment
   matching supported OS/SDK, then a distinct real/isolated Windows
   environment. Confirm signing/packaging scope, owner-approved resources
   and that no personal credentials, production data, live provider
   accounts, real LAN or tailnet peers will be exposed. Do not spin up an
   extra VM on the owner's 8 GB Mac without resource permission.
2. If pursuing a no-network helper, first prove the supported independent
   process can initialize actual system webview and owned media while
   retaining OS network denial; never grant network-service exceptions to
   force startup. If Apple runtime refuses, stop that branch. If pursuing
   the network-capable UI extension + OS boundary route, obtain distinct
   entitlement/signing/system-policy permission for the isolated lab only.
   Keep the trusted provider/call/main app and unrelated tools unaffected;
   if runtime process identity cannot be reliably scoped, stop.
3. In the isolated authorized environment prove true kernel/OS enforcement
   and *zero* forbidden TCP/UDP/DNS connections for all responsible
   browser/network/GPU/helper process paths under actual hostile owned
   fixture, including initial navigation, popup, redirects, subresources,
   preconnection, IPv4/IPv6, private and virtual network routes,
   worker/media/WebSocket/WebRTC mechanisms and missing/failed filter.
   Use only disposable listeners and owned fixture addresses; absence of
   received HTTP bytes is not sufficient. No proxy/circumvention, no
   publishing a generic remote document before the gate.
4. Only after the isolation proof, validate a specific legitimate owned or
   expressly permitted fixture inside an actual private packaged application
   on each platform. Verify native composition, pause/seek/real clock,
   short-window/resize/DPI, keyboard/focus/accessibility/fullscreen,
   calls/video/audio/chat/ghost/privacy, exact teardown/renderer failure.
   **No visible window tests until separate current owner approval.**
5. Measure aggregate process-tree RSS/CPU, first frame, warm and cold
   p95, frame drops/buffering, responsiveness with simultaneous calls,
   and post-teardown recovery on relevant hardware. Compare to existing
   accepted direct player baseline, not 320×240 wrapper-only RSS. One lazy
   adapter, bounded queues and original aggregate JS/CSS budgets, no
   additional uncontrolled Chromium/Electron. Do not promise non-laggy
   playback merely from using a system webview.

## Reconciled acceptance

| Original M37B requirement | Deeper research result |
| --- | --- |
| System WebView macOS and Windows | Legal native composition APIs found, but no supported no-network WKWebView startup contract and no verified Windows process-level boundary; HOLD. |
| Existing Cinema layout/social | ExtensionKit candidate may preserve cross-process UI on macOS, Windows composition candidate separate; no packaged visual test, no route enabled; HOLD. |
| Strict security isolation | Prior actual private-contact failure, authoritative upstream and platform limitations; no safe consumer activation, no policy changes; HOLD. |
| Single lazy adapter/resource | Design specified; no implementation/benchmarks beyond prior immutable experiment; HOLD. |
| Actual packaged authorized video on both OSes | Requires isolated platform/permissions and later owner-approved visible validation; not substituted by static review; HOLD. |

This completes the requested deeper architecture research pass under current
permissions. It does **not** complete M37B. Production remains unchanged,
no M37C, no release or installation. Keep the original prompt open pending a
genuinely enforceable approved native boundary and real platform evidence.
