# M7B — Safari Playback, Existing Sessions and Cross-Browser Validation

Companion playback is now a real command channel, not a report-only feed. A user
leaves their own Safari (or Chrome, or Edge) profile signed in, picks the tab
they are watching, and Movie Party plays, pauses and seeks that tab through the
coordinator it already uses for every other source.

Everything that can run on one macOS machine without Xcode ran and is green.
The Safari containing app, and every two-device row of the matrix, are blocked
here; both are named at the end with the exact thing needed.

## What shipped

| Commit | Scope |
|---|---|
| `80cd149` | `feat(companion): give the browser companion a real command channel` — protocol v3, `control_playback` grant, queued/acked commands, `Companion` playback route |
| `bdebd86` | `feat(companion): read and drive the user's own tab (Safari, Chrome, Edge)` — injected probe and command, one-second tick, tab persistence, recovery, teardown |
| `5824eab` | `test(companion): pin the seek-only policy and the round-trip figure` |
| `8199495` | `fix(providers): keep every discovered generic player reachable` |

### The app side (`src-tauri/`)

- `companion/host.rs` — `PROTOCOL_VERSION = 3`. A report now carries
  `buffer_ms`, `ready_state`, `seeking`, `ended`, `media_count`, `fullscreen`,
  `picture_in_picture`, `applied_command` and `command_error`, all inside the
  signed payload (name-prefixed, length-prefixed, in a fixed order). The
  handshake grants `ControlPlayback`; `request_navigation` is still refused, and
  a test pins that refusal.
- `app_runtime/companion.rs` — `companion_queue_command(command_id, tab_id,
  action, position_ms)` stores one pending command; the next report for that tab
  carries it; `settle_companion_command` turns the acknowledgement into
  `Applied`, `Rejected` or `Unsupported` on the canonical command, so the room's
  playback state reflects what the page actually did. A command older than
  `COMMAND_TTL`, or addressed to a tab that is no longer selected, is dropped.
  Buffer and readiness now come from the report instead of being assumed good.
- `app_runtime.rs` — `ProviderCommitTarget::Companion { tab_id, action }`;
  `provider_commit_target` consults the companion selection **before** the
  managed-Chromium session, so a Safari flow never requires a managed Chrome
  profile or a second sign-in.
- `playback/registry.rs` — companion and Safari declare Play, Pause, Seek and
  the report set, and nothing else: no load, no rate, no seekable ranges.
  `sync/policy.rs` classifies them `SEEK_ONLY`.

### The extension side (`extension/`)

- `core/media.js` (new) — `probeMedia()` and `applyMediaCommand()`, injected
  into the authorized tab only. Play waits on `el.play()` and maps
  `NotAllowedError` to `Blocked`; seek clamps to duration and the seekable range
  and answers `NotReady` on an undecoded element; anything else is
  `Unsupported`. The probe reports the element's own numbers and, when the page
  has no media element at all, reports absence rather than zeros.
- `core/discovery.js` — `observeTab` / `applyCommand` over
  `scripting.executeScript`, never throwing into the worker.
- `core/companion.js` — one tick per second for the selected tab: probe, report,
  apply at most one command, acknowledge immediately. The tab is persisted and
  resumed after worker suspension, refused if it navigated elsewhere, and the
  session ends when the tab closes (five missed probes) or the user removes site
  access. `alarms` re-arms a suspended worker once a minute.
- `popup.js` / `popup.html` — a live line showing clock, buffer, fullscreen,
  picture-in-picture and player count, plus the "Safari blocked an automatic
  play — press play in the tab once" line when the page refuses autoplay.
- `manifest.json` — `["activeTab","scripting","storage","nativeMessaging","alarms"]`.
  `alarms` is the only addition since M7A; it is a timer, not a reader.

## One playback authority

The companion does not get its own controller. A committed companion tab routes
`PlaybackRoute::Companion` into the same `RoomPlayback` session that dispatches
for libmpv, YouTube and generic web (M3A/M3B). The extension never acts on its
own schedule: it applies exactly the command the app queued, once, and reports
the result. Tests that pin this:

- `a_committed_companion_tab_routes_commands_to_the_page`
- `a_queued_command_rides_out_with_the_next_report_and_settles_on_the_ack`
- `a_refused_command_is_recorded_as_refused_and_a_stale_one_is_dropped`
- `a_companion_route_reaches_its_sink`
- `capabilities_come_from_the_registry_matrix` (companion = seek-only)

## The Safari workflow

1. The user opens a film in their normal Safari profile and stays signed in to
   whatever provider they pay for. Nothing is copied into a managed profile.
2. They click Movie Party in the toolbar. `activeTab` is what authorizes the
   injection — the extension cannot read a page the user has not invoked it on.
3. The popup shows the detected player; the tab becomes the app's selection
   (`companion:<tabId>`).
4. They join or create a room in the app. From then on the room's play, pause and
   seek reach the tab, and the tab's position, duration, buffer, readiness,
   ended, fullscreen and picture-in-picture state reach the room.
5. Leaving the room or clicking Disconnect stops the tick. Removing the site
   permission ends the session too.

`docs/COMPANION_SETUP.md` carries the tester-facing version of this, including
the private-beta install (load unpacked, install the host, pair, Safari on
macOS) and the removal steps.

## Cross-browser matrix

Six combinations were required. None could be executed here: this is one
machine, with no second device and no provider account, and the Safari extension
cannot even be loaded without a containing app built by Xcode, which is absent
(`xcodebuild` reports a Command Line Tools instance). Every row is BLOCKED, with
the automated evidence that does exist beside it.

| Combination | Result | Evidence that exists instead |
|---|---|---|
| Safari → Safari | BLOCKED — no Xcode (C19), one machine (C20) | Extension core, probe and command are browser-agnostic and exercised in `tests/ui/media-probe.html` (real Chromium) |
| Safari → Chrome | BLOCKED — no second device | Same protocol v3 path; Chrome leg is the same core as Safari |
| Safari → Edge | BLOCKED — no second device, no Edge run | Same core; `manifest.test.js` keeps the manifest valid for Chromium and Safari |
| Chrome → Chrome | BLOCKED — no second device | C7 (LIVE, 2026-10-26, real Chrome: active-tab following, closed-target detection) |
| Chrome → Edge | BLOCKED — no second device, no Edge run | Same core |
| Managed Chrome fallback → companion | BLOCKED | `provider_commit_target` prefers the companion selection; `a_companion_route_reaches_its_sink` |

Per provider, with the same authorized content: YouTube, standard HTML5 and
subscription providers were required to be tested individually. All three are
BLOCKED for live testing; what the code does in each case is in
"Unsupported, stated plainly" below. DRM and account entitlement are treated as
external capabilities and are not worked around anywhere in this code.

Rows C13–C18 in `docs/COMPANION_SETUP.md` are the automated stand-ins that do
stand up: injected probe and command on a real page, worker-resume of the stored
tab, refusal of a navigated tab, session end on permission removal, the
autoplay-blocked mapping, and `Unsupported`/`NotReady` answers.

## Measured here

- **Command round trip** (extension worker test, `extension/background.test.js`):
  probe → report → apply → acknowledge, **61.7 ms**, printed by the test each run
  and bounded at 250 ms. That is the whole browser half of a command; the app
  half is the same queue it already uses.
- **Injected probe and command on a real page** (`tests/ui/media-probe.html`,
  real 2 s VP8 clip recorded in-page): **17/17 checks** at 390, 768 and 1440 px —
  duration, seek, pause, buffer, clamp, `NoMedia`, `Unsupported`, `NotReady`.
- **Rust lib**: `cargo test --lib --offline -- --test-threads=1` →
  **875 passed, 0 failed, 5 ignored** (57.39 s).
- **Extension**: `npx vitest run extension` → **7 files, 48 tests passed**.
- **Front end**: `npx vitest run` → **48 files, 539 tests passed**;
  `npx tsc --noEmit` clean; `npx eslint . --max-warnings=0` clean.

## Sync risk

A companion tab is a foreign clock the app cannot read ahead of. The risks and
where they are handled:

- **Command latency.** A command rides the next report, so up to one tick (1 s)
  of delay, plus 61.7 ms measured. Drift correction on a companion route is
  seek-only (`SEEK_ONLY`), so a late command produces one more seek rather than a
  growing offset, and rate control is never attempted.
- **Buffer honesty.** The tab's `readyState` and buffer-ahead are real numbers
  from the page, so the room's buffer-low pause reacts to the tab actually
  stalling instead of to an assumption. A player whose `readyState` stays 0
  reports not-ready, not zeros.
- **Autoplay.** A tab can refuse a play the user did not click for. That is
  `Blocked`, shown to the user, and the command settles as rejected — the room
  never claims a play that did not happen.
- **Tab reload, navigation, closure.** A reload is re-identified by the tick; a
  navigation to a different page is refused on resume; five missed probes end
  the session so a closed tab does not leave the room waiting on nothing.
- **Fullscreen and picture-in-picture.** Reported, never commanded: entering
  fullscreen in the tab does not change what the room does, and the app does not
  force either.
- **Worker suspension.** Safari and Chromium both suspend idle service workers.
  A one-minute alarm re-arms the tick and resumes the stored tab; the sequence
  number continues rather than restarting, which the tests check.

## Unsupported, stated plainly

- Playback rate on a companion tab (no `SetRate` in its capability set).
- Opening, loading or replacing the title in the tab — the user chooses the page.
- Enumerating seekable ranges; a seek outside the page's own range is clamped.
- Players that are not DOM media elements: DRM in a closed pipeline (Netflix,
  Prime and similar) and cross-origin iframes report `NoMedia` or
  `Unsupported` rather than pretending to work.
- The managed-Chromium fallback path for a Safari flow: it is not entered at all,
  so no re-login is required — that is the design, and it is why the selection
  check comes first.
- Safari's MV3 `alarms` minimum period (one minute here) may be coalesced by the
  browser. Not observed; no Safari on this machine.

## Blocked, and what unblocks it

1. **Safari extension in a real Safari.** Needs Xcode, then:
   `scripts/make-safari-extension.sh` and open `safari/MoviePartyApp` in Xcode to
   build the containing app; enable the extension in Safari's settings. Row C19.
2. **Any two-device or cross-browser row.** Needs a second device on the same
   tailnet and a provider account the tester owns. Row C20.
3. **Push of these commits.** `git push -u origin integration/m0a-baseline` needs
   GitHub credentials this sandbox cannot reach.
