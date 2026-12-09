# M2B — Two-Device Playback and Synchronization Procedure

Created 2026-12-09 (M2B). This is the exact, reproducible procedure for the
physical validation the milestone requires. Run it end to end and record the
evidence table at the bottom; the M2B acceptance decision (GO / CONDITIONAL GO)
depends on rows 1–8 actually being observed on two machines.

Everything here assumes the production build path. Do not validate with
`pnpm dev` on either device: the dev server bypasses the packaged asset
pipeline and the diagnostics panel is not the thing a tester will see.

## 1. Prerequisites

- Two machines **on the same tailnet** (`tailscale status` on both shows the
  other online). One macOS (arm64) + one Windows (x64) is the target pair; two
  Macs is an acceptable substitute for the macOS-only half of the matrix.
- The same Movie Party version on both (0.9.9 at the time of writing). The
  version is shown in Settings and in the window title.
- Test media on the **host** machine:
  - `M2B_A` — any real H.264 + AAC file (a trailer is enough), for quick
    pass/fail rows.
  - `M2B_B` — a file **larger than 4 GB** (the >4 GiB read path).
  - `M2B_C` — a **multi-hour** file (a 3 h+ movie; a 2 h+ file with a seek to
    within the last hour is the fallback if no multi-hour file is available —
    record which one you used).
- No separate mpv install: both installers ship their own `libmpv`
  (`release.yml` stages it; the macOS bundle embeds `libmpv.dylib`, the Windows
  NSIS bundle embeds `libmpv-2.dll`). If a device needs a system mpv, that is a
  packaging failure, not a test setup choice.

## 2. Build the installers (reproducible)

Both installers come from `.github/workflows/release.yml`:

- Tag push: `git tag v0.9.9 && git push origin v0.9.9` (never retag — bump the
  patch version instead), **or**
- Manual dispatch of the Release workflow with `tag=v0.9.9`, `prerelease=true`,
  and `only=all|macos|windows`.

Artifacts per run (GitHub Release page or the workflow's artifact bundle):

- macOS: `.dmg` (Apple Silicon, `aarch64-apple-darwin`), ad-hoc signed unless
  signing secrets are configured — Gatekeeper will require right-click → Open
  on first launch. That is expected for a beta; note it in the evidence.
- Windows: NSIS `.exe` installer (`x86_64-pc-windows-msvc`).

Local fallback when a hosted build is not available (macOS host only):

```bash
bash ./scripts/build-libmpv-macos.sh
pnpm tauri build --target aarch64-apple-darwin
```

The Windows leg cannot be built locally on macOS; use the workflow.

Install on both devices from the same run. Record the installer filenames and
the SHA-256 of each in the evidence table — a two-device run against mismatched
builds proves nothing.

## 3. Diagnostics panel (how to read the numbers)

On either device, press **Alt+D** during a session. The panel (bottom right)
shows, live and numeric only:

- `Room` — sync state (`LOBBY`, `PLAYING`, `PAUSED`, …)
- `Position` — actual playback position
- `Clock` — `calibrated` / `uncalibrated` (guest)
- `Drift` — last estimated drift vs the host projection (signed ms)
- `RTT` — peer round-trip time
- `Guest Buf` — buffer-ahead duration in seconds
- `Corrections` — number of drift corrections applied this session
- `Last fix` — action (`rate`, `micro_seek`, `hard_seek`), target and drift

The panel contains no credentials, media paths, URLs or unrelated personal
data. Alt+D works in the packaged app; `?debug` also works in the dev preview.

## 4. Test matrix

Run the rows in order on the same pair; do not restart the app between rows 7
and 8 (that is the point of row 8). After each row record the observed values,
not just pass/fail. Sample the `Drift` value every 5 s while playing; the P95
of those samples is the row's drift figure (state the sample count).

### Row 1 — Host creates a party, guest joins
1. Host: create a party, choose Local Perfect, select `M2B_A`.
2. Guest: accept the invitation, open the room.
3. Confirm both sides reach `ReadyCheck` / `LOBBY` and the same media title.

Pass: guest joins without a manual IP paste, both show the same room and both
report `Clock: calibrated` within ~10 s.

### Row 2 — A real movie plays on both devices (video + audio)
1. Start playback; wait for the countdown/commit.
2. Confirm moving picture **and** audible audio on both devices (headphones on
   the guest; do not rely on "the file opened").

Pass: picture and sound on both. Record any black-screen or silent-track
observation as a failure and cite the M2A report stage.

### Row 3 — Both participants can see and hear the movie
Overlaps row 2; record it separately: it is the acceptance criterion the
milestone is gated on. If two people are available, have the second person
confirm independently.

### Row 4 — Repeated play, pause and seek
1. Perform 10 mixed operations: pause, resume, seek forward, seek back (some
   while paused, some while playing), including at least 3 seeks inside the
   last 10% of the file.
2. After each, confirm both sides settle on the same position (±1 s visibly;
   the panel drift should read within ±250 ms at the next sample).

Pass: no lost seek, no stuck pause, no "host resumed alone" state.

### Row 5 — Slow bandwidth and buffering
1. On the guest, throttle the tailnet link (or move the guest to a slow
   hotspot) to ≤ 10 Mbps; play.
2. Observe the buffer-low pause: both sides pause (never host-solo), the guest
   buffers, then both resume through a readiness consensus.

Pass: host pauses; no skip over unbuffered frames; resume within the 5 s
recovery target once the guest reports buffered.

### Row 6 — Disconnect and reconnect
1. While playing, disable the guest's Wi-Fi for ~10 s, then re-enable.
2. Confirm the pair pauses for both, the guest reconnects, and both resume at
   the canonical host position.

Pass: no host-solo playback during the outage; positions equal after resume;
recovery observable within 5 s of readiness returning (record the panel drift
and the wall-clock delay you observe).

### Row 7 — A multi-hour movie finishes
1. Start `M2B_C` and let it play to end-of-media (use the realistic file; if
   time-boxed, seek to within 10 minutes of the end and observe EOF handling —
   say so in the evidence).
2. Confirm end-of-media is host-authoritative: both sides enter the ended
   state, no guest-driven EOF.

Pass: clean EOF on both; no error overlay; positions within ±1 s at EOF.

### Row 8 — A second movie starts without restarting the app
1. From the ended state, choose "Back to Lobby" on the host, select `M2B_A`
   (or another file), and start it again.
2. Confirm the new movie starts on both sides and the guest's diagnostics show
   a reset correction count (fresh session).

Pass: second movie plays without an app restart; no stale PLAY from movie 1
executes (watch for a jump in `Position` right after the second start).

## 5. Recording the evidence

Copy this table into `docs/M2B_REPORT.md` (or attach it) and fill every row:

| Row | DEVICE/OS | Result | Drift samples (n, P95) | Recovery (s) | Notes |
|---|---|---|---|---|---|
| 1 join | | | — | — | |
| 2 play A/V | | | | — | |
| 3 see+hear | | | | — | |
| 4 play/pause/seek ×10 | | | | | |
| 5 slow link | | | | | |
| 6 disconnect/reconnect | | | | | |
| 7 multi-hour EOF | | | | — | |
| 8 second movie | | | | — | |

Decision value: `LIVE-VERIFIED` only when the row was observed on two physical
devices in this run; otherwise `BLOCKED (no second device)` / `FAILED (MP-###)`.

## 6. Provisional thresholds and justification

- **P95 drift ≤ 250 ms** on stable connections. Native libmpv presents at
  ~16.7 ms cadence per 60 Hz display; human lip-sync perception tolerates
  roughly 100–200 ms, and the strict-sync corrector targets 100 ms
  (`sync/drift.rs`). 250 ms keeps a margin above the corrector's band while
  still being far below "noticeably out of sync". Automated simulator results
  (M2B report) are P95 0 ms at 10 ms RTT and 81 ms at 50 ms RTT / 20 ms jitter
  / 1 % loss.
- **Recovery ≤ 5 s after readiness returns.** The commit lead is 750 ms plus
  one network RTT and one panel tick; the simulator measures 800 ms. 5 s
  allows for a slow ready consensus on a real 180 ms RTT link without letting a
  broken recovery pass unnoticed.

If the physical run shows a consistently different figure, do not silently
loosen the threshold: record the measured distribution and justify a revised
number in the report.

## 7. If a second device is unavailable

Finish every automated check, leave this procedure as the exact manual script,
and report **CONDITIONAL GO** — never a pass. The milestone stays open until
the evidence table is filled from a real two-device run.
