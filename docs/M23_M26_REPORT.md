# M23–M26 — Targeted remediation and final acceptance closure

Date: 2026-12-14 (IST). Branch `integration/m0a-baseline`.
Initial SHA: `73023968105868aee7fa7f8c4b5e1db4aaf8728e`.
Environment: the owner's Mac (8 CPUs, 8 GB). Keychain, installed browsers and
the packaged app were not used at any point in this batch.

## 0. Scope

The batch prompt names M23–M26 but does not define their work items. The scope
below is derived from the open register and the prompt's explicit test-isolation
rule, without adding features:

- **M23 — remediation:** the test binaries' key-store path and the CI-pinned
  clippy gate.
- **M24 — register reconciliation:** stale and re-opened rows.
- **M25 — acceptance evidence** on this machine, with owner-only tests left
  pending.
- **M26 — Git completion and this report.**

M22A's product implementation is reused unchanged; nothing in the runtime
behaviour of the app was modified in this batch.

## 1. Confirmed defects fixed

### 1.1 Integration binaries were backed by the production key store (MP-124)

`AppRuntime::new_with_emitter` only builds `FakeKeyStore`/`FakeNotifier` under
`cfg(test)`. An integration test binary links the library crate compiled
**without** `cfg(test)`, so every `AppRuntime::new()` / `new_with_emitter()`
in `src-tauri/tests/*.rs` constructed `NativeKeyStore`. Any identity write in
those binaries — e.g. `init_db_at_path` on a fresh database — would have run
`security add-generic-password` against the login keychain.

This was a latent path, not an observed prompt: no current integration test
persisted an identity, and no keychain dialog appeared during any run. It is
still reachable, which is why it was fixed rather than recorded.

Fix (`617f183`):

- `AppRuntime::new_with_emitter_for_test()` — always injects `FakeKeyStore`
  and `FakeNotifier`.
- `tests/common/mod.rs::isolated_runtime()` — same for the plain constructor.
- All 32 constructions in `m2_integration`, `m3_closure`, `m3_integration`,
  `m3_m4_e2e` and `host_guest_wiring` now use those helpers; no
  `AppRuntime::new()`/`new_with_emitter(` remains in `src-tauri/tests`.

### 1.2 The CI-pinned clippy gate was red again (MP-056 regression)

`cargo +1.98.0 clippy --all-targets --all-features -- -D warnings` failed at
the initial SHA on code added after M11A fixed MP-056:

- `media/encode.rs`: `if let Err(e) = self_check(..) { return Err(e) }`
  (clippy `question_mark`).
- `media/encode.rs`: `self.expected_height.max(1) as u32` (useless cast).
- `tests/performance_certification.rs`: `run_session(&PathBuf)` (clippy
  `ptr_arg`); the signature is now `&Path`.

Fix (`42f404b`): behaviour-preserving edits; the encode suite passes.

## 2. Register reconciliation (`052f4b8`)

| Row | Change |
| --- | --- |
| MP-124 | New, fixed: the `cfg(test)` / integration-binary gap above. |
| MP-056 | Re-opened as regressed by later code; re-fixed in `42f404b`. |
| MP-107 | Closed as not a defect: `src/call/peerMesh.ts:19` (product path via `CinemaView`) imports `callSession`; the "test-only" premise was wrong. |
| MP-007 | Re-measured at the initial SHA: `prettier --check .` fails on 142 files (105 under `src/ extension/ scripts/`). Accepted as hygiene drift: `format` is a script, not a CI gate, and a repository-wide reformat would bury the functional diff. |
| MP-122 | Fingerprint verified in place (`f4ef9d48…`, exit 0); the commit guard still refuses the `*.pem`, so the owner action is unchanged. |

## 3. Verification run in this batch

All commands were run on this Mac against the batch's final code.

| Check | Result |
| --- | --- |
| `npx vitest run` | exit 0 — 62 files, **743 passed**, 0 failed |
| `cargo +1.98.0 test --lib --offline -- --test-threads=1` | exit 0 — **1341 passed**, 0 failed, 15 ignored |
| Five integration binaries (`m2_integration`, `m3_closure`, `m3_integration`, `m3_m4_e2e`, `host_guest_wiring`) | exit 0 — **65 passed** (28 + 7 + 18 + 9 + 3), 0 failed |
| `cargo +1.98.0 test --lib media::encode` | exit 0 — 8 passed |
| `cargo +1.98.0 clippy --all-targets --all-features --offline -- -D warnings` | exit 0 |
| `cargo +1.98.0 fmt --check` | exit 0 |
| `npx tsc --noEmit` | exit 0 |
| `npx eslint . --max-warnings=0` | exit 0 |
| `npm run build` | exit 0 (chunk-size warning only) |
| `shasum -a 256 -c dist/rc/SHA256SUMS` | exit 0 |
| `node scripts/release/manifest.mjs verify …` | exit 0 — signature ok, fingerprint `f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9`, 1 artifact verified |
| `npx prettier --check .` | fails on 142 files — MP-007, accepted above; not a release gate |

Real side effects observed: the integration binaries opened temporary SQLite
databases and real loopback QUIC sockets; the library suite drove the staged
libmpv runtime against committed fixtures. No keychain prompt appeared and no
browser or packaged app was launched.

## 4. Blocked or owner-operated (unchanged by this batch)

| Item | State |
| --- | --- |
| Performance certification (strict 90 % delivery gate) | **BLOCKED by machine load**, not relaxed: load average 32.76 on 8 CPUs at 01:41 (it had been 65 earlier). The thresholds in `tests/performance_certification.rs` are untouched; a quiet-machine run remains the acceptance evidence. |
| R-201 — CI/release job at the release SHA | No `GITHUB_TOKEN` in this environment; dispatch not attempted. |
| R-202 — two-device core test | Owner-operated (second device). |
| R-203 — installed application test | Owner-operated (keychain rule forbids launching the packaged app here). |
| MP-120 — hardware video decoding | Owner-operated (hardware). |
| MP-121 — installable bundle packaging | Blocked by the sandboxed build hook (M22A). |
| MP-122 — commit the release public key | The agent commit guard refuses `*.pem`; owner must commit or attach it. |
| MP-123 — owner sign-off | Owner. |
| MP-063 — release signing key in CI | Owner secret provisioning. |

## 5. Git completion

- Initial: `73023968105868aee7fa7f8c4b5e1db4aaf8728e` (also the remote SHA
  when the batch started).
- `617f183` — fix(test-isolation): integration binaries and the key store.
- `42f404b` — fix(clippy): restore the CI-pinned 1.98 gate.
- `052f4b8` — docs(register): M23 findings and stale-row corrections.
- This report and its follow-up ledger note are the batch's final commits. The
  push was attempted once and
  refused for authentication (`fatal: could not read Username for
  'https://github.com': terminal prompts disabled`; the sandbox blocks the gh
  config), so these commits remain local and R-204 stays BLOCKED until a
  `GITHUB_TOKEN` is available. No credential store was read and no prompt was
  answered.

One untracked file remains by design: `docs/release-public-key.pem` (public
half only), left out because the commit guard refuses `*.pem`; see MP-122.

## 6. Verdict

M23 remediation is complete and verified on this machine: the key-store path is
closed for every integration binary, and the pin-1.98 fmt/clippy gate is green
again. M24 register reconciliation and M25 acceptance evidence are recorded
above. M26 is complete once the commits are on the remote.

Acceptance of the release candidate remains **conditional** on the owner items
in §4, above all the strict 90 % playback run on a quiet machine. Nothing in
this batch changed the playback path, the gate, or any product requirement.
