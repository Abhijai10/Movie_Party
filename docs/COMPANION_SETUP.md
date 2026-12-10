# Existing-browser companion — install, connect, remove

The companion is **opt-in**. Managed Chrome remains the default provider path, and
nothing in this document happens unless you choose it.

The companion lets Movie Party use a provider tab you already have open, in the
browser you already use, instead of launching a separate managed browser. It is
built for the case where a provider works better in your normal profile.

## What it can and cannot do

| | |
|---|---|
| **Can** | Recognise the provider tab you choose, report the title and the playback position of that tab |
| **Cannot** | Play, pause or seek for you; move your tabs; read any tab you did not choose; read cookies, passwords, auth headers or history |
| **Default** | Off. Movie Party never starts the listener, installs a host, or loads an extension by itself |

Playback control and navigation are switched off in the protocol itself, with the
reason shown in Settings, because neither has ever been observed working on a real
provider page. Nothing pretends to work.

**The companion has not been verified against a real provider page or a second
device.** If it fails, use managed Chrome — that path is the supported one.

## Requirements

- Google Chrome or Microsoft Edge, current stable, on **Windows 11 x64** or **macOS**.
  **Safari** on macOS 16.4+ (Ventura or later) with the packaged Movie Party app —
  see the Safari section below; it needs no host manifest.
- Movie Party running, with a provider party in progress or about to start.
- You are already signed in to the provider in that browser. Movie Party never
  handles, stores or automates provider credentials.

## 1. Load the extension

The extension is not in a store. Load it as an unpacked extension:

**Chrome** — open `chrome://extensions` → switch on **Developer mode** (top right) →
**Load unpacked** → choose the `extension/` folder of this repository (or the folder
next to the Movie Party app).

**Edge** — open `edge://extensions` → switch on **Developer mode** → **Load unpacked**.

After loading, the extensions list shows the extension with an **ID** — 32 lowercase
letters. Copy it. That ID is what pins the local bridge to your extension, so it is
deliberately not guessed or wildcarded.

## 2. Turn the companion on

Movie Party → **Settings → Providers → Companion** → **Use my existing browser**.

Until you click that, nothing is listening and the browser cannot reach the app.

## 3. Install the browser host

Paste the extension ID into the field and choose **Install browser host**. This
registers one native messaging host, named `desktop.movieparty.companion`, whose
`allowed_origins` contains exactly the one extension ID you pasted. It writes no
other browser setting and removes nothing.

On macOS the manifest is written for **both** Chrome
(`~/Library/Application Support/Google/Chrome/NativeMessagingHosts`) and Edge
(`~/Library/Application Support/Microsoft Edge/NativeMessagingHosts`), because
supporting one and documenting the other would be a half-truth. **Remove browser
host** deletes both.

**Windows only:** Chrome and Edge look up native hosts in the registry, so after
installing, add the key that points at the manifest Movie Party reports:

```bat
reg add "HKCU\Software\Google\Chrome\NativeMessagingHosts\desktop.movieparty.companion" /ve /t REG_SZ /d "C:\Users\<you>\AppData\Local\Google\Chrome\NativeMessagingHosts\desktop.movieparty.companion.json" /f
```

For Edge, use `HKCU\Software\Microsoft\Edge\NativeMessagingHosts\...` with Edge's
own path. Only your own registry hive (`HKCU`) is touched.

## 4. Pair

Movie Party shows an 8-character pairing code under Settings → Providers →
Companion. Open the extension's popup, paste or type that code, and choose
**Pair with Movie Party**. Pairing works the same in Chrome, Edge and Safari;
Settings shows which browser is paired.

## Safari on macOS

Safari loads web extensions only from a packaged containing app, and it does not
run Chrome-style native-messaging hosts: `browser.runtime.sendNativeMessage` is
relayed to the containing app's `SafariWebExtensionHandler` instead. Movie Party
therefore ships a small bridge that replays the same signed frames onto the same
loopback listener Chrome uses, discovering the port from the endpoint document
Movie Party publishes while the companion is switched on. The bridge holds no
keys and decides nothing — the extension still signs every message and the app
still verifies every frame exactly as it does for Chrome.

Build and install (macOS with Xcode installed):

```sh
scripts/make-safari-extension.sh
```

This runs `xcrun safari-web-extension-converter` on `extension/`, swaps in the
Movie Party bridge (`safari/SafariWebExtensionHandler.swift`) and builds the
app with `xcodebuild`. Then:

1. Open the built **Movie Party** app once.
2. Safari → Settings → Extensions → **Movie Party Companion** → Enable.
3. Allow the provider sites you want (per-site, not blanket).
4. In Movie Party: Settings → Providers → Companion → pair with the code.

**Signing and entitlements.** For local development and private beta, the app
builds unsigned or with an ad-hoc signature; Safari accepts it after one manual
enable because it is launched by you. Distribution outside your machine needs a
paid Apple Developer account: sign the containing app with a Developer ID
certificate (`codesign --options runtime`) and notarise it; the App Store path
instead signs with an Apple Development/Distribution profile. The entitlements
shipped in `safari/MovieParty.entitlements` are deliberately minimal —
`com.apple.security.app-sandbox` plus outbound-only networking
(`com.apple.security.network.client`); there is no `network.server`, no file
access, no user-selected files, no Apple Events. Do not add entitlements to
work around a problem; widen the *feature* and its test instead. Nothing in
this workflow disables Gatekeeper, SIP, or any browser or OS security control.


The code is short-lived and stops working after five attempts; **New pairing code**
issues another. On success Movie Party returns a session key over the loopback
channel the browser already pinned to your extension ID.

Every later message is signed with that key, bound to its **sequence number, its
operation, and its payload** — so a captured message cannot be replayed, pointed at
a different action, or have its URL, title or playback position rewritten in
transit. The key is held by the extension (`chrome.storage.local`) and by Movie
Party for the session; it is not a secret the app can keep from the browser,
because the browser is the side that signs. What the protocol has no way to ask for
is anything else.

The extension and the app must speak the same **protocol version** (currently 2).
If you update one, reload/reinstall the other; a mismatch is reported as
`VersionMismatch` with words, not as silent failures. Updating also requires pairing
again — the app drops the old session key when it starts with the new version.

## 5. Use it

Open your provider title in a normal browser tab on a supported host
(`youtube.com`, `netflix.com`, `primevideo.com`, `amazon.com`, `hotstar.com`,
`jiocinema.com`), then click the extension → **Use this tab**.

Nothing is read until that click. A tab on any other site is refused before Movie
Party sees its address, and the refusal is shown instead of a silent failure. If the
tab navigates or closes, the session ends and says so.

## 6. Remove it

- **Remove browser host** in Settings deletes the manifest files.
- **Unlink browser** drops the session key, so an extension left loaded keeps no
  access.
- To finish removal, remove the extension in `chrome://extensions` or
  `edge://extensions` (your browser's action, not ours), and on Windows delete the
  `HKCU` key you added.

Uninstalling Movie Party leaves the browser host manifest behind until you remove it
— that is deliberate, because silently editing a browser's configuration from an
uninstaller is not something this app does.

## Manual verification rows

Tiers follow `PROVIDER_VERIFICATION_CHECKLIST.md`. `AUTOMATED` means a test in
this repo drives the real code path; `LIVE` means it was watched through a real
browser; `BLOCKED` names what has to exist before the row can be answered.

| # | Check | Chrome macOS | Chrome Windows | Edge macOS | Edge Windows |
|---|---|---|---|---|---|
| C1 | Load unpacked, host installed, pairing succeeds | PARTIAL — the worker itself is driven end-to-end with a chrome stub (`extension/background.test.js`: pairing with a base64url key, payload-bound token, sequence resume, refusal handling); a real unpacked extension + packaged app has never been run | — | — | — |
| C2 | A provider tab is recognised and reported | AUTOMATED (`a_reported_provider_tab_becomes_a_real_selection`, `a_playback_report_updates_the_selected_tab_without_naming_a_url`) — not yet driven from a real extension page | — | — | — |
| C3 | A non-provider tab is refused and nothing is sent | PASS, AUTOMATED (`off_allowlist_tabs_and_unsupported_providers_are_refused_nothing_stored`, `content_reports_are_limited_to_supported_provider_hosts`) | — | — | — |
| C4 | Play/pause/seek stay switched off with their reason | PASS, AUTOMATED (`a_capability_the_user_never_granted_stays_switched_off`, `capabilities_that_were_never_observed_stay_switched_off`) | — | — | — |
| C5 | Extension absent → `ExtensionMissing` wording, not a hang | PARTIAL — the code and its guidance exist and are unit-tested; the in-app wording path (`companionState.test.ts`) has not been seen with the extension genuinely missing | — | — | — |
| C6 | Permission prompt declined → `PermissionDenied` recovery | BLOCKED — needs a live browser permission prompt | — | — | — |
| C7 | Tab closed or navigated → `TabChanged`, session ends cleanly | PASS, LIVE (macOS, 2026-10-26, real Chrome: `real_chrome_follows_active_tabs_and_detects_closed_targets`) | — | — | — |
| C8 | Wrong extension version → `VersionMismatch` | PASS, AUTOMATED (`a_version_disagreement_fails_closed`, `version_negotiation_fails_closed`) | — | — | — |
| C9 | Six bad pairing codes → locked out, new code required | PASS, AUTOMATED (`a_guessed_code_is_cut_off_rather_than_offered_forever`) | — | — | — |
| C10 | Movie Party closed → ordinary browsing unaffected | BLOCKED — needs a real managed-Chrome session to close under | — | — | — |
| C11 | Removal leaves no host manifest and no access | PARTIAL — manifest shape and per-browser registration are tested (`the_host_manifest_never_trusts_more_than_one_extension_id`, `the_host_is_registered_for_every_supported_browser_not_just_one`, `unlinking_stops_a_left_behind_extension_from_keep_reporting`); removal from the real profile directories was not inspected | — | — | — |
| C12 | Selected content reaches the guest over the existing sync path | BLOCKED — needs two devices and a running party | — | — | — |

## Run log

| Date | What ran | Result |
|---|---|---|
| 2026-10-26 | `MOVIE_PARTY_ALLOW_VISIBLE_CHROME=1 cargo test --lib providers::chrome -- --include-ignored` | Real Chrome launched and driven over CDP on a managed profile: launch/evaluate, active-tab following, closed-target detection, profile persistence across close/relaunch, launch-timeout tree reaping. 40/40 after the YouTube player-wait fix. |
| 2026-10-26 | Companion unit + loopback integration suites (`companion::*`, `app_runtime::companion::*`) | All green; the loopback handshake test opens a real TCP listener and refuses off-origin/off-allowlist frames. |
| 2026-10-28 | Protocol v2: payload-bound MAC, sequence persistence across worker restarts, `reportPlayback` without a URL, attempt counter saturation. `extension/background.test.js` drives the real service worker with a chrome stub; Rust companions tests re-sign what they send. | Green. A real unpacked extension in a real browser profile is still not part of any run (C1). |
| — | Anything requiring the extension UI in a real browser profile | Not performed. C1, C6, C10, C12 stay blocked. |
| 2026-12-10 | M7A: shared core extracted (`extension/core/`), Safari containing app + loopback bridge written (`safari/`), packaging script with a working `--dry-run`, handshake carries the browser name (sanitized, display-only), Settings/popup surface it. vitest 532, extension suite 41, Rust `--lib` companion tests 43 green. | Green. The Safari `.app` build itself needs Xcode, which is absent on this machine — the build step is documented, not executed; no real Safari pairing has been run. |
