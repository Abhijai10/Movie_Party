# M0B — Complete Baseline Audit and Reproduction

Date: 2026-12-09 (IST). Target: `integration/m0a-baseline` @ `12efab6` plus the
uncommitted 2026-12-09 session fixes (6 modified Rust files). This is a fresh,
adversarial re-audit: every M0A claim was re-checked against current source,
not summarized. Nothing in this batch was committed or pushed.

## 1. Verdict

The code-level baseline is sound: every automated check passes on the current
tree and no new critical or high defect was found. The one new engineering
defect (MP-049) is a narrow, self-terminating race in guest reconnect. The
real risk to the release remains what M0A said it was: **physical validation** —
two-device runs, real provider accounts, real Chrome pairing, onboarding rows
and network certification are all still unproven on hardware.

Movie Party is **not production-ready**. The gap is evidence, not code.

## 2. Coverage and what was actually verified

Every layer was re-read in source, with the strongest checks first:

- **Startup/shutdown** — `lib.rs:68` local-only logging, deep-link
  registration, MP-23 Chrome-cleanup-before-event-loop intact; graceful
  degradation verified (`lib.rs:369` stubs a safe `Err` child instead of
  failing the command).
- **Identity / credentials** — Ed25519 identity, Keychain-backed seed storage
  never persisted in plaintext (`secure/mod.rs`), base64url-no-pad identity
  encoding; test binaries use fake emitters so the real Keychain is untouched
  under `cfg(test)` (MP-037 fix intact).
- **SQLite** — WAL + `foreign_keys=ON` on open (`storage/sqlite.rs:182`),
  `user_version`-based migrations with read-failure surfacing (MP-11 test),
  deterministic fallback to INVITED for unknown persisted labels
  (`sqlite.rs:154`).
- **Tailscale / onboarding** — `detect_status` shells out to the local
  `tailscale` CLI only; onboarding share-link capture rejects unrecognised
  links instead of guessing; admin URL derives from session state.
- **Friends / invites / rooms** — 108 Tauri commands cross-checked against
  frontend `invoke` targets: **103 used, 0 orphans** — no UI feature without a
  registered backend command. Friend add/remove flows abort in-flight tasks on
  teardown (`app_runtime.rs:2755`).
- **QUIC auth / sequencing / reconnect** — unauthenticated peers never receive
  room events; host-impersonation (guest presenting host device id) blocked
  (`network/quic.rs:2562`); duplicate/replay/out-of-window sequence gates at
  `:2508`; 32-byte random join secrets; fingerprint pinning. Reconnect worker:
  bounded backoff (≤8 s, 6 attempts), terminal-failure surfacing — and the new
  TOCTOU finding MP-049.
- **Media pipeline** — range server binds loopback with unguessable session
  token, bounded buffers, per-connection deadlines, fd-exhaustion handled
  without panic (`range_server.rs:245`); transfer validates chunk length
  against the manifest before any write (`transfer/mod.rs:245,266`); mpv
  backend's production `unwrap`s are all infallible `CString::new` on
  constants.
- **Sync** — `STRICT_SYNC_DEFAULT = true`; drift correction refuses
  uncalibrated guests; `V1_PARTICIPANT_COUNT = 2` enforced; countdown/commit
  state machine transitions are total and error on invalid ones.
- **Companion / Chrome** — protocol v2 framing with `MAX_FRAME_BYTES` gate
  (`companion.rs:243`), 10 s socket timeouts, non-blocking inheritance fix
  (MP-038) intact; host manifest pins exactly one validated extension origin
  (`companion/host.rs:258`, `companion/mod.rs:192`); install is user-opt-in
  via pasted extension id.
- **YouTube / providers** — Provider Shared mode still deliberately gated off
  (`providers/sync.rs:316`, `shared_available: false`, test-pinned); YouTube
  embed loopback 5 s per-connection timeout (MP-039) intact; generic-link
  adapter still refuses to guess.
- **Calls / chat / privacy** — chat body/reaction validation with history caps
  (`MAX_CHAT_HISTORY` at `app_runtime.rs:4724,6871`); privacy mode kills
  camera+mic and ghost mode hides UI without touching media state
  (`privacy/mod.rs` tests); WebRTC signalling carries no STUN/TURN — traffic
  stays on the tailnet, by design.
- **Frontend** — `tsc` clean, `eslint` clean, 477 vitest tests pass,
  reconnect overlay latching scoped per disconnect episode
  (`CinemaView.tsx:814`).
- **Supply chain / release** — `pnpm audit --prod`: no known vulnerabilities;
  `brace-expansion` advisories are dev-only (MP-008 accepted). `cargo clippy
  -D warnings` and `cargo fmt --check` clean; release binary builds.

## 3. New findings (M0B)

| ID | Sev | Component | Issue | Status |
|---|---|---|---|---|
| MP-049 | Medium | Reconnect | TOCTOU in `spawn_reconnect_worker` (`app_runtime.rs:3953-3960` check vs `:3981` store, unconditional `:3979` clear): two concurrent callers can spawn duplicate workers and the first finisher can erase the second's handle from teardown. Guest-only, self-terminating, no data exposure. | OPEN — fix in M1 with a single-lock check-and-store |

Reproduction: code-inspection interleaving of the two lock scopes; the function
is private with no observable worker counter, so no automated repro was added
(this is named honestly in the register). No other suspected issue survived
verification — several M0A "historical" defects were re-tested and confirmed
already fixed (MP-030/031/034/038/039/042/048).

## 4. Updated test baseline (2026-12-09, current tree)

| Check | Result |
|---|---|
| `npx vitest run` | 477 passed / 0 failed |
| `npx tsc --noEmit` | exit 0 |
| `npx eslint . --max-warnings=0` | exit 0 |
| `cargo test --lib --offline -- --test-threads=1` | 758 passed / 0 failed / 5 ignored |
| 16 integration binaries, `--test-threads=1` | 99 passed / 0 failed (incl. real audio, playback smoke, range-server playback, native surface e2e, sw render, eof detection; `windows_native_surface_e2e` is platform-gated and runs 0 tests on macOS) |
| `cargo clippy --all-targets --all-features --offline -- -D warnings` | exit 0 |
| `cargo fmt --check` | exit 0 |
| `cargo build --release --offline` | exit 0 |
| `pnpm audit --prod` | no known vulnerabilities |

Not runnable here: `cargo audit` (RustSec fetch blocked by sandbox),
GitHub Actions evidence (no `GH_TOKEN` — MP-024), real-provider acceptance
rows (17 BLOCKED / 2 LIVE-VERIFIED / 1 UNVERIFIED), onboarding manual rows
(36 UNVERIFIED / 20 AUTOMATED / 8 REASONED / 3 LIVE).

## 5. Feature truth table (current)

| Area | Truth |
|---|---|
| Local Perfect playback (host+guest, range server, sparse cache) | IMPLEMENTED, automated-verified end-to-end on macOS; long-session memory unmeasured |
| Native libmpv render/audio/EoF (macOS) | IMPLEMENTED, real-media tests pass; **Windows parity assumed, not exercised** |
| Sync/countdown/commit/drift | IMPLEMENTED, strict mode default, unit+property tested; two-device physical proof outstanding |
| QUIC transport + auth + reconnect | IMPLEMENTED, adversarially tested; reconnect TOCTOU (MP-049) minor and open |
| Friends/invites/rooms | IMPLEMENTED; expiry + pairing tested; physical two-device run outstanding (MP-020) |
| YouTube playback | IMPLEMENTED, LIVE-VERIFIED |
| Netflix / Prime / JioHotstar | CODE COMPLETE, **UNPROVEN** — all acceptance rows BLOCKED on signed-in accounts (MP-021) |
| Generic links | PARTIAL — single-visible-tab, refuses to guess, by design |
| Browser companion (Chrome) | IMPLEMENTED, protocol v2; real-Chrome pairing physical run outstanding (MP-005) |
| Calls/camera/mic/chat/privacy | IMPLEMENTED with validation, caps and mode tests; physical camera/mic run outstanding |
| Provider Shared mode | GATED OFF by design (`shared_available: false`), test-pinned |
| Packaging/release integrity | Workflow gates present (version consistency, DLL SHA-256 pin, staging failure hard-fail); signing/updater open (MP-014) |
| 10 Mbps college-network certification | NOT RUN (MP-023) |

## 6. Recommended repair ordering for M1 onward

1. **M1 (code)** — MP-049 reconnect TOCTOU (small, single-lock fix + test);
   MP-006 broken doc link; decide-and-fix prettier drift (MP-007, now 85 files)
   or wire it into CI; keep MP-008 advisory watch.
2. **M1→M2 (physical, unblocks everything)** — MP-020 two-device run on real
   hardware; MP-005 real-Chrome companion pairing; MP-022 onboarding rows.
3. **M2→M3 (accounts)** — MP-021 signed-in provider acceptance (S1–S16).
4. **M3 (release hardening)** — MP-014 signing/updater; MP-023 10 Mbps
   certification; re-establish CI evidence once a `GH_TOKEN` is connected
   (MP-024).

Nothing in this batch was committed or pushed; the working tree carries the
M0A docs, the 2026-12-09 session fixes, and the register/M0B report updates.
