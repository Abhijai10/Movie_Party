# M18B — Safari, Chrome, Edge and authorized provider playback

Date: 2026-12-12. Branch `integration/m0a-baseline`.
Scope reviewed: M5A, M5B, M7A, M7B and their continuations, against the current
tree, not against the reports.

**What this report does not claim.** No Safari app was built or loaded, no installed
Chrome or Edge was launched, no provider account was signed in to, and no second
device was used. The Mac rule for this batch is explicit about the browser and
keychain side of that, and the account and device sides are simply not available.
Those rows are BLOCKED and say exactly what would unblock them.

## 1. Defects found and fixed

### 1.1 The Safari bridge did not compile at all

`swiftc -typecheck -sdk "$(xcrun --show-sdk-path)" -target arm64-apple-macos13
safari/SafariWebExtensionHandler.swift` failed twice on the unmodified file:

1. `safari/SafariWebExtensionHandler.swift:83` called bare `close(descriptor)`.
   Inside `TCPConnection.connect()`, the name resolves to the struct's own instance
   method rather than `close(2)`, so the guard that closes a socket after a failed
   connect did not compile. Now `Darwin.close(descriptor)` (line 83; the other two
   call sites already used it).
2. `completeRequest(withReturnItems:completionHandler:)` is not the API; it is
   `completeRequest(returningItems:completionHandler:)`. Both call sites (lines 146
   and 162) used the wrong label, so the handler could not compile in Xcode either.

Consequence before the fix: the Safari packaging path could not have produced a
working app on any machine, whatever Xcode said. This is the strongest reason not to
treat "the Safari files exist" as support.

### 1.2 The packaging script built the converter's template app, not ours

`scripts/make-safari-extension.sh` copied `safari/MoviePartyApp.swift` and
`safari/MovieParty.entitlements` *into* the generated project directory. Nothing in
the generated `project.pbxproj` references files that appear after generation, so:

- the built app was still the converter's template SwiftUI app — our containing app
  (and its pairing instructions) was inert,
- no `CODE_SIGN_ENTITLEMENTS` was set, so the sandbox and outbound-network
  entitlements were not applied to the signed product at all.

The handler step was fine only by luck: the copied file name matched the generated
one, so replacing it did take effect. Now:

- the single Swift file containing `@main` in the generated project is replaced in
  place (`scripts/make-safari-extension.sh:79-87`), and the script fails with a
  specific message when there is not exactly one, instead of silently building the
  wrong app;
- `CODE_SIGN_ENTITLEMENTS="$ROOT/safari/MovieParty.entitlements"` is passed to
  `xcodebuild` (`:90-97`);
- the containing app's view is renamed `MoviePartyInstructionsView`
  (`safari/MoviePartyApp.swift`) so replacing the template's entry source cannot
  collide with the template's `ContentView`.

### 1.3 A browser command could stay pending for ever

`src-tauri/src/app_runtime/companion.rs`. The coordinator hands a command to the
watching tab and waits for the page's answer. Four paths left the canonical command
`Accepted` with no answer ever arriving:

| Path | Before | Now |
|---|---|---|
| A newer command replaced an undelivered one | old command abandoned, never settled | `Superseded` (`:186-196`) |
| The command's 4 s delivery window expired | dropped silently | `TimedOut` (`:205-212`) |
| The user moved to another tab | dropped silently | `Cancelled` (`:213-223`) |
| The ack never came back (suspended worker, navigation, closed tab) | no timeout existed | `TimedOut` after an 8 s ack window (`:45`, `:235-252`) |
| Browser unlinked / service stopped | dropped silently | `Cancelled` (`settle_outstanding`, `:113`, called at `:398` and `:436`) |

A fifth, subtler one: a refusal carries no command id, and the extension sends only
`commandError`. The old code settled whatever was in the pending slot, so a refusal
belonging to the command the page was actually handed could mark a *newer* command —
one the page never received — as `Rejected`, and that newer command was then never
delivered. The delivered command is now tracked separately (`delivered_command`,
`:228`) and a refusal settles it (`:235-252`).

Regression tests, all in the existing `app_runtime::companion::tests` module:

- `a_command_replaced_before_delivery_settles_as_superseded`
- `a_command_for_a_tab_the_user_left_settles_as_cancelled`
- `a_refusal_settles_the_delivered_command_not_a_newer_one`
- `a_delivery_whose_ack_never_comes_settles_as_a_timeout`
- `unlinking_the_browser_settles_what_it_still_owed`

The first three were confirmed red on the old settlement code by mutating each fix
back in turn (the replaced-command and moved-tab mutations produced `pending_len()`
2 instead of 1, and the refusal mutation settled the newer command); each ran green
again once restored.

## 2. Safari packaging: what was verified and what is blocked

Prerequisites on this machine, measured:

```text
xcode-select -p   -> /Library/Developer/CommandLineTools
xcodebuild        -> error: tool 'xcodebuild' requires Xcode
xcrun safari-web-extension-converter -> unable to find utility
sw_vers           -> macOS 27.2.1 (26B131); Safari 27.2; Swift 6.4.2
```

So **no containing app can be built here**: both tools ship inside `Xcode.app`, not
in the Command Line Tools. The owner action, once:

```sh
# install Xcode from the App Store
sudo xcode-select --switch /Applications/Xcode.app/Contents/Developer
sudo xcodebuild -license accept
xcodebuild -runFirstLaunch
```

Verified without Xcode:

- **Both Swift sources type-check** against the installed macOS 27.2 SDK:
  `swiftc -typecheck -sdk "$(xcrun --show-sdk-path)" -target arm64-apple-macos13
  safari/SafariWebExtensionHandler.swift safari/MoviePartyApp.swift -parse-as-library`
  exits 0. This is a type check, not a build: no bundle, signature or app.
- **The packaging script's build path runs**, driven against a stubbed `xcrun` (which
  materialises the layout the converter produces: `Movie Party/`, `Movie
  Party.xcodeproj/`, a template `@main` source, `ContentView.swift`, a placeholder
  `SafariWebExtensionHandler.swift`) and a stubbed `xcodebuild` that records its
  arguments. Observed: our containing app source replaced the generated `@main`
  source in place, our handler replaced the placeholder, and `xcodebuild` received
  `CODE_SIGN_ENTITLEMENTS=<repo>/safari/MovieParty.entitlements`. With two `@main`
  sources in the stub project the script exits 1 with the replacement instruction.
- **Entitlements content**: `safari/MovieParty.entitlements` grants only
  `com.apple.security.app-sandbox` and `com.apple.security.network.client`
  (outbound only). Unchanged by this batch.

Blocked, therefore unverified: the real `xcodebuild` build and signature, extension
discovery in Safari, enablement, per-site permission prompts, selected-tab
communication from the Safari build, pairing from Safari, and behaviour across an
app restart. C19 in `docs/COMPANION_SETUP.md` carries this status.

A Chrome or Edge run is not a substitute for any of the above: different extension
API surface, different native-messaging bridge, different permission prompts.

**Free local / private-testing path** (documented in `docs/COMPANION_SETUP.md`): no
paid Apple Developer account is involved. Build with **Sign to Run Locally** (team
`None`, ad-hoc signature — the script does the same from the command line), then in
Safari turn on Settings → Developer → **Allow unsigned extensions** (Safari resets
this every launch), enable *Movie Party Companion*, allow only the provider sites
under test, and pair. Distribution to someone else's machine is the only path that
needs a paid account (Developer ID + notarisation); nothing here disables Gatekeeper,
SIP or any OS or browser protection.

## 3. Browser playback

Reviewed and automated (extension suite, 48 tests in 7 files, green):

- play/pause/seek are granted, applied and acknowledged with the page's own numbers
  (`extension/core/media.js`, `extension/core/companion.js`);
- real position reporting, buffer, readiness and end-of-media ride the one-second
  tick;
- worker suspension resumes the stored tab instead of dropping it ("resumes the
  sequence after the service worker is suspended and revived"), navigation while
  the worker slept is refused ("drops a stored tab that navigated somewhere else
  while the worker slept"), and site access taken away ends the session ("ends the
  session when the user takes site access away");
- tab closure maps to the same `TAB_CHANGED` teardown (`extension/core/session.js:94`,
  covered in `extension/state.test.js`) and the tick treats five consecutive probe
  failures as "the tab is really gone" (`extension/core/companion.js:170-182`); the
  five-strike path itself has no dedicated test;
- the canonical command is now settled by the page's actual answer, including every
  way the answer can fail to arrive (§1.3).

Not verified in this batch: play, pause, seek, gestures, buffer readiness and
end-of-media **in a live browser tab of an installed Safari, Chrome or Edge** on this
Mac. Rows C1, C6, C10, C12, C17, C19, C20 stay BLOCKED. The reason is the batch
rule (no installed Chrome/Edge launch, no keychain, no personal profiles) plus the
absence of Xcode for Safari; the matrix harness that can prove the Chromium half is
wired to run in CI (`src-tauri/src/providers/generic_browser_matrix.rs`, MP-084) and
did not run here.

## 4. Chrome and Edge native-host registration

Reviewed (`src-tauri/src/app_runtime/companion.rs:833-875` and the Windows
register step at `:877+`):

- macOS writes the same host manifest to `~/Library/Application Support/Google/Chrome/NativeMessagingHosts`
  and `~/Library/Application Support/Microsoft Edge/NativeMessagingHosts`; both are
  required because each browser reads only its own.
- Windows writes the manifests under `%LOCALAPPDATA%` **and** the per-browser
  registry key, because the file alone is never read there.
- Covered by `the_host_is_registered_for_every_supported_browser_not_just_one` and
  `companion_host_payload_names_the_host_and_its_extension`.

Blocked: inspecting the registration *in the installed browsers on this machine*.
Reading `~/Library/Application Support/Google/Chrome/…` and
`…/Microsoft Edge/…` means touching the user's personal browser profiles and, for
Chrome on this Mac, risks the "Chrome Safe Storage" keychain prompt this batch
forbids. The owner can check it without any risk by running:

```sh
ls ~/Library/Application\ Support/Google/Chrome/NativeMessagingHosts
ls ~/Library/Application\ Support/Microsoft\ Edge/NativeMessagingHosts
```

and both should list `desktop.movieparty.companion.json`.

## 5. Provider compatibility

| Provider | What exists | Status this batch |
|---|---|---|
| YouTube (integrated) | Embed-scoped player, error-code mapping (2, 5, 100, 101, 150, 153), adaptive player wait | BLOCKED for a live check: needs the embed network and a browser; no browser may be launched here. Rows Y1-Y3 keep their earlier LIVE-VERIFIED date (2026-10-26), not re-verified now |
| Netflix | Managed-Chromium profile, sync adapter, access probe | BLOCKED — requires a legitimate account and a browser; automated halves stay green (`access_restriction_is_its_own_readiness_state`, `every_provider_has_an_access_probe`, `content_replacement_is_detected_by_id_or_title`) |
| Prime Video | Same shape | BLOCKED — same reason |
| JioHotstar | Same shape | BLOCKED — same reason, and region differences cannot be exercised from here |

Honest limitations kept explicit in `docs/PROVIDER_VERIFICATION_CHECKLIST.md`:
entitlement refusals are reported as their own readiness state rather than "ready",
a known-different title refuses automatic readiness, advertisements and unavailable
operations surface as refusals, and region differences are reported as the provider
reports them. None of that is newly verified here.

**Manual sync and return to automatic.** Manual sync is host-only
(`set_provider_manual_sync` refuses other roles) and suppresses corrections at
`src-tauri/src/app_runtime/provider_playback.rs:27` and `:104`; the existing test
asserts the flag round-trip and the "MANUAL SYNC" surface
(`manual_sync_never_commands_the_provider_player`). Band decisions and hysteresis
are unit-tested in `src-tauri/src/sync/policy.rs`.

The earlier end-to-end attempt was hollow: without an installed playback route,
`provider_drift_decision` returns `None` for *every* drift at the route guard, so
the host fixture proved nothing about suppression or restoration. MP-097 is now
closed with an isolated synthetic host/guest session through the existing
coordinator (`manual_mode_gates_a_live_guest_session_and_exiting_it_restores_correction`):
the guest applies the host's descriptor as serialized bytes and receives the
manual flag through `QuicServerEvent::ProviderSelection`, a
`PlaybackRoute::YoutubeEmbed` session is attached to the guest's `RoomPlayback`,
and a 4 s drift (local 44,000 ms against canonical 40,000 ms) is decided in both
states. During manual mode the decision is `None` and the transport receives no
command; after exit the decision is `Seek { position_ms: 40_000 }`, delivered
exactly once, left pending and settled `Applied` through `finish`. The versioned
payload shape is unchanged. This is a synthetic session (the transport sink
acknowledges delivery), not a live CDP browser; the provider-device rows remain
BLOCKED as listed in §5.

## 6. Commands run for this batch

| Command | Result |
|---|---|
| `cargo test --lib --offline -- --test-threads=1` | 1266 passed, 0 failed, 15 ignored |
| `npx vitest run` | 664 passed (57 files) |
| `npx vitest run extension/` | 48 passed (7 files) |
| `npx tsc --noEmit` | clean |
| `npx eslint . --max-warnings=0` | clean |
| `npm run build` | built (existing chunk-size warning only) |
| `cargo +1.98.0 fmt --all -- --check` | clean |
| `swiftc -typecheck …` (both Safari sources) | clean |
| `scripts/make-safari-extension.sh` (real tools) | exits 1 with the Xcode instruction — expected here |
| `scripts/make-safari-extension.sh` (stubbed converter/xcodebuild) | replacement and entitlements verified; 2×`@main` case fails with guidance |

Not run: clippy (two findings older than this batch, unchanged:
`provider_playback.rs:1071` `map_or` style and the `&&token` double references in
`providers/generic_browser_matrix.rs`), the ten-scenario browser matrix, any Safari
build, any provider sign-in, any two-device check.
