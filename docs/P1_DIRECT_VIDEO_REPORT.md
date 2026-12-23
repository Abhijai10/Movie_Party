# P1 (#11) — Direct video in the native Cinema

> Historical P1 measurements below describe the original curl-per-range implementation. See [M37A direct streaming and current limits](M37A_DIRECT_STREAMING_REPORT.md).

## Scope and result

This milestone adds **Paste video link** for permitted progressive MP4 resources
served by ordinary public HTTP/HTTPS. Both participants use independently
authorized URLs for the same asset, the native libmpv Cinema used for local
movies, and the existing room coordinator. It does not launch a browser,
start a second scheduler, or send the host's source through the local-movie
transfer pipeline. No account, cookies or access headers are imported.

| Original P1 requirement | Implemented, checked, or still unavailable |
|---|---|
| **1. Parsed and probed source classification** | The input uses the URL parser, destination policy, response MIME, bounded byte ranges and an MP4 signature check; an extension is neither needed nor sufficient. Websites, known YouTube and subscription-provider pages, invalid inputs, HLS/DASH and nonseekable/unstable sources have explicit refusal paths. Ordinary HTTPS validation, all-address public policy, a pinned vetted destination per hop, bounded manual redirects, no HTTPS downgrade, no URL user-info, no fragment, and HTTPS-only query-bearing inputs are enforced before use. |
| **2. One native engine and controls** | A typed independent source becomes a read-only libmpv byte callback with a fixed internal URI. It is not a local movie path or transfer manifest. Real decode produces a paused preview frame and validates measured seekability/duration before a room may advertise readiness. Checked play/pause, position, exact seek/resume, rate, real 240p height, audio-track enumeration, volume and EOF. The adapter projects actual cache/buffering state; sustained mid-film starvation over an internet origin was not measured. Embedded subtitle selection and call ducking use the existing native path; remote-subtitle content and rendered phone/Safari surfaces were not separately exercised for P1. |
| **3. Room and identity** | QUIC uses a versioned redacted descriptor and requires a compatible fingerprint, exact byte length and independently measured duration within 150 ms before accepting readiness. Independent origins use their own immutable HTTP representation; strong ETags are per origin and never shared. Missing or mismatched readiness cannot authorize playback/seek. Verified real two-runtime play, pause, seek, reconnect keeping the same room and decoder, and the absence of cache/manifest/transfer. |
| **4. UX and privacy** | One explicit Link action, progress, a domain-only safe title after resolution, typed errors, direct Ready/Preview gates, and a local replacement-link form. A bad/expired replacement does not discard a still-ready decoder. Continue Watching stores position, duration and content ID, never a URL; it requires a fresh verified link and seek before publishing the room. Ghost, Privacy, call, chat, reactions, membership and control authority still use the original room. Directed call signaling and concurrent chat were exercised with real playback, not physical call capture. |
| **5. Real-media evidence** | Owned macOS tests use real libmpv and two local QUIC runtimes, disposable range origins and no installed application/browser. Cases below cover supported behavior and verify refusal of unavailable modes. No Windows runtime, device/Safari release sign-off, arbitrary third-party website player, or subscription integration was attempted. |

## Deliberate bounds

- Allowed v1 is a single seekable MP4, finite known size at most 32 GiB and
  duration at most 24 hours, with a strong HTTP ETag and consistent 206 byte
  ranges. An HTTP 200 that ignores ranges is not a seekable room source.
  Non-seekable and live sources, HLS playlists and DASH manifests are
  **unavailable**, even if mpv alone could decode them: this route cannot
  enforce the policy on arbitrary subordinate segments, init resources or
  keys, so none are handed to the player. HTML is not playback. Content
  requiring browser-origin credentials, account access or content protection
  is not sought or unlocked.
- The cross-origin fingerprint uses five bounded 64 KiB first/quarter/middle/
  three-quarter/end windows, exact length, and independently decoded duration.
  This is byte/timeline compatibility evidence, not a whole-file proof.
  A different encoding of the same title is not necessarily equivalent,
  and sparse differences outside the windows are not proven absent.
  The strong HTTP validator binds later reads to the selected representation
  at each origin.
- The fetcher uses OS curl with redirects disabled, pinned DNS, verified TLS,
  proxy/config/profile inputs disabled, bounded headers/bodies, and the raw URL
  passed only through a private child stdin pipe. No origin URL, path, ETag,
  headers or query parameters appear on QUIC or in app snapshots/logs;
  an approved display uses the domain only. After opening, subsequent range
  redirects or validator changes are treated as a replacement. Caps: two
  probes, up to three initial redirects, 3 s connect / 7 s per HTTP operation,
  one transient range retry, 1 MiB reads/4 MiB source cache, and 16 MiB forward /
  8 MiB backward decoder cache. OS DNS completion and already-running curl are
  not instant-cancel; stale room and player owners cannot publish.
- No listener or general-purpose proxy is opened. The decoder receives one
  fixed file-like protocol; MOV/MP4 demuxing is forced with external references,
  native network protocols and autoload disabled. The iframe, local transfer,
  provider, and explicitly chosen legacy website mechanisms remain separate.
  There is no website fallback from Paste video link.
  References: [libmpv callback ABI](https://github.com/mpv-player/mpv/blob/master/include/mpv/stream_cb.h),
  [mpv demuxer options](https://mpv.io/manual/stable/#demuxer) and
  [curl command options](https://curl.se/docs/manpage.html).

## Exact verification

- Apple Silicon Mac / T7, macOS 27.2.1, Rust 1.98.0: formatting and
  strict all-target/all-feature Clippy passed. The exact offline serialized
  workspace test was **1,568 passed, 0 failed, 16 ignored**.
  It used the staged libmpv runtime and the previously generated owned
  640×480, 12-second clip. Ignored and platform-only cases are not passes.
- Focused P1: **5 passed, 0 failed, 0 ignored**. Controlled macOS native
  decoder preroll: **448 ms** after metadata probing, with
  one synthetic 503 and two 100 ms owned-origin delays. The authenticated
  playback/sync pair was exercised with the 640×480 fixture. Network transfer
  metrics do not imply external streaming compatibility.
- Node 26.7.0 / pnpm 11.10.0: frozen offline install, strict ESLint, 863 tests
  across 76 suites, TypeScript and production Vite build passed. Unchanged
  workflow budgets passed: JS 778,162/778,240 B; CSS 157,445/163,840 B;
  largest budgeted asset 40,404/131,072 B. The same Safari 13
  and Windows Chrome 105 build targets were preserved. Shared link-form
  wiring and removing duplicate website status/copy kept the budget unchanged.
- Initially, the bundled macOS libmpv had no ytdl property; the final code
  disables it where present. A long local fixture exposed the Darwin
  acceptor's inherited nonblocking socket flag; the test origin now sends
  bounded blocking responses and the decoder records exhausted range errors
  rather than retrying indefinitely. Five earlier frontend source-shape
  assertions now verify the same explicit result through the shared form and
  single runtime status instead of duplicated JSX; 3 direct-link wiring tests
  were added.

### Fixture coverage and remaining gates

- **p1_bounded_detection_accepts_extensionless_valid_media_and_normal_redirect**:
  owned HTTP 206 MP4, extensionless route, normal relative redirect, expired
  link, HTML, invalid media, wrong MIME, no-range media, HLS and DASH refusal;
  no nested dereference. Destination rejection was static, not requests to
  prohibited destinations.
- **p1_real_mpv_prepares_and_seeks_without_a_browser_or_origin_url**: real
  320×240 H.264/AAC through a delayed owned origin with one recovered 503,
  native paused frame, guarded byte transport, exact resume seek, speed,
  volume, real audio tracks and EOF. The decoder preroll timing below starts
  after the bounded metadata probe, not at an internet cold start.
- **p1_real_party_independent_origins_ready_play_pause_seek_chat_call_and_rejoin**:
  two real runtimes and HTTP origins with different validators, wrong media/
  timeline readiness refusal, host play/pause/seek, chat and call signaling,
  guest reconnect keeping the decoder/generation, expired replacement retaining
  the old decoder, and an explicit Leave/Create switch to a local-file room. A
  room's source kind is not swapped mid-party.
- **p1_resume_identifies_the_video_without_retaining_any_url** and
  **p1_static_policy_distinguishes_routes_without_contacting_them** verify
  storage and static policy. Frontend assertions verify UI wiring; no
  installed browser or packaged user app was opened. No provider account,
  personal browser profile, physical peer/camera/microphone, Windows runtime,
  or hosted workflow was exercised.
- The ordinary clean-checkout workflow explicitly excludes the two native P1
  tests without libmpv. The macOS release verification is configured to run
  both with the staged decoder and assert all five P1 tests actually ran.
  These workflow edits are local. No hosted result is claimed.

No remote change or release packaging. The owner will push the local Movie
Party commits after reviewing the full queue. P2 (#12) was not started.
