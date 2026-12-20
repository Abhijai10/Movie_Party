# M34A — production control and reachability matrix

This supersedes older **current behavior** descriptions, not their historical
evidence. Baseline `41f1a2c9a7c0171843992081e6219cc999b92482`; candidate
results in [M34A report](../M34A_REPORT.md). Rebuild the exact per-instance
[source index](PRODUCTION_CONTROL_SOURCE_INDEX.tsv) with
`node scripts/audit-production-controls.mjs`; the standard tests check for
drift and unregistered bare literal IPC. It starts at the Vite shell and the
actual official iframe bridge, companion manifest scripts and bundled phone
UI. It inventories conditional JSX, event listeners, static HTML controls,
known system entry points and native registrations. **A static row is not
a pass**, and a missing static caller is not evidence to delete an IPC.
Dynamic JSX labels, indirect calls, Rust callbacks and generated mobile rows
are resolved by the families below, not by text-search heuristics alone.

Evidence legend: **R** genuine local runtime/native/HTTP fixture, **S**
isolated scripted/component fixture, **T** static contract/reachability,
**O** physical or installed acceptance open. The checks are not a click-by-click
packaged-app walkthrough. Host-managed permissions, window/platform facilities
and third-party entitlements remain independent.

| Surface and controls | Requirement | Production handler / authority | Effect, acknowledgement and disabled condition | Evidence / physical |
|---|---|---|---|---|
| Boot starting / slow; Tailscale checking | R-001, R-020, R-219 | `useAppSnapshot` via `init_listener`, `get_app_snapshot`; `AppShell` readiness probe | First stamped state, no treating offline as ready; slow-start copy, no user retry action on the boot-only branch | R/S `appRouting.test`, `useAppSnapshot` and native startup sources; O cold packaged paint |
| Tailscale setup: install/open/start, refresh, disclosures | R-020, R-223 | `TailscaleSetupView` + `AppShell` single-flight `get_tailscale_readiness` and `open_tailscale_setup`; known platform actions | Explicit external utility handoff only, probe errors visible, actions constrained by readiness and current busy state | S `TailscaleSetupView.test`, `tailscale_probe`; O actual utility/admin permission |
| Partner Connect on exact reachability failure | R-020, R-218 | `shouldShowPartnerConnectView` → `PartnerConnectView`, retry/open setup | Not a normal route or dev-only fixture: only the known join-failure code. Preserve retry/back and prerequisites | S `appRouting.test`, `onboardingUiContracts`; O real peer |
| First-run Continue / waiting link | R-001, R-218 | `AppShell` stores a local completion preference, retains native queue | Waits for real prerequisite gate; marks onboarding only, does not claim room join | S first-run source and isolated fixture; O permissions/cold history |
| Guided onboarding side/connection options; admin, share, paste, refresh, remove, cancel | R-020, R-223 | `OnboardingWizardView`, `onboarding_*`, `tailscale_access_*` only from explicit owner choice | Scoped wizard state and safe errors instead of automatic peer approval; busy step guards; platform/manual admin work remains separate | R/S `app_runtime::onboarding`, `onboardingUiContracts`; O actual tailnet admin |
| Native room and friend invitations: preview, review, open, dismiss | R-218; R-020 | `queue_opened_invite` OS callback/initial args → `useNativeInvites`, `classifyInviteLink`, signed native preview and scoped queue ACK | Required prereqs; decline/expiry/failure never masquerades as a new room, switch asks explicitly, old room scoped | R/S M31A native queue, room revocation/preview and links; O OS delivery/authentic second device |
| Home / retention Home: Create, Join, Discover, Friends, Watchlist, Settings, Phone, Schedule, palette | R-120/121, R-220, R-224/225, R-242/262 | `HomeView` intents → `AppShell`; local preferences scoped to the root | Normal fallback is Home; dev explicit override is separate. Click only navigates/sets intent, not a room creation or pairing | S `appRouting.test`, markup/source index; O installed navigation |
| Home Upcoming: refresh/read, edit, cancel, delete | R-031, R-215/262 | `useUpcomingSchedules` → `list_schedules`; `cancel_and_broadcast_schedule`, `delete_schedule`, Schedule form | Distinct loading/failure/no rows; preserves prior cards on refresh failure but disables stale actions. Retires older reads, prevents duplicate pending mutations, requires native confirmation; peer receipt remains separate | R/S `m34aStatus`, `storage/sqlite.rs` and existing M28B durable failure/role tests; O two-device propagation |
| Continue Watching: resume/check link, saved public video, website/manual, official provider link, dismiss/clear | R-121, R-254–256, R-261 | `resumeCandidate`, `create_owned_party`, source-type checks, `provider_resume_candidate`, `open_saved_provider_site`, dismiss/clear IPC | Native exact file/manifest, new independent direct link timeline, exact public video recheck, manual/external explicit only. No guessed title or forced browser. Busy/invalid states distinct | R/S #16 focused history and production-app contracts; O actual contents and physical |
| Create: choose file/paste/direct, find title/episode, watch-region/categories, streamed/manual/explicit off-app action, Back | R-010, R-239, R-244–256 | `CreatePartyView`, `StreamingPartySetup`, `pick_media_file`, owned request transaction, public metadata and agreed adapters | Source validated before publication; cancel and refusal do not overwrite newer room. Country offers ≠ availability/device/account entitlement; no direct movie-provider fiction or auto-page launch | R/S direct and native room tests, YouTube fixture, TMDB mocks; O live provider, dialog and packaged device |
| Join: paste, review, submit, Back | R-020, R-218/219 | `JoinPartyView` → `join_party`; room and Tailscale checks, owned navigation intent | Invalid/expired/self/failed route separate; guards duplicate submits and navigates on matching receipt only | R/S M31A and `two_person_acceptance`; O live tailnet |
| Lobby: ready/cinema/back; shared controls, invite/copy, roster/remove/capacity, retry source, call/chat | R-032/033, R-235–241, R-257/258 | `LobbyView`, `mark_ready`, `set_shared_controls`, room-capacity/roster actions, deep-link/friends helpers, call owner | Host-only write/removal authority; visible readiness, link copy/refusal, real transfer/retry, no fake all-ready. Guest sharing never overrides mode or transfer gates | R/S `groupRosterIntegration`, `m13_group_runtime`, direct real room, M33A/B; O physical lobby |
| Ready Check: Back, schedule/start, room modes | R-032, R-176, R-257/258 | `ReadyCheckView`, `request_play_countdown`, `back_to_lobby`, `enter_cinema` | Host and readiness consensus gate; no repeat/back against committed countdown. Phase transition is backend-owned | R/S `m2_integration`, `two_person_acceptance`; O clock/interruption on devices |
| Cinema: Play/Pause, seek slider/±10s, keyboard Space/arrows; Leave/End and recovery overlays | R-010/032, R-235–238 | `CinemaControls` and matching scoped shortcuts in `CinemaView` share seek/play callbacks → `pause_playback`, `resume_playback`, `seek_relative` wrappers, coordinator commands; EOF return goes to Lobby | Only host/shared authority, real ready source and nonterminal room; stale/manual and ended aren't successful playback. Esc covers chat overlay; Retry/Keep Waiting/Continue Without Guest are bounded by current failure/role | R/S real native playback/range/EOF and `m34aStatus`, `endOfMediaContracts`; O installed keyboard, motion, focus |
| Cinema: chats, reconnect/retry, Enter/C, reactions, show/hide or drag/resize call and select peer | R-033, R-216/217, R-241/257 | `useRoomChat` exact ID → `send_chat_message`, reactions → `send_reaction`; tile view stays local, room call owner shared | Pending chat not delivered; matching host ACK and exact-request retries, privacy/ghost hide social. Presentation toggles do not open devices | R/S chat ACK/old-room/mute sender tests; O physical calls and chat |
| Room modes: Ctrl/Cmd+Shift+M/P, visible Ghost/Privacy, fullscreen, camera/mic M/V and dock switches | R-034, R-240/241, R-257–259 | `RoomModeControls`, `useRoomCall`, `set_*_mode`, generation/revision-gated device IPC; fullscreen only on main App window | Ghost is visual; Privacy retires local tracks and old intent; explicit re-enable. Focused editable fields and dialogs not overridden. Embedded frame owns neither call capture nor app fullscreen | R/S #17 scope and synthetic track/revision fixtures, shortcut contracts; O actual device capture and native fullscreen |
| Cinema settings: track/subtitle control, consent to share/revoke, quality/encode, measurement, PiP | R-013/160, R-207–209, R-248, R-259 | `PlaybackPersonalizationPanel`, `TrackMenu`, registered playback commands, real libmpv and source/surface selection gate | Effective player readback, sharing/encode a conscious host decision. Unknown/unsupported is not on. PiP uses actual native window state, video-only on Mac; no duplicate read timer | R/S real track/quality/encode tests; O actual visual subtitle/physical PiP/call tile in floating window |
| Close prompt, End confirmation, post-party Keep / Remove / Save As / Cancel chooser | R-032; PRD §§32/69 | `AppShell`, `EndPartyConfirmView`, `RetentionPrompt`, app/window callbacks, `retention_keep/remove/save_as` | Host End distinct from guest Leave and EOF back. Storage command success settles panel, save folder cancellation and read-only errors must not appear saved | R/S M33A teardown/storage, contracts; O OS close/folder picker/retention |
| Friends: invite copy, paste/preview, local/received/outgoing state, reconnect/rename/remove/trust/revoke/block | R-120, R-218, R-223 | `FriendsView`, `AppShell`, `friend_invite_signed` + `friendship*`/existing friend commands | Transition tied to validated selected invitation and counterpart, not a pasted display name; route-specific permission, render current status | R/S friendship and native invite suites; O clipboard/device reciprocity |
| Watchlist: propose local/pasted/TMDB, priority/rank/mark/edit/remove, schedule | R-120, R-161, R-170, R-215 | `WatchlistView` → watchlist commands, storage then converged broadcast; TMDB separately | Durable confirmation, local paths sanitised before shared display, no unsupported provider claims; disabled/busy from mutation state | R/S `watchlistContracts` and M28B; O live peer sorting and shared history |
| Discover: search, tabs, proposals/votes, share/clear history, playlist create/add/remove/advance | R-120/121, R-170–179 | `DiscoverView` → `get_social_view`, `search_social`, recommendation/history/playlist commands and host-authoritative advance | Local index only: loading, failed, empty and hits independent. Storage/statistics toggles distinguish projection from peer delivery; confirm destructive actions | R/S `m34aStatus`, `discoverContracts`, episode real peer fixtures; O actual compositor/privacy UI |
| Schedule form: choose guest/file, date/time/call mode, estimate, create/update/delete; guest Accept/Decline | R-031, R-215/262 | `ScheduleView` → `create_and_broadcast_schedule`, `update_and_broadcast_schedule`, `delete_schedule`, `guest_accept_schedule` + distinct timestamp fields | Commit before success; persisted host edit/delete and owned preload/schedule checks. Guest intent isn't durable host echo, finite disconnected tests remain separate | R/S schedule persistence, M28B retained exact races, panel forms; O native notification/device acknowledgement |
| Settings General: theme, display name, TMDB key, appearance/performance | R-163, R-220/221, R-264 | `SettingsView`, `ThemeControl`, backend `set_display_name`, same-root bootstrap and local preferences | Performance choices affect decorative rendering/optional call stats only, never requested movie quality; no fake links to provider accounts. Local persistence in foreground | S typed state/error and settings/appearance tests; O dark/light and actual compositor timing |
| Settings Network and Call: Tailscale open/read, inventory, mic/camera preferences, ducking | R-020, R-041, R-241/257 | `SettingsView`, `mediaDevices`, `useRoomCall` device owner, `set_call_ducking` | Enumerating doesn't capture. Explicit sending controls own media; video and voice availability distinct; no route reactivation during Privacy | R/S headset/camera synthetic and native ducking tests; O device switching |
| Settings Storage/Privacy/Diagnostics: cache/read-only policy, debug, credits/version | R-012, R-034, R-161/163/164 | `SettingsView` displays actual state; alt+D to DebugHud and owner retention decisions | Cache used/bulk cleanup are not the same; no hidden cache action. Local telemetry/metadata only, some advanced state is read-only | T/S Settings contracts, actual scoped cache runtime tests; O packaged metadata |
| Settings Services/Browser: official page chooser, preferred/overrides, status/listener/code, install/QR, unlink | R-226–229, R-244–247 | `SettingsView`, `CompanionSettings`, `browser_preferences`, `companion_*` wrappers + native permitted surface | Setup ≠ live pair/playback. Explicit user operation only, capability-limited and platform constraints preserved, real refusals surface | R/S worker/native companion fixtures; O Chrome/Edge actual profiles, Safari build/device |
| Browser companion popup: Pair, Use This Tab, Send Update, Choose Other, Retry, Unlink | R-227/229, R-252/253, R-263 | `popup.js` → `runtime.sendMessage` exact worker handler in `extension/core/companion.js`, provider permission only on click | Reports success only with accepted worker reply, unlink cannot fake Off on rejection, tab change never inherited. Optional deployment/real authorization separate | S real popup script in isolated DOM fixture, worker suite; O installed extension/Safari/window lifecycle |
| Settings Phone: start/stop, private link/code QR copy, enable/grant/revoke; bundled phone pair, theme, play/pause/seek, read, chat/react, list, schedule, refresh/retry/unpair | R-215, R-242/243 | `MobileCompanionSettings`, `mobile_*` → private HTTP `MobileAction` on exact paired device/room + bundled signed-in view state | No media playback or capture on phone. Host/grant state determines transport enabled; acknowledgement names actual accepted/failed request; expiry and revoke respected | R/S real local HTTP/phone-authority plus bundled JS harness; O real device, tailnet, QR and mobile browser |

## Native registrations without a production literal

Of 187 registrations, eight lack a static direct call after the generator
resolves the real direct/manual conditional command at
`src/backend/appRuntime.ts` (both its branches are alive).

- The five legacy desktop provider-chooser commands remain present as
  compatibility, with detached renderer fixture references. Their underlying
  native state/methods are also used by the legitimate companion lifecycle;
  do not infer that provider pairing or content confirmation code is
  unreachable. No ordinary production desktop route is sold through them.
- The three narrow scheduling commands `create_schedule`,
  `update_schedule_media` and `update_schedule_preload` retain registered
  compatibility and native test coverage. Normal desktop creation uses
  `create_and_broadcast_schedule`; its runtime reuses local creation.
  Current schedule updates and peer handling retain storage mutations.
  Do not delete native compatibility or storage based on absent direct JSX.

## Deliberately open evidence

- Installed UI, dialogs, focus and user-touch targets for every conditional
  control have not been traversed here. This includes actual browser
  companion, Safari, authorization dialogs, releases, provider logins,
  hardware calls/remote, sleep/reconnect and the movie-only floating
  macOS PiP window. Arbitrary integrated websites and paid provider
  in-app playback remain unsupported, not “failed demo buttons.”
- Static inventory may include callback props that are not rendered in all
  contexts or routes whose platform cannot run. Every unavailable path
  requires a physical matrix item, not deletion based on string absence.
- A successful local schedule write or acknowledged private message does not
  imply partner reachability, a provider's playback entitlement, or a signed
  release verdict. Existing actual confirmation mechanisms were retained.
