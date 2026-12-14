# M24A — Owner-operated first-movie procedure

This is the physical acceptance procedure for the M24A candidate. The automated
candidate readiness verdict is in `docs/M24A_REPORT.md`; this page is only the
part that needs two people and two machines. Nothing here has been executed by
the build machine.

Scope for the first trial: two people, one local MP4 each device can read
(the same file is served from the host), original quality, no group room, no
provider session, no experimental settings.

## 0. Before you start

- Two devices on the same tailnet (`tailscale status` shows both).
- The candidate build for each platform from `dist/rc/m24a/` (see the report for the
  artifact name, SHA-256 and the exact source commit).
- One MP4 you own, H.264/AAC, under about 4 GB. Copy it to the host only.
- Do not change any advanced setting for this run.

## 1. Install matching builds

macOS (Apple Silicon):
1. Verify the download: `shasum -a 256 Movie-Party-0.9.9-macos-aarch64.app.zip`
   and compare with `dist/rc/m24a/SHA256SUMS`.
2. Unzip, move `Movie Party.app` to `/Applications`, right-click the app and
   choose **Open** the first time (the candidate is ad-hoc signed, not notarised).
3. The two builds are "matching" when Alt+D on both devices shows the same
   `Build` value; it must equal the short source SHA in the report.

Windows x64: there is no Windows candidate from this build machine. Do not mix
a Windows install with the macOS candidate; a two-macOS pair is the supported
first trial.

## 2. Start Tailscale

1. Start Tailscale on both devices and sign in to the same tailnet.
2. Confirm each device sees the other: `tailscale status` lists the peer as
   online with a `100.x` address.
3. Leave Tailscale running for the whole test. Do not use a personal browser
   session or stored passwords anywhere in this procedure.

## 3. Open Movie Party manually

1. Launch `Movie Party.app` on both devices from Finder/Applications.
2. Complete first-run onboarding only to the point it asks for: no provider
   sign-in, no extensions, no companion host.
3. Confirm each device shows its own identity on the Friends screen.

## 4. Add and verify a friend

1. Host: **Friends → Invite a friend**, copy the invitation link, and send it to
   the guest over a private channel.
2. Guest: open the link in Movie Party (**Accept invitation**), then accept the
   request on the host when it appears.
3. Both: the friend entry must show the same identity fingerprint on both
   devices. If either says re-verify, stop and record it as a failure.

## 5. Create and join a Local Perfect party

1. Host: **Create cinema room**, choose the local movie, select your MP4, keep
   original quality. Do not enable group mode or provider mode.
2. Host: copy the party invitation and send it to the guest.
3. Guest: open the invitation and join. Both sides should reach the room lobby
   with the same title, and the guest's `Clock` should read `calibrated` within
   about 10 seconds (Alt+D).

## 6. Watch an authorized MP4

1. Host: start playback once the guest reports ready.
2. Confirm moving picture and audible sound on both devices.
3. The guest must not be able to start playback before both sides are ready; if
   it can, record a failure with the exact sequence.

## 7. Play, pause, seek and reconnect

1. Pause on the host; both must pause. Pause during a guest buffer: the host
   must wait, never play on alone.
2. Perform ten mixed pause/resume/seek operations, including three seeks in the
   last 10% of the file. Both sides must settle at the same position.
3. Turn the guest's Wi-Fi off for about 10 seconds, then on. Both pause, the
   guest reconnects, and both resume at the host position.
4. Leave the room on the host, then immediately create a new room and have the
   guest join again. The new room must open cleanly with no error left over
   from the old one.

## 8. Read Alt+D synchronization diagnostics

Press **Alt+D** on either device during the session. Read only these rows:

- `Room` — lobby / playing / paused / buffering
- `Position` — current position; both sides should agree within 1 second
- `Clock` — `calibrated` on the guest
- `Drift` — signed milliseconds against the host projection; sample it every
  5 seconds, report the largest value you saw
- `RTT` — peer round trip
- `Corrections` / `Last fix` — how many corrections and the last action
- `Build` — must match on both devices

Healthy: drift mostly within ±250 ms, corrections not climbing every second,
position equal after every operation.

## 9. Collecting safe logs after a failure

1. Note the time, the step number above, both `Build` values and the Alt+D rows.
2. On macOS, quit the app, then relaunch it from Terminal so the log is visible:
   `"/Applications/Movie Party.app/Contents/MacOS/movie-party" 2> ~/Desktop/mp-run.log`
   Reproduce the failure once, quit, and keep `mp-run.log`.
3. Redact before sending: tailnet IP addresses, device names, your own name,
   absolute file paths, invite links and identity fingerprints. Keep error
   codes, room states, positions, drift and timings.
4. Send the redacted log together with the step number. Never send the media
   file, the identity keys, or screenshots of the Friend identity panel.

## Result

Until this procedure has been run by the owner on two real devices, the
physical movie-party verdict is **not passed**. Record which steps passed, the
drift samples and any deviation, and hand the record back for the report.
