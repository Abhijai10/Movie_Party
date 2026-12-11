# User guide

Movie Party is a private cinema for two people: one hosts, one joins, and both see
the same film at the same moment. Everything runs on the two devices — there is no
account, no server in the middle and nothing to subscribe to.

## Before the first party

1. **Install Movie Party** from the release page. macOS: open the DMG and drag the
   app to Applications. Windows: run the `-setup.exe`. The build is unsigned, so
   macOS asks for confirmation the first time (right-click → Open, or System
   Settings → Privacy & Security → Open Anyway). Never disable Gatekeeper or
   Windows Defender to run it.
2. **Install Tailscale** on both devices and sign in to the same tailnet (or share
   a device). Movie Party cannot reach another machine without it. Settings →
   Connection shows whether the two devices can see each other.
3. **Both people install the app.** A guest needs the app too; there is no web
   client.

## Watch a local movie

1. Home → **Watch a local movie** → choose the file. It stays on the host's disk.
2. When the guest joins, the host approves the ready check and presses play.
3. The guest streams from the host over the tailnet while it plays. A slow link
   buffers; the host pauses rather than letting the two drift apart.

The host is the authority: the guest's play, pause and seek requests are applied
to the host's player, then everyone follows. If the guest's connection drops, the
host keeps the film where it was and the guest rejoins into the same position.

## Watch online, together

1. Home → **Watch online**, pick a provider, and open the title.
2. The host's managed browser plays the title; the guest's room follows the host's
   player position.
3. If your usual browser is signed in and the managed one is not, use the
   **companion** instead: Settings → Providers → Companion, install the browser
   host, pair the extension, then "Use this tab" (`docs/COMPANION_SETUP.md`).

Provider support is honest, not universal: see `docs/tracking/COMPATIBILITY_MATRIX.md`
for what has actually been observed per provider.

## Invite a friend, join a party

- **Invite a friend**: Home → **Invite a friend** copies a signed link. It carries
  your device identity, expires on its own and can be revoked. Your friend opens
  it, sees who invited them, and accepts; the friendship is then stored on both
  devices.
- **Join a party**: paste the room invite (a `movieparty://` link or the code) and
  the room preview shows what is playing before you commit.
- Friend invitations and room invitations are different things: one is a standing
  relationship, the other is a room that ends.

## While watching

- Chat, reactions and (if both allow it) a call sit in the cinema overlay. Controls
  hide while you watch and can be brought back with the pointer or the keyboard.
- Reactions are transient and dock away from subtitles; reduced-motion settings are
  respected.
- **Alt+D** opens the diagnostics panel: position, estimated drift, round-trip time,
  buffer ahead and correction count — numbers only, nothing personal.

## Scheduling

A scheduled film preloads shortly before it starts and reminds you on the device.
Both people and both devices have to be online for the reminder and the preload to
happen; Movie Party does not promise delivery while an app is closed.

## Settings you might change

Connection (what Tailscale sees), providers and companion, playback (audio track,
subtitles, ducking), privacy (history retention, deleting conversations), and the
diagnostics panel. Preferences and permitted history live in a local SQLite
database on the device; deleting the app's data folder removes them. An upgrade
keeps them: the database migrates in place.
