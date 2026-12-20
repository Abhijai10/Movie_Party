# Movie Party #08 — Revised cinema directive

**Result: decision recorded.** This is an architecture and acceptance-plan
checkpoint, not a playback implementation, an A0 audit or a provider signoff.
Reviewed baseline: `06d4641cd3e81cdd986ff13ee48dcb2ea1dc1c15` (local #07).
Scope was the original attached directive, prompt #08, lines 642–679.

## Decision and requirement comparison

| #08 requirement | Decision recorded in this checkpoint |
|---|---|
| 1–3. Standalone app, in-app first and supported browser compatibility only | Target account link where permitted → search movie/TV → regional offers → choose a permitted source → create/join → watch with sync and social features. Preserve local and official in-app YouTube. Complete authorized direct media and compatible website playback before depending on subscription integrations. Only an explicit choice can invoke a supported browser fallback, visibly labeled external. The target is distinct from today's route behavior. |
| 4–6. One Rust coordinator, one playback contract/cinema; independent room features | Existing `sync` plus `AppRuntime` remain authoritative; `RoomPlayback` and `PlaybackAdapter` execute and report, without an independent clock. One local active adapter per room generation; observed identity and applied acknowledgments, not nominal readiness. The existing React cinema, membership, chat, reactions and room-scoped calls remain independent of which engine renders the movie. |
| 7–8. Keep the stack; no paid backend/relay/TURN | Retain Tauri, React, Rust, SQLite, QUIC, WebRTC, libmpv and Tailscale. No new dependency, backend, paid service, relay or TURN infrastructure. A later change needs recorded evidence rather than a parallel rewrite. |
| 9–12. Account boundaries and truthful support | Permit provider-controlled login in an allowed isolated session or a supported official integration only. Movie Party does not collect/extract/copy/transmit/store provider passwords, cookies, authorization headers or DRM keys. No workaround around embedding, origin, DRM/playback, account/subscription or region restraints. Metadata, an account and actual playable entitlement are not interchangeable. No route can claim success without observed playback and command results. |
| 13–14. Visible modes and preserve existing work | Keep #07's More/Exit controls and scoped shortcuts: Ghost hides local display only, while Privacy stops local capture without automatically re-enabling it. Preserve existing room/call/rendition, source identity, companion, local and YouTube behavior. No changes or new runtime acceptance were attempted in #08. |
| Repository, testing and reporting discipline | One reviewed prompt at a time in the T7 checkout and caches. Commit locally on `main`; the owner will push at the end. Perform relevant local CI equivalents on implementation changes. Keep architecture, compatibility, issue register and a milestone report current; distinguish fixtures from packaged/live testing and report external blockers separately. Do not launch or read the owner's browsers, apps, profiles, Keychain, accounts or credentials. |

### Current baseline and gap

`src-tauri/src/playback/{contract,adapter,session,runtime}.rs` already provides
the contract and one installed adapter per local room session;
`src-tauri/src/sync/` owns time and room commands. `src/components/AppShell.tsx`
owns the call across Lobby, Ready, and Cinema, with the renderer in
`src/views/CinemaView.tsx`. The baseline includes native libmpv and the in-app
YouTube embed. The existing generic link can call
`store_launched_generic_link` with a managed Chrome session, and the existing
subscription provider preparation uses browser evidence. Neither proves an
authorized direct in-app URL renderer, a compatible site integration or official
subscription playback. This checkpoint keeps these current paths and labels
untouched. Follow the selected milestones; #09 and implementation were not started.

## Required acceptance after separately authorized implementation

| Gate | Local proof and pass condition | Evidence that remains external or manual |
|---|---|---|
| Route selection and unavailable states | Exercise the same public Create/Join/Cinema entry with authorized owned files/URLs and permitted isolated website/official embed fixtures. Supported in-app remains primary; a denied or unsupported source never silently opens a browser, joins, claims playback, or reuses an older episode. Explicit compatibility selection identifies the external surface and makes any unavailable route clear. No authenticated account, protected stream, or owner profile in a fixture. | Packaged macOS and Windows UI checks; separately selected Chrome, Edge or Safari acceptance where supported. |
| Real playback and canonical sync | Use real native/rendered media components with owned test media, plus two isolated loopback peers. Verify rendered audio/video observations, authoritative pause/play/seek, observed command outcome and position, source identity, buffering, guest readiness, cancellation, reconnect, changed source and stale callback retirement. Inject delays and refusals in normal fixtures; exactly one adapter generation mutates its own room. Never use a fake positive acknowledgment as real proof. | Two physical devices on authorized Tailscale and independent entitlement where applicable. A single-device or loopback run does not prove WAN, physical audio or real provider play. |
| Room and feature continuity | Across eligible source changes and failure/retry, retain one cinema/room, participants, chat/reactions, opt-in call and permission cleanup; Ghost does not mute, Privacy drops pending capture and requires explicit re-enable. Test injected/permitted fake media without user microphone/camera; reuse current generation and M33B regressions. | Packaged human input/focus, actual camera/mic permission, audio/video and recovery on two physical devices; phone pairing, revocation and private reachability remain separately recorded. |
| Provider and permission evidence | Prove UI handling of identity, regional catalogue, availability versus entitlement, unsupported, refusal and cancellation separately with synthetic responses and allowed content. Provider identity and the exact title/episode must agree before joining. Treat account/provider authentication as outside app data. Logs, snapshots and saved fields must not display or retain provider credentials or playback secrets. | Named provider/OS/route/date and consented account/region, official support and real play plus realistic unavailable or refusal cases. Mark unsupported when the authorized provider route is absent; no personal browser/profile sessions accessed automatically. |
| Local build, performance and regression | Use the CI-pinned frozen install, `pnpm lint`, `pnpm test`, `pnpm build`, `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`, the locked serialized Rust workspace, and applicable runtime/browser gates with isolated T7 fixtures. Keep the unchanged bundle caps (760 KiB JS, 160 KiB CSS, 128 KiB asset) and designated media gates (first frame within 3,000 ms, at least 90% steady frame delivery, encode at least 1× realtime). Capture startup, delivered frames, drops, CPU/RSS, sync and failure recovery under named fixture conditions; reject regressions rather than relaxing limits or discarding measurements. | Run the separate final hosted workflow on the owner-approved published SHA; do not use hosted minutes to debug failures that reproduce locally. Report unavailable runner/OS/browser and long-soak conditions as untested. |

For later reports record observed vs expected, exact SHA, commands, test and
scenario counts, resource results, and evidence class: **source review**,
**mock**, **isolated browser or media fixture**, **real local component on
authorized media**, **packaged platform**, or **physical/live provider**.
Give a reason for omitted checks and keep external gates outstanding rather
than marking them green.

## Files, validation and limitations

- `docs/ARCHITECTURE.md`: current precedence, safe route and session boundaries.
- `docs/core_docs/MASTER_PRD.md`: link and explicit precedence over older directions.
- `docs/tracking/COMPATIBILITY_MATRIX.md`: current evidence and target by route.
- `docs/tracking/ISSUE_REGISTER.md`: MP-188–MP-190 open; no implementation claim.
- `docs/tracking/MASTER_ROADMAP.md`: active local-only workflow and target without rewriting old evidence.
- `docs/P08_REVISED_MASTER_REPORT.md`: this milestone report and acceptance plan.

Validation passed for this docs-only change: the archived prompt matches the
38 lines of the Library directive; the written decision was compared against
that source and the named baseline entry points; ten added relative references
resolve; three new issue rows are unique; the diff is limited to six Markdown
files, with unchanged runtime, workflows and lockfiles. `git diff --check`
passed. No build/browser/runtime test,
provider account, physical session, hosted workflow, or package is claimed.
There are no runtime, bundle or dependency changes. Earlier #07 measurements
and their intermittent startup misses remain recorded in [the #07 report](M33B_REPORT.md).
The resulting commit SHA is recorded in the indexed Downloads execution
transcript and verified from local Git; a tracked report does not embed its own
commit identifier.
