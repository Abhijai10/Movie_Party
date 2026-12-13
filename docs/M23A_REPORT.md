# M23A — Repository, Requirement and Release Reconciliation

Date: 2026-12-14 (IST). Branch `integration/m0a-baseline`.
Base commit at start: `77e374eeb3e5b17551487bc4bdbd97d2d068991c`.
Code repair committed in this batch: `2fd85598d245a7571bc129be20c501deba8558e2`.
Scope: reconciliation, narrow test-isolation review and documentation repair.
No feature work; the existing RC was neither deleted nor regenerated.

## 1. Local and remote state

| Ref | Commit | Relationship |
| --- | --- | --- |
| Local HEAD at start | `77e374e` | 7 ahead of `origin/integration/m0a-baseline`, 0 behind |
| `origin/integration/m0a-baseline` | `7302396` | the transcript's last commit; remote tip |
| `4ff3b79` (independent audit) | `4ff3b79` | **ancestor** of `7302396`, 96 commits behind it (103 behind `77e374e`); never a remote tip |
| `origin/main` | `0af3c54` | local branch is 268 ahead, 0 behind |
| Working tree | — | clean apart from untracked `docs/release-public-key.pem` |

`4ff3b79` is `docs(m16b): close R-04 and record the commit-window evidence`. The
remote audit could only see it because the audit's clone was stale: the branch on
GitHub had already moved through the M18A–M21B work and the performance correction
to `7302396`, and refetching by SHA is refused by GitHub for unadvertised objects
(`couldn't find remote ref 4ff3b79…`), which is expected.

The seven commits only in the local branch at start were `617f183`, `42f404b`,
`052f4b8`, `8316031`, `f4678f3`, `1d436aa` and `77e374e` (M23 test isolation,
the clippy-gate repair, the batch report and three documentation corrections).
Nothing from that window was discarded or duplicated: M23A built on `77e374e`.

**Push at the end of M23A:** `git fetch` works, but
`git push origin integration/m0a-baseline` was refused with
`fatal: could not read Username for 'https://github.com': terminal prompts disabled`.
`GITHUB_TOKEN` is unset and the configured credential helper is `osxkeychain`,
which the project's keychain rule forbids touching. The M23A commits (`2fd8559`, `54f278b` and this correction) therefore remain
local and R-204 stays BLOCKED until the owner saves `GITHUB_TOKEN` in the Vault.

## 2. M16A–M22A evidence review

- **Final performance correction.** `eef226c` put steady delivery back at the
  fixed 90 % of the source rate and `7302396` kept the original assertion
  verbatim; `src-tauri/tests/performance_certification.rs:471` reads
  `expected_fps * 0.9`. The last strict pass was the quiet-machine run recorded
  in `docs/M21B_REPORT.md` at source state `9b955c4`, where the product code was
  byte-identical to that run. Loaded-machine runs that deliver 12.5 fps still
  **fail** by design (`docs/DECISIONS.md`, 2026-12-13). Nothing in M23A relaxed
  that gate.
- **M20B rendition switching.** Code is present (`76088c3` and the follow-ups);
  `PlaybackPersonalizationPanel` offers explicit tiers and the advanced commands
  run against the authoritative runtime. This review found that two of M20B's
  commands were never registered — see MP-127 in §3 — so the cancel path could
  not have worked through IPC. Unit tests passed because they call the Rust
  functions directly.
- **M19C group mesh.** `src/call/peerMesh.ts` implements one `RTCPeerConnection`
  per remote member with per-sender routing and pair-level dedupe (`2dc7fa9`).
  R-185 remains AUTOMATED-ONLY: no two-device run exists.
- **M22A release provenance.** The archive, `SHA256SUMS`, manifest, signature and
  public-key fingerprint all verify (§6). Two gaps were found: the public key is
  untracked, and the archive is 21 commits behind the current tree.

## 3. Requirement traceability

81 requirement rows are recorded (66 from M0–M19A, 15 from M20–M22). The M23A
recount found three duplicate IDs — the M17B friendship rows reused R-124–R-126 —
and a stale summary (60 rows / 12 partial / 4 blocked). Both are repaired in
`docs/tracking/REQUIREMENTS_LEDGER.md`: the friendship rows are now R-186–R-188
in section 3, and section 6 is written from the counted table:

| Status | Count | Items |
| --- | --- | --- |
| VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | 9 | R-010, R-013–R-015, R-160, R-196, R-198–R-200 |
| AUTOMATED-ONLY | 48 | remainder of the table |
| PARTIALLY IMPLEMENTED | 13 | R-023, R-031, R-032, R-040, R-050, R-061, R-090, R-122, R-123, R-126, R-129, R-130, R-197 |
| BLOCKED | 8 | R-060, R-100, R-165, R-166, R-201–R-204 |
| UNSUPPORTED | 1 | R-070 |
| NOT IMPLEMENTED | 1 | R-110 |
| DONE | 1 | R-164 |

The 13 partial and 8 blocked rows reported by M22A all still describe the tree;
none was promoted. The two that could have been stale were re-checked: R-122
(`ModeGateReport` is produced and exposed in snapshots but still has no consumer
that downshifts) and R-126 (`cancel_playback_transcode` exists, but no frontend
caller starts a transcode, so cancellation is unreachable end to end).

### MP-068 — schedule edit, replacement, preload update and deletion

Re-audited at `77e374e` by parsing `generate_handler!` in `src-tauri/src/lib.rs`
(module-qualified handlers included) and every `invoke("…")` /
`invokeSnapshot("…")` name in production `src/`:

- 169 registered commands; 0 invoked-but-unregistered at the end of M23A (there
  were 2 at the start — MP-127).
- Exactly 5 registered commands are mentioned nowhere in production `src/`:
  `create_schedule`, `delete_schedule`, `update_and_broadcast_schedule`,
  `update_schedule_media`, `update_schedule_preload`.
- `ScheduleView.tsx` creates through `create_and_broadcast_schedule` and lists
  and cancels through `list_schedules` / `cancel_and_broadcast_schedule`; it has
  no edit, media-replacement or delete control.
- `create_schedule` is superseded by `create_and_broadcast_schedule` and is dead
  code unless kept deliberately.

**Conclusion: no genuine production caller or end-to-end operation exists for
schedule edit, media replacement, preload update or deletion.** MP-068 stays
open as a product decision (wire the four commands, or remove them and
`create_schedule`). This is recorded in R-031 and MP-068.

### Issue rows reviewed (no blind carry-forward)

| Row | Register status | M23A finding |
| --- | --- | --- |
| MP-007 | OPEN (hygiene) | still fails: `npx prettier --check .` → 142 files, exit 1, unchanged from M23 |
| MP-010–MP-013 | OPEN (product decisions) | unchanged; no owner decision exists |
| MP-052 | OPEN (owner) | still needs history hygiene the owner must choose |
| MP-068 | OPEN (product) | confirmed, above |
| MP-085, MP-086 | OPEN (M18A 3-column table) | unchanged; browser rule forbids the check here |
| MP-107 | OPEN | `peerMesh.ts` import confirmed; physical run still missing |
| MP-108 | BLOCKED | no second device |
| MP-119 | OPEN | software surface limitation unchanged; no hardware decode |
| MP-120, MP-121 | BLOCKED | no token/workflow run |
| MP-122 | OPEN | re-confirmed: fingerprint and signature verify, key still untracked |
| MP-123 | OPEN (owner) | unchanged |

### New defects found

| ID | Sev | Finding | Disposition |
| --- | --- | --- | --- |
| MP-125 | Low | Ledger had duplicate IDs R-124–R-126 and a stale status summary; IPC section said 159 commands | fixed in this batch |
| MP-126 | Low | RC zip carries 44 `__MACOSX/` AppleDouble entries | recorded; next RC archives without them, existing RC untouched |
| MP-127 | Medium | `cancel_playback_transcode` and `playback_picture_in_picture_state` were defined and invoked but unregistered since `c8aa172` (M20B); the panel's cancel action hit an unknown command | fixed in `2fd8559`; registration audit now reports 0 dangling names |

## 4. Verification inventory

Newest evidence per suite. Rows marked “M23A” were run in this batch against
`2fd8559` plus this report's documentation-only edits; product code is identical.

| Suite | Command | Newest verified commit | Result |
| --- | --- | --- | --- |
| Frontend unit | `npx vitest run` | `2fd8559` (M23A) | 743 passed, 0 failed, exit 0 |
| Extension | `npx vitest run extension/` | `2fd8559` (M23A) | 48 passed, exit 0 |
| Types | `npx tsc --noEmit` | `2fd8559` (M23A) | exit 0 |
| Lint | `npx eslint . --max-warnings=0` | `2fd8559` (M23A) | exit 0 |
| Build | `npm run build` | `2fd8559` (M23A) | exit 0; `dist/rc` checksum still verifies after the build |
| Rust library | `cargo test --lib --offline -- --test-threads=1` | `2fd8559` (M23A) | 1341 passed, 15 ignored, exit 0 |
| Integration (5 binaries) | `cargo test --offline --test m2_integration --test m3_closure --test m3_integration --test m3_m4_e2e --test host_guest_wiring -- --test-threads=1` | `2fd8559` (M23A) | 65 passed (28 + 7 + 18 + 9 + 3), exit 0 |
| Rust format | `cargo +1.98.0 fmt --check` | `2fd8559` (M23A) | exit 0 |
| Rust lint | `cargo +1.98.0 clippy --all-targets --all-features --offline -- -D warnings` | `2fd8559` (M23A) | exit 0 |
| Companion host | `cargo test --offline` (cwd `companion-host`) | `2fd8559` (M23A) | 1 passed, exit 0 |
| All remaining targets incl. `real_*` | `cargo test --tests --offline -- --test-threads=1` | `9b955c4` (M21B) | exit 0, every target ok |
| Strict playback certification | `cargo test --test performance_certification` with `MP_PERF_MEDIA` | `9b955c4` (M21B quiet run) | passed then; **BLOCKED by machine load in M23A**, thresholds untouched |
| Release artifact | `shasum -a 256 -c SHA256SUMS`; `node scripts/release/manifest.mjs verify …` | archive built at `0b903f9`; checked in M23A | OK / signature ok |

### Ignored, gated and unexecuted tests

- **15 ignored library tests:** 10 in `providers/generic_browser_matrix.rs`
  (they launch a browser), 4 in `providers/chrome/mod.rs` (real Chrome / live
  YouTube), 1 in `app_runtime/youtube.rs` (visible managed Chrome window). All
  are excluded because they open browsers, which this machine's rules forbid.
- **1 ignored integration test:** `performance_certification::sustained_playback_is_bounded`,
  a multi-hour soak that needs `MP_PERF_SOAK_MINUTES`.
- **macOS-only binaries:** `real_audio_test`, `real_eof_detection_test`,
  `real_native_surface_e2e`, `real_playback_smoke_test`,
  `real_range_server_playback_test`, `real_sw_render_test` gate on
  `target_os = "macos"`; `real_episode_end_to_end` gates its test and returns
  early when the fixture is absent. They run only with the staged runtime under
  `src-tauri/mpv_runtime/` and committed fixtures, from the crate root.
- **Windows-only:** `windows_native_surface_e2e.rs` compiles here but cannot run
  its Windows path; no Windows artifact exists for this tree.
- **Performance targets:** `performance_certification` is media-gated and its
  strict gate asserts a quiet machine; a loaded run is a reading, not evidence.
- **Browser-gated UI checks:** none executed — launching a browser is barred by
  the project rule; recorded BLOCKED, not retried.

## 5. Keychain and test isolation review

- Integration tests never call `AppRuntime::new()`. Every construction uses
  `AppRuntime::new_with_key_store_for_test(…, FakeKeyStore::new())`,
  `new_with_notifier` (also `FakeKeyStore`) or `isolated_runtime()`
  (`src-tauri/tests/common/mod.rs`, verified by grep across all 20 binaries).
- The only `AppRuntime::new()` left is
  `src-tauri/src/app_runtime/tailscale_access.rs:201`, inside `#[cfg(test)]`,
  where the build uses `FakeKeyStore`.
- No test file mentions `NativeKeyStore`; the `common` module documents why
  `AppRuntime::new()` must not appear there.
- No test was run that can reach the OS keychain, and no browser or packaged app
  was launched. The visual/pairing checks that would need either are recorded as
  unavailable, not as failures.

## 6. Release inventory

| Item | State |
| --- | --- |
| Archive | `dist/rc/Movie-Party-0.9.9-macos-aarch64.app.zip`, 16,320,861 bytes |
| SHA-256 | `c1e43a829623e694cddf45ededabdb2f8dc13adf1a1c249b83af6d28dc85d707` — `shasum -c` OK (also after `npm run build`) |
| Manifest + signature | `node scripts/release/manifest.mjs verify …` → `signature ok`, `verified Movie Party 0.9.9 (1 artifact(s))` |
| Public key | `docs/release-public-key.pem`, fingerprint `f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9` — **untracked**, and `git add` is refused by the tool guard (MP-122) |
| Source SHA embedded in binary | `0b903f9c3055` found once in `Movie Party.app/Contents/MacOS/movie-party` |
| Distance from HEAD | archive source `0b903f9` is 21 commits behind `2fd8559`; it does **not** contain MP-127 or the M23 test-isolation and lint changes |
| Packaging hygiene | 44 `__MACOSX/` entries (MP-126) |

The Vite plugin `src/release/preserveReleaseArtifacts.ts` (`b79d11b`) copies the
four files in `dist/rc` to a staging directory in `closeBundle`, verifies every
SHA-256, restores them in `writeBundle`/`closeBundle`, and throws if a hash does
not match — so a build cannot silently drop the candidate. It ran in this batch:
`npm run build` completed and the checksum still verifies.

**Moving release outputs outside `dist`:** possible but not done here. The
minimal-risk route is a copy-then-verify-then-switch (never delete first):
stage `dist/rc` to a new ignored directory such as `release/rc`, verify all four
hashes, then point the plugin and `scripts/release/*` at it in one commit and
rebuild once. That touches the plugin, the release scripts and the workflows, so
it belongs in M25B with a deliberate RC rebuild — not in a reconciliation batch
whose rule is not to regenerate the only artifact on record.

## 7. Safe runnable commands

```bash
# frontend
npx vitest run
npx vitest run extension/
npx tsc --noEmit
npx eslint . --max-warnings=0
npm run build            # preserves dist/rc; verify sums afterwards

# rust (writable CARGO_HOME; serialized)
export PATH="$HOME/.cargo/bin:$PATH"; export CARGO_HOME=/tmp/cargo-home
cd src-tauri
cargo test --lib --offline -- --test-threads=1
cargo test --offline --test m2_integration --test m3_closure \
  --test m3_integration --test m3_m4_e2e --test host_guest_wiring -- --test-threads=1
cargo +1.98.0 fmt --check
cargo +1.98.0 clippy --all-targets --all-features --offline -- -D warnings

# companion host
cd ../companion-host && cargo test --offline

# release (read-only)
cd ../dist/rc && shasum -a 256 -c SHA256SUMS
node ../../scripts/release/manifest.mjs verify --manifest release-manifest.json \
  --signature release-manifest.sig --public-key ../../docs/release-public-key.pem
```

## 8. Remaining owner-operated acceptance checks

1. MP-068 decision: wire schedule edit/replace/preload/delete, or remove the four
   commands plus `create_schedule`; then one end-to-end UI run.
2. MP-127 acceptance: in the installed app, cancel a rendition from the
   personalization panel (the command is now registered, but the packaged app
   cannot be launched here).
3. Strict 90 % playback certification on a quiet machine.
4. Two-device runs (PV-C, R-185/R-187), provider accounts (R-060, R-100, MP-020),
   Safari build (needs Xcode), Windows artifact (needs a Windows host).
5. Commit the public verification key (guard refuses it from me) and rebuild the
   RC from current source; `RELEASE_SIGNING_KEY` stays in the Vault.
6. CI/RC workflow dispatch (`gh workflow run ci.yml` / `rc-build.yml`).
7. Merge decision for `integration/m0a-baseline` → `main` (more than 260
   commits ahead).

## 9. Assignments after M23A

- **M23B:** MP-068 product decision and end-to-end schedule operation; quiet
  machine performance certification; MP-127 panel acceptance in the installed app.
- **M24B:** physical matrix — two-device pairing/playback/mesh, provider accounts,
  Windows and Safari builds.
- **M25B:** release packaging — owner commits the public key, RC rebuilt from
  current source, artifact-hygiene fix, immutable release directory decision.
- **M26B:** CI dispatch, release gates, merge/tag on the owner's word.

## 10. Changes in this batch

- `src-tauri/src/lib.rs` — registered the two missing playback commands (`2fd8559`).
- `docs/tracking/REQUIREMENTS_LEDGER.md` — R-186–R-188 renumbering, recounted
  summary, IPC section at 169, R-031 and R-204 re-checks.
- `docs/tracking/ISSUE_REGISTER.md` — MP-068 evidence, MP-122 re-check,
  MP-125/MP-126/MP-127.
- `docs/tracking/{FEATURE_COMPLETENESS,COMPATIBILITY,PHYSICAL_VALIDATION}_MATRIX.md`
  — corrected counts and M23A status lines.
- `docs/M23A_REPORT.md` — this report.
