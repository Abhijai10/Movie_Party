# Troubleshooting

Each entry names the likely cause and the smallest safe next step. Movie Party
collects no telemetry: the numbers in Settings → Diagnostics and the app's own
messages are the evidence available.

## The app will not open on macOS

The build is ad-hoc signed but **not notarized**, so Gatekeeper blocks the first
launch of a downloaded copy.

- Right-click the app → **Open** → Open, once. Or System Settings → Privacy &
  Security → **Open Anyway**.
- Do **not** disable Gatekeeper or `spctl` system-wide, and do not follow guides
  that tell you to. If you are not sure the file is the build this project signed,
  verify it first (`docs/RELEASE_INTEGRITY.md`) and delete it otherwise.

## "Windows protected your PC"

The installer carries no Authenticode signature. SmartScreen shows this for any
unsigned installer — check the SHA-256 against `SHA256SUMS` from the same release,
then **More info → Run anyway** if it matches. A mismatch means the file is not the
one published: delete it.

## Video shows a black frame, or "player unavailable"

- Local playback uses the libmpv runtime bundled **inside** the app. If it is
  missing, the bundle is damaged: reinstall. A Homebrew `mpv` is not used and not
  required.
- Provider playback happens in the provider's own player. A black frame there
  usually means DRM or a login wall, not a Movie Party bug; the room reports what
  it sees instead of pretending to play.
- **Capture of provider surfaces is intentionally disabled.** Settings has no
  switch to turn it on.

## Two devices cannot see each other

Settings → Connection shows the state Tailscale reports.

| What you see | What it means | Next step |
| --- | --- | --- |
| Tailscale not signed in | The device is not on a tailnet | Sign in to Tailscale, then reopen Settings |
| Peer offline / unreachable | The other device is asleep, off the network, or not running Tailscale | Wake it, check Tailscale on it |
| Peer online, party still fails | Tailnet access control (ACL) does not allow this direction, or the app is blocked by the OS firewall | Both people accept the Tailscale invite; allow Movie Party in the firewall prompt |
| Key expired | The tailnet key expired | Re-authenticate in Tailscale |

A shared device is not automatically a mutual relationship: a device shared *to*
you does not let you host for its owner. Movie Party reports that instead of
retrying.

## A friend's invitation does not work

Invitations are signed, expiring and revocable. `MP-FRIEND-*` codes name the
reason, and the message says which one happened: expired, already used, revoked,
unknown device, or a network-access problem rather than a friendship problem. Ask
for a fresh link rather than editing the old one. Nothing is delivered while a
device is offline: a pending request shows as pending, not as sent.

## The companion extension does not connect

1. Settings → Providers → Companion must be on; until then nothing listens.
2. **Install browser host** must have been pressed after pasting the extension ID.
   On Windows the app writes the two `HKCU` registry values itself; check with
   `reg query` (`docs/COMPANION_SETUP.md`).
3. The extension ID in the manifest must be the one loaded in `chrome://extensions`.
   An unpacked extension gets a new ID if the folder moves.
4. Pairing needs the 8-character code, and the code expires; request a new one.
5. Safari needs the containing app from `scripts/make-safari-extension.sh` and
   site access allowed for the provider only.

## Synchronization drifts

Open **Alt+D**. Position, drift estimate, round-trip time and buffer-ahead are
shown live. A drift under ~250 ms is inside the target; the host pauses when the
guest's buffer runs low, and corrections are logged in the panel. If every
correction fails, the network is the cause — check the connection state first.

## A quality switch did not happen

A rendition switch is refused rather than half-applied: a guest without the file, a
timeout, or a host that could not open the encoded file aborts the switch and the
room keeps the original film at the same position. Reasons appear as
`MP-RENDITION-*` codes. Check that the encoded file still exists on the host, that
the fingerprint of the source has not changed (re-encode if it has), and that every
guest is reachable. Nothing is lost by the refusal — press play and try again or stay
on the current rendition.

## The phone shows "Offline" or commands do nothing

- A revoked or expired pairing is enforced on the next command; re-pair from
  Settings → Mobile companion. A command started before a re-pair cannot touch the
  new pairing's controls.
- The phone must be on the same tailnet as the desktop, and the desktop must be
  running. Backgrounding the phone stops polls; returning to the foreground
  refreshes in place.
- "Pending" means the desktop has not confirmed — the phone shows what the room
  reports, not what it asked for.

## Group call: voice works, no camera tiles

Camera tiles are gated on measured capacity: the uplink and the film's bitrate have
to leave room (`ADR-0008`). A third or fourth participant can therefore sit in a
voice-only call by design. If capacity is reported but the camera never starts,
check the camera permission and that no other app holds the device; muting or
disabling the camera from the roster applies to every connection, and turning it
back on renegotiates once rather than per peer.

## Upgrading from an older version

Installing a newer build over an older one keeps preferences, watchlist and
permitted history: the SQLite database migrates in place on first launch. A
downgrade is not supported — a newer database may hold columns an older build does
not know. If a migration ever fails, the app reports it and leaves the old
database untouched rather than half-writing.

## Removing and reinstalling

Removing the app does not silently edit your browsers: a native host manifest,
registry key or extension you installed stays until you remove it in Settings
(**Remove browser host**) or in the browser itself. Reinstalling after removal
starts from a clean database only if you also deleted the app's data folder.
