# M20A — Mobile companion production integration

Reviewed M14 after the M16B remediation. The desktop remains the authority and
the phone is served over the private Tailscale address (or loopback in a
development build); no hosted relay was added.

## Defects found and fixed

| Defect | Fix | Commit |
| --- | --- | --- |
| The paired phone received `room.inviteCode` and each schedule's raw `mediaId`, which for a picked file is a full path. The phone is already in the room and never needs either. | The projection drops both; a schedule is named by a display title, and a guest-only `pendingSchedule` replaces the raw invitation. | `ec77a44` |
| A cancelled schedule still appeared as the next planned watch: SQLite stores `"Cancelled"`, the phone filtered `"cancelled"`. | Status is compared case-insensitively; regression test inserts a cancelled row and asserts it is not offered. | `21852cd` |
| The phone showed the raw upper-case room/participant role (`HOST`), while the fixture and page assumed lower case. | The projection lower-cases roles; a test drives `Host`/`Guest` through `/api/state`. | `21852cd` |
| Scheduling had no controls: the phone could only read one line of text. | New `Capability::Schedule` gates host `schedule.cancel` and guest `schedule.respond`; role and invitation are read under the mobile commit gate. Planned watches render as cards with title, time and Cancel / Accept / Decline. | `21852cd`, `27959a5` |
| `send()` returned early while a command was in flight, silently dropping a pause, reaction or chat and clearing the chat box. | Commands are serialized and bound to the pairing epoch; chat text is cleared only when the desktop accepted it. | `27959a5` |
| A slow poll could overwrite a newer command projection, and an in-flight response could re-show a room after unpair. | Projections carry `serverTimeMs`; an older projection is ignored, and pair/unpair start a new epoch. | `27959a5` |
| No test pinned the production asset set or the page's element ids. | Contract tests assert the embedded, versionless `styles.css`/`app.js`, no fixture cache-buster in production markup, and that every id the script looks up exists. | `00f23ad` |

Also removed unused participant device ids from the roster projection and added
an HTTP test that the command response is the state the runtime applied, not a
bare acknowledgement (`9d040d0`).

## Evidence (this branch, this run)

| Check | Result |
| --- | --- |
| `cargo test --lib --offline -- --test-threads=1` | 1298 passed, 0 failed, 15 ignored (final code) |
| `cargo test --lib --offline mobile` (after the last edit) | 58 passed, 0 failed |
| `npx vitest run` | 703 passed |
| `npx tsc --noEmit` | clean |
| `node --check src-tauri/mobile-web/app.js` | clean |
| `npm run build` | passed |
| `npx prettier --check` on changed TS | clean |

What the Rust tests actually exercise: real HTTP over a loopback listener with a
real paired token — pairing, state, commands, capability withdrawal, revocation,
listener restart, schedule authority, the invitation-absence regression and the
applied-state response. The page is checked as shipped source, not rendered.

## Blocked here (no result claimed)

- iOS Safari and Android Chromium over a real Tailscale connection: no iOS or
  Android device is attached, and browser automation on this Mac is forbidden by
  the project rule (no installed Chrome/Edge/Chromium, no Keychain prompts).
- QR/link pairing, background/foreground recovery, two real phones, desktop
  restart and revocation were exercised at the HTTP/runtime layer only. Fetch
  stubs are not counted as phone-to-desktop validation.
- Visual check of Settings › Mobile companion and the phone page at 390/1280:
  blocked by the same browser rule.
- Phone movie playback remains out of scope and is not implemented.

## Owner procedure for unavailable devices

1. On the desktop, open Settings › Mobile companion and turn the phone remote
   on. Confirm Tailscale is up on both devices and the shown address is the
   Tailscale one.
2. Scan the pairing QR (or open the shown URL) on the phone. Enter the six-digit
   code. The phone should show the room, playback and the roster.
3. With a film playing, use Pause, Play and Seek ±10 s. The desktop cinema should
   follow within a poll; the phone readout should match.
4. Send a chat message and a reaction; tick a watchlist entry; open a planned
   watch and use Cancel (host) or Accept/Decline (guest, when invited).
5. Background the phone for a minute, return, and confirm it reconnects and
   resumes polling without a reload.
6. Pair a second phone; both should show independently. Revoke one from the
   desktop; its next poll must show "access was removed", and its commands must
   fail with 401. Restart the desktop app: the remaining phone should recover on
   its own.
7. Grant or withdraw "Answer or cancel planned watches" per phone. A phone paired
   before this build keeps its stored mask until the owner grants the new
   capability.
