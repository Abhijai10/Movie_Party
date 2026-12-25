# User guide

Movie Party is a private cinema for two people: one hosts, one joins, and both see
the same film at the same moment. Everything runs on the two devices — there is no
account, no server in the middle and nothing to subscribe to.

## Before the first party

1. **Install an exact verified private candidate** only when the owner has selected the matching package. macOS: verify the portable .app.zip checksum, unzip, use ordinary OS security handling (ad-hoc is not notarized). Windows: use the matching verified setup.exe when available. Never disable Gatekeeper, SmartScreen or Defender. Verify version/build identity. See the [release checklist](M40B_RELEASE_ENGINEERING.md).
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

1. For an authorized direct MP4/WebM link or the narrow clear, finite fMP4 HLS
   profile, choose **Paste video link**. The native route check is not playback
   approval; each viewer supplies their own authorized matching source. The native player verifies the source;
   no browser is launched. HLS is currently **macOS-to-macOS only** and not a
   general adaptive/live/encrypted stream player.
2. For an eligible public YouTube video, use the same **Paste video link**
   entry (the streaming catalogue's **Paste a YouTube link** button opens it).
   Paste the exact video, check the official in-app preview, then open Cinema
   and complete Ready. Some titles
   refuse an embed or require an ordinary player gesture. A separately offered
   managed-browser fallback requires your explicit choice; it is not automatic.
   Return to Cinema using **Use in-app YouTube player**. The previously verified
   browser stays paused until the same video and paused position are observed
   in Cinema; you may need to play and pause in YouTube first. After the old
   browser closes, Cinema requires a fresh matching paused observation before
   Ready. Failure before retirement keeps the previous browser; failure after
   retirement requires an explicit in-app retry. No automatic resume or
   account transfer.
3. Find a title or regional offers using TMDB discovery. If discovery reports a
   missing or rejected key, open **Settings → General → Discovery and posters
   (TMDB)**. A local override takes priority over any build-time public client
   credential; a fresh build may have no bundled key. Clearing the override
   restores the bundled key if available. Local files and links work without
   TMDB. A season listing cannot establish access to a particular episode.
4. Netflix, Prime Video, JioHotstar, and arbitrary unsupported websites are not
   verified synchronized in-app providers. Choose an explicit external/manual
   room if offered: each viewer uses their own permitted official playback and
   access, and Movie Party keeps chat/call without claiming automatic video sync.
   Connected Services/setup labels never prove authentication, subscription or
   playback. Guests are not sent to a browser automatically.

Chrome/Edge companion setup is optional and separate from native/direct/YouTube
routes; see [companion instructions](COMPANION_SETUP.md). Pairing does not make
an external-only service eligible. Safari's desktop extension is not
release-verified and a phone browser remote is a different control-only surface.
See the [current route/platform matrix](tracking/COMPATIBILITY_MATRIX.md).

## Invite a friend, join a party

- **Invite a friend**: Home → **Invite a friend** copies a signed link. It carries
  your device identity, expires on its own and can be revoked. Your friend opens
  it, sees who invited them, and accepts; the friendship is then stored on both
  devices.
- **Join a party**: paste the room invite (a `movieparty://` link or the code) and
  the room preview shows what is playing before you commit.
- Friend invitations and room invitations are different things: one is a standing
  relationship, the other is a room that ends.

## Watch with a group

The same flow seats more than two people over the tailnet: every member is
identified by device, joins through the ready check, and follows the host. Voice
is the baseline. The one-host star call topology connects the host to each guest,
not every guest to every other guest (ADR-0009 supersedes ADR-0008), and the group roster (top of the cinema) shows who
is present, who is still readying and who is buffering. Mute, camera off, device
change and privacy/ghost mode apply to every member's connection at once. A guest
never sees the host-only Remove action; the host removes one member by device, and
that member's connection is closed without disturbing the rest.

## Your phone as a remote

Settings → Mobile companion shows a pairing code and a LAN/tailnet address. Open it
on a phone on the same tailnet, enter the code, and the phone becomes a control
surface: room status, play/pause/seek, chat and reactions, watchlist and schedule
controls for what you were granted, and a Revoke button for the desktop side.
Opening the page again refreshes in place; a phone that was revoked stops being
able to send commands immediately. The phone does not play the movie — it is a
remote, and it says so.

## While watching

- Chat, reactions and (if both allow it) a call sit in the cinema overlay. Controls
  hide while you watch and can be brought back with the pointer or the keyboard.
- Reactions are transient and dock away from subtitles; reduced-motion settings are
  respected.
- **Alt+D** opens the diagnostics panel: position, estimated drift, round-trip time,
  buffer ahead and correction count — numbers only, nothing personal.

## Subtitles, audio tracks and quality

- Subtitles: pick an embedded track or load an external `.srt`/`.sub`/`.vtt` file from
  the track menu; timing offset and size are per-device playback preferences
  (`Personalization`), so your guest's settings never change yours.
- Audio: the track menu lists what the file actually carries. Switching is applied
  to the local player and follows the room; audio description tracks are labelled.
- Quality: the quality panel offers a tier only when a usable rendition exists for
  it. Choosing one is a room-wide transaction: the host opens the encoded file, each
  guest fetches and verifies it, and everybody rejoins at the captured position. A
  refusal, timeout or failed open keeps the original session — nobody is left
  watching a different file.
- Transcoding is opt-in and consent-gated: it encodes into a new file beside the
  source, never overwrites the original, is cancellable, and is refused when the
  source fingerprint changed. Adaptive quality is off by default; measurements come
  from the player, not only from an open panel.

## Checking the build and updating

Settings → About shows the version and the exact commit this binary was built from;
**Alt+D** repeats it in diagnostics. There is no automatic updater: to update, verify
and install the new build the same way as the first time (your data and database
migrate in place). Keep the previous app bundle until the new one has played
something, so you can go back.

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

## Supported in-app playback (0.9.13 engineering scope)
Local authorized files and independent verified direct MP4/WebM or finite clear fragmented MP4 HLS (Mac endpoints only) use the native player. Not every HLS link qualifies: live, encrypted, adaptive, unsafe URI/redirect, invalid timelines and unknown profiles are refused. Eligible YouTube IFrame videos use the official player; provider restrictions can reject playback. Discovery/Connected Services never prove entitlement; arbitrary remote websites and protected subscription-provider playback are unsupported in-app. External manual provider playback, when explicitly chosen, is not synchronized in-app. See the current support matrix and physical checklist.
