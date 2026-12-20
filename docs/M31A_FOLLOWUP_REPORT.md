# M31A follow-up: room chat and native invite acceptance

Scope: prompt 02 only. Baseline: `f977d581d8e531eec25786eeb9da29c46a00ce14`.
The original [M31A report](M31A_REPORT.md) and its historical verification
still apply. This report closes targeted local gaps; it does not claim release
acceptance or begin prompt 03.

| Requested behavior | Implementation and direct local evidence |
| --- | --- |
| Runtime reinitialization and snapshot order | The revision counter is process-wide rather than room- or runtime-scoped. Rust `m31a_reinitialized_runtime_keeps_a_process_wide_snapshot_order` replaces a generation-37 runtime and checks that its generation-0 replacement has a larger revision. Frontend `retains process revision ordering across runtime reinitialization and accepts a fresh webview baseline` rejects stale data after the reset and shows that a new webview starts with no watermark. It also runs the delayed-first-read, old-command and invitation acknowledgement cases. This is not a packaged process restart test. |
| Chat bubbles retire without a transition event | The normal React render filters absolute monotonic deadlines, the logic removes expired lines regardless of timer scheduling, and the CSS fade/float is decorative only. Real-component markup tests `omits expired content from actual component markup before any prune or animation callback` and `keeps the three-item display cap even without an exit-animation event` exercise both edges. Eviction at the cap is immediate. |
| Incoming chat and outgoing ACK can overlap | Real Rust loopback `m31a_incoming_chat_and_outgoing_ack_can_overlap`: each side receives both ordinary messages exactly once while the guest send completes through its ACK. Room-stable message IDs, not the playback control watermark, order authenticated chat. |
| Lost ACK, same-room retry/reconnect and stale echoes | Authenticated QUIC `m31a_lost_ack_retry_across_same_room_reconnect_is_not_rebroadcast` sends an ordinary message, does not consume its ACK, closes only the fixture transport, reconnects and retries the same ID. The retry receives an ACK without another broadcast. It also checks ordinary UTF-8 input at the 2,000-byte cap and that identical text with a fresh ID remains a distinct message. The wider suite caught a late echo restoring chat after leaving. Production event intake now binds each message to its originating room generation, and stale generations cannot repopulate cleared history. `m31a_chat_rejects_old_room_generation_and_does_not_share_the_playback_watermark` verifies both a stale event and an independently sequenced valid event. The formerly intermittent `m31a_acknowledged_retries_keep_one_entry_at_both_ends` passes in the full integration suite and two extra exact runs. |
| Native friend and room queue outcomes | `nativeInvitePresentation.test.ts` checks the real modal's differing destinations, no raw token in markup, and close-only outcomes for expired, own and incomplete room links. The guarded friend preview handles known expired, revoked/replayed and own links before switching out of a live room; the 17 friendship tests cover issuer revocation, expiry, own-link refusal and preview not accepting an invitation. A local preview records pending review, not consent. A newly revoked remote friend invite still depends on the issuer's ordinary decision; a room ending is not checked by a new offline lookup. Rust also rejects a self room invite before touching a live party, covered in the real loopback integration. |
| First launch and disconnected Tailscale | First-run and Tailscale setup screens explain that an invite is waiting. Until setup completes no modal auto-accepts it. The two native queue tests cover retained reads and head-only acknowledgement. The UI presentation tests cover both notices and the cold-start/offline Rust harness tests `s04_cold_start_invite_joins_before_anything_else_runs` and `s02_tailscale_offline_refuses_then_serves_when_available` pass. Neither harness replaces actual OS dispatch. |

Local gates on the follow-up tree:

- Frontend: 806 tests in 70 files, strict lint, TypeScript and production build.
  Build budgets: JS 742.4/760 KiB, CSS 141.6/160 KiB, largest asset 39.5/128 KiB.
- Rust 1.98: formatting and locked all-target/all-feature Clippy with
  `-D warnings`; 57 targeted test executions passed (55 distinct): 3 focused
  runtime/QUIC, 2 native queue, 17 friendship, 31 full M2 integration, 2 extra
  exact runs of the old intermittent regression, and 2 installation-adjacent
  harness scenarios. The prior full Rust count belongs to the baseline, not
  the follow-up commit.
- `git diff --check` passed. The repository's standard GitHub workflow is
  manually triggered; local results are not hosted exact-commit results.

Still owner-operated: actual packaged Mac/Windows cold, warm and minimized
link delivery, Safari handoff if applicable, a real packaged restart, and
two physical Tailscale devices exercising both invitation types, chat/hotkeys
and disconnect/retry. No installed app, personal browser, real account
credentials or user services were used.
