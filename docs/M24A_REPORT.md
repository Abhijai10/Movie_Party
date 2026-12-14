# M24A — First Real Two-Person Movie Party Acceptance Candidate

Batch M24A, 2026-12-14. Branch `integration/m0a-baseline`.

Scope: prove the original two-person Local Perfect path end to end on the
current source, fix what that audit reproduces, and package one identifiable
private candidate with an owner procedure. Group rooms, provider sessions,
mobile and advanced media are out of scope except where they could break the
two-person path.

## Verdict

| Question | Verdict | Evidence |
| --- | --- | --- |
| Automated candidate readiness | **PASS** | 24 Rust suites (1476 passed, 0 failed, 16 ignored), 743 vitest tests, tsc/eslint/build exit 0, and the artifact embeds `2f1ffbfe98b3`, the source commit it was built from |
| Physical two-person movie party | **NOT RUN** | `docs/M24A_OWNER_PROCEDURE.md` prepared; not executed on two real devices. Do not record it as passed |

## Source state

- Start of batch: `f626e2e` (M23B closure). Tree clean except the untracked
  `docs/release-public-key.pem` (MP-122, generated `014d85aa…` public key).
- Previous candidate: the M22A 0.9.9 macOS RC from `0b903f9`
  (`docs/M22A_REPORT.md`). This batch rebuilds because the M23B security
  fixes and the room-lifecycle fixes below change the runtime.
- Candidate source commit: `2f1ffbfe98b393a292ddacc62a0916cf5499c3d9`
  (`2f1ffbfe98b3`), tree clean at build time.
- Commits in this batch:
  - `9d1379e` fix(room): reset the local role and abort the old transfer when
    hosting again (MP-133, MP-134)
  - `e339ece` test(m24a): two-person Local Perfect acceptance matrix
  - `26b1011` test(perf): assert the encode budget only where throughput is
    measurable (MP-135)
  - `2f1ffbf` docs(m24a): owner procedure for the first two-person movie
  - this report (closure commit; changes no product code)

## Core path audit

Traced through `src-tauri/src/app_runtime.rs` and the tests that exercise each
hop on the production runtime with injected fake keystores:

| Hop | Where | How verified |
| --- | --- | --- |
| First-run onboarding | `src/onboarding`, `onboarding_*` commands | `s01` builds both sides from fresh isolated databases and reads distinct identities |
| Tailscale status gate | `src-tauri/src/tailscale_access.rs`, `join_party` readiness | `s02` refuses while offline and joins once the loopback transport becomes available |
| Reciprocal friendship | `friends/exchange.rs`, `app_runtime/friendship.rs` | `an_acceptance_waits_out_a_late_exchange_listener`; M23B pinning tests |
| Party invitation | invites URL + certificate fingerprint | `s04` joins an invite opened before any runtime state exists; `guest_rejects_tampered_invite_certificate_fingerprint` |
| Join authorization | certificate fingerprint + room credential in `join_party` | `s04`; `s02` (unreachable host returns TS-005) |
| File manifest | `media/manifest.rs` quick fingerprint | `s05`, `s10` compare size and quick fingerprint |
| Chunk transfer | transfer task over loopback QUIC | `s05` (join during preparation), `s09` (lost source), `s10` (resume) |
| Range server | `m3_closure::uncached_http_range_triggers_real_quic_fetch_and_serves` | that test, green in this run |
| Real libmpv playback | bundled runtime, in-process with two `MpvPlayer`s | `s13` renders real surfaces and switches subtitle and audio independently |
| Synchronization | strict-sync controller | `m2_integration` (28 tests) plus `s06` readiness gate and `s12` |
| Teardown | leave/create reset paths | `s11` leave-then-host, `s14` role switch and stale transfer, `m2` room re-creation |

Cross-feature checks: an unconfigured host gets the conservative capacity
(one guest), so group defaults cannot turn the two-person room into a group
room; rendition negotiation is host-driven and `s13` plays through it; mobile
and provider modules are compiled but inert on this path; the episode
transition only fires on playlist end (`m3_m4_e2e` green).

## Defects found and fixed

1. **MP-133 (High) — a new host kept `role = GUEST`.** `create_local_party`
   reset the room but not `local_participant.role`. The frontend gates host
   controls on `snapshot.room.role` and `host_play` gates on the internal
   `Host` spelling, so a device that had been a guest could not start its own
   room. Fixed in `reset_room_state`; `s14` pins `HOST` after the switch.
2. **MP-134 (Medium) — a stale transfer worker survived a role switch.**
   `transition_to_hosting` aborted the server, peer listener and player tasks
   but not `transfer_task`/`old_transfer_task`; the old worker writes
   `state.transfer` without a room-generation check. `join_party` and
   `leave_party` already aborted it; creating now does the same. `s14` pins it.
3. **MP-135 (Low) — encode cost test measured process startup.** The x1.0
   budget now applies to sources of 10 s or more; the 3 s fixture (the test's
   default source, `MP_PERF_MEDIA` unset) is a smoke run that still prints its
   measurement and asserts timeline, height and audio. Standalone `avconvert`
   on that fixture takes 2.2-4.2 s before it encodes anything. No product code
   changed.

   Follow-up (same day): the first fix let a committed fixture supplied
   through `MP_PERF_MEDIA` keep the smoke path. That broadened the exemption
   off the repository — a too-short certification input went green without
   asserting the budget. Restored: smoke is exactly the default fixture with
   `MP_PERF_MEDIA` unset; every explicitly supplied source below the 10 s
   floor is refused, including committed fixtures and copies of them.
   `an_explicitly_supplied_short_certification_media_is_refused_not_skipped`
   pins the three modes.

   Certification evidence is kept per contract revision. Under the superseded
   `abb8b9c` contract (fixture exemption, since removed): 1920x1080 30 s ->
   1280x720, wall 10.98 s, x2.74 realtime, exit 0 (release build, quiet
   machine). On the corrected no-exemption contract (`65fb1d7`, source
   identical through `911d74c`), 2026-12-14:

   - 30 s 1080p release gate, `MP_PERF_MEDIA=target/mp-cert-1080p-30s.mp4`:
     `a_real_encode_of_representative_media_reports_its_cost` ok — 1 passed,
     0 failed, test wall 8.88 s for the 30 s source (an at-least x3.4
     realtime bound from runner timing; the x1.0 budget itself is asserted
     inside the test), exit 0. Release build compiled from the corrected
     tree. The runner captured the internal measurement print, so the
     passing x1.0 assertion is the recorded evidence.
   - Default 3 s smoke, `MP_PERF_MEDIA` unset: `ENCODE: source 320x240
     3000 ms ... wall 2.73 s (x1.10 realtime)`, reported as "measurement
     printed, x1.0 budget not asserted" — ok.
   - `an_explicitly_supplied_short_certification_media_is_refused_not_skipped`
     — ok. Both targeted tests: 2 passed, 0 failed, exit 0.

## Edge-case matrix

| Required case | Test | Result |
| --- | --- | --- |
| Fresh isolated databases | `two_person_acceptance::s01` | PASS |
| Tailscale offline, then available | `s02` | PASS |
| Exchange listener starts late | `app_runtime::friendship::tests::an_acceptance_waits_out_a_late_exchange_listener` | PASS |
| Invitation opened before the app runs | `s04` | PASS |
| Guest joins during media preparation | `s05` | PASS |
| Guest cannot start before readiness | `s06` | PASS |
| Host pauses while the guest buffers | `m2_integration::test_k_guest_buffer_starvation_pauses_and_recovers` | PASS |
| Repeated play/pause/seek | `m2_integration::test_s_*` | PASS |
| Network interruption during transfer | `s09` | PASS |
| Resume from partial cache | `s10` | PASS |
| Host leaves and immediately hosts again | `s11` (+ `m2::test_w_*`) | PASS |
| Previous room error cannot block a new session | `s12` | PASS |
| Independent subtitle and audio choice | `s13` (real libmpv) | PASS |

## Verification inventory (this batch, current source)

- `cargo test --lib --offline -- --test-threads=1`: 1352 passed, 15 ignored.
- `cargo test --offline --no-fail-fast -- --test-threads=1`: 24 suites,
  1476 passed, 0 failed, 16 ignored (includes the M24A matrix and the
  real-libmpv binaries).
- `npx tsc --noEmit`: exit 0. `npx eslint . --max-warnings=0`: exit 0.
- `npx vitest run --reporter=dot`: 743 passed. `npm run build`: exit 0.
- `cargo fmt --check`: exit 0.
- Manifest: `scripts/release/manifest.mjs verify` printed `signature ok`
  (ed25519 key `f4ef9d48…`) and re-checked the artifact SHA-256.

## Candidate packaging

| Item | Value |
| --- | --- |
| Artifact | `dist/rc/m24a/Movie-Party-0.9.9-macos-aarch64-m24a.app.zip` |
| Size | 32,027,510 bytes (31 MB zip, 49.03 MiB app) |
| SHA-256 | `111bede2d84d0d59104f37bfc1681d9586b8bafe8f06461d3b851fae6fead045` |
| Checksums | `dist/rc/m24a/SHA256SUMS` |
| Manifest | `dist/rc/m24a/release-manifest.json` + `.sig`, channel `beta`, released 2026-12-14 |
| Version | 0.9.9 (`CFBundleShortVersionString`), identifier `app.movieparty.desktop` |
| Embedded build SHA | `2f1ffbfe98b3` (found by `strings`; shown by Alt+D `Build`) |
| Signing | ad-hoc (`signingIdentity: "-"`), not notarised; first launch needs right-click → Open |
| Build time | 1279 s |

Build commands, from a clean tree at `2f1ffbfe98b3`:

```
npx vite build
env -u CI CARGO_NET_OFFLINE=true CARGO_HOME=/tmp/cargo-home-update \
  npx tauri build --bundles app -c '{"build":{"beforeBuildCommand":""}}'
ditto -c -k --sequesterRsrc --keepParent \
  "target/release/bundle/macos/Movie Party.app" \
  dist/rc/m24a/Movie-Party-0.9.9-macos-aarch64-m24a.app.zip
```

The configured `beforeBuildCommand` (`pnpm build`) is not runnable in this
sandbox (pnpm's dependency check reaches its default store), so the frontend is
built immediately before with `vite build`; the bundled `.app` contains the
`dist/` output built in the same step. `hdiutil` is sandbox-blocked, so there is
no DMG; the zipped `.app` is the artifact. The manifest is signed with the
private key in `.release-keys/` and verified against the public key.

Bundled runtime (`Contents/Resources/mpv_runtime/`, 13 dylibs + `licenses/`):
`libmpv.dylib`, `libavcodec.62`, `libavformat.62`, `libavutil.60`,
`libavfilter.11`, `libswresample.6`, `libswscale.9`, `libass.9`,
`libplacebo.360`, `libfreetype.6`, `libfribidi.0`, `libharfbuzz.0`,
`libpng16.16`. Same staging as the M22A candidate; no runtime file changed in
this batch.

Windows x64: no Windows build environment is available here, so no Windows
candidate was produced. The first trial is a two-macOS pair.

## Owner acceptance

`docs/M24A_OWNER_PROCEDURE.md` is the nine-step guide (install, Tailscale,
open, friend, create/join, watch, controls and reconnect, Alt+D, redacted
logs). Original quality, two-person mode and experimental features stay off.

Separate verdicts, as required:

- **Automated candidate readiness: PASS** — every suite above is green on the
  candidate source and the artifact carries the matching embedded SHA.
- **Physical movie-party verdict: not passed.** Only the owner running the
  procedure on two devices can move it; this report does not claim otherwise.

## Still blocked / open

- R-201 CI on the release SHA, R-202 two-device acceptance, R-203 installed-app
  acceptance: need the owner (token, two machines, permission to install).
- R-204: push needs a credential that is not the macOS Keychain (project rule).
- `docs/release-public-key.pem` stays untracked (MP-122): the repository guard
  refuses `.pem` files in history.
- MP-052 history-rewrite decision and the JS locked audit (no pnpm) remain as
  recorded in M23B.
- The performance certification gate is a quiet-machine reading; when the
  machine is busy the result is "acceptance blocked by load", never relaxed.
