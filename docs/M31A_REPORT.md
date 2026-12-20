# M31A — Chat reliability, native invitations, and authoritative snapshots

Base: `7b63d7d79dccfacf84f50711bca3ebe01acbf6d1` on `main`. The local and remote tips matched at the start. The pre-existing untracked `docs/release-public-key.pem` is not part of this batch. No signing assets, installed apps, personal browser profiles, or Keychain entries were opened or changed.

## Findings and changes

| Finding | Production path |
| --- | --- |
| The same chat message appeared in the direct send result and the snapshot effect; a capped history also stopped the length-based detector. | Lobby and Cinema now share one shell-owned, room-generation-scoped ingestion model in `src/chat/`. It detects unseen IDs in history order, does not replay on navigation, prunes the current queue, and records unread state without displaying suppressed messages. |
| A successful guest command used to mean an optimistic insertion even when transport failed; host chat and local guest reactions could exceed their intended bounds. | Compose allocates one stable ID per submission; retry reuses the ID. IPC holds the room stamp; Rust applies UTF-8 bounds, waits for the exact host acknowledgement, and reconciles the echo. The host's bounded recent-ID ledger rejects mismatched repeats and avoids relaying retry duplicates; visible history remains capped at 200. “Sent” means room acceptance, not a peer's individual read receipt. |
| The initial read or a late command could replace a newer pushed state. | Rust stamps snapshots while reading state under the runtime lock. All shell updates use one monotonic acceptance function. A stale IPC result does not move the UI or clear a newer notice. |
| A browser-originated invite could reach no UI listener; second instance handling did not focus/route reliably. | Production cold args / native open events / second-instance args feed one bounded native FIFO. The main window is restored and focused. Listener setup precedes the versioned, non-destructive read, and only opening or explicitly dismissing the head acknowledges it. First Run, Tailscale, and an outgoing party's media-retention choice do not drain the queue. Room switches require confirmation, an exact room stamp, and a separate invite review step. |

The replay window is 800 recent chat IDs per room; this is bounded in-memory retry protection, not indefinite exactly-once delivery or a persistent chat archive. Display history is capped at 200 entries. Invalid or expired invitations cannot leave a party. Authoritative Rust invitation parsing and authenticated room admission stay required even if a link was opened by the OS. The native queue keeps 16 pending links and preserves older unhandled links if it fills; the paste flow remains available.

## Verification and disposition

- Original defect reproduced locally: the production bubble queue displayed two items having the exact same ID.
- Frontend production regressions cover capped concurrent arrivals, duplicates, same-text/different-ID messages, room replacement, Ghost/Privacy suppression, delayed initial snapshot and out-of-order invitation queue reads.
- Native queue unit tests cover non-destructive reads, explicit FIFO acknowledgement, duplicate native delivery, and bounds. Loopback M2 tests verify room acknowledgement, same-ID retry, eviction, and late submissions from an ended room generation.
- **Final local gates:** `pnpm lint` passed with zero lint warnings, `pnpm test` passed **797** tests in 68 files, and `pnpm build` passed. The frozen pnpm 11.10.0 lock check and four version declarations (0.9.10) agree. Exact CI budgets: **741.1 / 760 KiB JS**, **141.2 / 160 KiB CSS**, **39.5 / 128 KiB largest asset**.
- Rust **1.98.0**: `cargo fmt --check` and locked all-target/all-feature strict Clippy passed. The locked serialized macOS Rust test run passed **1,526 tests, zero failed; 16 ignored**. It included actual staged libmpv with synthetic media and the full **30/30** M2 loopback suite. The isolated native queue and both new end-to-end QUIC cases passed. We did not launch a personal browser to run the ignored hosted browser matrix. Build notices from the large existing JS chunk and linker example are not lint failures.
- Initial and final publication: the final source is the Git tree of the commit adding this report. Its literal commit SHA, remote verification and eventual Actions status belong in the transcript rather than another follow-up commit that would change the audited SHA.
- Actual installed macOS/Windows link handling, real separate-device playback, external browser login, and Safari: **not tested here**. An owner must exercise these on matching builds. Code inspection of the installer scheme declaration is not OS validation.
- GitHub CI starts only with manual dispatch; historical run `50082966465` verified only the starting SHA, not M31A.

**Verdict: CONDITIONAL GO for the locally verified engineering patch. Hosted CI on the new SHA and owner-operated installed-app acceptance remain separate. Do not treat this batch as release acceptance.**
