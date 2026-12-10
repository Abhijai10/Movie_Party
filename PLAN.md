# PLAN.md — M7A: Cross-Browser Companion Architecture and Safari Support

## Goal and users

People watching together already have a browser they trust and are signed in to.
Today the existing-browser companion works only in Chrome. M7A turns the
extension into a shared cross-browser core used by Chrome and Edge today and by
Safari through a containing app, without weakening any M1B control: pairing by
short code, per-message HMAC over the full payload, protocol-version
negotiation, replay-protected sequences, and a selected tab on an allowlist of
provider sites. "Working" means: the same core drives the Chrome/Edge service
worker; Safari ships as a packaged web extension whose native bridge relays the
same authenticated frames to Movie Party's loopback; managed Chrome remains a
fallback provider, untouched.

## Scope

In scope: shared extension core extraction; Safari containing app + native
bridge; Rust companion-side changes to accept Safari clients and publish a
well-known loopback port; UI guidance for Chrome/Edge/Safari; surfacing worker
capabilities the popup never exposed; distribution workflow (no mandatory cost)
and accurate signing/entitlement docs; regression tests.

Out of scope for now: App Store distribution, Windows Safari, mobile Safari,
managed-Chrome changes beyond keeping it working, new provider sites, new
playback capabilities beyond what the protocol already defines.

## Architecture

- Shared core (`extension/core/`): pure, browser-agnostic modules — pairing,
  message authentication (WebCrypto HMAC), protocol versioning, session
  lifecycle state machine, media discovery, playback commands, position and
  readiness reporting, tab selection, site permissions, error guidance. The
  core receives a platform object (`native`, `tabs`, `storage`, `scripts`) so
  no `chrome.*` call is inside it; `background.js` becomes the Chrome/Edge
  wiring that injects `chrome` (with `browser` preferred where present).
- Native messaging stays Chrome/Edge-shaped: a stdio host
  (`companion-host/`) registered in each browser's NativeMessagingHosts
  directory, relaying frames to Movie Party's loopback listener.
- Safari is different by platform rule: `sendNativeMessage` is relayed only to
  the containing app's `SafariWebExtensionHandler`; Safari ignores host
  manifests. The bridge (`safari/`) is a Swift handler that re-frames the same
  JSON onto the same loopback listener over a well-known local port, so the
  trust model is identical: the bridge is untrusted plumbing; every frame is
  still code-authenticated (handshake) or HMAC-verified (all others).
- Loopback: `app_runtime/companion.rs` keeps its dynamic port and additionally
  binds a fixed well-known port on 127.0.0.1 while the companion is on; the
  endpoint document records it. No secrets in the endpoint or in transit
  beyond what the protocol already signs.
- Coordinator: Safari reports arrive through the same loopback handler and
  provider reconciliation, so the unified playback coordinator remains the
  only sync authority. The SafariCompanion adapter's capability matrix is
  updated honestly (reports yes; control stays refused until verified).
- Data model: unchanged (pairings in SQLite; extension secrets in
  `chrome.storage.local` — Safari's equivalent storage is used by the same API
  surface).
- Secrets: none in code, links, or endpoint files. Pairing codes expire.

## Risks and assumptions

- Xcode is not installed on this machine, so the Safari containing app is
  provided as converter script + Swift sources + entitlements; the build step
  itself needs Xcode and is documented, not verified here.
- Safari MV3 service workers need Safari 16.4+; the popup is the same core.
- A fixed loopback port can be occupied; the app degrades to Chrome-only
  companions and reports it, it never widens permissions to compensate.
- Assumed: the well-known port is 47990 on 127.0.0.1, loopback-only.

## Phase 1: Shared extension core (Chrome/Edge unchanged behaviour)

Goal: one core, two browsers, no behaviour change.
- [ ] Extract `extension/core/*` (protocol, auth, pairing, session, discovery,
      commands, reporting, tab selection, permissions, errors) with an
      injected platform API; `background.js` wires it to `chrome`/`browser`.
- [ ] Existing extension tests updated to the new module paths, assertions
      unchanged; new tests cover namespace selection and platform injection.
- [ ] Manifest unchanged (MV3, least privilege).

Acceptance: vitest extension suite green; `node --check` on all worker files.

## Phase 2: Safari-capable companion backend

Goal: Movie Party accepts Safari's bridge with the same security gates.
- [ ] Well-known loopback port bound while the companion runs; recorded in
      the endpoint document; bind failures reported, never fatal to Chrome.
- [ ] Handshake records the client browser; status surfaces it.
- [ ] SafariCompanion adapter readiness updated honestly in the registry.

Acceptance: `cargo test --lib` companion tests green, incl. new regression.

## Phase 3: Safari containing app and native bridge

Goal: a buildable Safari package from this repository.
- [ ] `safari/` — `SafariWebExtensionHandler` Swift bridge (frame in, loopback
      round-trip, reply), containing app entry point, entitlements (App
      Sandbox + outbound-only local networking), Info.plist.
- [ ] `scripts/make-safari-extension.sh` — converts `extension/` with
      `xcrun safari-web-extension-converter`, injects the Swift bridge; fails
      loudly when Xcode is missing.

Acceptance: script syntax-checked and dry-run mode works without Xcode; full
build documented as requiring Xcode (not verifiable on this machine).

## Phase 4: UI, distribution and docs

Goal: a user can follow the flow without reading code.
- [ ] Popup exposes the worker's report-now capability; Settings companion
      section names the browser and shows Safari's enable-permission step.
- [ ] `docs/COMPANION_SETUP.md` — Chrome/Edge/Safari install, signing and
      entitlement requirements, no-cost private-beta workflow, privacy notes.

Acceptance: browser checks at 390/1280 on the settings fixture; docs reviewed
against the code.
