# M4A — Simplified Friend Invitations (Tailscale retained)

Date: 2026-12-10 · Branch: `integration/m0a-baseline` · Baseline HEAD: `be1e55d`

Scope: redesign the existing friend-invitation flow without a central backend
and without removing Tailscale. A link stays a signed, offline artifact carried
by the user; Tailscale remains the only transport and no key, password or
tailnet credential is ever placed in the link. The work simplifies what the
user sees (one card, honest delivery language, a visible queue) and hardens
what happens underneath (one atomic acceptance, restart-safe rows, revocation).

**Decision: GO for the software half.** Everything that can be exercised on one
machine is implemented and green. Every row that needs a second device is
listed in `docs/tracking/PHYSICAL_VALIDATION_MATRIX.md` and is still unrun.

## What the new flow does

1. **One signed link per device**, shown once with a QR and a copy button.
   The link contains only an invitation record and a signature by the device
   identity key; the fingerprint `MP-XXXX-…` is shown so two people can compare
   it over a channel they already trust.
2. **The link does not imply delivery.** The UI says "Created" means the link
   exists on this device; a friend appears only after they accept on their own
   device. There is no delivery receipt because there is no server.
3. **Revocation is local and final.** `revoke_friend_invite` marks the row
   `REVOKED` in one statement; a copy in someone's chat cannot be un-sent and
   the copy says so. The card then offers "Create a new link".
4. **A visible outgoing queue** (`outgoing_friend_invites`) lists links that
   have not been answered, with their expiry and an optional recipient name,
   each with its own revoke action.
5. **A restart-safe incoming queue** (`pending_friend_invites`): every previewed
   link is written as a `RECEIVED` row, so a decision survives going offline or
   restarting the app. Rows now carry the expiry and the signing fingerprint.
6. **One acceptance, one transaction.** See the defects below.

## Defects fixed in M4A

1. **Lost invitation on interruption (Medium)** — acceptance previously marked
   the invite `ACCEPTED` and then wrote the friend row, identity binding and
   trust state as separate statements. An interruption in between left an
   accepted invite with no friendship, and every retry was refused as "already
   used". `accept_friend_invite` (`sqlite.rs`) now settles the invitation, the
   friend row, the identity binding and the trust state in one transaction, and
   a retry of the same nonce completes an interrupted acceptance instead of
   losing it. Pinned by
   `interrupted_acceptance_is_completed_without_consuming_it_twice`.

2. **Stale links from the same device stayed acceptable (Low)** — two live
   links from one device could both be accepted, producing two friendship rows
   for one identity. A freshly previewed invitation now supersedes older
   pending invitations from the same device in the same transaction. Pinned by
   `a_newer_invitation_supersedes_the_stale_one_from_the_same_device`.

3. **No way to withdraw an unanswered link (Low)** — `revoke_sent_invite`
   closes only our own `PENDING` outgoing row, so a settled row can never be
   flipped and an accepted friend is not affected. The card and queue call it;
   the UI moves to an explicit revoked state with the "already copied"
   caveat.

## Files

- `src-tauri/src/storage/sqlite.rs` — `accept_friend_invite` (atomic accept +
  recovery), `revoke_sent_invite`, `supersede_older_invites`,
  `outgoing_friend_invites`, rich `pending_friend_invites` (`PendingInvite`
  with expiry/fingerprint), `PendingSentInvite`.
- `src-tauri/src/app_runtime/friendship.rs` — `friend_invite_signed` records
  the outgoing row, `accept_friend_invitation` uses the atomic path and
  reports `MP-FRIEND-*` codes, preview records and supersedes.
- `src-tauri/src/lib.rs` — new commands `outgoing_friend_invites`,
  `revoke_friend_invite`, richer `pending_friend_invites`.
- `src/backend/appRuntime.ts` — typed wrappers (`outgoingFriendInvites`,
  `revokeFriendInvite`, richer `PendingInvite`/`SentInvite`).
- `src/views/FriendsView.tsx`, `src/components/mp/InviteCard.tsx` — one
  invitation card, revoked state, outgoing queue with per-row revoke, incoming
  queue with expiry and fingerprint, error copy that names the code.
- `src/test-ui/friends.fixture.tsx`, `src/test-ui/friends.html` — isolated
  IPC fixture so the friend surface can be checked in a browser without
  Tailscale or a second device.

## Checks (run 2026-12-10 on this tree)

- `cargo test --lib --offline -- --test-threads=1` — 838 passed / 0 failed /
  5 ignored (friendship subset: 15 passed).
- `cargo fmt --check` — exit 0. `cargo clippy --offline --all-targets -- -D warnings` — exit 0.
- `npx tsc --noEmit` — exit 0. `npx eslint . --max-warnings=0` — exit 0.
- `npx vitest run` — 480 passed / 0 failed.
- Browser fixture at 390×844 and 1280×900: no page errors, no console errors,
  no horizontal overflow, 0 clipped text, 0 overlaps, 0 low-contrast samples;
  revoke → "Create a new link", and the paste-error state, both exercised.

## Open

- Physical: accepting from a second device with real Tailscale is still
  unrun (no second device in this environment).
- The Friends view mints a fresh link on each mount; older unaddressed links
  remain listed until revoked or expired. They are individually revocable and
  labelled honestly, but a session-scoped reuse of the last minted link would
  reduce the queue — not done here.
- Push: blocked by unreachable GitHub credentials in this workspace.
