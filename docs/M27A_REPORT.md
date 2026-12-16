# M27A — Main-Branch Integration Closure

Date: 2026-12-16 (IST). Branch `main`. **Initial SHA:
`70261d66cb88cedb03a44c8b50dd1d5d9466bfd1`** (identical to `origin/main` at the
start of the batch). No product-code changes in this batch: branch/worktree
integration audit, the one stranded local config file, the verified public
release key, and the batch record only.

## 1. Branch and worktree audit (reproduced / disproven)

Every local branch was compared against `main` with
`git rev-list --count main..<branch>` and `git rev-list --count <branch>..main`:

| Branch | Ahead | Behind | Disposition |
| --- | --- | --- | --- |
| `archive/freebuff-pre-canonical` | 1 | 520 | Archived 2026-08-20 checkpoint `2f1520f`. Its added files (`src-tauri/tests/m3_integration.rs`, `m3_m4_e2e.rs`) already exist in `main`; merging would delete 206,877 lines of later work. Left untouched as archive, per branch policy. |
| `codex/*` (8 branches) | 0 | 304–344 | Already fully contained in `main`. |
| `emergent-ui-integration-complete`, `freebuff-production-closure`, `m3-m4-production-closure`, `production-closure`, `qwen-clean-m3-m4`, `qwen-development`, `stabilization/v0.9.9-rc1` | 0 | 0–520 | Already fully contained in `main`. |

Findings:

- **Disproven:** completed local work was stranded on a side branch. Every
  non-archive branch is an ancestor of `main`; the historical remote references
  in the master block (`7302396`, `0af3c54`) are superseded — `origin/main`
  already holds `70261d6` and main is the working branch.
- **Reproduced:** `src-tauri/.cargo/config.toml` (8 lines, `RUST_TEST_THREADS=1`)
  sat untracked even though M24B/M26A reports rely on serialized test execution
  and CI already passes `--test-threads=1` explicitly. Committed as `62e1df3`
  so every clone gets the same deterministic harness.
- **Reproduced and still blocked:** `docs/release-public-key.pem` remains
  untracked (MP-122). Fingerprint re-verified this batch:
  `node scripts/release/manifest.mjs fingerprint --public-key
  docs/release-public-key.pem` → `f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9`,
  identical to the M23/M26B record. The repository/tool secret-file guard
  refused `git add` again this batch, so the owner must commit or attach the
  public key themselves; no guard was bypassed.

## 2. Production code paths changed

None. Files changed in this batch:

- `src-tauri/.cargo/config.toml` — test harness environment only (new tracked file).
- `README.md` — states `main` as the active development branch and corrects the
  stale serial-test comment (no suite launches Chrome or touches the Keychain).
- `docs/RELEASE_PROCESS.md` — current workflow dispatch example now uses
  `--ref main` instead of the historical integration branch.
- `docs/M27A_REPORT.md`, `docs/tracking/README.md`,
  `docs/tracking/MASTER_ROADMAP.md`, `docs/tracking/ISSUE_REGISTER.md`,
  `docs/tracking/REQUIREMENTS_LEDGER.md` — records and active-branch wording only.

## 3. Verification (exact results run this batch)

- `cargo metadata --offline` from `src-tauri` with the committed config present
  parsed the config cleanly and failed only later at dependency resolution
  (exit 101: stale read-only `~/.cargo` index lacks locked `serde_json 1.0.157`).
  The `[env]` config itself produced no parse error.
- Full lib test binary compiled and listed with the committed config, using a
  writable `CARGO_HOME` on T7
  (`target/tmp/m27a-cargo-home`):
  `cargo test --lib -- --list` → **exit 0, 1382 tests, 0 benchmarks**.
- One targeted lib test executed with the config active:
  `cargo test --lib --offline storage::sqlite::tests::corrupt_identity_row_surfaces_read_error`
  → `1 passed; 0 failed; 1381 filtered out; finished in 0.10s`.
- Vitest rerun in the documentation reconciliation pass on `bdd53da` plus the
  docs edits, with `TMPDIR` under the project-local T7 path `target/tmp`:
  `npx vitest run` → **62 files passed, 748 tests passed, 0 failed** (2.24 s).
- Not rerun (no product code changed): the full Rust suite, Playwright suites,
  encode-budget gate and release build. Their M26A/M26B results on
  `6532516f028f` stand unchanged; no claim is made that they were re-executed
  on `70261d6`.

## 4. Remaining physical and external blockers

Unchanged from `docs/M26B_REPORT.md` §4–§5: MP-120 (Windows artifact),
MP-121 (CI/RC workflow execution — `GITHUB_TOKEN` still unavailable to the
workflow dispatch), MP-122 (public key commit — owner action, above), MP-123
(installed-app acceptance — owner-operated), MP-084 (browser matrix execution),
MP-086 (Safari). Physical two-device acceptance (R-202/R-203) remains unrun.

## 5. Git state and verdict

- Initial SHA: `70261d66cb88cedb03a44c8b50dd1d5d9466bfd1` (verified on
  `origin/main` via `git ls-remote origin refs/heads/main` both at start and
  after the push attempt).
- Commits this batch: `62e1df3` (serialized test config), `dd79fca` (this
  report and tracking updates), plus the follow-up note commit recording the
  push result.
- Remote state: **push not performed** — `git push origin main` failed with
  `fatal: could not read Username for 'https://github.com': terminal prompts
  disabled` (exit 128; `GITHUB_TOKEN` and `GH_TOKEN` unset; `gh` config
  unreadable under the sandbox). Per the master block the push was not
  retried; all commits remain local on `main` (`origin/main` = `70261d6`).
- Working tree: clean except the owner-blocked untracked
  `docs/release-public-key.pem`.
- Branch: `main` (no new branches created; historical archive branch not
  deleted). Local scratch/build cache created during verification lives under
  the gitignored `target/tmp/m27a*` on the T7.
- `git fetch origin` during the reconciliation pass succeeded; `origin/main`
  and `origin/integration/m0a-baseline` both resolve to
  `70261d66cb88cedb03a44c8b50dd1d5d9466bfd1`, and both are ancestors of local
  `main` (`git merge-base --is-ancestor` exit 0 for each), so both remote refs
  are fast-forwardable with no conflict.
- Upstream: local `main` tracks `origin/main` (`main...origin/main [ahead 3]`
  at the start of the reconciliation pass, plus its docs commit). Unpushed
  commits: `62e1df3`, `dd79fca`, `bdd53da`, and the reconciliation docs commit.
  No force-push, branch deletion or history rewrite was performed.
- Push blocker: unchanged. `GITHUB_TOKEN` and `GH_TOKEN` are unset;
  `credential.helper=osxkeychain` and the project rule forbids touching the
  Keychain, so no further push attempt was made (the first attempt failed with
  `terminal prompts disabled`). Owner command once a token is in the Vault:
  `git push origin main && git push origin main:integration/m0a-baseline`.

## 6. Latest exact evidence for each test category

| Category | Latest evidence | Source / date |
| --- | --- | --- |
| Rust library suite | 1367 passed, 0 failed, 15 ignored, 173.4 s, exit 0 (`cargo test --lib -- --test-threads=1`) | M26A at `6532516f028f`, 2026-12-14 |
| Rust library inventory | `cargo test --lib -- --list` exit 0, 1382 tests listed (1367 + 15 ignored) | M27A on `70261d6`, 2026-12-16 |
| Performance-certification binary | 4 passed, 0 failed, 1 ignored (`sustained_playback_is_bounded` soak) | M26A at `6532516f028f`, 2026-12-14 |
| 1080p30 encode/playback gate | 1 passed, exit 0 (`plays_representative_media_within_budget`) | M26A at `6532516f028f`, 2026-12-14 |
| Frontend suite (Vitest) | **62 files, 748 tests passed, 0 failed**, 2.24 s | rerun in M27A reconciliation on `bdd53da` + docs, 2026-12-16 |
| Extension suite | 48 passed in 7 files, exit 0 (`npx vitest run extension/`) | M26A at `6532516f028f`, 2026-12-14 |
| Companion-host entry point | 1 passed, exit 0 (`cargo test --test entry_point`) | M26A at `6532516f028f`, 2026-12-14 |
| Type check / lint / build | `npx tsc --noEmit`, `npx eslint .`, `npm run build` all exit 0 | M26A at `6532516f028f`, 2026-12-14 |
| Rust format / clippy | `cargo fmt --check` and strict clippy under pinned 1.98.0 exit 0 | M26A at `6532516f028f`, 2026-12-14 |
| Dependency audits | `pnpm audit --prod` no known vulnerabilities; `cargo audit` exit 0 (10 allowed yanked notices) | M26A at `6532516f028f`, 2026-12-14 |
| Release artifact / manifest | macOS candidate `6532516f028f` archived in `dist/rc/m26b/`; checksum and Ed25519 manifest verified, tamper refusal proven | M26B, 2026-12-15 |
| CI / Windows RC / Playwright matrix | BLOCKED — no `GITHUB_TOKEN` for workflow dispatch; browser checks forbidden by the Keychain/browser rule (MP-084, MP-120, MP-121) | unchanged from M26B |
| Physical two-device / installed-app acceptance | BLOCKED — owner-operated (MP-123, R-202/R-203) | unchanged from M26B |

M23–M26 fix presence verified in the current tree by commit history and source
markers: M23 test isolation (`src-tauri/src/app_runtime.rs:1340`,
`new_with_emitter_for_test`), M24A encode smoke floor
(`src-tauri/src/media/encode.rs:797`), M25A consent/source-change failure
(`src-tauri/src/media/encode.rs:43`), M26A's teardown/encode and pinned
formatting commits (`1185adb`, `1810ae7`), M26B's candidate and report
(`dc275e2`, `6532516f028f`), all ancestors of `main`; `git log main` also
contains `617f183`, `42f404b`, `9d1379e`, `8b1dc19`, `9b955c4`, and `70261d6`.

## 7. Acceptance state

| Item | State |
| --- | --- |
| Local active branch | `main` (tracks `origin/main`) |
| Local HEAD before reconciliation commit | `bdd53da6da45bffe3d6e0446b21eb2a551b69fb3`; this report's commit sits on top |
| `origin/main` SHA | `70261d66cb88cedb03a44c8b50dd1d5d9466bfd1` |
| `origin/integration/m0a-baseline` SHA | `70261d66cb88cedb03a44c8b50dd1d5d9466bfd1` |
| Fast-forwardable | Yes — both remote refs are ancestors of local `main` |
| Working tree | Only untracked `docs/release-public-key.pem` (owner-blocked, MP-122); otherwise clean |
| Complete intended history on remote `main` | **NOT YET** — push blocked on missing GitHub credentials (see §5) |

Batch verdict: **CONDITIONAL GO** for the private two-person beta — integration
is complete on local `main`, with the remote sync, owner-only acceptance,
signing-key custody and CI/Windows artifact blockers unchanged and named above.
**NO-GO** for public release, unchanged from M26B.
