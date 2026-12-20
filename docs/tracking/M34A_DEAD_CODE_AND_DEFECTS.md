# M34A — dead-code and defect disposition

Scope: production route inspection, ordinary functional verification, and
explicit legacy compatibility. No provider bypass or testing of protected
media. Historical milestone reports remain as written.

| Candidate | Evidence | Disposition |
|---|---|---|
| Legacy Guided Setup / Partner Connect | `resolveAppScreen`, `shouldShowPartnerConnectView`, `AppShell` distinct exact-code branch and relevant current buttons; current onboarding wrapper reuses its local shape | **Active / conditional**. Retain. Physical admin/tailnet steps open. |
| ProviderContentChooser / ProviderSessionReset panels | Neither in Vite desktop's transitive runtime graph. Pre-change symbol references end at their two synthetic fixture HTML/TSX entries and source contract assertions; no production sitemap, build input, extension or OS callback imports them. Settings uses Connected Services and the current M32B route; supported provider/browser authority is elsewhere. | **Fixture-only superseded controls**, remove both stale panels and their dedicated preview entries. Keep current provider mock coverage, exact setup/compatibility helpers and native handlers exercised by established lifecycle tests. |
| Retired `media/shared_stream.rs` | Two tracked comment lines only. No module declaration, build include, runtime action or transport caller. Existing runtime audit checks Provider Shared remains gated off. | **Remove inert marker**. No revived transport, capture, diagnostics, protocol or new behavior. |
| Obsolete camera placeholder stylesheet | No current render node or external-style reference after #17 receiver-driven avatar/video switch; narrowly remove its shared selector arm and keep avatar geometry. | **Removed**. |
| Provider Shared diagnostic gates / old native generic browser helpers | Present in actual validation/registered callbacks, old recordings and named compatibility tests even when current ordinary product status is disabled/manual. Registration alone is not an enabled shipping UX; support can vary by platform or already persisted state. | **Retain; intentionally gated/compatibility**. No published claim of current playback on arbitrary providers. |
| Browser extension core, Safari native registration, deep links and platform surfaces | Real manifests, worker scripts, system URL handlers and platform `cfg` branches. Some installed routes not verified, but device/browser callbacks are legitimate entry points. | **Retain**. No deletion based on static desktop caller count. |
| Historical release artifact preservation | Vite plugin currently calls hold/restore on existing local release assets; ordinary builds logged 12 restored files. Release workflows, signed notices/manifest and owner packages remain intentionally distinct. | **Active**. Preserve; do not mistake historical phrasing for dead work. |
| Migration history and archived reports | Current loaders depend on stored schema/protocol continuity; older conclusions are historical evidence. | **Retain**. Only append status in authoritative ledgers. |
| Remaining developer preview routes | `developmentPreviewEnabled` gates dev-only query parameter on loopback; active hosted visual fixture and current read-only mock preview routes keep their test purpose. | **Test-only and intentionally retained** except the superseded fixture entries above. |
| Uncalled literal desktop IPC or currently unavailable settings surface | See `REGISTERED_IPC` rows in the generated index. A wrapper-only row, default-disabled platform gate or externally initiated callback does not imply unreachable handler. | **No broad endpoint deletion**. Manual per-command proof remains a release-verification item. |

### Confirmed ordinary defects closed locally

- Discover search rejected as “No matches”; changed to distinct query-keyed
  pending/success/empty/failure, with retry and safe code logs.
- Upcoming schedule read silently returned an empty list and Home ignored
  cancelled/failed actions; now distinguishes a storage error, retains a
  visibly noneditable previous read, deduplicates pending mutations and
  refreshes only after accepted durable mutation. Home now renders its
  existing command errors, including failed Continue Watching verification.
- Browser popup used an unhandled worker rejection or unconditionally
  announced unlink. Now awaits actual results, disables in-flight buttons,
  refuses stale Active and only announces Off after successful disconnect.
- Cinema had normal mouse play/seek/mic/camera controls but documented app
  shortcuts were absent; shared keyboard/dock callbacks now use matching
  host/shared and media-ready/nonterminal guards, excluded editable/overlay
  controls and the existing Privacy capture checks. Normal input is not
  repurposed when a form/text field has focus.
- Advanced playback settings created both playing and encoding pollers and
  could reschedule from each transcode snapshot; one active bounded reader
  now handles both, cancels stale UI receipts and reports a missed read.
  Its underlying read incorporates actual native PiP presence.
- Completed call-signal snapshots previously retained every signaling
  record until room teardown. Now a bounded ordered presentation tail,
  without changing the call, its wire policy or media. Added local
  performance preferences as requested, with no implicit quality change.

### Open

Packaged walkthrough of every conditional control, OS permission/notifications,
install/unlink on real browsers, extension and physical phone pairing, voice
and video on two devices, provider compatibility, and the movie-only PiP
boundary are not closed. Whole-app control labels/feature states can be
compared against current source and fixture evidence in the reachability
matrix; unverified dynamic gestures, platform handlers and large-room
measurements stay separate from verified local components.

The [focused timing follow-up](M34A_PERFORMANCE_COMPARISON.md#follow-up-real-built-shell-event-commits-idle-and-native-room-turnover)
narrows startup, idle and ownership uncertainty without closing packaged
acceptance. One extra startup root commit and mixed small timing movements
were observed; no supported optimization or production defect was confirmed.
Tests did not exercise the suspended long-running renderer tail or an
actual installed second device. No production source was changed in that
follow-up.
