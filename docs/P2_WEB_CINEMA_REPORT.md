# P2: compatible website playback feasibility and honest fallback

**Result: real local WebKit decoding is demonstrated, but arbitrary third-party
in-app playback is not enabled.** This change ships a separately selected
website room for manual playback. Authorized direct MP4 (P1) and the existing
official YouTube player retain their in-app paths. No account integration (P3),
installed browser test, package, hosted run or remote write is part of P2.

## Original prompt, requirement by requirement

| Requirement | What is verified | What is not claimed |
|---|---|---|
| **1. Platform feasibility** | `scripts/check-p2-webkit-macos.sh` builds and runs an owned AppKit window with a separate WKWebView child and native sibling. The bundled 320×240 authorized fixture decodes real pixels, advances its clock, pauses, seeks, and resizes from 640×358 to 820×498 without covering the sibling. It verifies a native snapshot and child teardown. No installed Movie Party app or browser is involved. | Windows WebView2 is source/API research only. No packaged Tauri integration, fullscreen/exit, app keyboard integration, physical audio/call or legacy macOS run. The disposable fixture is muted and uses macOS 11+ APIs; no production minimum was raised. |
| **2. Isolation** | No remote capability or navigation is added to the trusted React shell; the pinned Tauri cap is still local `main` with `core:default`. The fixture uses an ephemeral WK data store, an explicit T7 content rule store, inert owned HTML, a separate script world and no message handlers. Its child can load only the owned `about:blank` document and inline media; loaded documents do not acquire production IPC. | Static source and a controlled fixture do not establish untrusted-site isolation across redirects, subresources, browser permissions and navigation. No exploit/payload tests or credential/protection work was conducted. Production therefore creates no arbitrary-site child and no remote playback bridge. |
| **3. Generic media and identity** | The fixture selects one of two explicit candidates, binds commands to an owned document/media generation, and refuses the old observation after replacement. The explicit manual option reuses `generic_source::SafeDestination`, the public destination policy, existing room creation ownership and the current Lobby view. | No claim for generic remote discovery, ad/background classification, SPA/frame/shadow variants, cross-origin media access, autoplay or site adapter compatibility, HLS/live continuity, or remote playback acknowledgments. Existing legacy provider code remains distinct, not an integrated adapter. |
| **4. Cinema and social coexistence** | Existing native and official YouTube paths still own Cinema. An explicit manual website room keeps existing membership, room chat, directed call signaling, Ghost and Privacy in the Lobby. A two-runtime test over real loopback QUIC checks those flows; no video file/transfer/session URL and no synthetic Ready, media-buffer acceptance or playback command are admitted. | The fixture's sibling layout is not a product Cinema acceptance run. No physical call capture, actual browser/profile opening, OS fullscreen, live hardware focus or window-level overlay acceptance. |
| **5. Unsupported-site handling** | Paste video link remains a checked direct path and does not launch a browser. Select **Website room (manual playback)** separately. Each person can type a public HTTPS page and press **Open in my browser**; when opened by the user, video stays outside the app and participants must match playback themselves. The existing official embed and direct MP4 are alternatives. Guest provider title selection no longer opens managed Chromium by itself; a current-title approval is needed, and selection changes retire it. | No verified in-app fallback for arbitrary websites or universal provider availability. Private/signed/account links are not handled by this website form; it does not act on another participant's URL. |
| **6. Evidence and cleanup** | Owned WebKit fixture, targeted native regressions, full local gates and unchanged ten-case real Chromium matrix present in the repo. Native tests use a fake handoff and fake key stores; they cover no launch on join/update, exactly one explicit approval, normal Ready/transfer refusal, active social features, and a stale room while DNS is outstanding. | Chromium matrix, packaged runtime, Windows, remote-site compatibility, renderer crash/recovery and endurance were not run for P2. No browser/credential probes or unauthorized sites. Native fixture and normal loopback evidence are not third-party support claims. |

## Why the production child is not enabled

- Pinned in `Cargo.lock`: Tauri and tauri-runtime-wry **2.13.0**, Wry **0.58.2**,
  objc2-web-kit **0.3.2** and webview2-com **0.39.1**. Tauri already enables
  `unstable` for its existing routes; child attachment remains an API stability
  consideration. The bundle's macOS floor is not overridden (`tauri-utils`
  default **10.13**); older platform behavior was not verified. A successful
  run on this machine cannot justify adding newer-only calls to production.
- A native container controls placement and lifetime; it is not itself a
  network or IPC boundary. Avoid arbitrary content in the privileged shell;
  keep per-document origin and native permissions explicitly scoped. Ordinary
  navigation callbacks and separate browser storage did not establish the
  independent network boundary required for arbitrary pages, each frame,
  and their adaptive media resources. No arbitrary protocol interception,
  page script execution interface, browser URL import, provider profile,
  provider access workaround, or weakened capability/CSP was introduced.
- Public HTTPS checking in the manual room is for the initial typed address.
  The system browser owns all subsequent redirects/navigation; Movie Party
  offers no guarantee about their behavior. A typed address remains local to
  the form and explicit OS handoff; Movie Party doesn't save or send it to the
  other participant. A single bounded worker prevents repeated DNS backlog; after
  five seconds the caller gets an actionable timeout and even a later DNS
  result cannot open anything. Leaving, joining another room or enabling
  Privacy invalidates pending handoff. Same-version hosts and guests are
  the verified path; an older guest has no manual-mode presentation and is
  not an acceptance target.
- Primary references: [Tauri Capabilities](https://v2.tauri.app/security/capabilities/),
  [Wry 0.58.2 WebViewBuilder](https://docs.rs/wry/0.58.2/wry/struct.WebViewBuilder.html),
  [Apple WKWebView](https://developer.apple.com/documentation/webkit/wkwebview),
  [Apple WKWebsiteDataStore](https://developer.apple.com/documentation/webkit/wkwebsitedatastore),
  [Apple WKURLSchemeHandler](https://developer.apple.com/documentation/webkit/wkurlschemehandler),
  [Microsoft WebView2 security guidance](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/security).

## Local verification

- Apple Silicon MacBook Air (Mac14,2), macOS 27.2.1; checkout, caches,
  fixture data and build outputs on T7. Standalone script: 2/2 real native
  owned-media runs, 158 distinct decoded byte values both times; preroll was
  **244 ms** and **562 ms**. These are fixture measurements, not comparative
  browser timing or a guarantee. The first off-screen experiment loaded
  metadata but did not advance; the passing fixture renders in its own
  non-activating window so no sign-in or installed browser is used.
- Frozen offline pnpm install, strict ESLint, **865/865** Vitest cases
  (76 files), TypeScript, production build, and the unmodified CI aggregate
  size gate passed. JS **778,134 / 778,240 B**, CSS **157,445 / 163,840 B**,
  largest asset **40,404 / 131,072 B**. No build target or budget changed.
  The first local run flagged two stale source assertions about the old
  exact JSX/text; the final suite preserves the direct-video gate, requires
  guest-specific wording, and adds explicit-fallback/shell-capability
  invariants.
- Pinned Rust 1.98.0, offline, one compile worker and one test thread.
  `cargo fmt --all --check` and
  `cargo clippy --workspace --locked --all-targets --all-features -- -D warnings`
  clean. Four scoped P2 cases passed: ordinary public-address classification
  with a pure DNS fixture, manual-room real two-runtime social/ownership
  flow including late Privacy/Leave, passive companion observer vs explicit
  existing-browser handoff, and current-title managed approval retirement.
- `cargo test --locked --workspace -- --test-threads=1`:
  **1,571 passed, 0 failed, 16 ignored**. This includes the retained authorized P1
  independent-origin libmpv playback and real loopback gates.
  Ignore markers are not passes; the real browser matrix was not run.
  The pre-existing duplicate `__EMBED_INFO_PLIST` warning from linking the
  YouTube example remains (also present in P1), not a Clippy failure.
- No hosted CI, package build/install, provider access, Windows runtime,
  browser application launch, private key/profile inspection or next prompt.

**M37B follow-up:** The [native isolation gate](M37B_WEB_CINEMA_ISOLATION_GATE.md) reproduced real forbidden loopback TCP contacts from popup/navigation activation even under strict candidate policies. The remote consumer route remains disabled; no M37B product acceptance is claimed. The P2 evidence above is unchanged.
