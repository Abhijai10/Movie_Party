# Existing-browser companion — install, connect, remove

The companion is **opt-in**. Managed Chrome remains the default provider path, and
nothing in this document happens unless you choose it.

The companion lets Movie Party use a provider tab you already have open, in the
browser you already use, instead of launching a separate managed browser. It is
built for the case where a provider works better in your normal profile.

## What it can and cannot do

| | |
|---|---|
| **Can** | Recognise the provider tab you choose, report the title, playback position, duration and buffer of that tab, and play, pause or seek that tab's player |
| **Cannot** | Move your tabs, open a title for you, change playback speed, read any tab you did not choose, read cookies, passwords, auth headers or history |
| **Default** | Off. Movie Party never starts the listener, installs a host, or loads an extension by itself |

Opening a title in your browser stays switched off in the protocol itself, with the
reason shown in Settings: choosing a tab and operating the player in it is one
consent, and pointing your browser at an address is a different one.

**Playback control is new in M7B.** It is applied to the tab's own `<video>` or
`<audio>` element, so it works on any page whose player is a standard media
element — YouTube and plain HTML5 pages included. A provider that plays inside a
cross-origin frame (an embedded player) is a different document and is reported as
`Unsupported` rather than pretended. A page that refuses the command says so:
`Blocked` (the browser's autoplay policy wants one click in the tab first),
`NoMedia`, `NotReady` or `Unsupported`. Movie Party never claims a pause it did not
get an acknowledgement for.

**Not verified against a real provider account or a second device.** See
`docs/M7B_REPORT.md` for exactly what ran and what is blocked.

## Requirements

- Google Chrome or Microsoft Edge, current stable, on **Windows 11 x64** or **macOS**.
  **Safari** 16.4 or later on macOS 13.3 (Ventura) or later, with the packaged
  Movie Party app — see the Safari section below; it needs no host manifest.
- Movie Party running, with a provider party in progress or about to start.
- You are already signed in to the provider in that browser. Movie Party never
  handles, stores or automates provider credentials.

## Private beta: what a tester installs

There is no store listing and no signed installer, so a private-beta tester installs
from a folder. Nothing here is signed on your behalf and nothing asks you to turn off
a browser or OS protection.

**Chrome / Edge (any supported OS)**

1. `chrome://extensions` → Developer mode on → **Load unpacked** → pick the
   `extension/` folder from the build you were given.
2. Movie Party → Settings → Providers → Companion → **Enable** (registers the native
   messaging host for that browser).
3. Copy the extension's ID into the host registration prompt if Movie Party asks for
   it; it is the ID shown on the extension's card.
4. **Pair**: Movie Party shows a short code, type it in the popup.
5. Open a provider title, click the extension, **Use this tab**.

**Safari 16.4 or later on macOS 13.3 or later**

Requires the full **Xcode** app on the tester's machine — Apple ships
`safari-web-extension-converter` and `xcodebuild` inside `Xcode.app`, not in the
Command Line Tools — because macOS only loads a Safari web extension from an app
bundle. `scripts/make-safari-extension.sh` builds it; then, once per Safari launch,
turn on Settings → Developer → **Allow unsigned extensions** (an ad-hoc build is not
listed without it), enable **Movie Party Companion** in Settings → Extensions, allow
only the provider site you are testing with, and pair the same way. No paid Apple
Developer account is needed for this: the build is ad-hoc signed.

**What testers should expect**

- The popup shows the tab's live clock and buffer; Movie Party's room follows it.
- If Safari refuses an automatic play, the popup says so and one click in the tab
  brings it back. Nothing is muted or forced.
- Removing the extension, or turning its site access off, ends the session; open
  tabs are not left being read.
- Reporting what the room does against what the tab does — especially seek and
  buffering on a slow connection — is the useful feedback in this phase.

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

The manifest names the Movie Party application itself. Chrome and Edge launch
that executable for every message; when the first argument is an extension
origin, the app runs only the stdio bridge — no window, no cinema — and exits
when the browser closes the port. There is no second binary to install or keep
in step.

**Windows:** Chrome and Edge look native hosts up in the registry, so a manifest
file alone is never read there. **Install browser host** therefore writes both
manifest files *and* both registry values:

```
HKCU\Software\Google\Chrome\NativeMessagingHosts\desktop.movieparty.companion
HKCU\Software\Microsoft\Edge\NativeMessagingHosts\desktop.movieparty.companion
```

**Remove browser host** deletes the keys again. Only your own registry hive
(`HKCU`) is touched. To check by hand:

```bat
reg query "HKCU\Software\Google\Chrome\NativeMessagingHosts\desktop.movieparty.companion"
```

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

This runs `xcrun safari-web-extension-converter` on `extension/`, replaces the
generated native handler and the generated app entry source with ours
(`safari/SafariWebExtensionHandler.swift`, `safari/MoviePartyApp.swift` — both are
already referenced by the generated project, so the build picks them up), names
`safari/MovieParty.entitlements` to `xcodebuild` as `CODE_SIGN_ENTITLEMENTS`, and
builds the app. Then:

1. Build with **Sign to Run Locally** (the default for an account-less project: team
   `None`, identity `-`). Xcode may be needed once for the GUI flow
   (Signing & Capabilities, both targets); `scripts/make-safari-extension.sh` does the
   same from the command line with an ad-hoc signature.
2. Safari → Settings → Developer → **Allow unsigned extensions** (Safari's own naming
   since 17; the Develop → Allow Unsigned Extensions menu item before that). Safari
   resets this every time it quits, so repeat it after a restart.
3. Safari → Settings → Extensions → **Movie Party Companion** → Enable, and allow the
   provider sites you want (per-site, not blanket).
4. In Movie Party: Settings → Providers → Companion → pair with the code.

**Prerequisites and what is missing on this machine.** Check them with:

```sh
xcode-select -p                       # must print /Applications/Xcode.app/Contents/Developer
xcrun safari-web-extension-converter --help
xcodebuild -version
```

This machine has only the Command Line Tools (`/Library/Developer/CommandLineTools`,
macOS 27.2.1, Swift 6.4.2), so the converter and `xcodebuild` are absent and the
packaging step is not run. The owner action, once, is:

```sh
# install Xcode from the App Store, then:
sudo xcode-select --switch /Applications/Xcode.app/Contents/Developer
sudo xcodebuild -license accept
xcodebuild -runFirstLaunch
```

Do not substitute a Chrome build for a Safari check: the extension API surface,
the native-message bridge and Safari's own permission prompts are all different.

**Signing and entitlements.** For local development and private beta no Apple
Developer account is involved: the app builds ad-hoc (or unsigned) and Safari loads
it while **Allow unsigned extensions** is on, which is why that toggle is a per-launch
step. Ad-hoc is fine for your own machine; a build handed to someone else needs
either their own Xcode build or a paid account to sign with a Developer ID
(`codesign --options runtime`) and notarise. The entitlements shipped in
`safari/MovieParty.entitlements` are deliberately minimal — `com.apple.security.app-sandbox`
plus outbound-only networking (`com.apple.security.network.client`); there is no
`network.server`, no file access, no user-selected files, no Apple Events. Do not add
entitlements to work around a problem; widen the *feature* and its test instead.
Nothing in this workflow disables Gatekeeper, SIP, or any browser or OS security
control.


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

The extension and the app must speak the same **protocol version** (currently 3).
If you update one, reload/reinstall the other; a mismatch is reported as
`VersionMismatch` with words, not as silent failures. Updating also requires pairing
again — the app drops the old session key when it starts with the new version.

Version 3 adds the fields a live player needs — buffered-ahead, readiness, seeking,
ended, fullscreen, picture-in-picture, how many players the page has, and the
command acknowledgement — and signs all of them. A pause or a buffer figure rewritten
in transit would move every guest's clock, so they are covered by the same MAC as
the URL.

## 5. Use it

Open your provider title in a normal browser tab on a supported host
(`youtube.com`, `netflix.com`, `primevideo.com`, `amazon.com`, `hotstar.com`,
`jiocinema.com`), then click the extension → **Use this tab**.

Nothing is read until that click. A tab on any other site is refused before Movie
Party sees its address, and the refusal is shown instead of a silent failure.

While the session is active, the extension reads that one tab once a second and
reports its position, duration and buffer; that is what keeps the room in step. When
Movie Party pauses, seeks or resumes the room, the command travels back on the next
report, is applied to the tab's player, and is acknowledged — the app records a
command as delivered only when the page says it applied it.

What you will see in practice:

- **The tab is in fullscreen or picture-in-picture** — the popup says so; the film
  keeps reporting from either.
- **Safari blocked an automatic play** — the popup says "press play in the tab once".
  After that click the tab follows the room again; nothing is muted or forced.
- **You reload the page or navigate within the provider** — the session re-identifies
  the tab and keeps going. Navigating off the provider ends the session with
  `TabChanged`.
- **The extension's worker was suspended** (Safari does this within seconds) — it
  wakes on its own alarm, checks the stored tab is still the page you allowed, and
  resumes. If that tab has navigated away, it refuses to resume it.
- **You close the tab** — the session ends; nothing keeps reading.

If the tab navigates or closes, the session ends and says so.

## 6. Remove it

- **Remove browser host** in Settings deletes the manifest files, and on Windows
  the two `HKCU` registry values the install wrote.
- **Unlink browser** drops the session key, so an extension left loaded keeps no
  access.
- To finish removal, remove the extension in `chrome://extensions` or
  `edge://extensions` (your browser's action, not ours).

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
| C4 | Play/pause/seek are granted and applied to the tab | PASS, AUTOMATED (M7B: `a_queued_command_rides_out_with_the_next_report_and_settles_on_the_ack`, `a_refused_command_is_recorded_as_refused_and_a_stale_one_is_dropped`, `a_companion_route_reaches_its_sink`; extension `reports the page's real numbers and applies the command the app sends`). M18B adds settlement for every way a command can end unanswered: `a_command_replaced_before_delivery_settles_as_superseded`, `a_command_for_a_tab_the_user_left_settles_as_cancelled`, `a_refusal_settles_the_delivered_command_not_a_newer_one`, `a_delivery_whose_ack_never_comes_settles_as_a_timeout`, `unlinking_the_browser_settles_what_it_still_owed` | — | — | — |
| C5 | Extension absent → `ExtensionMissing` wording, not a hang | PARTIAL — the code and its guidance exist and are unit-tested; the in-app wording path (`companionState.test.ts`) has not been seen with the extension genuinely missing | — | — | — |
| C6 | Permission prompt declined → `PermissionDenied` recovery | BLOCKED — needs a live browser permission prompt | — | — | — |
| C7 | Tab closed or navigated → `TabChanged`, session ends cleanly | PASS, LIVE (macOS, 2026-10-26, real Chrome: `real_chrome_follows_active_tabs_and_detects_closed_targets`) | — | — | — |
| C8 | Wrong extension version → `VersionMismatch` | PASS, AUTOMATED (`a_version_disagreement_fails_closed`, `version_negotiation_fails_closed`) | — | — | — |
| C9 | Six bad pairing codes → locked out, new code required | PASS, AUTOMATED (`a_guessed_code_is_cut_off_rather_than_offered_forever`) | — | — | — |
| C10 | Movie Party closed → ordinary browsing unaffected | BLOCKED — needs a real managed-Chrome session to close under | — | — | — |
| C11 | Removal leaves no host manifest and no access | PARTIAL — manifest shape and per-browser registration are tested (`the_host_manifest_never_trusts_more_than_one_extension_id`, `the_host_is_registered_for_every_supported_browser_not_just_one`, `unlinking_stops_a_left_behind_extension_from_keep_reporting`); removal from the real profile directories was not inspected | — | — | — |
| C12 | Selected content reaches the guest over the existing sync path | BLOCKED — needs two devices and a running party |
| C13 | The injected probe and command on a real page | PASS, LIVE (Chromium, headless, 2026-12-10: `tests/ui/media-probe.html` 17/17 at 390, 768 and 1440 px against a recorded 2 s clip — real duration, seek, pause, buffer, clamp, `NoMedia` and `Unsupported`) |
| C14 | Current tab resumes after the worker is suspended | PASS, AUTOMATED (`extension/background.test.js`: "keeps the sequence across a worker revival" now resumes the stored tab instead of dropping it) |
| C15 | A stored tab that navigated away is refused on resume | PASS, AUTOMATED ("drops a stored tab that navigated somewhere else while the worker slept") |
| C16 | Taking site access away ends the session | PASS, AUTOMATED ("ends the session when the user takes site access away") |
| C17 | Autoplay refused → `Blocked` copy, never a claimed play | AUTOMATED half only: `ackFromOutcome` maps `NotAllowedError` to `Blocked` and the popup prints the "press play in the tab once" line; the real block was not seen, and M18B did not launch Safari, Chrome or Edge on this Mac (test restriction) |
| C18 | A page that refuses a seek says `Unsupported`/`NotReady` | PASS, LIVE (probe fixture: `setRate` → `Unsupported`, seek on a detached player → `NotReady`) |
| C19 | Safari loads the extension from its containing app | BLOCKED for build, discovery, enablement and pairing — no Xcode on this machine (`xcode-select -p` prints `/Library/Developer/CommandLineTools`; `xcrun safari-web-extension-converter` and `xcodebuild` are absent, macOS 27.2.1). What did run in M18B: both Swift sources type-check against the installed macOS 27.2 SDK (`swiftc -typecheck -sdk … -target arm64-apple-macos13`), after fixing two defects that stopped them compiling at all; and the packaging script's build path was driven end to end against a stubbed `xcrun`/`xcodebuild` — the generated app entry and handler are replaced in place and our entitlements are named to the build. Owner action: install Xcode, then `sudo xcode-select --switch /Applications/Xcode.app/Contents/Developer`, `sudo xcodebuild -license accept`, `xcodebuild -runFirstLaunch` |
| C20 | Two browsers, two devices, one film | BLOCKED — one machine, no second device, no provider account | — | — | — |

## Run log

| Date | What ran | Result |
|---|---|---|
| 2026-10-26 | `MOVIE_PARTY_ALLOW_VISIBLE_CHROME=1 cargo test --lib providers::chrome -- --include-ignored` | Real Chrome launched and driven over CDP on a managed profile: launch/evaluate, active-tab following, closed-target detection, profile persistence across close/relaunch, launch-timeout tree reaping. 40/40 after the YouTube player-wait fix. |
| 2026-10-26 | Companion unit + loopback integration suites (`companion::*`, `app_runtime::companion::*`) | All green; the loopback handshake test opens a real TCP listener and refuses off-origin/off-allowlist frames. |
| 2026-10-28 | Protocol v2: payload-bound MAC, sequence persistence across worker restarts, `reportPlayback` without a URL, attempt counter saturation. `extension/background.test.js` drives the real service worker with a chrome stub; Rust companions tests re-sign what they send. | Green. A real unpacked extension in a real browser profile is still not part of any run (C1). |
| — | Anything requiring the extension UI in a real browser profile | Not performed. C1, C6, C10, C12 stay blocked. |
| 2026-12-10 | M7A: shared core extracted (`extension/core/`), Safari containing app + loopback bridge written (`safari/`), packaging script with a working `--dry-run`, handshake carries the browser name (sanitized, display-only), Settings/popup surface it. vitest 532, extension suite 41, Rust `--lib` companion tests 43 green. | Green. The Safari `.app` build itself needs Xcode, which is absent on this machine — the build step is documented, not executed; no real Safari pairing has been run. |
| 2026-12-10 | M7B: command channel (protocol v3), injected probe/command (`extension/core/media.js`), one-second tick for the selected tab, worker-resume and permission-revocation teardown, Companion playback route in the coordinator. Rust `--lib` 875 passed / 0 failed / 5 ignored, extension 48 in 7 files, vitest 539 in 48 files. Browser: `tests/ui/media-probe.html` 17/17 at three widths. | Green for everything that can run here. Safari pairing (C19) and any two-device matrix (C20) stay blocked — no Xcode, one machine. See `docs/M7B_REPORT.md`. |
| 2026-12-12 | M18B: reviewed M7A/M7B against the tree. Fixed five settlement leaks (`MP-096`) and two compile-blocking defects plus one packaging defect in the Safari path (`MP-094`, `MP-095`). Rust `--lib` 1266 passed / 0 failed / 15 ignored, extension 48 in 7 files, vitest 664 in 57 files, `tsc`, `eslint`, `npm run build`, `cargo fmt` clean; both Safari Swift sources type-check against the macOS 27.2 SDK; packaging script driven against a stubbed converter/`xcodebuild`. | Green for everything that can run here. C1, C6, C10, C12, C17, C19 stay blocked: no Xcode, and no installed browser may be launched on this Mac. See `docs/M18B_REPORT.md`. |
