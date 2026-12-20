# M34A — Independent Product Reachability, Dead-Code and Performance Audit

This checkpoint is based on local main after the M33B amendment
(`41f1a2c9a7c0171843992081e6219cc999b92482`). It freezes product features
other than the explicitly requested resource preference, corrects known
controls and bounds measured work. There is **no installed-device, real
provider or hosted-release signoff**.

1. **Control inventory.** The
   [control matrix](tracking/PRODUCTION_CONTROL_REACHABILITY.md) ties actual
   event entry points to requirement references, side effects, permission,
   ack/error states, busy and test evidence. Its generated per-source
   [index](tracking/PRODUCTION_CONTROL_SOURCE_INDEX.tsv) covers **630
   records across 130 production-reachable modules**, including **187 native
   registrations, 386 desktop JSX actions/props, 22 DOM listener entries,
   8 extension message/7 extension HTML entries and 14 phone HTML
   controls**, plus boot/OS/link/mobile/official-video entry points. There
   are no missing registered bare literal IPC calls within the scan. A
   module-graph reference or registered callback does not establish actual
   visible UI or authority. Eight no-direct-call registrations are explicitly
   classified in the control matrix, not assumed dead. Conditional
   controls and OS/provider behavior were not exhaustively exercised.
2. **Dead code.** Removed only two superseded fixture-only provider panels,
   their four dedicated fixture entry files, an unregistered empty Rust
   module and an unused camera-placeholder stylesheet arm. Kept Guided
   Setup/Partner Connect, app/OS/extension handlers, mobile, migrations,
   compatibility/provider guards and release artifacts. See the
   [defect and removal register](tracking/M34A_DEAD_CODE_AND_DEFECTS.md).
3. **Errors and acknowledgements.** Discover no longer presents failure as
   no matches. Home exposes failed reads/mutations and stale upcoming
   data without advertising it as editable or durable. The companion
   popup requires real worker acknowledgment and distinguishes stale or
   failed data from Active/Off. Readiness, permissions and genuine room
   delivery are still separate; chat continues to retire only genuine
   confirmations through the existing #2 contract.
4. **Baseline and performance.** Exact fixture/environment, all measured
   non-regressions and explicit missing data are in the [comparison](tracking/M34A_PERFORMANCE_COMPARISON.md).
   Representative long room: serialized state **140,562 → 82,777 bytes**
   (−41.1%) and median snapshot+serialization **1.903 → 1.115 s** for 400
   iterations (−41.4%). The 20,787-byte short control is unchanged. This
   is a debug local fixture, not a user-visible latency guarantee. Severe
   initial baseline startup miss is recorded separately. Later serial
   baseline and candidate both passed the strict native test; candidate
   started in **516 ms**, drew **30/30 FPS**, encoded **4.36×** real time.
   Loopback overlap median worsened in this sample; no throughput,
   latency, render or native startup optimization is claimed.
5. **Targeted bounds and lifecycle.** Both native call-signal insertion
   points use a bounded ordered tail (latest 256); no intentional delay
   or change to wire/room authority. Playing/encoding settings use one
   cancelable, non-overlapping optional reader and truthful native PiP
   state. LazyMotion, current bundle limits, normal live control cadence,
   transport, player release and authorized source paths are preserved.
   No parallel browser process is launched to check extension state.
6. **Decorative preferences.** Balanced by default, Cinematic and Low are
   same-surface local preferences. Low reduces decorative motion and the
   optional call observation rate, and the common room UI respects OS
   reduced motion. Selected film quality, decoder selection, bitrate,
   capture and playback delivery are not changed by the choice. True
   compositor/desktop results remain unmeasured.
7. **Structure.** Kept one native/room authority and narrow ownership.
   Shared Cinema dock/keyboard handling and a testable local optional
   poll helper replace actual duplicated paths; only the performance
   probe was put in a separate test-only runtime module. No migrated
   media engines or rewritten provider routes.
8. **Verification.** Pinned pnpm 11.10.0: strict lint, 888/888
   Vitest, TypeScript, Vite build, audited extension JS and inventory drift,
   unchanged 760/160/128 KiB budgets (758.8/153.9/39.5 KiB actual).
   Pinned Rust 1.98.0: format and strict locked offline Clippy (workspace,
   all targets/features), locked offline serial workspace **1,586
   passed, 0 failed, 17 ignored** across 28 result groups.
   One ignored measurement probe was explicitly run separately; the other
   ignored physical/browser/platform/long-resource cases were not executed.
   Four separate strict native/loopback/real-encode runs passed, and the
   workspace passed the ordered snapshot regression. Logs retain measured
   fixture comparisons. No hosted workflow was started.

## What remains open

The local gates cover the reported defects and sampled real native runtime,
not a physical action-by-action audit of the entire app. Remaining release
evidence includes cold installed boot/first paint, packaged keyboard and
dialog walkthrough in both themes, browser-extension installation/storage
and Safari signing and pairing, actual two-device calls and phone controls,
macOS PiP, Windows platform facilities, and long-running installed room
RAM/cache/GPU/React/sleep behavior. No unavailable provider, protected
playback, restricted browser or unsupported native platform is presented as
verified. No rule was weakened for acceptance. This remains one local
reviewed prompt at a time; the repository owner has deferred publication
and exact hosted CI until later.

### Focused verification follow-up

[Counterbalanced managed-WebKit timing and the native room fixture](tracking/M34A_PERFORMANCE_COMPARISON.md#follow-up-real-built-shell-event-commits-idle-and-native-room-turnover)
now cover the real built frontend over synthetic IPC, observed paint and
Home readiness, React root commits, bounded idle costs and owned process
count. The twelve matched navigations do not show a startup improvement;
one extra boot commit was observed, but both versions had zero idle and
duplicate-revision commits. Eight candidate native room turnovers checked
bounded chat retention, state reset and release of every owned UDP binding.
No production behavior was changed in this follow-up. Packaged first paint
and whole-app idle/process accounting and all physical acceptance gaps
above remain open.
