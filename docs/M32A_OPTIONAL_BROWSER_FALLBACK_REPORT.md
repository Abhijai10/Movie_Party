# M32A amendment — Optional browser compatibility fallback

**Conditional go for the verified local flows only.** Starting tree:
`d00c169654231aef85d8e4ba126beffdfc01d9a5` (A2). No dependency, capability,
protected-provider policy, transport, synchronization protocol or CI change.
Local main only; hosted/browser, signed-app and physical acceptance are open.

## Implementation and acceptance mapping

| Original requirement | Flow and evidence | Limit |
|---|---|---|
| Preserve A1/P1/P2/P3, in-app first | Local/native/direct MP4, in-app YouTube and manual websites still use the existing room creation and playback authority. Clicking an eligible YouTube link starts the official in-app verification; passive guest join, reattach/screen changes and the in-app-only IPC cannot launch a browser. | No generalized embedded-site or subscription/account support. |
| State the compatibility limit and require explicit choice | Movie Party offers **Switch to managed Chromium** only for the exact room video previously confirmed by this device's official player, when that player later reports a local WebView failure (5) or stops responding (1001). The distinct button is the only new launch point. A fresh preview, unverified media, access, region or embedding refusal, Privacy mode, a different selection, and a competing handoff are not eligible. Access/embedding refusal survives heartbeat expiry and requires a new valid local observation to clear. | No attempt to bypass provider playback rules. **Open YouTube separately** remains a separate manual action independent of sync. |
| Preserve unified player authority and genuine acknowledgments | Button → explicit selection-context IPC on the main webview → active room/current YouTube selection/local compatibility check → serialized owned Chromium launcher → revalidate generation/selection → existing `RoomPlayback` managed route. Successful process launch clears readiness; an independently associated active-player ID, the current tab and a matching verified VOD timeline remain required. Replacement or ambiguous media remain uncommanded. The optional managed player's recovery Pause enters `RoomPlayback`, checks the selected target and exact public video before and after pausing, and only settles on observed success. It does not command any other tab or invent an ACK. Current title replacement retires the previous window and permissions. | Native browser-process and real YouTube provider-page editing were not tested. The managed route's release acceptance is separate and uses an ordinary, entitled public title. |
| Keep room, chat, call and synchronization without duplication | Browser ownership changes inside the existing room. Fixture asserts room ID and chat persist and return-to-embed closes only the owned fixture window. Existing in-room call and manual website loopback tests remain part of the workspace suite. Label confirms separate window and waiting for Ready. | Automated directed call signaling is not physical camera/microphone or two-device playback acceptance. |
| Chrome/Edge and Safari companion compatibility | Pairing, existing-browser preference, tab binding and observed command settlement remain in the common extension/native host and coordinator. Real Rust loopback stands in for paired Chrome/Edge reports; Safari's ordinary adapter-selection fixture uses the distinct Safari route. Existing companion reports lack a verified active player content ID for P3's public YouTube selection. Do not promote a URL, title, pairing event or extension status into this evidence. | Synced Chrome/Edge companion release is not supported for current eligible YouTube videos on this evidence. The subscription routes allowed by P3 stay manual only. No new capture, protected-provider or ad-handling path was added. |
| Separate Safari built, integrated and physically verified | Swift app and native extension bridge type-check with SDK 27.2. Entitlements parsed; packaging dry-run resolves app/handler inputs. Existing route/pairing protocol demonstrated with synthetic fixture only. | **Built: no** (Command Line Tools selected; Safari converter unavailable). **Integrated: source and fixture only**. **Physically verified: no** (signed containing app, Safari enablement, real pairing and playback require owner/authorized platform). |

The generic **Open in my browser** selected-provider recovery path was retired
from UI and live IPC because it could ask for a managed launch on an embed
state while presenting a generic default-browser action. The established
manual website workflow remains independent: each viewer explicitly opens
their own authorized site, uses that site's controls, and keeps the same
chat/call room; the app does not claim playback sync. Onboarding links and older unrendered provider prepare/attach IPC were not migrated into the product flow; no background browser launch uses those handlers. There is no companion credential migration,
profile access, or permission expansion from this milestone.

## Verified locally

- pnpm 11.10.0 frozen/offline install, strict ESLint, TypeScript and production
  Vite build passed. Vitest: 865 tests in 77 files. The unchanged production
  caps pass: 749.1/760 KiB JS, 153.8/160 KiB CSS and 39.5/128 KiB largest
  other asset. The rendered React checks distinguish the external/non-sync
  choice, conditional managed action, Privacy and return-to-embed behavior.
  The IPC test verifies the dedicated call sends only selection epoch,
  sequence and revision (not the complete provider selection or URL).
- Extension subset: all 54 tests in 7 files passed using its Vitest runner
  (`pnpm test --maxWorkers=1 extension`). A direct Node test invocation was
  not a valid runner for these Vitest suites and supplied no evidence.
  Both Swift files type-checked; `plutil -lint` and the Safari packaging
  script's input dry-run passed. No Safari app was compiled/signed.
- Rust 1.98.0, locked/offline all-target/all-feature Clippy with warnings
  denied and format check passed. The focused YouTube runtime group had 23
  passes, no failures and the explicitly ignored visible-browser case.
  New fixtures verify secure route choice and readiness boundaries, owned
  window handoff/room chat, stale guest title retirement, and rejection of
  missing player identity and replacement/live timelines.

- The full locked serial workspace on the final source passed **1,580 tests**,
  zero failed, 16 ignored in 28 harness summaries. The earlier pre-hardening
  workspace also passed (1,579 before the extra evidence regression). The full
  exact suite includes real libmpv surface/range/EOF/rendition macOS fixtures,
  authenticated room/chat/call signaling, manual web and companion protocol
  fixtures. The deliberate skips are 15 browser-dependent tests and the
  multi-hour soak; the Windows surface binary ran zero tests on macOS. No
  managed browser was launched for this verification. The historical link
  warning for the example's embedded Info.plist is unchanged.

## Release checks still open

- Owner/approved hosted run of all ten pre-existing real Chromium scenarios,
  ordinary explicit managed fallback including same title observed and Play,
  Pause, Seek acknowledgment, in-app return, wrong/new title, window close
  and regular real two-peer call/chat. Do not start a provider session merely
  to test authorization or availability.
- Installed Mac/Windows support, personal browser startup, Safari signing,
  loaded extension behavior and platform/account approvals are not covered
  by the synthetic UI or native-source checks. No user browser, installed
  Movie Party, profile, Keychain, paid service, or media outside the
  authorized fixtures was accessed.
- No remote writes, hosted jobs, release artifacts or prompt #16.
