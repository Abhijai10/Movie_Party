# M4B — Friend Onboarding and Invitation UX

Date: 2026-12-10 · Branch: `integration/m0a-baseline` · Parent: M4A (`a4e383c`)

Scope: the user-facing half of the invitation protocol M4A hardened. No new
protocol, no central backend, Tailscale retained. Every screen here is a thin
shell over the existing commands (`preview_friend_invite`,
`accept_friend_invitation`, `pending_friend_invites`, `outgoing_friend_invites`,
`revoke_friend_invite`, `tailnet_peers`, room snapshot).

**Decision: GO for the software half.** Everything reachable on one machine is
implemented and green. Rows that need a second device remain unrun and are
listed in `docs/tracking/PHYSICAL_VALIDATION_MATRIX.md`.

## What the user sees

1. **Friends screen** (`src/views/FriendsView.tsx`) — one page with sections:
   existing friends grouped by reachability (`ONLINE`, `OFFLINE`,
   `PRESENCE UNKNOWN`), `BLOCKED AND REMOVED`, the signed invitation card with
   QR/copy/revoke, `LINKS WAITING FOR AN ANSWER` (issued, each revocable),
   `WAITING FOR YOUR DECISION` (accepted queue rows that survive restart), and
   `HAVE A FRIEND'S LINK?` for a link that arrived in a chat app.
2. **Explicit review before adding** — a pasted or scanned link lands in
   `INVITATION TO REVIEW` showing who it claims to be from, the signing
   fingerprint (`MP-XXXX-…`) to read to each other, and the expiry, with
   `ACCEPT INVITATION` / `DECLINE`. Nothing is added until one is pressed.
3. **Plain tolerance for jargon** — the network card speaks in outcomes
   ("Friends can reach this device"), keeps raw detail behind a
   `TROUBLESHOOTING` toggle, and reaches the Tailscale setup screen through one
   button instead of inline setup instructions.
4. **Room invitations before joining** (`src/views/JoinPartyView.tsx`) — a
   `movieparty://join/…` link or a pasted link shows a read-only preview (room,
   expiry, version, host address) and says plainly that the preview is not a
   shortcut past the acceptance check. Joining needs an explicit press.
5. **Invite saved friends to a party** (`src/components/mp/PartyInviteFriends.tsx`
   in the lobby) — the host's friends list with live reachability and a per-row
   "copy the room link" action, or a plain sentence when there are no friends yet.
6. **Restart recovery** — the join screen re-opens the last room link it could
   not finish (`mp_pending_room_invite`), cleared once the link is used.

## Defects fixed in M4B

1. **Host could not tell who was reachable when inviting friends (Medium)** —
   `LobbyView` rendered `<PartyInviteFriends peers={null} />`, and a passed
   `peers` value (including `null`) switches off the card's own `tailnet_peers`
   reading. Every friend therefore showed "presence unknown" in the lobby and
   the host invited blind. The lobby now lets the card load its own reading;
   a failed read still stays "unknown" rather than "offline". Pinned by
   `friendInviteContracts.test.ts` → "lobby invite-a-friend presence".
2. **Raw tailnet hostname in the normal accept flow (Low)** — the invite review
   card listed the peer key (`name.tailc930b7.ts.net`) as "Device". That is
   advanced detail; the identity fingerprint is the thing two people compare.
   The device row is gone, the fingerprint stays.
3. **Jargon in the friends intro (Low)** — the paragraph ended "No addresses, no
   tailnet jargon.", which is itself tailnet jargon in steady state. Removed.
4. **Phone checks were untrustworthy (Low, test harness)** — the friends and join
   fixtures had no viewport meta, so a 390 px render was not the real phone
   layout. Both fixtures now declare charset and viewport, matching `index.html`.
5. **Expired-invitation state was never exercised (Low, test harness)** — the
   fixture threw a message without an `MP-FRIEND-*` code, so the UI showed the
   generic fallback and the real expired copy was untested. It now throws
   `MP-FRIEND-004`, and the browser check asserts "That invitation has expired".
6. **Deleted onboarding coverage restored (Medium, regression guard)** — the
   earlier pass on this batch had replaced `TailscaleSetupView.test.ts` with four
   broad tests, dropping the per-state action assertions and the
   `refreshLabelFor` cases. The full set is back (19 tests) alongside the new
   help-link cases, so plain-language rewording cannot silently break a state.

## New modules

- `src/invites/linkRouting.ts` — one classifier for every `movieparty://` link:
  which screen, what stays pending, and whether it is worth remembering for a
  restart. Applying a friend link closes a half-open room route and vice versa.
- `src/invites/roomPreview.ts` — read-only room preview and expiry copy; the
  Rust `room::invite::parse_invite` stays the authority, the preview only reads.
- `src/invites/friendSections.ts` — presence wording and the friend list's
  sections, including "presence unknown" and its explanation.
- `src/components/mp/PartyInviteFriends.tsx` — lobby invite-a-friend card.
- `src/test-ui/join.fixture.tsx`, `join.html` — isolated join-screen harness.

## Checks (run 2026-12-10 on this tree)

- `npx vitest run` — 47 files, **518 passed / 0 failed** (baseline before the
  M4B passes: 496; the difference is the restored onboarding tests, the lobby
  presence contract and the friends-harness acceptance pin).
- `npx tsc --noEmit` — exit 0. `npx eslint . --max-warnings=0` — exit 0.
- Browser, `friends.html` and `join.html` at 390×844 / 768×1024 / 1440×900: no
  page errors, no console errors, no horizontal overflow, 0 clipped text,
  0 low-contrast samples. Exercised: review → decline, network
  details toggle, paste → expired-invitation message, room preview → join.
  Recheck note (2026-12-10, later run): `join.html` at 1440×900 reports one
  overlap — the rotated movie-ticket graphic's own "Invite code" label and code
  line share axis-aligned boxes because the ticket rests at −2° to −4°
  (`src/components/mp/MovieTicket.tsx:12`). Decorative, contained to the
  ticket, and separate from the form column; not a layout collision.
- Browser, `tests/ui/provider-room.html` at 1280×900: room link, QR and copy
  render with 0 overlaps; zero page and console errors (the fixture answers
  `get_provider_capabilities`, so the IPC gap recorded on 2026-12-10 earlier
  today no longer exists).
- Rust was not touched by M4B; the M4A Rust numbers stand (`cargo test --lib`:
  838 passed / 0 failed / 5 ignored).
- Advisory only: 46 text items under 12 px on the friends screen (11 px
  uppercase section labels, 10 px button text). This is the existing type
  scale used by neighbouring screens; not changed here.

## Open

- Physical: two-device acceptance and joining with real Tailscale is still
  unrun in this environment.
- `tests/ui/provider-room.fixture.tsx` answers `get_provider_capabilities`;
  rechecked 2026-12-10 with zero console errors on that page. (Resolved — kept
  for the record.)
- Deep links: `movieparty://` is registered in `tauri.conf.json` (desktop
  schemes) and `register_all()` runs at startup with a Windows fallback warning
  (`src-tauri/src/lib.rs:110`); the frontend polls `take_pending_deep_links`
  and Paste Invite is the documented fallback. Real macOS/Windows
  registration-on-launch behaviour still needs an installer run (no second
  device / packaged build in this environment).
- The lobby's friend card shows "presence unknown" until the first
  `tailnet_peers` read returns, and stays there when the read fails — by design,
  but it means the first render of the lobby is always undecided.
- Push: the branch is committed locally; pushing still needs GitHub credentials
  the sandbox cannot reach.
