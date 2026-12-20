# M32A: Existing-browser preferences, setup and room routing

Scope: original prompt 04, on the project main line after M31B. This note
separates what was implemented and tested from real-browser acceptance. M32B
and later work are not part of this change.

| Prompt requirement | Implementation | Verification and limits |
|---|---|---|
| Global browser, provider override, supported-platform detection, profile label | Local preference store and `BrowserChoice`; known application detection, per-device selections, and explicit Managed fallback. The label is descriptive, not account enumeration. The extension instance that completed pairing is local authority. | `local_choices_and_explicit_per_provider_override_survive_reload_without_sign_in_data`; `three_extension_browser_labels_resolve_only_to_their_own_routes`. Windows/Safari installation not tested. |
| Opt-in installation, chosen host, provider permission | `Settings → Browser setup`; Chromium packaging helper; registration pins the one extension ID in the one browser explicitly chosen. Optional origins requested only from the browser popup for the selected provider. The companion never silently installs an extension. | Manifest scope tests, actual native stdio integration with an isolated endpoint, package input and output checked; installed Chrome/Edge approval UI remains untested. |
| Pairing | Code displayed in Movie Party and entered in extension; one use, five-minute expiry and separate pairing/report states. Regeneration/unlink stops authority; a fresh Movie Party desktop process requires another pairing. Worker resume checks the same tab, URL and document and sends sequences in order. | `pairing_expires_regenerates_and_replaces_the_connection`; worker-resume, reconnect, grants and tab-reuse fixture rows. A restart on a real installed browser/profile remains unverified. |
| Provider account setup is not player verification | Compact provider rows include explicit site open, live Recheck, local sign-in confirmation, and a secondary reset menu. Open uses official browser URLs, does not inspect logins, and does not automatically switch browser or profile. Do not infer subscription or title playback from account confirmation. | Store and frontend contracts. Real sign-in, expired subscription, profile change and other provider-specific responses still need owner-operated acceptance. |
| Production host/guest and one coordinator | The host stages, selects and confirms the companion document, creates the real room, and retains the selected adapter. The guest prepares its own local route, independently checks content, and opens the official provider only by explicit local action. Managed Chromium and the dedicated official YouTube player remain distinct. | `existing_chrome_host_and_edge_guest_reach_the_real_coordinator_over_loopback` creates a real room, joins it over QUIC, chooses Chrome versus Edge, verifies title evidence on both, and exercises coordinator Pause to exact acknowledgement. This is synthetic media evidence, not a protected/provider video or physical synchronization check. |
| Released command authority follows document, selected title and source generation | The app binds each receipt to pairing instance, tab, per-document ID, select key, room and generation. Reset, new document, new title, ambiguous players, elapsed deadline and missing acknowledgment cannot confer success. Managed and existing-browser actions stay separate. | `same_url_document_replacement_drops_old_selection_and_command`; tab departure/reuse, worker restart, expiry, lost ACK, superseded delivery, refusal and unlink regressions. Physical next episode, provider ads and real rapid Play/Pause/Seek remain untested. This app does not bypass advertising, account or player controls. |
| Actual containing Safari app, valid signing, load and live bridge | A separate containing-app source and build workflow are in the repo, the desktop bundle does not contain it, and the Safari route has a distinct adapter. The bridge reads the specific endpoint file and uses ordinary outbound localhost messaging. | **BLOCKED for build/sign/load/live connection.** The Mac has Command Line Tools, not Xcode. Source-level plumbing, plist and dry-run are not an installed extension. All provider-account, signed Safari, personal browser and two-physical-device rows remain unverified. |

See [setup](COMPANION_SETUP.md), [compatibility](tracking/COMPATIBILITY_MATRIX.md),
and the [requirements ledger](tracking/REQUIREMENTS_LEDGER.md). Tests use
disposable local app instances, synthetic public-title metadata, and test
protocol material, never account sessions. No installed private browser,
desktop application or Keychain was accessed.

## Local gate record

- Frontend: 839 tests across 73 files; strict ESLint and TypeScript, production
  build, frozen offline lockfile, and diff checks passed. No lockfile changed.
  CI budgets: 747.9 KiB JavaScript / 151.7 KiB CSS / 39.5 KiB largest media/font
  (limits 760 / 160 / 128 KiB).
- Rust 1.98.0: format and strict workspace Clippy (`--all-targets --all-features
  -- -D warnings`) passed. The serial workspace gauntlet passed 1519 tests
  (1402 library) including the native host binary integration, with
  16 existing ignored rows; the standard no-bundled-media CI skip list
  excludes 18 fixture-dependent cases. Rust reported a nonfatal macOS
  example linker warning for an embedded Info.plist symbol.
- Chrome/Edge package contains 11 explicit files under
  `target/companion/chromium`; script did not install it. Safari source type checks,
  plist lint and converter dry-run passed. No Xcode build, signing, private HTML
  page, installed browser matrix, physical device, or hosted workflow was run.

Hosted workflow was not manually started for this prompt. The owner wants local
CI-equivalent work for each prompt and one hosted CI at the end; do not use an
older result as evidence for this change.

## Lifecycle follow-up

This is part of #04, not the next batch. The synthetic provider URLs are used as
fixture identifiers only. No personal or installed browser was opened.

| Acceptance item | Local proof |
|---|---|
| Closing a selected tab versus recycling its ID | The worker drops the saved tab, displayed media, grants and any late reply immediately on closure. The desktop cancels stale selection/receipts when observations stop, and a fresh report cannot resurrect the old confirmation. Existing recycled-ID coverage still requires a different document to be selected. See `a_tab_that_stopped_reporting_loses_desktop_authority_before_recovery` and the worker close/reuse tests. |
| Extension worker, full browser and desktop restarts | An unchanged document can resume after worker eviction while desktop observations are fresh; after the six-second freshness window the room requires confirmation again. A different document needs fresh selection. When the desktop reports that pairing is gone, the popup clears the obsolete pairing and offers a fresh code instead of claiming the tab is active. Reopening the popup does not reset a working tab; stepping back cannot silently restore it. |
| Profile change | An isolated second profile begins unpaired and is not probed before its own code is entered. Desktop regeneration cancels the previous selection and outstanding commands. Browser profiles and account information are not read. |
| Ordinary interruption and next episode | Replacement/ambiguous media drops old playback authority. A short synthetic replacement receives no skip, seek or play command; switching to the next episode invalidates the selected title. Scope is observable media changes, not detecting every advertisement. |
| Rapid commands / terminal settlement | A delivered Play and pending Pause become individually Superseded. Their receipts cannot settle the later Seek, which reaches Applied only on its matching acknowledgement. Metadata/identify responses cannot consume normal command delivery. Existing lost-ack and unlink cases remain green. |
| Safari support wording | Synthetic Safari pairing selects the distinct Safari adapter. Its published availability remains Scaffolding; the actual containing app, signing, enablement, permissions, playback and profile lifecycle still require full Xcode and owner-operated testing. |

Final local checks: 844 frontend tests, strict lint/build, unchanged frozen locks,
69 focused companion tests and 1523 Rust workspace tests (16 existing
ignored; the standard 18 real-media fixture exclusions), Rust 1.98 format and
workspace-wide strict Clippy. The unpacked Chromium package was refreshed and
checked against the changed worker files; it was not installed.

Physical Chrome/Edge and Safari profile transitions, real provider media and
advertising transitions, sign-in, and two-device synchronization were not tested.
No hosted workflow was dispatched, per the owner's local-per-prompt schedule.
