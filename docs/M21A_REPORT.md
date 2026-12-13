# M21A — Real Installed Application and Multi-Device Acceptance

Date: 2026-12-13 (IST). Branch `integration/m0a-baseline`.
HEAD: `1ade775af371be04f29d321ff79efb27d9bfa970` — "M20B: make profile and loopback tests safe under parallel load".
Tree: clean before and after this batch (build output is ignored).

Host: this Mac, macOS arm64, 8 CPU / 8 GB, Command Line Tools only (no Xcode),
Tailscale installed but **this machine's node is offline** (see §3).

No feature work was done in this batch. Only one defect class was confirmed and
it is environmental (DMG packaging inside the OS sandbox), not product code.

## 1. Identifiable test application

Built from the frozen SHA with the repository's own configuration:

```
CI=false npx tauri build --target aarch64-apple-darwin --bundles app,dmg \
  --config '{"build":{"beforeBuildCommand":"","beforeBundleCommand":""}}'
```

Two deviations from the documented release command, both environment-forced and
recorded here:

- `beforeBuildCommand` was emptied because the project's `pnpm` is not installed
  in this workspace; `dist/` was built first at this SHA with
  `npx tsc --noEmit && npx vite build`.
- `CI=false` is required because the harness exports `CI=1`, which the Tauri CLI
  2.13.0 rejects as a boolean.

| Property | Value |
| --- | --- |
| Artefact | `target/aarch64-apple-darwin/release/bundle/macos/Movie Party.app` (33 MB) |
| Binary | `Contents/MacOS/movie-party`, 17,110,080 bytes, Mach-O thin arm64 |
| Binary SHA-256 | `eee142141cf30d0c43102dea8d68bd80aca827eb4ac81c5a8604fa6e342591af` |
| Signature | ad-hoc (`codesign -dv`: `flags=0x2(adhoc)`, `TeamIdentifier=not set`) |
| `codesign --verify --deep --strict` | valid on disk; satisfies its Designated Requirement |
| Build stamp | `1ade775af371` (12-char git SHA) embedded by `src-tauri/build.rs`; exposed as `gitSha` by the `app_metadata` command (`src-tauri/src/lib.rs:330`) |
| Frontend embedded | current `dist/assets/index-DeSyHgmH.js` found in the binary, so the bundle contains this run's `dist/` |
| Bundle id / version | `app.movieparty.desktop` / `0.9.9` |
| Deep-link scheme | `CFBundleURLTypes` → `movieparty`, role Viewer (registered by the deep-link plugin at bundle time) |
| Native runtime | `Contents/Resources/mpv_runtime/` (15 MB, `libmpv.dylib` + FFmpeg/libass deps) |
| DMG | **not produced** — `hdiutil: create failed - Operation not permitted` inside the OS sandbox. The approval-gated out-of-sandbox packaging run was declined, so no DMG was made. |

The older `target/release/bundle` tree (Dec 11) is stale and was not used.

## 2. Startup and installation

### 2.1 What the code guarantees (tauri 2.13.0)

`src-tauri/tauri.conf.json` declares exactly one window (`1024×700`, min
`900×600`, centred, visible by default). In `tauri-2.13.0/src/app.rs`
(`fn setup`, lines 2893–2900) the config windows are constructed **before** the
application's `setup` hook, and a construction error is returned as
`crate::Error`. `src-tauri/src/lib.rs:273–306` turns that into
`Movie Party failed to start: …` and a non-zero exit.

Consequence: a process that is alive with an empty log has not hit a fatal
window-construction error; and the app's only Keychain work (`init_db`, below)
runs *after* the window exists.

### 2.2 The earlier "alive process, no window" observation

Recorded in `docs/M11A_FOLLOWUP_LIVE_CHECKS.md:52–57`: the bundled app from an
older SHA started, stayed alive 20 s with an empty log, and
`CGWindowListCopyWindowInfo` listed nine windows (including this IDE) but none
owned by Movie Party. `docs/M17A_REPORT.md:121` records the same enumeration
result.

New environment probes run for this report, inside the same agent sandbox:

| Probe | Result | Meaning |
| --- | --- | --- |
| `CGSMainConnectionID()` (CoreGraphics) | `2025279` (non-zero) | The sandbox has a live WindowServer connection. |
| Off-screen `NSWindow` (never ordered front) | `windowNumber 11083`, `screen != nil` | A sandboxed process can create and register a real window. |
| Off-screen `WKWebView` + `loadHTMLString`, run loop 8 s | `didFinish`, `evaluateJavaScript` → `probe` | WebKit's web-content XPC works here; only its cache directories under `~/Library/WebKit` are denied writes. |
| `launchctl managername` | `Aqua` | The shell is in a GUI login session. |
| `/bin/ps` | `Operation not permitted` | The sandbox does restrict process inspection, but not window creation. |

Classification: **not** a blanket display/WindowServer limitation, and **not** a
fatal app-side window error (that exits non-zero with a message). The earlier
observation is therefore **unreproduced**, not explained. The decisive test is
launching the packaged binary and reading its window list and stderr, and that
is blocked here: `src-tauri/src/secure/mod.rs` stores the device seed through
`/usr/bin/security add-generic-password`, `AppRuntime::init_db_at`
(`src-tauri/src/app_runtime.rs:1514`) touches it during startup, and the project
rule forbids any launch on this Mac that can raise a Keychain dialog. The
ad-hoc signature compounds it: every rebuild is a new code identity, so the
operator sees one Keychain prompt per build.

### 2.3 Acceptance rows

| Row | Result | Evidence |
| --- | --- | --- |
| Packaged app opens a functioning desktop window | **BLOCKED** | Launch forbidden by the Keychain rule (§2.2). No on-screen claim is made. |
| Clean installation into `/Applications` | **BLOCKED** | Installing is an operator action; `/Applications/Movie Party.app` is the Oct 26 build and was left untouched. |
| Bundle integrity / correctness | VERIFIED | `codesign --verify --deep --strict` passes; arm64; scheme, version, resources as in §1. |
| SQLite migration and upgrade | VERIFIED (automated) | `cargo test --lib -- storage::sqlite`: 56 passed, 0 failed — includes the v3→v4→v5→v6→v9→v10→v11→v12 chain, an interrupted migration, and repeated execution. |
| New-database startup path | VERIFIED (automated) | Same 56-test group: `creates_database_and_runs_migrations`, which asserts `user_version == CURRENT_SCHEMA_VERSION` (12). |
| Deep-link registration at OS level | VERIFIED in the bundle | `CFBundleURLTypes` carries `movieparty`; source: `src-tauri/tauri.conf.json` `plugins.deep-link`. |
| Deep-link parsing and routing | VERIFIED (automated) | `npx vitest run src/invites/linkRouting.test.ts src/invites/roomPreview.test.ts src/providers/providerSelection.test.ts`: 34 passed. |
| End-to-end `open movieparty://…` → running app | **BLOCKED** | Needs the app running; same launch prohibition. |
| Application launch on a real session | **BLOCKED** | Operator step in §5.1. |

## 3. Two-device core test (M2B procedure)

Blocker measured this run:

```
$ tailscale status --json | jq '{self: .Self.Online, peers: (.Peer|length), peers_online: ([.Peer[]|select(.Online)]|length)}'
{ "self": false, "peers": 47, "peers_online": 0 }
```

This Mac is not on the tailnet and no second authorised computer is present, so
`docs/M2B_TWO_DEVICE_PROCEDURE.md` cannot be executed. No positions, drift,
RTT, goodput or recovery times are recorded — inventing them would defeat the
test. All ten M21A steps map onto procedure rows 1–8 plus the repeat/EOF rows:

| # | Step | M2B row | Result |
| --- | --- | --- | --- |
| 1 | First-run onboarding | 1 | **BLOCKED** (no device pair) |
| 2 | Send/accept friend invitation | 1 | **BLOCKED** |
| 3 | Reciprocal friendship | 1 | **BLOCKED** |
| 4 | Create and join a party | 2 | **BLOCKED** |
| 5 | Transfer and play with audio+video | 2, 3 | **BLOCKED** |
| 6 | Repeated play/pause/seek on both | 4 | **BLOCKED** |
| 7 | Subtitles and independent audio tracks | 5 | **BLOCKED** (single-device player behaviour is covered separately, §5.4) |
| 8 | Interrupt and restore the network | 6 | **BLOCKED** |
| 9 | Buffering recovery and sync | 6, 7 | **BLOCKED** |
| 10 | Finish and start another movie | 7, 8 | **BLOCKED** |

## 4. Browser matrix

Every row needs a real browser session, which the project rule forbids on this
Mac (Chromium's first run asks macOS for a Keychain item). Status is recorded
per target, with the architectural fact that matters for the operator:

| Target | Result | Note |
| --- | --- | --- |
| YouTube via managed Chrome | **BLOCKED** | Automation exists only as `#[ignore]` loopback tests (`providers/generic_browser_matrix.rs`); not adopted as evidence. |
| Generic compatible site | **BLOCKED** | Same. |
| Chrome (installed) | **BLOCKED** | No launch permitted. |
| Edge | **NOT IMPLEMENTED** | `docs/tracking/COMPATIBILITY_MATRIX.md:13` — extension host registration is Chrome-specific. |
| Safari | **BLOCKED / NOT BUILT** | Sources compile (`safari/`), never built; needs Xcode (`scripts/make-safari-extension.sh`). |
| Authorised subscription-provider sessions | **BLOCKED** | Requires a signed-in provider account and a real browser. |

## 5. Communication and expansions

| Capability | Result | Evidence |
| --- | --- | --- |
| Voice/video calls (2-person and multi-peer mesh) | **BLOCKED** | Needs two physical devices; mesh logic is covered by the passing Rust/TS suites only. |
| Chat and reactions | **BLOCKED** physically | Product paths covered by the 1,314-test lib suite. |
| Watchlist synchronisation | **BLOCKED** physically | Same. |
| Scheduling | **BLOCKED** physically | Same. |
| Episode transitions | **BLOCKED** physically | `real_episode_end_to_end` exists but is a loopback test; not physical evidence. |
| Group membership / late join / removal | **BLOCKED** physically | Same. |
| Mobile remote over Tailscale | **BLOCKED** | No phone, and no tailnet connectivity (§3). Operator procedure: `docs/COMPANION_SETUP.md`. |
| Advanced local-media modes on this hardware | **PARTIAL — VERIFIED locally** | Real `avconvert` encode job (fingerprint, quota, cancel, timeout, cleanup, output decoded): `cargo test --lib -- media::encode` 7 passed. Real libmpv surface: 4 passed (subtitle containers, captions clear of the chat band, CALayer render, audio/subtitle track switching) — §8. No multi-device claim. |

Whole-suite baselines at this SHA (not substitutes for the physical rows above):

- `npx vitest run`: 703 passed (60 files).
- `cargo test --lib --offline -- --test-threads=1`: 1,314 passed, 0 failed, 15 ignored (228 s).

## 6. Defects

No product defect was confirmed, so no code was changed and no regression test
was added.

Confirmed environment defects (recorded, not code):

1. `hdiutil` cannot create a DMG inside the OS sandbox — the `.app` builds and
   verifies; the DMG needs an unsandboxed terminal (§7 step 9).
2. `CI=1` breaks the Tauri CLI's boolean flag — use `CI=false`.
3. No `pnpm` in this workspace, so the configured `beforeBuildCommand` cannot
   run; `dist/` must be built with `npx vite build` first.

## 7. Operator checklist for the blocked rows

1. **Window and startup (do on the target Mac, not this agent).** Copy
   `Movie Party.app` to `/Applications`, launch it from Finder, confirm the
   1024×700 window appears, approve the one Keychain prompt for the new build,
   then open Settings → Diagnostics and confirm `gitSha` equals
   `1ade775af371`. If no window appears, run the binary once from Terminal to
   capture stderr and report it.
2. **Signature and Gatekeeper.** `codesign --verify --deep --strict "Movie
   Party.app"` (expect pass) and `spctl -a -vv "Movie Party.app"` (expect
   rejected until a Developer ID is used — record as a known beta limitation).
3. **Upgrade.** Keep a pre-existing database in
   `~/Library/Application Support/app.movieparty.desktop/`, launch the new
   build, confirm schema 12 and the old data intact.
4. **Deep link.** `open "movieparty://join?code=…"` with a real invite; confirm
   the invite screen opens rather than a blank window.
5. **Two-device core test.** Connect both Macs to Tailscale, confirm
   `tailscale status` shows both online, then run
   `docs/M2B_TWO_DEVICE_PROCEDURE.md` rows 1–8 and the repeat/EOF rows.
   Record drift every 5 s, P95 drift, RTT, transfer goodput and recovery time
   per row.
6. **Browser matrix.** In a separate browser profile: YouTube (managed Chrome),
   one generic site, then Edge and Safari. Safari needs Xcode and
   `scripts/make-safari-extension.sh`; Edge is not implemented.
7. **Provider sessions.** Sign in to one subscription provider in the managed
   profile and repeat the title/region checks.
8. **Phone remote.** Pair per `docs/COMPANION_SETUP.md` over Tailscale, then
   exercise status, play/pause/seek, chat, reactions, watchlist, schedule,
   revocation, and backgrounding/foreground recovery. Phone playback stays out
   of scope.
9. **DMG.** In a normal (unsandboxed) terminal, run:
   `CI=false npx tauri build --target aarch64-apple-darwin --bundles dmg --config '{"build":{"beforeBuildCommand":"","beforeBundleCommand":""}}'`
   and record the installer's SHA-256.
10. **Voice/video.** Two devices: mute, camera off, device change, privacy and
    ghost mode, participant removal, leave (all peer connections closed, tracks
    released).
11. File every row above with the build SHA from step 1.

## 8. Real-surface test log

`cargo test --test real_native_surface_e2e --offline -- --test-threads=1` at
`1ade775af371`, run on this Mac:

```
running 4 tests
test bundled_libmpv_accepts_every_documented_subtitle_container ... ok
test bundled_libmpv_draws_real_captions_clear_of_the_chat_band ... ok
test bundled_libmpv_renders_onto_real_calayer_through_production_player ... ok
test bundled_libmpv_reports_and_switches_real_tracks_through_production_player ... ok

test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 23.93s
```

This is single-device evidence that the shipped libmpv runtime decodes the
documented subtitle containers, draws captions clear of the chat band, renders
into a real `CALayer`, and switches real audio/subtitle tracks. It is loopback
and does not stand in for two-device playback or for any browser row.
