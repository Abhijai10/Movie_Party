# M7A — Cross-Browser Companion Architecture and Safari Support

## What shipped

- **Shared extension core** (`extension/core/`): protocol + message
  authentication (`protocol.js`, `auth.js`), secure pairing (`companion.js`
  `PAIR`), session lifecycle (`session.js`), media discovery (`discovery.js`),
  playback commands and position/readiness reporting (`companion.js`), tab
  selection, site permissions (`permissions.js`), error guidance
  (`protocol.js`). The core is injected with the browser namespace and calls no
  `chrome.*` name directly; `background.js` is namespace selection only
  (`browser ?? chrome`), which is what lets Safari run the same worker.
- **Safari package** (`safari/`): containing app (`MoviePartyApp.swift`), native
  bridge (`SafariWebExtensionHandler.swift`), minimal entitlements, and
  `scripts/make-safari-extension.sh` (converter + `xcodebuild`, with a dry-run
  that works without Xcode).
- **Backend**: the handshake carries an optional browser name, stored
  sanitized (Chrome/Edge/Safari, else "unknown") and display-only;
  `SafariCompanion` moved from *Unavailable* to *Scaffolding*.
- **UI**: Settings names the paired browser, explains that Safari needs no host
  manifest, and labels the extension-id field Chrome-or-Edge. The popup gains
  the report-now control the worker always supported and now uses
  `browser ?? chrome`.

## Architecture decision: how Safari talks to Movie Party

Safari ignores Chrome-style native host manifests and never starts a stdio
host; `sendNativeMessage` is relayed to the containing app's
`SafariWebExtensionHandler`. The bridge therefore replays the identical wire
format (`u32` little-endian length + JSON) onto the loopback listener Chrome
already uses, reading its port from `companion-endpoint.json`. Consequences:

- One trust model everywhere: the bridge is untrusted plumbing; the extension
  signs (HMAC over sequence, kind and canonical payload) and the app verifies
  every frame. A hostile bridge can drop or delay but not forge or rewrite.
- No new listening surface, no fixed port, no host manifest for Safari.
- The bridge holds no key and reads exactly one file (the endpoint document).

## Privacy and permissions

- The manifest keeps least privilege: `activeTab`, `scripting`, `storage`,
  `nativeMessaging`, plus explicit provider `host_permissions`; no `<all_urls>`,
  no `tabs` blanket read, no cookies/webRequest.
- Reads happen only after a deliberate click, only for the selected tab, only
  on the provider allowlist; navigation and playback control stay refused in
  the protocol with their reason shown.
- Nothing reads passwords, cookies, authorization headers, DRM keys or history;
  the source-contract test asserts the bridge mentions none of them.

## Storage model

Unchanged: session key and capability list in the extension's local storage,
sequence persisted so a suspended worker never replays, pairings in Movie
Party's SQLite. Settings live in browser local storage because the pairing is
per-browser-profile, not per-account.

## Defect found and fixed this milestone

The companion report paths reset the reported browser to a placeholder
(`"browser"`) on every report, so Settings would forget which browser paired
after the first report. Both writes are removed; the regression test
`ordinary_frames_cannot_change_the_reported_browser` pins that identity is set
at pairing and cannot be relabelled mid-session.

## Verified

- `npx vitest run` — 532 passed.
- `npx tsc --noEmit`, `npx eslint . --max-warnings=0` — clean.
- Extension suite (6 files) — 41 passed, incl. namespace selection and the
  Safari-bridge contract test.
- `cargo test --lib companion` — 43 passed (pairing, replay, sanitization).
- Browser check of the companion settings fixture at 390/768/1440 — texts
  render, no overflow, clipping, overlap or low contrast.
- `scripts/make-safari-extension.sh --dry-run` — validates inputs, prints the
  build commands.

## Not verified / open

- The Safari `.app` build: Xcode is not installed on this machine
  (`xcodebuild` requires full Xcode, not Command Line Tools). Run
  `scripts/make-safari-extension.sh` on a Mac with Xcode.
- No real Safari enablement, site permission or pairing has been observed; the
  Safari rows in `COMPANION_SETUP.md` stay PARTIAL.
- Playback control and navigation remain refused for every browser until they
  are observed working on a real provider page.
- Chrome/Edge behaviour is unchanged and still proven by the extension suite
  and the Rust loopback tests, not by a live unpacked run.
