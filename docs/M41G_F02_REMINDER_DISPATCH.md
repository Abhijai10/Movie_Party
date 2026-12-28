# M41G F02: local reminder attempt reliability

## Accepted scope

The OS notification bridge previously discarded failure after claiming an exact schedule version. All three real app routes now use the same typed dispatch: incoming invitation, overdue preload, and later schedule-phase reminders. A native process that definitely did not start gets at most one additional immediate attempt, only with a separate durable exact-version claim, the still-current schedule/media/guest/state, the still-relevant time window and still-valid invitation ownership where applicable. A launched process that fails or whose result is unknown does not get another attempt. Its local receipt and logs are honest: successful dispatch means submitted, never proof the OS displayed it. A crash after a claim is still uncertain and is not resent automatically. Existing database schema, notification text, scheduled execution/preload timing, Share/Sync behavior and privacy boundaries remain. The owner chose to omit optional Watchlist notes on 2026-12-28; they are no longer outstanding work, and no note implementation/test is claimed. Actual OS presentation and Windows acceptance remain separate.

Existing unsupported/native permission behavior remains. The durable optional retry and unknown receipts use the existing exact revision table, and are local only. They are not shared across rooms/peers/OS or interpreted as user-facing delivery receipts. No real notification, user data or provider visited in this batch.

## Evidence

- Initial offline Rust1.98.0 compile found no existing `tempfile` dependency; fix used exclusive owned std temporary directories rather than adding a package. Recompiled locked/offline with the same test-scoped target. Binary SHA256 `d0d9aebcc133c842a532f075231e4daa62b3b446d9b62c740432bdacb1820f90`.
- 22 exact native tests passed in isolated/no network/no extra executable/no external writes scope, including 6 new tests: successful one-retry and persistence after restart, ambiguous claim/unknown across restart, second definite miss behavior, stale revision with unchanged timestamps and new media, delete, edge of phase, and ownership loss. Test receipt SHA256 `f44ebd78cc4e489abb7a175ed07b9cb39309b7d175922eef95ca20234c4458d5`.
- 16 exact existing scheduling/guest view/permission/due-state regression tests passed with identical binary and restrictions. Receipt SHA256 `92a3b53b3661a0d660c5455dc66b0787111d17016d4fa689da83bdef5eae11e0`. There is no actual OS toast acceptance implied.

The existing Mac installation is unchanged, no release or push, no W4 signoff, and no increase to the original prompt denominator.
