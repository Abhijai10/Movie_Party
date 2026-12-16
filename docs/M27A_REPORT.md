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
- `docs/M27A_REPORT.md`, `docs/tracking/MASTER_ROADMAP.md`,
  `docs/tracking/ISSUE_REGISTER.md` — records only.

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
- Not rerun (per master block, no product code changed): the full Rust, Vitest
  and Playwright suites, encode-budget gate and release build. Their M26A/M26B
  results on `6532516f028f` stand unchanged; no claim is made that they were
  re-executed on `70261d6`.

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

Batch verdict: **CONDITIONAL GO** for the private two-person beta — integration
is complete on `main`, with the owner-only acceptance, signing-key custody and
CI/Windows artifact blockers unchanged and named above. **NO-GO** for public
release, unchanged from M26B.
