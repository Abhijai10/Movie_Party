# M11A — Final Independent Adversarial Audit

Date: 2026-12-11. Branch `integration/m0a-baseline` at `137dead` plus the four
remediation commits below. Reviewer stance: independent; every claim below was
re-derived from source or a command run in this session, not from milestone
reports.

## Verdict

**Release recommendation: CONDITIONAL GO for the macOS build; NO GO for Windows
and for any marketing claim of verified two-device or provider playback.**

Everything that can be executed on one macOS machine is green, and three real
defects found by this audit are fixed with regression tests. The acceptance
criteria that require a second physical device, a Windows host, live provider
accounts, or a multi-hour session are **blocked** — no simulated substitute is
claimed for them.

## Scope and acceptance criteria

**Goal:** decide, from source and executed checks, whether this candidate can
be released for the four core workflows — watch a local movie, watch online,
join a party, invite a friend — without unresolved serious defects.

**Non-goals:** redesigning the UX, adding features, substituting simulated
devices for physical validation, or re-litigating milestone scope.

**User stories and acceptance criteria**

1. *As a host, I create a party around my own file and it plays.* Done when a
   real MP4 decodes, renders, pauses, seeks and reaches EOF through the bundled
   runtime — `real_playback_smoke_test`, `real_native_surface_e2e`,
   `real_eof_detection_test`.
2. *As a guest, I join and stay in sync.* Done when two independent
   `AppRuntime`s over real loopback QUIC reach LOBBY, play/pause/seek together,
   survive disconnect/reconnect and finish/leave cleanly — `m2_integration`
   28/28, `m3_closure` 7/7.
3. *As a user, I can invite a friend without weakening access control.* Done
   when invites are signed, expiring and identity-bound, and tailnet sharing
   stays a separate user action — friendship tests + `tailscale_access.rs`.

**Edge cases in scope:** expired and tampered invites, duplicate joins,
unauthenticated peers, reconnects, corrupt cache, malformed messages.

**Success measure:** zero unresolved Critical/High, no Medium that breaks a
core workflow, every supported workflow carrying real evidence, and every
blocked item named rather than implied.

## Defects found and fixed

| ID | Sev | Defect | Fix | Evidence |
|---|---|---|---|---|
| MP-056 | Medium | Release gate red: on the CI-pinned Rust 1.98.0, `cargo fmt --check` failed in `continue_watching` and `watchlist`, `clippy -D warnings` failed with `unnecessary_sort_by` and `manual_range_contains`. CI could not go green. | `cac3233` — formatting + equivalent lint fixes | `cargo +1.98.0 fmt --check` exit 0; `cargo +1.98.0 clippy --all-targets --all-features -- -D warnings` exit 0 |
| MP-057 | Medium | Two-process evidence suite red: `m2_integration`/`m3_closure` asserted `"Guest"` after the snapshot boundary moved to `HOST`/`GUEST` (M5B). 15 of 28 m2 tests failed or timed out on a guest that was connected. | `c2cdc33` — expectations pinned to `GUEST` | m2 28/28, m3_closure 7/7 |
| MP-049 | Medium | Reconnect TOCTOU: guard and handle store used separate locks; concurrent disconnects could start two workers, and the first finisher could clear the second's handle. | `aa3ef61` — one lock for guard+spawn+store; 16-thread barrier regression test asserting exactly one worker | lib suite 921/921, clippy clean |
| MP-059 | Medium | The loopback IFrame-API asset server was the real defect behind a flaky test. Its listener is non-blocking and macOS gives accepted sockets the listener's `O_NONBLOCK`, so `serve()` hit `WouldBlock` on its first read whenever the request had not already arrived, closed the connection and served nothing. `loopback_assets_require_capability_path_and_exact_host_and_shutdown` therefore failed intermittently (and the audit's own 921/921 claim was not reproducible), and in the app the IFrame wrapper could load blank. | accepted sockets are cleared back to blocking before the request read; deterministic regression test `a_request_that_arrives_late_is_still_served` (client waits 150 ms, then sends) | new test fails with `response was ""` with the fix removed, passes with it; capability test 20/20 runs green with the fix |

No Critical or High findings were confirmed. MP-055 (subtitle/audio-track track
selection is partly host-only in the UI) remains an open Low feature gap.

## Security review

| Area | Status | Evidence |
|---|---|---|
| QUIC authorization | verified | Pre-auth event gate (`an_unauthenticated_peer_never_receives_room_events`), peer cap 1 with compile-time assert, cert fingerprint pinning in `network/quic.rs` |
| Identity / forgery | verified | `authenticated_guest_cannot_forge_host_selection_or_another_identity_ack` (provider_selection_quic, 4/4) |
| Invitations | verified | Signed friend invites with expiry and identity binding (`app_runtime/friendship.rs`); host-side room-invite expiry enforced (`network/quic.rs`); tampered fingerprint rejected |
| Invite simplification vs Tailscale boundary | verified (by source) | Simplification is UI-only: friend acceptance records identity + connection state, it does not create tailnet shares. Network reachability still requires a user-driven Tailscale share (`app_runtime/tailscale_access.rs` builds a share plan; no ACL automation). `networkSummaryCopy` hides transport jargon without granting access. |
| Companion authentication | verified | HMAC pairing, origin allowlist and replay rejection in `app_runtime/companion.rs`; 48 extension tests pass |
| Browser permissions | verified | Manifest is provider-scoped (`extension/manifest.json`); no `<all_urls>` |
| URL safety | verified | `providers/content.rs:81` — https only, no credentials, no custom port, 4096 cap, control/backslash rejection |
| Local storage / privacy | verified | Ghost Mode + privacy transitions (`privacy/mod.rs`); chat bounds and retention; diagnostics HUD is numeric-only (no paths, credentials or invite secrets) |
| Dependency security | partial | `dependency_audit` + `fixture_properties` suites pass; `cargo-audit` is advisory and was not run here (no network step executed) |
| Release integrity | partial | Toolchain pinned 1.98.0, versions agree at 0.9.9 (`package.json`, `Cargo.toml`, `tauri.conf.json`); actions use major tags, not SHAs; unsigned/unnotarized bundles not produced here |

## Functional review

Statuses: verified = executed test/run named; partial = code + automated tests
only, no physical/live run; blocked = prerequisite absent.

| Workflow | Status | Evidence |
|---|---|---|
| First launch / returning startup | partial | onboarding + error-screen contract tests; app not launched GUI |
| Tailscale setup and recovery | partial | unit/contract tests; no real tailnet |
| Add Friend and acceptance | verified (automated) | friendship suite in lib 921/921, real signature crypto |
| Persistent friendship | verified | sqlite persistence tests |
| Create / join party | verified | m2 loopback over real QUIC |
| Local transfer + real playback | verified (single machine) | m2 transfer tests; real libmpv play/pause/seek; real CALayer render; EOF detection |
| Integrated YouTube playback | partial | bridge/unit tests + fixtures; no live session |
| Subscription providers | blocked | needs accounts + Chrome profile |
| Generic website sync | partial | selection/ack tests 4/4; no live site |
| Companion Chrome/Edge | partial | 48 extension tests; no live browser session |
| Safari companion | unsupported | declared unavailable in the registry (honest) |
| Voice/video calls | partial | signaling tests; no media between two devices |
| Chat and reactions | verified | lib suite + m2 host↔guest chat both directions |
| Privacy / Ghost Mode | verified | unit tests |
| Shared watchlist | verified | unit tests, corrupt-payload isolation |
| Continue watching | verified | unit tests |
| Scheduling and preload | verified (logic) | schedule/cancel/reminder tests; no timed real run |
| Independent playback preferences | verified (logic) | per-participant volume/subtitle tests |
| Fullscreen / window transitions | partial | window-state logic tests; no visual run |
| Leave / end / second party | verified | m2/m3 closure |

## Failure injection

| Scenario | Status | Evidence |
|---|---|---|
| Malformed messages | verified | wire-format tests |
| Unauthorized commands | verified | provider_selection_quic forgery tests |
| Duplicate requests | verified | invite ledger + sequence reorder window |
| Expired invitations | verified | invite expiry tests |
| Interrupted downloads | verified | transfer resume tests |
| Disk full | unverified | not exercised on a full volume |
| Corrupt cache | verified | corrupt chunk hash / corrupt identity tests |
| Provider navigation | partial | CDP tests; no live browser |
| Browser crash | verified (logic) | CDP kill/fallback tests |
| Player errors | verified | error mapping tests |
| Permission denial | verified | capability denial tests |
| Process termination | verified (logic) | process-tree kill tests |
| Network switching | partial | reconnect tests; no real interface change |
| Repeated create/join/leave | verified | m2/m3 loopback |
| Extended session (multi-hour) | blocked | no second device; not run |

## Unresolved external restrictions

1. Two-device macOS/Windows matrix not executed: one macOS machine only. The
   procedure is `docs/M2B_TWO_DEVICE_PROCEDURE.md`.
2. Multi-hour authorized session not run; no measurable sync drift/resource
   numbers beyond the simulator targets and the loopback suites.
3. Subscription playback blocked by missing accounts; YouTube live blocked by
   no browser session in this environment.
4. Disk-full behaviour untested.
5. `cargo-audit` is advisory in CI and was not run here.

## Verification run log (this session)

- Baseline before remediation: lib 920 passed / 0 failed; vitest 584; tsc clean;
  `cargo fmt --check` red; clippy red; m2 13/28.
- After: lib 921/921; vitest 584/584; eslint 0; tsc clean; fmt/clippy 0 on 1.98.0.
- Integration: m2 28/28, m3_closure 7/7, and the six remaining flow binaries
  (m3_integration, m3_m4_e2e, m4_closure, host_guest_wiring, fixture_properties,
  dependency_audit) 49 passed / 0 failed combined; provider_selection_quic 4/4.
- Real media: `real_playback_smoke_test` 1/1, `real_audio_test` 1/1,
  `real_eof_detection_test` 3/3, `real_native_surface_e2e` 1/1,
  `real_sw_render_test` 1/1 — all against the bundled libmpv runtime.
- Extension: 48/48 under vitest.

## Verification log — final tree (after MP-059)

Re-derived on the committed tree, so the numbers below supersede the ones above
where they differ:

- `cargo test --lib --offline -- --test-threads=1` — 922 passed / 0 failed /
  5 ignored (the extra test is MP-059's regression test).
- Flow binaries `m2_integration`, `m3_closure`, `m3_integration`, `m3_m4_e2e`,
  `m4_closure`, `host_guest_wiring`, `fixture_properties`,
  `provider_selection_quic` — 85 passed / 0 failed across the eight.
- `npx vitest run` — 584 passed / 0 failed; `npx vitest run extension` — 48/48.
- `npx tsc --noEmit` exit 0; `npx eslint . --max-warnings=0` exit 0.
- `cargo +1.98.0 fmt --all -- --check` exit 0;
  `cargo +1.98.0 clippy --all-targets --all-features --offline -- -D warnings`
  exit 0.
- UI fixtures rendered in a real browser at 390/768/1440: `home.html` and
  `create.html` show 0 horizontal overflow, 0 clipped text, 0 overlaps and 0
  low-contrast samples. One advisory only: several uppercase labels are 11px on
  the phone (design token, not a new regression). The home fixture's TMDB
  requests fail here because this machine is offline from that host; the view
  falls back to its static shelf.
- Correction: the "lib 921/921" line above did not hold up on re-run. The embed
  capability test failed intermittently until MP-059 was fixed; the flake was a
  product defect, not a test problem.
