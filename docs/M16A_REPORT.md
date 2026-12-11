# M16A — Final Repository Reconciliation and Requirement Traceability

**Date:** 2026-12-12 (IST)
**Branch:** `integration/m0a-baseline`
**Initial commit:** `e06ac8e`
**Final commit:** the commit that adds this report

## 1. Requirements addressed

| Requirement | Outcome |
|---|---|
| Reconcile every milestone M0–M15 against source, not document numbering | `docs/tracking/REQUIREMENTS_LEDGER.md` created: 40 requirements with entry point, implementation, side effect, automated evidence, physical evidence, status and owning M16–M22 batch |
| Inspect interrupted work (M6B, M8B, M9B, M13, M14, M15) | Verified in source: subscription adapters never loaded a real page; M13 calls have signalling tests but no real call, group UI, measurement or reporting; M15 transcode has no production executor and quality mode has no consumer; M6B/M8B/M9B have no reports at all and are recorded as such |
| Inspect IPC for missing callers and controls for missing backends | 159 commands; every invoked command is registered; **7 registered commands have no caller** (MP-068, MP-069). No control lacks a backend. |
| Full test baseline | Rust 1264 passed / 0 failed / 5 ignored (20 binaries), vitest 645, tsc, eslint, build, extension 48, companion-host 1 |
| Correct roadmap, issue register, feature matrix, compatibility matrix, physical validation matrix, include M12–M15 | Done; ledger added to the tracker index |
| Fix broken absolute documentation link | `PROVIDER_CHOOSER_BATCH2_REPORT.md` no longer carries a machine-specific screenshot path |
| Build provenance in diagnostics | `build.rs` embeds the Git SHA; `AppMetadata.gitSha` is serialised camelCase and rendered in Settings → Diagnostics |

## 2. Confirmed defects and root causes

- **MP-070 (fixed here).** `AppMetadata` had no `rename_all`, so it serialised
  `app_name`/`app_version`/`protocol_major` while `AppMetadataInfo` reads
  `appName`/`appVersion`/`protocolMajor`. Every Diagnostics row read
  `undefined`; the existing pure-mapping test passed because it never touched
  the wire. Root cause: struct and type drifted with no serialisation test.
- **MP-068 (open).** `create_schedule`, `update_and_broadcast_schedule`,
  `update_schedule_media`, `update_schedule_preload` and `delete_schedule` are
  registered and implemented; the frontend calls only `list_schedules` and
  `create_and_broadcast_schedule`. A schedule cannot be edited or deleted.
- **MP-069 (open).** `remove_party_member` and `set_party_uplink_bps` have no
  caller: no guest removal, no upload cap.
- **MP-071 (open).** `media/transcode.rs` builds an `avconvert` command list and
  nothing spawns it — hardware encode is a planner, not a feature.
- **Quality mode is policy-only.** No consumer of `ModeGateReport` exists in
  playback; adaptive quality does not change a delivered stream.

## 3. Production call paths changed

- `src-tauri/build.rs`: captures `git rev-parse --short=12 HEAD`, emits
  `MOVIE_PARTY_GIT_SHA` (or `unknown`), reruns on `.git/HEAD`.
- `src-tauri/src/lib.rs`: `AppMetadata` gains `git_sha` and
  `#[serde(rename_all = "camelCase")]`; `option_env!` keeps doctests building.
- `src/backend/appRuntime.ts`, `src/views/settingsMetadata.ts`,
  `src/views/SettingsView.tsx`: typed `gitSha`, `build` row in Diagnostics.

## 4. Regression tests and evidence

- `metadata_serialises_the_camel_case_keys_the_frontend_reads` (lib): asserts the
  five JSON keys and that `gitSha` is hex or `unknown`, never empty.
- `settingsMetadata.test.ts`: "shows the commit the binary was built from",
  including the empty-string fallback.
- Ledger statements about uninvoked commands come from a script over
  `generate_handler!` and `src/**/*.ts(x)`; both directions were checked.

## 5. Actual behaviour verified

- Build script value: `cargo test --lib metadata` → 10 passed, 0 failed.
- Doctests: `cargo test --doc` → exit 0 (the `env!` regression caught and fixed).
- Diagnostics rows render from the real command shape (camelCase keys pinned).
- **Not verified:** any physical run on this HEAD; the ledger's physical index
  therefore records none.

## 6. Gates (final tree)

| Gate | Result |
|---|---|
| `cargo +1.98.0 fmt --all -- --check` | exit 0 |
| `cargo +1.98.0 clippy --all-targets --all-features --offline -- -D warnings` | exit 0 |
| `cargo test --offline -- --test-threads=1` (20 binaries) | exit 0 — 1265 passed, 0 failed, 5 ignored |
| `cargo test --doc` | exit 0 |
| `npx vitest run` | 54 files, 645 tests passed |
| `npx tsc --noEmit` | exit 0 |
| `npx eslint . --max-warnings=0` | exit 0 |
| `npm run build` | succeeded |
| `npx vitest run extension/` | 7 files, 48 tests passed |
| `cargo test` in `companion-host` | 1 passed, 0 failed |

## 7. Remaining blockers

MP-068, MP-069, MP-071, the M13 call gaps, provider accounts and two-device
validation, notarization and the Safari build. Each has an acceptance test in
the ledger.

## 8. Verdict

**CONDITIONAL GO** for M21: every requirement is now accounted for with an
acceptance criterion, and the only open engineering items are named, assigned
and testable. The conditions are owner-side (accounts, two machines, Developer
ID) plus the scheduling/party-control gaps scheduled into M21/M22.
