# M18A — the generic website workflow, finished

Completed 2026-12-12 on `integration/m0a-baseline`. This batch closes the M6B
gap: M6B stopped at a plan, so a `GENERIC_LINK` room could discover its own
player but never negotiated the source with the other participant. M6A's
discovery, capability checks and provider-ID-independent dispatch are unchanged.

## What was missing

1. No host-to-guest source message existed. `ProviderSelection` is built from
   `parse_content(provider, url)`, which only knows YouTube, Netflix, Prime and
   JioHotstar, so a generic room had nothing to publish and the guest had
   nothing to compare.
2. Nothing tied a command to the media element it was measured against, so a
   replaced element, a reload or an advertisement swap left stale commands able
   to target the new element.
3. There was no compatibility vocabulary at all: a page with no stable
   identifier, a different film and a live stream were all "not ready".

## What was built

### A versioned descriptor (`src-tauri/src/providers/generic_source.rs`)

`GenericSourceDescriptor` (version 1, `GENERIC_SOURCE_VERSION`) carries the room
id, a safe destination, a generation, an optional fingerprint, the title, the
reported duration, liveness, the host's measured capabilities and a manual-sync
flag. `validate` refuses another version, another room and a non-web destination.

Safety is structural, not a filter: `SafeDestination` keeps scheme, host, port
and a **digest of the path**, and drops the query string and fragment where
signed media URLs and tokens live. Media identity is a SHA-256 digest over the
canonical URL and the media pathname, so two sessions of the same film share a
fingerprint while their signed URLs differ. A test asserts a descriptor built
from `...?token=secret-signed-url` contains neither the token, the word cookie,
nor the media URL.

### Compatibility and readiness

`negotiate(host, guest)` returns one of exactly six states — `Verified`,
`MetadataMatchNeedsConfirmation`, `Mismatch`, `LiveUnseekable`,
`MissingPlayer`, `UnsupportedControl` — plus a timeline verdict and, only when
everything lines up, `AutomaticControl`. The rules, in order and pinned by
tests:

- duration never establishes identity; it is compared last and only to describe
  the timeline;
- two known different fingerprints are `Mismatch`, and `confirm()` refuses with
  `MP-GEN-008`, so a different movie cannot be clicked into readiness;
- identical durations with no identifier are a metadata match that needs an
  explicit confirmation, and confirming earns **limited** mode, never full
  automation;
- a verified pair whose durations differ by more than two seconds keeps its
  identity but drops to the labeled limited mode.

### Lifecycle and generations

`GenericSourceLifecycle` is the guest's state machine: `Idle → Offered →
Opened → Comparing → NeedsConfirmation / Ready / Limited / Mismatch /
Unavailable`. Every command passes `authorize(generation)`; a stale generation
is refused (`MP-GEN-005`). Replacement media, navigation, an advertisement
swap, temporary media loss and permission revocation each have their own
transition and test; a new generation always invalidates the guest's approval,
and navigation sends it back to the offer.

### Transport

Two control messages were added to the existing authenticated QUIC channel:
`GenericSourceGet` (228) and `GenericSourceSnapshot` (229). The descriptor is
stored in the same `ProviderRoomAuthority` that already holds room-scoped
provider state, so it cannot outlive its room. A peer that predates these
messages asks nothing and is never sent one; its requests fail as an unknown
type rather than a silent mismatch.

The guest polls it beside the existing provider-selection poll in
`provider_room.rs`. `receive_generic_source`, `approve_generic_source`,
`confirm_generic_source` and `publish_generic_source` are the runtime entry
points, exposed as Tauri commands and as `approve_generic_source`,
`confirm_generic_source`, `publish_generic_source` in `src/backend/appRuntime.ts`.

### UI

`src/providers/GenericSourcePanel.tsx`, mounted in the lobby, is the guest's
panel: it names the host's origin, states the verdict in one honest sentence
(with the evidence: fingerprint, minutes, live), offers exactly one action per
phase, and shows no confirmation button at all for a known mismatch. The host
sees the same descriptor it published, its generation and whether the room runs
in limited mode.

## HLS and websites

`website_support()` classifies a probe as `DirectMedia`, `NativeHls`,
`HlsUnsupported` or `PlayerUnsupported` from what *this* browser answered:
`canPlayType('application/vnd.apple.mpegurl')` and
`HTMLMediaElement.error.code === 4`. No script library was added. Chrome does
not play HLS natively, so on Chromium an HLS page is reported as
`HlsUnsupported` with the limitation line "this browser cannot play HLS without
a script library Movie Party does not bundle" and `automatable() == false`.
Safari's native HLS path is represented (`NativeHls`), but **was not verified on
a Safari build in this batch** — no Safari build exists (see the compatibility
matrix). Universal website support remains explicitly out of scope: a canvas
player, a closed shadow root, DRM and a source the browser refuses are all
reported as limitations, never as success.

**Approval request, not taken:** bundling a script HLS player (for example
`hls.js`, ~500 KB) would make Chromium HLS pages playable. It is a new
dependency, so it was not added; the request is recorded here and in the issue
register.

## Tests

| Area | Evidence |
|---|---|
| Descriptor, redaction, compatibility, lifecycle | 26 unit tests in `providers::generic_source` |
| Two participants over real loopback QUIC | `src-tauri/tests/generic_source_negotiation.rs` — 4 tests passed: the guest fetches the descriptor, negotiates `Verified`, approves and authorizes; an empty room serves `None`; a different fingerprint is `Mismatch` and cannot be confirmed or authorized; identical durations without an identifier stay `NeedsConfirmation` |
| Ten-scenario browser matrix | `src-tauri/src/providers/generic_browser_matrix.rs` — implemented, **not run to green here** (below) |

### The browser matrix did not run in this environment

All ten scenarios (real video, multiple elements, replacement, cross-origin
frames, direct media, HLS, advertisement, live-like, navigation, unsupported
players) drive a real headless Chrome against a real local HTTP server with
range support, through the product's own adapter commands. In this sandboxed
run every scenario failed at the same point:

```
navigate: Io("Resource temporarily unavailable (os error 35)")
```

The CDP page socket's five-second read window expires against every launched
Chrome instance (Chrome starts, `DevToolsActivePort` appears, the page target
exists, then `Page.navigate` never answers). An earlier draft of this section
called that the macOS `O_NONBLOCK`-on-accepted-sockets behaviour recorded in
`.mlai/CONVENTIONS.md`. **That attribution was wrong and is withdrawn.**
`CdpPageSession::connect` sets `set_read_timeout(Some(Duration::from_secs(5)))`
(`src-tauri/src/providers/chrome/mod.rs:519`) and refuses anything but an
`HTTP/1.1 101` handshake (`:532`), so the session was established and the
websocket was live; macOS reports an *expired* receive timeout as the same
`EAGAIN`/os-35 the flake produced, five seconds later, not on the first read.
Established: the handshake completed, the command was written, Chrome sent
nothing back for the whole window. Not established: why. The scenarios are
marked `#[ignore]` with that reason so the suite stays truthful; run them with:

```
cd src-tauri && cargo test --lib generic_browser_matrix -- --ignored --test-threads=1
```

Nothing about the product's behaviour is claimed from them.

## Residual limitations

- R-10: the ten-scenario matrix is unrun in this environment (above).
- R-11: Safari native HLS is modelled, never exercised; there is no Safari build.
- R-12: Chromium HLS needs a bundled player library (approval requested).
- R-13: a guest that has no way to open the same URL is not navigated for it —
  the descriptor deliberately carries only an origin and a path digest, so the
  guest opens the page itself and then approves.
- Two-device physical verification was not performed; the loopback QUIC test is
  the transport evidence.

## Checks run on the final tree

Recorded in the batch commits; see `ISSUE_REGISTER.md` for MP-084..MP-086.

---

# M18A follow-up — the guest-approved opening, and the two open gaps

Follow-up batch on `integration/m0a-baseline`, 2026-12-12. No M18B report or
branch exists in this repository, so there was no M18B evidence to reuse; the
HLS findings come from M18A itself and their rows stay as they were (MP-085
decision, MP-086 unbuilt surface).

## What was wrong

The original M18A request says: "Allow the guest to explicitly approve opening
the page, discover its player and select a corresponding media element." The
implementation never did the first half. The descriptor carried an origin and a
path digest, `approve_open()` took no arguments, and the guest's panel told the
user to open the same movie themselves. A page whose address *could* safely be
shared still had to be found by hand (recorded as R-13).

## What changed

- **A shareable address, only when sharing it leaks nothing**
  (`src-tauri/src/providers/generic_source.rs`). `SafeDestination` now carries
  `shareable: Option<String>`: the page's own URL, present only when it has no
  query, no fragment, no inline credentials, a public host (never loopback,
  link-local, RFC1918, `.local` or `.internal`) and no opaque path segment —
  a UUID, hex id, signature or 9+ digit run. A signed media URL therefore
  offers no address at all.
- **Consent is typed and recorded.** `approve_open(&descriptor, OpenIntent)`
  replaces the argument-less version. `Shared` refuses with `MP-GEN-011` when
  there is no shareable address; `Local` covers a page the guest opened itself.
  The phase only reaches `Opened` through this call, and the runtime commits an
  approval only after the guest's managed browser actually opened the page: a
  browser that never opens leaves the guest at the offer with `PageNotOpened`.
- **A locally supplied address** — `open_generic_source_locally` validates an
  address on this device (loopback and private networks included, which is the
  point), drives the guest's browser to it, and stores nothing: no descriptor,
  no snapshot and no room message ever contains it. Credentials in an address
  are refused before anything is driven.
- **A peer cannot inject an address.** `validate()` re-parses a shareable
  address, requires the same origin and requires it to round-trip to itself, so
  a hostile descriptor cannot point a guest at another site.
- **The panel offers what the guest can actually do**
  (`src/providers/GenericSourcePanel.tsx`): the shared address is shown and one
  button opens it; when there is no shareable address the panel says why and
  offers the typed address or the page already open. Nothing runs on mount —
  every command sits behind a control the guest pressed. Player selection is
  untouched: the lobby's `GenericMediaChooser` already lets a guest pick its own
  element, and the negotiation compares the guest's selection.
- **`find_chrome` resolves bare names on `PATH`** (`providers/chrome/mod.rs`,
  MP-093). `Path::exists` is false for `google-chrome`, so a runner or Linux
  desktop with Chrome installed looked like "no browser".

## The ten browser scenarios

The launcher (`generic_browser_matrix.rs`) now takes `MP_MATRIX_CHROME=<path|name>`
and always launches headless with a throwaway profile and, on macOS,
`--use-mock-keychain` — a mock keychain means the process has nowhere to read or
store "Chrome Safe Storage", so no keychain prompt can appear and no personal
profile is involved.

`.github/workflows/ci.yml` gained a blocking step, "Generic website browser
matrix (10 scenarios)", which runs on the macOS runner (Chrome is preinstalled
there) and fails loudly if no browser is found:

```
cargo test --lib generic_browser_matrix -- --ignored --test-threads=1 --nocapture
```

**Status here: not run.** This Mac may not launch an installed Chrome (the
standing keychain rule), and no other Chromium exists on it — no Playwright or
Puppeteer cache, no headless shell, no Homebrew package. That is MP-084, and it
stays open as an environment limitation; the CI step is where the ten cases
execute. Nothing about their outcome is claimed from this machine.

## The native guest panel

QA previously saw only the web-build gate. The panel cannot be reached in this
repo's browser build at all (`src/main.tsx` renders the web-build gate without
`__TAURI_INTERNALS__`), and this machine has no Screen Recording grant, so the
evidence is at the command layer and in the panel's contract:

- runtime tests in `src-tauri/src/app_runtime.rs`: a guest is not approved for
  a page that cannot be shared (`MP-GEN-011`, phase stays `Offered`, no browser
  session created); an approval whose page never opened does not commit; a
  locally supplied address never appears in a snapshot or the lifecycle state,
  and `javascript:`/credential URLs are refused before anything is driven.
- panel contract tests (`src/providers/genericSourcePanelContracts.test.ts`):
  no effect on mount, both approvals name their address, the shared address is
  shown before consent, the unshareable case is explained, and the typed
  address is the only input the local command receives.
- IPC payload tests (`src/backend/genericSourceCommands.test.ts`): the approval
  carries the intent, and the local address goes only to
  `open_generic_source_locally`.

Not visually verified: no browser or window was rendered for this batch.

## Residual limitations

- R-10 (unchanged): the ten-scenario matrix does not run on this machine; it
  runs in CI. MP-084.
- R-12, R-11 (unchanged): HLS stays manual on Chromium (no library added,
  approval needed) and Safari native HLS stays unverified.
- R-13 is **closed** for any page whose address can be shared, and for any
  address the guest supplies itself.
- The two-device, physical verification is still not performed.

## Checks run on the final tree

Recorded in the batch commits below; exact SHAs are in the commit log for
`integration/m0a-baseline`.

---

# M18A acceptance follow-up — the two gates, audited

2026-12-12, `integration/m0a-baseline`. Code under test: `a13fb91` (CI guard)
with `21841d8` (Clippy). The recorded baseline for `cb7d4d7` (1,261 Rust library
tests, 664 frontend tests, four QUIC integration tests) was reused rather than
re-derived; this batch re-ran the library suite (1,266 passed, 15 ignored), the
frontend suite (664 passed) and the negotiation contract suite (4 passed) on the
new commits.

## Gate 1 — the strict Clippy findings

`cargo clippy --all-targets --all-features -- -D warnings` failed on the M18A
path with `unnecessary_map_or` (`app_runtime/provider_playback.rs`),
`nonminimal_bool` (`app_runtime.rs`, the invite-sender check) and thirteen
`needless_borrow` sites in `providers/generic_browser_matrix.rs`. Each is now
spelled as the lint asks — `is_none_or`, and `&token` where the adapter takes
`&str`. No `#[allow]`, no `-A` flag, no renamed lint, and no comparison operand
changed. The strict command is clean afterwards, as is `cargo fmt --check`.

Toolchain note: CI pins 1.98.0; this machine has 1.96.0. All three lints exist in
both, but the pin itself was not exercised here.

## Gate 2 — the ten scenarios

**Selected: ten of ten — and none of them executed.** Two libtest commands, both
of which run zero test bodies: `--list` compiles and enumerates the filter, and
`grep -c ': test$'` returns `10`; a plain run of the same filter reports
`0 passed; 0 failed; 10 ignored`, because all ten carry `#[ignore]` until a
browser is available. So the count proves the filter resolves to exactly the ten
`scenario_*` functions and nothing else — it is a selection count, not a test
result. No browser-backed execution of any scenario has happened here.

**Executed here: zero of ten. Blocked, not skipped.** The runner candidates and
why each is unavailable on this Mac:

| Runner | State |
|---|---|
| CI (`ci.yml`, macOS job) | Step present and gated on `runner.os == 'macOS'`; `GITHUB_TOKEN` is unset here, so it cannot be dispatched |
| Installed Chrome with `MP_MATRIX_CHROME` | Chrome is installed; the owner's standing rule forbids launching it on this Mac (it raises a macOS keychain prompt for its own item) |
| Built-in browser checker | Forbidden by the same rule |
| Docker (`docker info`) | No daemon — `dial unix /var/run/docker.sock: no such file or directory`; no local image, and no registry reachable to pull one |

The matrix was not run. Nothing in this section claims a scenario passes.

**Wiring alone is no longer a pass.** The step used to run the filtered
`--ignored` suite, which exits 0 when zero tests match, and would equally have
passed a run that executed none of them. It now fails when the selection is not
exactly ten (`::error title=Browser matrix selection drifted::`) and when the
summary is not `test result: ok. 10 passed; 0 failed`
(`::error title=Browser matrix did not run::`), with `set -o pipefail` so a
failing scenario is not swallowed by `tee`. Both branches were exercised locally
against the real filter and against both summary shapes; the file still parses as
YAML and keeps its step name, condition and job defaults.

Owner command, once a credential-free machine with Chrome is available:

```
cd src-tauri && MP_MATRIX_CHROME="/path/to/Chrome" \
  cargo test --lib generic_browser_matrix -- --ignored --test-threads=1 --nocapture
```

## Native guest flow

Still contract-level only. The Tauri window cannot be launched here for the same
keychain reason, so guest approval, local player selection and readiness
consensus were re-verified at the protocol level instead:
`src-tauri/tests/generic_source_negotiation.rs` — 4 tests, all passing on
`a13fb91` (the guest fetches the descriptor, negotiates `Verified`, approves and
authorizes; an empty room serves `None`; a different fingerprint is a `Mismatch`
that cannot be confirmed or authorized; equal durations without an identifier
stay `NeedsConfirmation`). The room panel's own wiring is pinned by the contract
tests listed above. That is not a rendered native guest panel; that check stays
blocked.

## Findings from auditing the ten scenarios (not changed, not run)

- `scenario_02` calls discovery straight after `open()`, which returns as soon as
  `Page.navigate` answers and does not wait for the document, while its siblings
  call `wait_ready`. A fast runner could discover zero elements. Left alone:
  changing it would alter what the test asserts and cannot be verified here.
- `scenario_04` builds its cross-origin frame page with
  `http://127.0.0.1:{server.other}/page/video` and then replaces the literal
  `127.0.0.1:0`, which never matches a real port — dead substitution. The page
  still resolves, to the second loopback server (a different port, therefore a
  different origin), so the scenario keeps its meaning.
- The fixture server answers a bounded request (`Range: bytes=0-1`) with the
  whole remainder of the file. Chrome's media stack asks open-ended first, so
  this is untested rather than known-bad.

## Checks run on the final tree

- `cargo test --lib` — 1266 passed, 0 failed, 15 ignored.
- `cargo test --test generic_source_negotiation` — 4 passed.
- `cargo clippy --all-targets --all-features -- -D warnings` — clean.
- `cargo fmt --check` — clean.
- `npx vitest run` — 664 passed (57 files).
- `npx tsc --noEmit`, `npx eslint . --max-warnings=0`, `npm run build` — clean.
- Not run: the ten browser scenarios (blocked above), the native window, the
  Windows job.
