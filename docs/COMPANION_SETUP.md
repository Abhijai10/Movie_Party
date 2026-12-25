# Existing-browser companion

Compatible native files/direct links and the official YouTube adapter are the
primary in-app routes. Managed Chromium is a separately offered optional
fallback for an already verified eligible public YouTube video, never automatic.
The existing-browser companion is opt-in on each device; this does not enable
arbitrary or protected-provider synchronized playback. The desktop stores the browser choice, optional provider overrides,
a local profile label, and a user-confirmed setup flag. It never reads a
browser's profile database or transfers browser sign-in information.

## Chrome and Edge

1. Build the unpacked extension from the matching checkout:
   ```sh
   scripts/package-chromium-companion.sh
   ```
   The output is `target/companion/chromium/`; the script does not install anything.
2. In the browser profile you want, open its Extensions page (`chrome://extensions`
   or `edge://extensions`), enable Developer mode, and choose **Load unpacked**.
   Select that output folder. There is no store release documented for this build.
3. In Movie Party, choose the browser under **Settings → Browser setup**. In
   **Advanced troubleshooting**, copy in the extension card's ID and select
   **Register browser host**. This writes the host registration for the chosen
   browser and allows only the exact extension ID. It does not install the extension.
   Re-register after an app relocation or extension ID change. Removal is scoped
   to the selected Chrome or Edge host and unlinks that matching browser only;
   the other browser and the extension installation stay untouched. Unlink alone
   revokes the pairing, not the host registration. A refused partial operation
   reports rollback or an explicit unverified-state warning; never assume success.
   On Windows this is the selected per-user vendor registration, not a system
   policy. Microsoft's Edge can discover Chromium/Chrome registrations as a
   fallback; removing the Edge entry does not delete those other entries or
   global registrations. To remove the extension altogether, use the browser's
   own Extensions page. See [Edge native messaging](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging)
   and [WOW64 registry sharing](https://learn.microsoft.com/en-us/windows/win32/winprog64/shared-registry-keys).

4. Select **Start pairing** and enter the displayed code in the extension popup.
   Pairing is local and unrelated to your streaming account. A code is single-use
   and expires after five minutes. A warm extension-worker restart may resume the
   *same* authorized document; after browser/profile restart or tab replacement select
   the current tab again. After restarting Movie Party, start a fresh pairing.
5. **Settings → Connected Services** offers an explicit **Open official site**
   action and a separate clear-app-browser-data action. No accounts are linked.
   Use the intended browser/profile yourself and sign in normally on the official
   service if authorized. A browser preference never launches the browser and
   is not evidence of sign-in or playback.
6. For a genuinely permitted compatible tab, choose **Use this tab**, allow only
   that site, then review the observed title in Movie Party. A previous pairing,
   an old extension, a protected player, an opaque blob/MediaSource/stream or an
   ambiguous current source does not establish control authority. Legacy v4
   reports remain read-only. Use explicit manual mode when supported by the route.
   Guest join never launches a browser without a separate user action, and each
   viewer uses their own access. No profile lookup or automatic sign-in is performed.

Closing the selected tab or backing out of it forgets the selection. If the
desktop has restarted, the popup requests a new pairing instead of claiming the
old tab is connected. A change of title or a media interruption requiring
reconfirmation never triggers a skip command.

If access is refused, use the browser's extension site-permission settings for
that provider and select the tab again. If the connection changed, use **New
code** or **Unlink**, and pair the intended profile. Select Managed Chromium
explicitly as fallback; Movie Party does not secretly open it when the chosen
browser is unavailable. Account controls, subscription changes, and signing out
belong on the provider's page; resetting a Movie Party setup flag does not sign
out of a provider. Official embedded YouTube retains its dedicated route.

The companion sends only selected public title identity, an opaque document and
player/source epoch, and ordinary measured player metadata. The source address
is compared only in the isolated selected document; never sent, scraped, proxied
or used to bypass provider access. Seek refuses gaps and out-of-range times,
then waits for a genuine matching observed stable position instead of accepting
a currentTime assignment. The same signed operation nonce and current source
are required for terminal acceptance. Tabs with ambiguous players, a different title/document, or unavailable
accessible media are not considered ready. The companion does not capture
protected video, suppress advertisements, automate login, read login state from
cookies, or defeat a provider's playback restrictions. Any local playback is
subject to the provider and browser's normal controls. Different provider title
layouts, subscriptions, interruptions, and live device acceptance are not
verified by the synthetic gate.

## Safari: separate containing app; live acceptance pending

The desktop package (`app.movieparty.desktop`) does not contain a Safari
extension. The packaged extension uses the separate companion app
(`app.movieparty.safari`, extension identifier
`app.movieparty.safari.Extension`). The script uses Apple's
`safari-web-extension-converter` and `xcodebuild` from **full Xcode**.
A dry-run does not build, sign, register, or enable anything:

```sh
bash scripts/make-safari-extension.sh --dry-run
```

For a private development build, use Xcode's supported signing and capabilities
workflow for the containing app and extension. Try the developer's Apple
account/Personal Team if Xcode offers valid signing for both targets and
entitlements. If that combination is unavailable, the Safari row remains
blocked until properly signed; do not change operating-system security settings
to get around it. Open the signed containing app and use Safari's normal
Extensions settings to enable it and grant the intended site, then pair using
Movie Party. Verify the installed bundle IDs, signed sandbox entitlements,
permission revocation, loopback native messaging and normal replay/reconnect
behavior. No Claim of Safari functionality should precede that proof. Command
Line Tools alone can check source but cannot produce this containing app.

See [M32A report](M32A_REPORT.md) for current gates and remaining physical rows.
The run log below is historical; prior protocol numbers and packaging claims
are not the current support promise.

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
