# M17B — Reciprocal Friend Invitations

Batch: M17B (M16–M22 closure cycle). Branch `integration/m0a-baseline`.

## The defect this batch closes

Until this batch, "accepting" a friend invitation was a **local claim**. The
recipient wrote a friend row from an unsigned link and the issuer never learned
about it. Two consequences followed:

- the recipient's app could show a friendship that existed on one device only;
- a link the issuer had revoked still worked, because revocation only touched the
  issuer's own database and the recipient never asked anybody.

The link is an **offer**, not proof of anything. A friendship now exists only
when two independently signed messages agree.

## The exchange

`src-tauri/src/friends/exchange.rs` defines both envelopes. They are canonical
JSON, base64-encoded and signed with the device's Ed25519 identity.

| Message | Direction | Contains |
|---|---|---|
| `FriendAcceptance` | acceptor → issuer | nonce, issuer device id, acceptor device id and public key, acceptor peer key and display name, `accepted_at_ms` |
| `FriendAcknowledgement` | issuer → acceptor | nonce, issuer device id, acceptor device id, outcome, `decided_at_ms` |

Both sides verify before trusting:

- `verify` checks the **identity bindings first** (issuer id matches ours;
  acceptor id matches the one we recorded for that nonce), then the signature,
  then expiry. A signature failure is never explained to the peer.
- The acknowledgement must verify against the issuer's public key *and* name the
  same nonce and acceptor device id, so a reply for another invitation or another
  device is `MP-FRIEND-013`, not a success.

Outcomes the issuer can return: `Accepted`, `Revoked`, `Expired`, `Spent`,
`Blocked`, `Mismatch`, `Unknown`. Only `Accepted` creates a friendship on the
recipient side; every other answer is displayed as itself.

## Transport

`src-tauri/src/network/friend_channel.rs` carries one envelope per QUIC
connection on a dedicated ALPN (`movieparty-friend/1`) and port. It is the same
private-network transport the app already uses: no relay, no hosted service, no
account. Limits, all enforced before parsing:

- 16 KiB per frame, both directions;
- 5 s whole-exchange deadline;
- 4 concurrent connections;
- one exchange per connection, then the stream is finished and closed.

The listener starts with the app (`spawn_friend_exchange_listener`) and retries
binding every 30 s until Tailscale has a private address. Identity comes from the
signature, not from the TLS certificate, which is why the client accepts the
peer's self-signed certificate and then refuses any frame it cannot verify.

## Storage (schema v12)

`friend_invites` gains `acceptor_device_id`, `acceptor_public_key`,
`acceptor_peer_key`, `acceptor_display_name`, `ack_at_ms` and `ack_attempts`.
The migration adds each column only if it is absent.

- `prepare_friend_acceptance` writes the contact in `AWAITING_CONFIRMATION` — an
  honest "not yet a friendship" state — and bumps `ack_attempts`. It refuses
  identity substitution: a peer key already bound to a different device id is an
  error, not a rebind.
- `apply_incoming_friend_acceptance` is one transaction. Revocation outranks
  acceptance, so a link revoked a second earlier cannot win; expiry is judged by
  `now_ms >= expires_at_ms`; a blocked contact stays blocked; a spent nonce
  returns `Spent`; only then is the invite marked `ACCEPTED` and the friend row
  written.
- `record_friend_acceptance_ack` promotes the recipient's contact to `ACCEPTED`
  on a signed `Accepted`. It sets **trust only**: `MOVIE_PARTY_VERIFIED` and
  `last_verified_at_ms` still come from a real transport handshake, so the screen
  cannot claim reachability it has not observed.

## Revocation

Supported by construction rather than by cleanup. The recipient's acceptance is
checked against the issuer's *current* row at the moment it arrives, so a link
sitting in a chat for a week is refused once it has been revoked, and the
refusal is signed so the recipient can show it.

This is Movie Party's own nonce, not Tailscale device sharing. Removing a peer
from the tailnet is Tailscale's admin console job; the app never claims otherwise.

## User experience

`src/views/FriendsView.tsx` keeps the short path — Add friend → Copy link → Open
or paste → Accept → Verify → Friends — and adds one honest intermediate state:

- `Accepted` → "…signed back: you are friends on both devices", followed by the
  existing verify step.
- `Pending` → a card that says the acceptance was signed and sent, their device
  has not answered, and nothing is claimed meanwhile. It offers **Retry now**
  (re-sends the identical signed claim) and **Check Tailscale sharing**, which
  opens the existing guided setup. Connectivity advice appears only after a
  failure, never on the happy path.
- Refusals are shown as themselves: revoked, expired, spent, identity conflict,
  unreachable. Copy lives in `friendErrorCopy` next to the MP codes.

`friend_invite_signed` hands back the invitation it already minted while that
invitation is still live in storage, so a screen that mounts again does not mint
a replacement link the user never asked for, and a revoked one is replaced only
when a new link can actually be made.

## Tests

Rust: `cargo test --lib --offline -- --test-threads=1` → **1201 passed, 0
failed, 5 ignored**. New coverage:

- `friends::exchange` (8) — signing, both verification orders, identity
  binding before signature, frame bounds.
- `network::friend_channel` (2) — real QUIC round trip, refusal, unreachable
  after shutdown, oversized frame.
- `storage::sqlite::tests` — v11 → v12 migration, spent / revoked / expired /
  unknown / received-nonce / identity-collision refusals, ack promotes trust
  only, pending survives restart, `ack_attempts` on retry, and a 24-round
  accept-vs-revoke race.
- `friends::handshake` (4) — two databases, two identities, real loopback QUIC:
  full friendship, unreachable then retry, revoked link refused with no friend on
  either side, expired acceptance never sent.
- `app_runtime::friendship::tests` — the same over the runtime path, plus
  concurrent decision, stale link superseded, block outranking a later link, and
  a second mount reusing the live link.
- `app_runtime::onboarding::tests::connected_waits_for_the_transport_handshake`
  — unchanged in intent: a signature is trust, not reachability.

Frontend: `npx vitest run` → 650 passed; `npx tsc --noEmit` and
`npx eslint . --max-warnings=0` → exit 0. The app root renders at 390, 768 and
1440 px with no overflow, clipped text, overlap or low contrast; the friends
fixture renders the pending card at the same widths.

The boot splash no longer covers live content: `src/main.tsx` commits the first
React frame with `flushSync` and removes `#boot-splash` in the same turn, instead
of fading a fixed overlay over the page for ~280 ms (and up to the 4 s safety net
when the transition never fired). That overlay was what the phone-width check
reported as overlapping text.

## Not verified

- Two physical devices over a real tailnet. Loopback is a test transport here,
  not physical evidence.
- A packaged `build-libmpv-macos.sh` run and a Windows build (unchanged by this
  batch).
- Tailscale admin-side sharing revocation — deliberately out of scope.

## Assumptions

- A live invitation is reused until it is answered, revoked or expires at its own
  `FRIEND_INVITE_TTL_MS` (7 days), so a remount never replaces the link by
  accident.
- The exchange port is a fixed ALPN/port pair, one exchange per connection.
- `EXCHANGE_DEADLINE` 5 s and 4 concurrent exchanges, sized for a human-paced
  accept action, not a fleet.
