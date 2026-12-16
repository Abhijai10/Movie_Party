# M29A — Browser Security, Real Browser Matrix and Safari Acceptance

Date: 2026-12-17 (IST). Branch `main`. Base: `c0033b03a0740b8ec0d5ec4b1590a104f37c1201`
(local `main`, ahead of `origin/main`; M27A publishing to remote main is still
blocked on missing GitHub credentials). No new branch, force-push or history
rewrite. Uncommitted M28A experiment files that predated this batch were left
untouched.

This batch closed no physical acceptance row. It fixed destination-policy and
approval-invalidation gaps, hardened the CDP startup path behind MP-084,
labelled the unsupported HLS cases in the UI, fixed one Safari sandbox
entitlement, and recorded every remaining owner blocker.

## 1. Generic source security

### Policy implemented

New shared policy in `src-tauri/src/providers/destination.rs`, used by both
`providers/generic_source.rs` (shareable address) and `providers/sync.rs`
(pasted generic link / provider link host checks):

- IPv4 refusals: `0.0.0.0/8` this-network, loopback, RFC1918 private,
  link-local `169.254/16`, CGNAT/Tailscale `100.64.0.0/10`, multicast
  `224.0.0.0/4`, broadcast, documentation ranges, IETF protocol assignments
  `192.0.0.0/24`, 6to4 relay `192.88.99.0/24`, benchmarking `198.18.0.0/15`
  and reserved `240.0.0.0/4`.
- IPv6 refusals: unspecified, loopback, unique-local `fc00::/7`, link-local
  `fe80::/10`, site-local `fec0::/10`, multicast `ff00::/8`, documentation
  `2001:db8::/32` and `3fff::/20`, benchmarking `2001:2::/48`, discard
  `100::/64`, Teredo `2001::/32`, ORCHID `2001:10::/28` and `2001:20::/28`,
  local-use NAT64 `64:ff9b:1::/48`.
- IPv4-embedded IPv6 is judged by the carried IPv4 address: IPv4-mapped
  (`::ffff:a.b.c.d`), IPv4-compatible (`::a.b.c.d`), well-known NAT64
  `64:ff9b::/96` and 6to4 `2002::/16`; mapped/NAT64/6to4 addresses carrying a
  private/CGNAT/loopback IPv4 are refused.
- Unusual host forms are normalised through `url::Host` and `IpAddr`
  (`127.1`, `2130706433`, bracketed IPv6, trailing dots); domestic/local names
  (`localhost`, `*.localhost`, `*.local`, `*.internal`, `*.lan`,
  `*.home.arpa`), single-label names and malformed labels are refused.
- Shareable addresses (`SafeDestination::shareable_address`) refuse query
  strings, fragments, userinfo, non-public hosts and credential/session-like
  path segments (`token`, `session`, `auth`, `oauth`, `login`, `password`,
  `secret`, `signature`, `key`, `apikey`, `credential`, `invite`, `reset`,
  `verify`, `expires`, …) in addition to the existing opaque-segment check.
  Only scheme/host/port and a path digest ever reach the descriptor.
- Remotely suggested destinations (`open_shared_guest_page`) additionally
  resolve the hostname with the system resolver and require at least one
  resolved address with **every** address public; unresolved or any non-public
  result is refused before navigation. Explicit local opens
  (`open_generic_source_locally`) remain allowed for loopback/private test
  fixtures, and user-operated browser navigation is not blocked.

### Redirects, navigation changes and stale approvals

- `GenericSourceLifecycle` now records the published `(destination,
  fingerprint)` and the approved destination/fingerprint. A same-generation
  descriptor with a changed destination or media fingerprint is rejected with
  `StaleGeneration` and withdraws approval; a generation bump clears both
  approvals. Observing a guest document at a different destination withdraws
  approval (`ContentMismatch`), resets to `Offered`, and makes `authorize`
  fail. Stale approvals therefore cannot drive a changed or redirected page.
- After a shared guest page opens, the runtime re-probes the actual document
  URL and compares its destination through the lifecycle above; a redirect to
  another destination invalidates approval rather than silently following it.

### Layered protection and stated limits

This is not a comprehensive network egress firewall. The layers are: literal
IP/host policy, DNS all-address verification at approval, final-URL destination
re-validation, isolated throwaway/managed browser profiles, no user cookies or
credentials transmitted, and no query/fragment/sensitive-path sharing. A single
DNS lookup can still race rebinding and subresources of a loaded page are not
IP-filtered by Movie Party; those residual risks are stated rather than
claimed solved. Protected-provider companion tabs remain limited to the
explicit provider host list, reset when the tab URL is no longer a provider
page, and the extension never runs on arbitrary generic sites; no replacement
player is injected into provider pages.

### Regressions added

- `providers::generic_source::tests::m29a_shareable_address_refuses_cgnat_multicast_reserved_and_mapped_ipv6`
- `providers::generic_source::tests::m29a_shareable_address_refuses_credential_bearing_path_segments`
- `providers::generic_source::tests::m29a_remote_destination_verification_checks_every_resolved_address`
- `providers::generic_source::tests::m29a_changed_destination_or_fingerprint_invalidates_approval`
- `providers::generic_source::tests::m29a_guest_navigation_to_another_destination_withdraws_approval`
- `providers::sync::tests::m29a_generic_link_refuses_cgnat_multicast_reserved_and_mapped_ipv6`

Checks run on this change: `cargo test --lib --offline generic_source` → 39
passed, 0 failed; `providers::sync::tests::f46` → 5 passed; `m29a` sync test →
1 passed; `app_runtime` → 388 passed; `npx vitest run extension/` → 7 files,
48 passed.

## 2. MP-084 — real ten-scenario browser matrix

`cargo test --lib generic_browser_matrix -- --list` selects exactly 10
scenarios (selection count only, not execution). `.github/workflows/ci.yml`
is still manual-only and its browser-matrix step requires Chrome, exactly 10
selected scenarios and a summary matching `test result: ok. 10 passed; 0
failed`.

**Execution status: BLOCKED.** No matrix scenario ran in this batch:

- The project's hard rule forbids launching Chrome/Edge/Chromium or the
  packaged app on the owner's Mac (Keychain prompt risk), so local execution
  was not attempted.
- Workflow dispatch could not run: `GITHUB_TOKEN` is not set and earlier push
  attempts in this session were refused for missing credentials; local `main`
  remains ahead of `origin/main`, so M27A has not yet published main to the
  GitHub runner either.

### Hardening applied for the prior Page.navigate/EAGAIN failure

- `providers/chrome/mod.rs`: CDP socket read deadline raised from 5 s to 20 s
  (the prior failure was a 5 s macOS `WouldBlock`/EAGAIN waiting for the first
  `Page.navigate` reply); WebSocket reader now handles fragmented text frames,
  answers Ping with a masked Pong and bounds frame size.
- `providers/generic_browser_matrix.rs`: launch waits for a real page target
  with a debugger URL, detects early child exit and kills/reaps a timed-out
  child; `page()` verifies CDP responsiveness with `Runtime.evaluate("1")`
  before handing the session out; `open()` retries once on a failed
  navigation.
- Unit test `providers::chrome::tests::cdp_ws_reader_handles_fragmented_text_and_answers_ping`
  passed using a synthetic loopback socket (no browser launched).

### Exact owner commands to close MP-084

After credentials are available and main is pushed:

```bash
git push origin main
gh workflow run ci.yml --ref main
gh run list --workflow=ci.yml --branch main --limit 1
gh run view <run-id> --log      # or: gh run watch <run-id>
```

Record the run's head SHA (must equal `git rev-parse origin/main`), run ID,
job URL, the executed scenario count (must be 10) and the summary
`test result: ok. 10 passed; 0 failed`. If the job is accessed from the GitHub
web UI instead, open Actions › CI › Run workflow on `main` and capture the same
fields. MP-084 stays OPEN until that real run is observed.

## 3. HLS — MP-085 and MP-086

Evaluation of the four cases (no dependency installed):

| Case | Behaviour | Evidence / status |
|---|---|---|
| Third-party page that already supplies its own player | Movie Party probes/drives the existing `<video>` element and never injects a replacement player; if the page's own player works (page-loaded hls.js or native HLS), automation can follow its capabilities | Code path only (`providers/generic.rs`, extension/provider host allowlist); not live-validated this batch (browser blocked) |
| Direct authorized HLS URL | Classified by `website_support` from media path/`hlsNative`; on Chromium without native HLS → `HlsUnsupported`, not automatable, labeled manual; on Safari native HLS → `NativeHls` | Unit classification asserts in `providers/generic_source.rs`; no live browser run |
| Native Safari HLS | Modelled as `NativeHls` via Safari's native `<video>` HLS support; no library needed | MP-086 remains OPEN: Safari app not built/loaded here |
| Chromium without native HLS | Explicitly unsupported; `HlsUnsupported` + manual fallback; no universal HLS claim | UI now shows the limitation; no live validation |

UI labelling added because `WebsiteSupport` was classified server-side but not
shown on screen: `src/providers/genericMediaLabel.ts` (`websiteSupportLabel`),
rendered in `GenericMediaChooser.tsx` and `GenericSourcePanel.tsx`, and the
misleading `CreatePartyView.tsx` copy ("HLS (.m3u8) and MP4 preferred") was
replaced with the browser-specific statement. Contract test:
`src/views/providerUiContracts.test.ts` — 19 passed; `npx tsc --noEmit` clean.

Dependency decision: **no HLS library installed.** If the owner later approves
automatic HLS on app-controlled Chromium pages, the candidate recorded in
MP-085 is `hls.js` (Apache-2.0, ~0.5 MB minified / ~130 kB gzip). Approval
requirements: pin version + integrity in the lockfile, update
`docs/LICENCE_NOTICES.md`, keep the page CSP self-only and inject only into
app-controlled authorized generic media pages (never protected-provider
sites), add unit/contract tests and a real matrix scenario, and review update
cadence for CVEs. Unsupported cases remain explicitly labeled until then.

## 4. Safari

Audited: `scripts/make-safari-extension.sh`, `safari/MoviePartyApp.swift`,
`safari/SafariWebExtensionHandler.swift`, `safari/MovieParty.entitlements`,
`extension/manifest.json` and the shared extension core.

- Bundle/identifier alignment: desktop `app.movieparty.desktop` (Tauri
  identifier), Safari app `app.movieparty.safari`, extension
  `app.movieparty.safari.Extension`; handler reads
  `~/Library/Application Support/app.movieparty.desktop/companion-endpoint.json`
  written by the desktop app's local data dir and relays length-prefixed
  frames over loopback `127.0.0.1`, matching `companion::encode_frame`.
- Manifest: opt-in MV3 with `activeTab`, `scripting`, `storage`,
  `nativeMessaging`, `alarms` and only the five provider host families; no
  generic-site host permission and no replacement player injection.
- `scripts/make-safari-extension.sh --dry-run` → inputs ok, exit 0 (it prints
  the converter/copy/xcodebuild commands and builds nothing; dry-run does not
  establish extension loading).
- Fix applied: the containing app is sandboxed, but the handler reads the
  desktop app's Application Support endpoint file outside its container.
  `safari/MovieParty.entitlements` now adds the narrow read-only
  `com.apple.security.temporary-exception.files.home-relative-path.read-only`
  entry for `/Library/Application Support/app.movieparty.desktop/` (no writes,
  no other home paths).

**Build/enablement/playback status: BLOCKED — not built or verified.** This
machine has Command Line Tools only (`xcode-select -p` →
`/Library/Developer/CommandLineTools`; `xcodebuild -version` reports it
requires Xcode; `xcrun --find safari-web-extension-converter` → utility not
found). A Swift typecheck or dry-run is not evidence of loading.

### Exact owner build and enablement steps

1. Install full Xcode and select it:
   `sudo xcode-select -s /Applications/Xcode.app/Contents/Developer`
2. From the repository root: `bash scripts/make-safari-extension.sh`
   (for distribution, open the generated project in Xcode and select the
   owner's signing team before archiving).
3. Launch the built containing app once (from Xcode or the Release output),
   then open Safari › Settings › Extensions, enable **Movie Party Companion**
   and allow the provider sites it requests.
4. Open a signed-in provider tab, pair using the Movie Party companion flow,
   and verify: native messaging pairing, play/pause/seek on the provider page,
   manual/automatic toggle, and Safari native HLS on an authorized page (no
   DRM/account restriction bypass). Record results under PV-H/MP-086.

## 5. Providers

Architecture preserved: each participant signs in separately in their own
managed browser profile; `provider_profile_path(root, provider_id)` isolates
profiles by provider id (`youtube`, `netflix`, `prime`, `jiohotstar`) on each
device, with no cookie/credential/session sharing between peers. Companion
mode uses each participant's own already-signed-in tab and only the provider
host allowlist. Provider commands act on the existing visible `<video>` with
bounded play/pause/seek, require both host and guest observation reports to
settle an operation (`providers/playback.rs`), enforce fail-closed
`GESTURE_REQUIRED`/`REJECTED` outcomes, and the host-only `manual_sync` switch
stops provider commands and propagates to the guest (manual ↔ automatic
synchronization tests in `app_runtime/provider_playback.rs`). No ad skipping,
DRM removal, entitlement bypass or credential automation is implemented.

| Provider | Adapter / automated coverage | Play | Pause | Seek | Buffering | Command settlement | Manual↔auto sync | Live status |
|---|---|---|---|---|---|---|---|---|
| YouTube | `providers/youtube` (`YoutubeAdapter` + existing player driver), unit tests | code path; historical Y1 live check 2026-10-26 | same | same | probe/settlement code; not live-validated in M29A | `playback.rs` both-reports-required; unit tested | host-only `manual_sync`; unit tested | historical single-device Y1 only; **not re-validated in M29A** (browser/credentials blocked) |
| Netflix | `providers/netflix` (`NetflixAdapter` + `GenericProviderAdapter`), localhost fixture/unit coverage | code path only | code path only | code path only | code path only | unit tested, not live | unit tested, not live | **BLOCKED** — never loaded a real page; needs owner sign-in, no DRM bypass |
| Prime Video | `providers/prime` (`PrimeAdapter`), localhost fixture/unit coverage | code path only | code path only | code path only | code path only | unit tested, not live | unit tested, not live | **BLOCKED** — no live evidence; owner account validation needed |
| JioHotstar | `providers/hotstar` (`HotstarAdapter`, provider id `jiohotstar`), localhost fixture/unit coverage | code path only | code path only | code path only | code path only | unit tested, not live | unit tested, not live | **BLOCKED** — no live evidence; owner account validation needed |
| Compatible generic sites | `providers/generic` + managed Chrome page flow | local/unit and matrix (matrix unexecuted) | same | same | same | unit tested | available when capabilities permit; HLS/manual limits above | **NOT LIVE-VALIDATED**; not universal |

Owner validation procedure for provider rows: on each participant machine open
the provider in its own managed profile, confirm distinct accounts, play the
same title, then verify play, pause, seek, buffering indication, command
settlement, and toggling manual → automatic synchronization; record dated OS,
app version, page and outcome in `docs/tracking/PHYSICAL_VALIDATION_MATRIX.md`.
No provider row is closed by this batch.

## Remaining owner blockers

- GitHub push/dispatch: credentials unavailable; main not yet pushed; MP-084
  CI dispatch pending exact command above.
- Real browser matrix execution (ten scenarios) and real browser/UI visual
  checks: blocked by project no-browser/Keychain rule on this Mac.
- Safari full Xcode build, extension enablement, native messaging and live
  playback: blocked by missing Xcode and signing team.
- Provider live validation for Netflix, Prime Video, JioHotstar (and re-check
  of YouTube/two-device sync): needs owner accounts and two-device run.
- HLS library dependency decision: owner approval required; none installed.
- Physical two-device acceptance rows remain separate and open.
