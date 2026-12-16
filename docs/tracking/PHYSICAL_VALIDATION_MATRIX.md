# Movie Party — Physical Validation Matrix

Created 2026-12-09 by batch M0A. This is the single list of everything that can
only be proven on real hardware, real accounts or real networks, and the
reproducible procedure for each. It consolidates
`docs/ONBOARDING_MANUAL_CHECKLIST.md` (51 rows: 30 UNVERIFIED, 7 REASONED,
13 AUTOMATED, 1 LIVE) and `docs/PROVIDER_VERIFICATION_CHECKLIST.md`
(S1–S16 BLOCKED; Y1 LIVE-VERIFIED).

## Machine & session prerequisites

- **P-01 Two Macs on one tailnet** — needed by every two-device row below.
- **P-02 Signed-in accounts**: Netflix, Prime Video, JioHotstar (one each, the
  tester's own). Needed for S1–S16.
- **P-03 Real Chrome + the Movie Party extension loaded** on both machines
  (`docs/COMPANION_SETUP.md`).

## Validation groups

| Group | Rows | What must be observed | Linked issues |
|---|---|---|---|
| PV-A Pairing & companion | O1–O12, extension↔host handshake on real Chrome | Pairing key pastes first time (no `InvalidCharacterError`); host starts only on extension message; version-skew shows a clear error | MP-030, MP-005, MP-020 |
| PV-B Tailscale & networking | O13–O24 | `tailscale status` reflects in-app state; key-expiry warnings behave as specified; QUIC connects across the real tailnet | MP-020 |
| PV-C Two-device local playback | O25–O33 + `docs/M2B_TWO_DEVICE_PROCEDURE.md` rows 1–8 | Host plays a local file; guest joins, sees identical position ±40 ms; guest pausing propagates; guest buffer failure pauses the host; P95 drift ≤ 250 ms and recovery ≤ 5 s via the Alt+D panel | MP-020, MP-003, MP-012 |
| PV-D Two-device provider sync | O34–O40 + S1–S10 | Same title on both machines; seek/pause consensus on real provider pages; login-gate detection | MP-021, MP-005 |
| PV-E Entitlement & region failures | S11–S14 | "Not in your catalogue"/region errors are distinct and actionable; neither side silently desyncs | MP-021 |
| PV-F Session expiry & recovery | S15–S16, O41–O44 | Provider session expiry recovers or reports honestly; retry/backoff visible but not storming | MP-004 |
| PV-G Friend invitations end-to-end | O45–O48 | Invite create → accept → both sides appear; expired/used invites rejected with `MP-FRIEND-*` codes | MP-020 |
| PV-H Safari & alternate browsers | Safari build + negative test elsewhere | Safari: the app's own extension builds and loads, and one session is driven (or the build failure is recorded). Elsewhere: extension refuses/never registers. | COMPATIBILITY_MATRIX, MP-022 |
| PV-I College-network certification | PRD §29 | Full session at 10 Mbps certified link; preload/AQC behaviour logged | MP-023 |
| PV-J Release integrity | PRD Phase 32 | Signed + notarized macOS app passes Gatekeeper; updater decision executed | MP-014, MP-046 |

## Procedure template (per row)

1. Run the numbered steps from the referenced checklist row on the named machines.
2. Record: date, OS versions, app version (`0.9.9`), provider/page, result.
3. Result values: `LIVE-VERIFIED` / `FAILED (issue MP-###)` / `BLOCKED`.
4. Update this matrix and `ISSUE_REGISTER.md` in the same commit.

## Current totals (2026-12-09, unchanged at M23A)

- LIVE-VERIFIED: 2 rows (Y1; O-row bundle from 2026-10-26 macOS run).
- AUTOMATED-ONLY: 13 rows.
- REASONED (argued from code, not observed): 7 rows.
- UNVERIFIED: 30 onboarding rows + S1–S16.

M23A (2026-12-14) re-read this matrix against HEAD and ran no physical row: no
second device, no Safari build (no Xcode), and the project's Keychain/browser
rule bars launching the installed app or a browser here. Every row therefore
stays at its recorded state; nothing was upgraded by inference.

M29A (2026-12-17): no physical row ran. The ten-scenario browser matrix, Safari extension, provider live sessions and two-device rows remain BLOCKED as recorded in `docs/M29A_REPORT.md`; no row was closed or upgraded by inference.
