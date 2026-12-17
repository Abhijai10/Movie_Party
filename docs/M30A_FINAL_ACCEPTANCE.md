# M30A — Final Movie Party Acceptance, Certification and Builds

Date: 2026-12-17. Branch: local `main`. No public release was published and the
packaged app was not installed or launched on the owner's Mac.

## 1. State and blockers

- Local `main` HEAD at the time of this report: `1ec32c2` (M29A report commit),
  with 24 local commits ahead of `origin/main`; no `GITHUB_TOKEN` was present,
  so no push, workflow dispatch or exact-SHA hosted CI run could be performed.
  Earlier pushes were refused for missing GitHub credentials; the commits are
  retained locally.
- Shell command execution became blocked by an unanswered approval prompt
  during this batch. Commands that need approval — including pruning the
  legacy `dist/rc`, staging/committing the M29B batch, running the remaining
  regression gates and any push — did not run. They are recorded as blocked,
  not as passed.
- `docs/M29B_REPORT.md`, the M29B script/workflow/test changes and
  `docs/release-public-key.json` remain uncommitted in the working tree.
  Pre-existing uncommitted M28A experiment files (`src-tauri/src/app_runtime*.rs`,
  `src-tauri/src/media/player/*`, `src-tauri/src/playback/*`,
  `src-tauri/tests/rendition_real_player.rs`) and untracked
  `docs/release-public-key.pem` were left untouched.

## 2. Release artifact integrity (M29B)

- `scripts/release/artifacts.mjs` migrated all three legacy candidates from
  `dist/rc` into the immutable store at:
  - `release-artifacts/v0.9.9/0b903f9c3055268d60dc2c45a476be0c18e3e3e9/`
    (M22A)
  - `release-artifacts/v0.9.9/2f1ffbfe98b393a292ddacc62a0916cf5499c3d9/`
    (M24A)
  - `release-artifacts/v0.9.9/6532516f028f2f4caa93854fa0d2000a07bdc1bf/`
    (M26B)
- Before/after SHA-256 hashes of all 12 files (three archives, three
  manifests, three signatures, three `SHA256SUMS`) match the baseline recorded
  in `docs/M29B_REPORT.md`; `node scripts/release/artifacts.mjs verify
  --artifact-dir release-artifacts --public-key docs/release-public-key.json`
  reported `signature ok (f4ef9d48…)` and `verified Movie Party 0.9.9` for all
  three candidates.
- The legacy `dist/rc` directory was not pruned because deletion approval was
  blocked. It remains byte-identical to the migrated copies, and the Vite
  `preserveReleaseArtifacts` plugin remains active in `vite.config.ts` so a
  frontend build cannot destroy it until pruning is approved.
- `npx vitest run src/release` — 4 files, 28 tests passed (after fixing an
  `await`-in-sync-function syntax error and a duplicate log prefix in
  `scripts/release/artifacts.mjs`).
- MP-122: verified public key is tracked in `docs/release-public-key.json`
  (fingerprint `f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9`);
  private material remains outside Git. Tests cover tampered manifests,
  substituted artifacts, unexpected keys and malformed metadata.
- MP-126: `scripts/release/archive-macos.mjs` builds clean archives without
  `__MACOSX`/`._*`, verifies bundle layout, executable permissions, symlinks,
  bundled libmpv notices, deep link scheme and codesign; tests passed in the
  `src/release` run. Legacy M22A/M24A/M26B archives are preserved byte-for-byte
  as signed historical artifacts.

## 3. Final independent audit and regression gates

Not completed in M30A due to the blocked shell. Existing committed evidence:
M27A history integration on local `main`; M27B capture/sender lifecycle
(`docs/M27B_REPORT.md`); M28A rendition switch (known incomplete post-switch
resume verification; uncommitted experiment files remain); M28B mobile request
deduplication and schedule persistence (`docs/M28B_REPORT.md`, commits
`a52f60d`, `e6986eb`, `7553b27`, `7f7caee`, `c0033b0`); M29A destination
policy, browser-matrix CDP hardening, HLS labelling and Safari entitlement
(`docs/M29A_REPORT.md`, commits `ea0cc57`, `72e5b1c`, `58b709f`, `0eab65c`,
`1ec32c2`).

Checks that did not run in M30A and are not claimed as passing:

- Full frontend Vitest suite, extension tests, companion-host tests.
- `tsc --noEmit`, ESLint, production build and bundle-size budget.
- Serialized Rust library/integration suites, rustfmt, strict Clippy,
  cargo/pnpm dependency audits.
- Playback/encoder strict performance certification.

The project's data layer is the existing SQLite/Rust runtime accessed through
Tauri IPC; no server-side HTTP API was introduced by M29B/M30A and none applies
to this desktop release-integrity batch.

## 3a. Local closeout after the blocked shell (this run)

Base commit for this closeout:
`36e1335c0faed5fa0f79ff258b52e8601a21e1a8` (`main`). Completed 2026-12-17:
the closeout changes were verified on the final code and committed on `main`
in two batches (M29B release integrity, then this M30A closeout).

Regression and static gates completed on T7 scratch (`target/tmp/m30a-closeout`):

- Rust: serialized offline `cargo test --lib` — 1394 passed, 0 failed, 15
  ignored. Post-fix focused lib runs: `generic_source` 39, `rendition` 41,
  `quality` 29 — all passed. Integration: `m3_integration` 18, `m4_closure` 17,
  `real_playback_smoke_test` 1, `rendition_real_player` 1, remaining supported
  suites passed. `cargo fmt -- --check` exit 0;
  `cargo clippy --all-targets --offline -- -D warnings` exit 0.
- Frontend: full `npx vitest run` — 65 files, 789 tests passed;
  `tsc --noEmit` exit 0; `eslint . --max-warnings=0` exit 0; isolated T7
  `vite build` exit 0 (bundle-size note unchanged). `npx vitest run src/release`
  — 4 files, 28 tests passed. `npx vitest run extension/` — 7 files, 48 tests
  passed. Companion-host `cargo test` — 1 passed.
- Scripts/workflows: `node --check` passed for `artifacts.mjs`,
  `archive-macos.mjs` and `manifest.mjs`; Ruby YAML parse passed for
  `rc-build.yml` and `release.yml`.

Code fixes made in this closeout:

- `src-tauri/src/providers/generic_source.rs`: guest/host destination identity
  now compares scheme/host/port/path digest via `same_destination` and ignores
  the derived `shareable` flag, fixing a false `ContentMismatch` regression
  caught by `generic_source_negotiation`.
- `src-tauri/src/network/tailscale.rs` + `src-tauri/tests/two_person_acceptance.rs`:
  `s02` can force the offline precondition on a Mac whose Tailscale daemon is
  running, instead of depending on ambient machine state. Isolation follow-up:
  the seam is no longer an environment variable read by shipping
  `local_readiness`; it is a `cfg(any(test, debug_assertions))` override
  (`force_tailscale_readiness_for_test` on the runtime, backed by a test-only
  slot in `tailscale.rs`), scoped to the runtime that set it and dropped after
  the preflight answers. A release build carries neither the slot nor the
  check; the offline and loopback assertions are unchanged. No production
  assertion was weakened.
- `src-tauri/src/app_runtime/rendition_switch.rs`,
  `src-tauri/src/media/quality.rs`, `src-tauri/tests/rendition_real_player.rs`,
  and the `src/release` test files: strict Clippy/rustfmt/ESLint cleanup only,
  no behavior change beyond the fix above.

Final verification on the closeout code (this run, 2026-12-17, T7 scratch):

- `cargo test --offline --test two_person_acceptance --test
  generic_source_negotiation`: 11 + 4 passed, 0 failed — including
  `s02_tailscale_offline_refuses_then_serves_when_available` and
  `a_guest_on_a_different_movie_is_a_mismatch_over_the_wire`, the two tests
  that failed before the fixes above.
- `cargo fmt -- --check` exit 0; `cargo clippy --all-targets --offline --
  -D warnings` exit 0; focused `cargo test --lib -- generic_source tailscale`:
  113 passed, 0 failed.

Open after this run:

- `performance_certification` was not rerun while the machine was busy,
  per the standing acceptance-gate decision.
- Hosted CI on the exact SHA, macOS/Windows RC artifacts, and owner physical
  acceptance remain open.
- Release candidates were not recopied, pruned, published or signed;
  `release-artifacts/` and `dist/rc/` were left byte-identical to the verified
  migration state.

Production-flow requirement review (source/test evidence on the base commit;
not a claim of owner acceptance):

- First-run onboarding and Tailscale recovery: `onboarding.rs` tests incl.
  revoked/expired link state; `tailscale_access.rs` recovery probes.
- Reciprocal friendship and invitation revocation: `friendship.rs` tests incl.
  `revoke_friend_invite`.
- Room replacement and old transfer worker cleanup: M28B `c0033b0`
  `m4_closure` preload-cancel coverage.
- Real local playback, sync, subtitle/audio controls: `real_playback_smoke_test`,
  `m3_integration`, bundled libmpv player tests.
- WebRTC signaling and capture teardown: M27B report and `peerMesh`/`callSession`
  tests.
- Generic website/browser companion lifecycle: `generic_source_negotiation`,
  provider selection and destination-policy tests.
- Social record ownership/privacy: social sync and privacy tests noted in
  M23B/M29A history.
- Schedule editing/deletion/preload and mobile request dedup/read permissions:
  M28B reports and `m4_closure`/`mobile` tests.
- Rendition commit idempotency and reconnect: `rendition_switch` tests and
  `rendition_real_player`.
- Encoder cancellation, cleanup and adaptive benefit guard: `encode.rs`
  cancellation test and `MP-118` coverage.
- Release provenance and signature verification: `manifest.mjs` verification and
  the verified migration of all three legacy candidates.

## 4. Exact-SHA CI, RC candidates and MP-084

- No hosted CI run was dispatched: `GITHUB_TOKEN` was unset and the work is
  not pushed to `origin/main`. The ten real-browser scenarios in `ci.yml`
  therefore have no exact-SHA execution evidence and MP-084 remains open.
- No matching macOS Apple Silicon or Windows x64 RC candidate was produced for
  the current source SHA; `rc-build.yml` is updated to emit immutable paths
  under `release-artifacts/v<version>/<full-sha>/`, but it has not run on this
  candidate.

## 5. Owner-operated acceptance procedure

Using a verified candidate archive (never loopback as physical proof):

1. On two Macs over Tailscale, install the candidate (`Movie Party.app`) and
   launch it; confirm first-run onboarding and Tailscale status.
2. Send reciprocal friend requests and verify both sides accept and appear in
   each other's list; revoke one invitation and confirm it disappears.
3. Host creates a party with a local movie; guest joins and receives the
   authorized media.
4. Confirm both devices show video and play audio; test play, pause and seek
   and verify synchronized state.
5. Interrupt the network on one device and restore it; confirm recovery
   without duplicate reload or backward jump.
6. Test independent subtitle and audio-track selection and volume on each
   device.
7. Play through one complete normal movie session; then start a second movie
   without restarting the application.
8. Then test authorized browser providers (YouTube, Netflix, Prime Video,
   JioHotstar and generic sites), Safari extension enablement and native
   messaging, voice/video calls, scheduling/groups, mobile companion and
   advanced playback (rendition switch).
9. Record the build SHA, candidate filename and observed result for each step.

## 6. Release verdicts

| Area | Verdict | Basis |
| --- | --- | --- |
| macOS release candidate | BLOCKED | No current-SHA candidate built; no hosted macOS RC run; local artifact store verified for legacy candidates only |
| Windows release candidate | BLOCKED | No hosted Windows x64 build evidence |
| Two-person playback | BLOCKED | Owner physical acceptance not performed; local real-player switch/resume, reconnect and fallback regression passes on a prepared fixture |
| Safari / providers | BLOCKED | Owner-operated live verification not performed; M29A recorded manual fallback/labels |
| Groups / mobile / scheduling | BLOCKED | No new physical acceptance evidence in M30A |
| Advanced media / encoder | BLOCKED | Strict performance certification intentionally not rerun on a busy machine; local cancellation/adaptive-guard and real-player regressions pass |
| Public release | BLOCKED | Functional commits not pushed; CI not green on exact SHA; owner acceptance pending |

No area is declared accepted without live evidence.

## 7. Hosted CI follow-up — run 49994042965

Hosted CI run `49994042965` at `95ee781` failed three jobs:

- Frontend: emitted JS 783.1 KiB exceeded the 760 KiB budget (CSS 140.9 KiB
  and largest asset 39.5 KiB passed).
- macOS and Windows Rust: `cargo clippy --all-targets --all-features -- -D warnings`
  failed compiling `examples/youtube_webview_probe.rs` because its
  `frontendDist: ../../../dist` was absent in a clean checkout.
- Windows Rust also reported dead code for `TempDirOverride`, `TMPDIR_LOCK`
  and `set` in `src-tauri/src/media/encode.rs`.

Local fixes prepared on top of `be2b2e3` (the separate 0.9.10 version bump
commit is preserved):

- Frontend: `MotionProvider` wraps the app and test-ui fixtures with
  `LazyMotion features={domAnimation}`; motion components use `m`, preserving
  existing animations and gestures without removing features or splitting
  chunks. The isolated production build emitted JS 735.5 KiB (753,151 bytes),
  CSS 140.9 KiB and largest asset 39.5 KiB; the exact 760/160/128 KiB CI
  budget check passed.
- Probe: `examples/youtube-probe/tauri.conf.json` now points at
  `frontendDist: ./frontend` with a committed minimal
  `examples/youtube-probe/frontend/index.html`. A clean working-tree mirror
  without repository `dist/` or `target/` passed pinned Rust 1.98.0
  `cargo clippy --offline --all-targets --all-features -- -D warnings` on the
  macOS host, including the probe example. The probe was not launched.
- Windows dead code: `TempDirOverride`, `TMPDIR_LOCK`, `impl TempDirOverride`
  and `impl Drop` in `media/encode.rs` are gated with
  `#[cfg(target_os = "macos")]`, matching every test that uses them; no lint
  suppression was added.

Checks run on T7 with Rust 1.98.0 and isolated project-local scratch/build
paths:

- `cargo +1.98.0 fmt -- --check` — passed.
- Clean-checkout macOS `cargo +1.98.0 clippy --offline --all-targets --all-features -- -D warnings`
  — passed.
- `tsc --noEmit` — passed; focused ESLint on changed files — passed.
- `vitest run` focused App/contract tests — 5 files, 50 tests passed.
- Isolated `vite build` plus the CI budget formula — passed (JS 735.5 KiB).

Pending:

- Hosted CI rerun on the new commit and the Windows hosted Rust/Clippy job
  remain pending. A local `x86_64-pc-windows-msvc` cross-Clippy attempt could
  not build `ring` without an MSVC cross C compiler on macOS.
- Push, hosted dispatch, Windows/macOS release candidates, signing and owner
  physical acceptance remain open. Existing release artifacts and the
  untracked `docs/release-public-key.pem` were left untouched.
