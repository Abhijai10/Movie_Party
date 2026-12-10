# M5B — Authorized subscription provider sync

Date: 2026-12-10. Scope: Netflix, Amazon Prime Video and JioHotstar driven
through the unified playback architecture from M3A–M3C, with each participant
playing from their own authorized session.

Evidence vocabulary is the one in
[PROVIDER_VERIFICATION_CHECKLIST.md](PROVIDER_VERIFICATION_CHECKLIST.md):
`LIVE-VERIFIED`, `AUTOMATED-ONLY`, `UNVERIFIED`. Nothing in this document is
`LIVE-VERIFIED`; there is no signed-in Netflix, Prime Video or JioHotstar
account on this machine, and no second device.

## What is supported

| Capability | Where | Evidence |
|---|---|---|
| One canonical play/pause/seek path for provider playback | `playback/runtime.rs` `RoomPlayback`, `playback/adapter.rs` | `AUTOMATED-ONLY` — cross-adapter contract tests |
| Managed-Chromium adapter as the provider executor (seek-only, no rate) | `playback/registry.rs`, `providers/chrome/` | `AUTOMATED-ONLY` |
| Host-authoritative content selection, sequence-ordered, replay-safe | `providers/selection.rs` | `AUTOMATED-ONLY` |
| Per-participant authorized session (own profile, own sign-in) | `providers/chrome/profile.rs`; `ProviderSelection` wire model | `AUTOMATED-ONLY` — structural |
| Content replacement stops the room (`MP-PROVIDER-008`) | `providers/sync.rs` `content_replacement`, watch loop | `AUTOMATED-ONLY` — `content_replacement_is_detected_by_id_or_title` |
| Manual sync (limited) mode, host-authoritative and visible to guests | `app_runtime/provider_room.rs`, `ProviderRoomStatus.tsx` | `AUTOMATED-ONLY` — `manual_sync_never_commands_the_provider_player`, `guest_learns_the_hosts_manual_sync_mode_from_the_room_event` |
| Title unavailable to this account/region is its own state (`MP-PROVIDER-009`) | `providers/{netflix,prime,hotstar,youtube}` `access_restriction`, `providers/sync.rs` | `AUTOMATED-ONLY` — `access_restriction_is_its_own_readiness_state`, `every_provider_has_an_access_probe` |
| Host-only provider controls actually render in a real session | `app_runtime.rs` `snapshot_from_state` | `AUTOMATED-ONLY` — `snapshot_uppercases_roles_for_the_ui_boundary` |

## What is partially supported

- **Ad-aware correction.** A position jump larger than 10 s in one poll is
  treated as an ad, a page restart or a content change: the controller resets and
  commands nothing. That is safe, but it is not ad detection — during a
  pre-roll the two playheads can sit apart for the length of the ad on providers
  whose ads are not served to both accounts identically. `UNVERIFIED` on real
  sites.
- **Entitlement vs region.** The probe normalizes the two cases it recognizes
  from each provider's own error surface. A provider that rewords its error copy
  or renders it inside a cross-origin frame silently degrades to no answer, and
  the room then reports a generic provider error instead of the specific reason.
- **Player identity.** `detect_media` requires a real `video` element. Prime and
  JioHotstar sometimes render the player in a child frame; the current probe
  inspects the top document only. The failure mode is honest (not ready) rather
  than wrong (claimed ready).

## What is unverified

- Every row marked `BLOCKED` in `PROVIDER_VERIFICATION_CHECKLIST.md`: S1–S20.
- Simultaneous playback on two devices with different accounts, catalogues or
  regions.
- Any claim that a provider continues to work after a site redesign.

## Defects found and fixed in this milestone

1. **Guests never learned the host's manual-sync mode.** The receive path built
   the room descriptor with the *guest's own* local flag, so a host toggle could
   not arrive; and the host's toggle never re-broadcast. The mode now travels on
   the `ProviderSelection` server event (`serde(default)`, safe direction
   "automatic") and the toggle re-broadcasts the current selection.
2. **`role` was mixed-case at the Tauri boundary.** The runtime holds
   `"Host"`/`"Guest"`; every TypeScript gate compares `"HOST"`/`"GUEST"`, so no
   host-only provider control — including the manual-sync switch — could render
   in a real session. The snapshot now uppercases roles, and the source-contract
   fixtures that hard-coded `"HOST"` no longer hide it.
3. **A title unavailable to one account looked like a generic provider failure.**
   Each adapter now answers an `access_restriction` probe; sign-in outranks a
   restriction, real playback outranks both, and an unknown answer is never a
   restriction.
4. **A misattached doc comment** in `providers/sync.rs` had been moved onto the
   content-replacement test, leaving the YouTube launch-URL test undocumented.

## How this was checked

```
cargo test --lib --offline -- --test-threads=1     # full library suite
cargo test --lib --offline -- providers::          # 122 passed / 0 failed
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
npx vitest run --reporter=dot
npx tsc --noEmit
npx eslint . --max-warnings=0
npm run build
```

Browser (built-in Playwright) on `tests/ui/provider-room.html` at 390/768/1280,
host and guest: banner "Manual sync (limited)" renders on both roles, the host
can resume automatic sync and switch back, and the run reports no page or
console errors, no horizontal overflow, no clipped text, no overlaps. The
fixture accepts `?role=HOST|GUEST&provider=netflix&manual=1` to seed these
states, because its toggle bar is hidden below 1024 px.

Real provider rows still need a machine with the user's own authorized sessions
and a second device; run them against `PROVIDER_VERIFICATION_CHECKLIST.md` and
replace the `BLOCKED` cells with what you actually saw.
