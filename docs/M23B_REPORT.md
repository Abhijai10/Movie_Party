# M23B — Security and privacy closure report

Batch: M23B, on top of the M23A reconciliation (`940b055`). Scope: the three
defects the independent audit raised against friendship acknowledgement, the
friend exchange identity binding, and social-sync privacy, plus the durability of
the social merge and a re-check of the mobile grant and history-scan items.

Nothing here was attempted on remote commit `4ff3b79`; every finding was
reproduced against the local tree at `940b055` before it was changed, because
that commit is 96 commits ahead of the audit baseline.

## 1. Friendship acknowledgement was applied unconditionally

**Reproduced (local, pre-fix).** `record_friend_acceptance_ack` settled the
invitation with `WHERE ... outcome = 'PENDING'` — correct — but then promoted the
contact with `UPDATE friends SET trust_state = 'ACCEPTED' WHERE peer_key = ?1`,
with no trust-state, device or key condition, and it returned `Ok(())` whether or
not either statement matched a row. `friends/handshake.rs` mapped that `Ok(())`
to `RecipientOutcome::Accepted`.

So a valid acknowledgement that arrived after the recipient had blocked or
removed the contact **resurrected it as `ACCEPTED`**, and an acknowledgement for
an invitation that no longer existed reported a friendship that was never
created. The audit's delayed-acknowledgement scenario is exactly this path.

**Fix** (`storage/sqlite.rs::record_friend_acceptance_ack`). One transaction, one
decision, and the outcome is now a value instead of a bare `Ok`:

- the invitation must be the open `RECEIVED` row for this nonce, still
  `PENDING`, prepared for *this* device and *this* public key (otherwise
  `IdentityMismatch`, and nothing is written);
- a newer pending invitation for the same identity yields `Superseded`;
- past `expires_at_ms` it settles as `EXPIRED` and drops only the provisional row
  (`AWAITING_CONFIRMATION`, matching peer key, device and key) — `Expired`;
- `ACCEPTED` promotes only while the contact still carries the identity the
  invitation named and its trust is `AWAITING_CONFIRMATION`, `INVITED` or
  `ACCEPTED`; the invitation update and the contact update must each affect
  exactly one row or the transaction is abandoned and the caller gets
  `Settled`/`Refused`;
- `BLOCKED` and `REMOVED` outrank a late acceptance: the invitation is settled
  so it is not retried, no contact is restored, and the caller is told
  `Refused`;
- the same decision arriving twice (the acknowledgement was lost on the way back)
  is `AlreadyApplied` and changes nothing.

`friends/handshake.rs` now maps those values to the user-visible outcome and no
longer reports `Accepted` for a refused or settled one.

**Regression tests** (each assertion encodes the state the previous code produced,
and the new state machine is what makes it hold — the removed statement was
`UPDATE friends SET trust_state = 'ACCEPTED' WHERE peer_key = ?1`, so the trust
reads below returned `ACCEPTED` before this change):
`storage::sqlite::tests::a_late_acceptance_cannot_overturn_a_newer_block_or_removal`,
`...::an_acknowledgement_after_the_deadline_grants_nothing`,
`...::an_acknowledgement_for_another_device_identity_is_refused`,
`...::an_answer_for_a_superseded_invitation_cannot_decide_the_newer_one`,
`...::an_answer_naming_a_different_pinned_key_is_refused_without_rebinding`.

## 2. Friendship identity binding

Two gaps, both issuer-side:

1. `apply_incoming_friend_acceptance` compared the existing contact's *device id*
   only, then the upsert wrote `public_key = excluded.public_key` and
   `peer_device_id = excluded.peer_device_id`. A second key claiming an existing
   peer name with the same device id **silently replaced the pinned key**.
   Fixed: a differing device id *or* a differing pinned key is
   `IdentityConflict`, and the upsert now uses
   `COALESCE(friends.public_key, excluded.public_key)` so a pinned identity can
   never be rewritten even if a caller reaches it without the guard.
2. A recipient-specific invitation (`set_invite_recipient`, used by onboarding to
   address an invitation to one tailnet name) was not enforced: any device
   holding the forwarded link could spend it and be bound under the intended
   recipient's name. Fixed: the acceptance peer key must equal the recorded
   recipient (normalised), otherwise `IdentityConflict`, and the invitation stays
   `PENDING` so the intended person can still use it.

Tests: `...::a_peer_name_bound_to_one_key_is_never_rebound_by_a_second_key`,
`...::a_recipient_specific_invitation_cannot_be_spent_by_another_device`.

**TLS policy.** The friendship channel still accepts any certificate; that is a
documented alternative, not an oversight, and `network/friend_channel.rs` now
states the controls it depends on: Tailscale/WireGuard authenticates the endpoint
before any frame is read, both frames are Ed25519-signed and bound to
nonce + device ids, the nonce is one-shot (settled by the state machine above),
and expiry is enforced on both sides. Residual risk, accepted: an active on-path
attacker inside the tailnet can read a frame (device ids, public keys, peer
names) but cannot forge or replay one usefully. What an endpoint-based binding
would add is transport-level certainty about *which* tailnet node answered; the
signed envelope already decides the trust question, so no protocol version change
is needed. An incompatible option (TLS-pinned exchange) would require a new
`FRIEND_ALPN` and is not attempted here.

Residual: the observed socket address is still stored as the contact's `ip`
without cryptographic binding to the peer name (the tailnet resolves names, the
channel does not). It affects reachability only; `verify_friend` re-resolves
before dialling, and no trust decision reads it.

## 3. Social privacy: a host redistributed records it had received

**Reproduced (local, pre-fix).** `SocialSync` on the host merged a guest's frame
into the host database and then rebroadcast
`prepare_for_sharing(recs, history, stats, playlists, state.share_policy)` — the
*whole merged database*, gated only by the host's own policy. `prepare_for_sharing`
and `social_snapshot_for_peers` did no ownership filtering, and both shared
recommendations and playlists unconditionally. A's history, shared with B in room
1, therefore travelled to C in room 2 as soon as B enabled its own sharing.

**Fix.**

- `SocialSnapshot::prepare_for_sharing` now takes the owner device id and keeps
  only rows that device owns (history and stats also require
  `updated_by_device_id == owner`). A device speaks for itself.
- `social_snapshot_for_peers` shares from storage (the source of truth), not from
  the in-memory mirror that also holds merged peer rows, and shares nothing at
  all if that read fails.
- The host relay builds its frame from its own rows plus
  `state.peer_social` — the latest frame each guest *declared in this room*
  (stored after `retain_owned_by(sender)`, cleared when the room ends). Group
  convergence inside a room is preserved: B still relays what C declared to D in
  that room. Rows received in an earlier room are never relayed again, because
  they are not in this room's declaration set.

Tests: `social::tests::a_device_never_retransmits_another_devices_records`,
`app_runtime::m13_group_runtime::a_host_never_redistributes_records_it_received_in_an_earlier_room`.

**Not claimed:** deletion or opt-out on one device still cannot erase a copy that
another device already holds, and the protocol provides no remote-erasure
guarantee. What it does guarantee is that a copy received under one room's
consent is not retransmitted under a later room's consent, and tombstones still
converge for rows that are shared.

## 4. Durable social transactions

**Reproduced (local, pre-fix).** The host `SocialSync` handler used
`unwrap_or_default()` for all four storage reads and `let _ =` for all four writes.
A database error made the merge look like "no existing records" (so the incoming
frame replaced the table) and a failed write was still mirrored and rebroadcast as
converged truth. `merge_peer_social` persisted each collection in its own
transaction, so a failure after the first left a half-merged database.

**Fix.** `MoviePartyDb::replace_social_state` writes all four collections in one
`BEGIN IMMEDIATE` transaction; `AppRuntime::merge_social_into_storage` reads with
`?`, merges, writes through that one call, and both callers (the host handler and
`merge_peer_social`) surface the error, skip the mirror and skip the broadcast.

Tests: `storage::social::tests::a_social_state_replace_lands_whole_or_not_at_all`
(the last table is removed by a second connection: the replace fails and the
previously stored recommendations survive), and the two social tests above for
the read/broadcast path.

## 5. Mobile grants, history scan, dependency audits

- Mobile grant semantics are unchanged and re-verified, not re-implemented:
  `app_runtime::mobile::tests::a_revoked_device_cannot_finish_a_command_it_started`
  covers commit-under-verify; the room-generation and capability re-checks are
  the M22 gates described in the threat model. The documented boundary stands:
  once `mobile_revoke_device` returns, no protected effect begins.
- MP-052, re-checked over the full history (525 commits): 17 `gitleaks` hits,
  all generic-rule false positives, and the two removed AI-session transcripts
  stay in history. Detail and the open owner decision: appendix at the end.
- `cargo audit` (root `Cargo.lock`): no vulnerabilities, 10 yanked-crate warnings
  (allowed). The JS tree has no `package-lock.json`; it is a pnpm project pinned
  by `packageManager: pnpm@11.10.0` in `package.json` and `pnpm-lock.yaml`
  (lockfileVersion 9.0).

### Locked JS production advisory check (M23B follow-up)

This check was recorded as open because pnpm was not on the agent `PATH`. It has
now been run against the checked-in lockfile, with no install step and no
lockfile write:

- Revision: `427a704` on `integration/m0a-baseline`. The report was first
  written at `f626e2e`; no dependency, manifest or lockfile change sits between
  those commits, so the result applies to the audited tree.
- Tool: `$HOME/.local/bin/pnpm` 11.10.0, matching `packageManager` in
  `package.json`, with registry `https://registry.npmjs.org/`.
- Lockfile: `pnpm-lock.yaml`, sha256
  `a62f464f4011a7e69c165a06bb78e0af5cdde2e007240b2afa0b3d2f70a2d9e5`, identical
  before and after the run.
- Command: `pnpm audit --prod` and `pnpm audit --prod --json`. Exit code 0;
  stdout `No known vulnerabilities found`.
- Advisory summary (redacted JSON, no per-package entries because there were
  none): 0 info, 0 low, 0 moderate, 0 high, 0 critical, across 24 production
  dependencies (7 direct: `@react-three/fiber`, `@tauri-apps/api`,
  `framer-motion`, `lucide-react`, `react`, `react-dom`, `three`).
- Reachability control: a `POST` to
  `https://registry.npmjs.org/-/npm/v1/security/advisories/bulk` for a pinned
  known-vulnerable version (`lodash@4.17.11`) returned HTTP 200 with a real
  advisory, so the clean result is a database answer rather than a blocked
  network being read as green.
- Consequence: no advisory was confirmed, so no dependency was changed and the
  manifest and lockfile stay byte-identical. `--prod` covers runtime
  dependencies only; dev-dependency advisories are outside this check.
- Regression evidence on the same revision: `npx vitest run` passed 748 tests in
  62 files (exit 0).

## Verification

| Check | Result |
|---|---|
| `cargo test --lib --offline -- --test-threads=1` | 1351 passed, 0 failed, 15 ignored |
| `cargo test --offline --no-fail-fast -- --test-threads=1` (all 21 integration binaries) | green except `performance_certification`, which failed once at 0.23 s during the run and passes 3/3 in isolation (strict 90 % gate on a machine under load; not relaxed) |
| `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` | exit 0, no warnings |
| `npx vitest run`, `npx tsc --noEmit`, `npx eslint . --max-warnings=0`, `npm run build` | 743 passed, exit 0 on all four |
| `cargo audit` (root `Cargo.lock`) | 0 vulnerabilities, 10 yanked warnings |
| `pnpm audit --prod` (lockfile sha256 `a62f46…`, revision `427a704`) | exit 0, `No known vulnerabilities found`; 0 advisories in 24 production dependencies |
| `gitleaks detect --redact` (525 commits) | 17 hits, all 8-char generic-rule false positives |

Load-sensitive flake, recorded rather than explained away: `real_episode_end_to_end`
failed in the first all-targets run (machine was also compiling clippy) and
passed when rerun alone and in the second full run; `performance_certification`
did the reverse. Both measure real media delivery under a strict fixed gate that
`DECISIONS.md` forbids relaxing, and neither shares a code path with M23B. The
authoritative acceptance reading is a quiet-machine run, still outstanding.

Not verified here, and unchanged from M23A: the installed-app acceptance run,
the Windows installer, CI workflow runs (no credentials), the release public key
commit, and a quiet-machine reading for the strict 90 % playback gate.


## Appendix: MP-052 history-scan detail

Re-checked over the full history (525 commits). `gitleaks detect --redact` reports
17 findings, all of them the generic rule matching 8-character identifiers, all
inside fake test vectors (`room/invite.rs`,
`extension/test-vectors/companion-signing.json`) or variable names
(`mp_tmdb_token`, a pairing helper). The two removed AI-session transcripts
(`issues analysis.md`, `deepseek usage finished mid session.md`, commit
`f3e9a8c`) remain in history exactly as MP-052 recorded — an invitation-shaped
link and API-key-shaped debug output from that session. Nothing in either was
printed or copied here. Re-assessment: the invitation secret was a single-use
room credential with a 24 h TTL, long expired, and the API-key-shaped strings are
short debug fragments, not a live provider key. The owner should still confirm
whether that session ever held a provider key; the history-rewrite decision stays
with the owner. MP-052 stays OPEN for that decision.
