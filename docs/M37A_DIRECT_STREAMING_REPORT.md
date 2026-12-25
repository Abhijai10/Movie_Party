# M37A — Efficient direct streaming and supported format expansion

## Scope and owner gate

This is Prompt 4 of the 11-entry sequential book (after the accepted Master,
M36A, M36B and M36C). The isolated T7 branch starts at
`1f53707588ddbff8976210683f4d72461fb7915b`; original main, installed apps,
Windows files/releases, provider accounts, hosted CI and deployments are
untouched. Engineering acceptance is local and subject to review; not a claim
that public release or all internet/provider/device combinations are ready.

## 1. Guarded native HTTP

The previous macOS path spawned OS curl for every 64 KiB sample and 1 MiB
range. Use the OS libcurl library (same platform TLS trust, no new downloaded
dependency) through a small typed C shim compiled with the already locked
`cc` dependency. Windows still uses the prior guarded curl executable route,
with the common DNS/retry and identity fixes. No native-Windows performance or
installer acceptance is claimed.

- Each source owns a single serialized easy handle/cache (one connection);
  a redirect/new vetted IP set/retry creates a fresh handle before transfer.
  All DNS addresses must pass the existing public-address policy. The selected
  IP is pinned in curl's resolver and an exact IP/port socket guard rejects
  every newly opened socket outside that pin before connection. HTTP/S only,
  native TLS peer/hostname checks on, no HTTPS downgrade, no redirect follow
  by curl, no proxies, netrc, cookies, auto-decode or credentials. Refuse
  inherited TLS-key-log/trust-override environments rather than changing
  application-wide environment variables. Initial redirects: three hops;
  subsequent range redirects or ETag/length changes require a new link.
- Public DNS runs in a bounded pool of at most two outstanding system lookup
  workers; callers wait at most three seconds and can cancel. An expired
  lookup has no client/connection authority. Resolve every new miss and on
  the one transient retry. Revalidate all addresses and retire the pool on a
  changed set. Literal addresses do not need DNS.
- Connect 3 s/HTTP 7 s, 32 KiB headers, at most 1 MiB requested range (206
  exact byte count), 512-byte classification-only prefix on HTTP 200. Do not
  drain redirect/error bodies for reuse. One serialized cache miss plus a
  four-block LRU bounds resident source bytes to 4 MiB, plus one bounded
  response. Block-aligned reads and rechecking the cache after taking
  the miss lock coalesce overlapping concurrent reads; no speculative
  unbounded read-ahead or task queue. A waiting read may cancel. The native
  progress callback terminates active transfers; Windows retains the bounded
  subprocess timeout. Existing decoder capacity remains 16 MiB forward /
  8 MiB backward. Cancellation also retires exact room creation/guest probe
  ownership; late preparation cannot publish into a changed room.
- The URL, origin hostname, query, strong HTTP ETag and raw HTTP errors are
  local-only, not sent as titles, metadata, diagnostics or room chat.
  Only the fixed `moviepartydirect://movie` read-only decoder URI is exposed;
  libmpv still uses a forced MOV/Matroska demuxer with external references,
  neighboring files, playlist scripts and network protocols disabled.

## 2. Media identity

Default room identities `direct-v1` (MP4) and `direct-v2` (WebM) are
**sampled compatibility**, not whole-file cryptographic verification: five
64 KiB windows plus exact length and independently decoded duration (within
150 ms), with a local strong ETag checked for every range. No complete upfront
download by default. Legacy sample identities/resume records still work.

Optional whole-file mode: if a trusted publisher supplies a SHA-256, append
`#sha256=<64 hexadecimal characters>` to the locally entered link. The fragment
is not sent to the origin. Do not trust an unverified digest supplied by the
origin itself. The explicit mode performs a sequential byte-range verification
before Ready, keeps the existing two-minute scan budget (M41E also bounds individual DNS/range waits by the remaining time), keeps
at most the same four blocks and one 32-byte digest per MiB (up to 1 MiB of
block digests). A later refetched block must match the verified block hash
before decoding, not just the HTTP validator. Exact SHA-256 uses `direct-v3`
(MP4) or `direct-v4` (WebM) and a new negotiated capability; older clients may
still join their existing sampled MP4/WebM rooms and receive the normal update
prompt for exact rooms. Guest exact verification takes the authenticated room
digest automatically and checks its own independently authorized origin; the
host URL is not shared. Incompatible data or timeline cannot vote Ready.

Two generated same-length MP4 files share exactly the same decoded 3,000 ms
timeline but differ in a byte outside all five windows, in a valid padding
atom. Default sampled compatibility matches as expected. Exact verification
rejects the difference, and later refetch after a deliberately changed
fixture block is refused even with the same HTTP validator; no unverified
bytes reach the decoder. Real two-peer exact QUIC/libmpv room checked a
different origin, refused incompatible SHA-256, and used the room digest
without retyping it.

## 3. Clear HLS / DASH capability decision (not delivered)

The existing safe decoder boundary is a *single finite seekable byte
representation* with one HTTP validator, known length, and a MOV/WebM demuxer
with all secondary URL protocols disabled. It has no HLS demuxer callback
routing, DASH MPD graph, segment timeline or per-segment authority. Allowing
mpv to open a manifest URL, enabling nested network access, spoofing ranges or
using a general proxy would violate that boundary. Even a clear HLS VOD may
use a master, variant/rendition, discontinuity, initialization segment, byte
range or alternate audio route; DASH has analogous representation, segment
template/list, period, timeline and init structures. Treating them as one
MP4/WebM asset or claiming readiness from the same URL/duration is unsafe.

Both clear on-demand HLS/DASH and live playlists therefore remain
**explicitly unsupported in the native direct route** (format refused from
bounded MIME/prefix; no variant/segment requests). No manifest-based claim of
live readiness or of protected access; no key handling, protected playback or
access-control circumvention. The UI provides actionable format/clear-file
guidance. HLS/DASH on a website's own authorized player is a separate provider
or explicitly manual website capability, not native adaptive support.

A separately reviewable future native design needs a strict finite clear-VOD
manifest parser, validated/re-pinned destinations and bounded redirects for
every variant, init/media/audio resource; bounded depth, segment count, bytes,
duration, retries and active work; rejection of live/unknown/DRM and unsupported
discontinuities/timelines before playback; an owned bounded decoder input and
independent-peer content/timeline readiness. No such parser/segment scheduler
exists in this branch, and no unsupported format is marked closed.

## 4. One Paste Link experience

The existing creation form classifies locally without contacting the address.
Direct/extensionless candidates still require real native MIME, byte, ETag,
codec, timeline and decoded preview checks. An eligible official YouTube
video can be explicitly confirmed using its existing official embed/preflight
route (no claim of live/protected compatibility). Public website candidates
offer a clearly manual external-playback room; an ambiguous URL can be checked
as a direct file or intentionally choose the manual route. A website or failed
direct check never silently changes room type or opens a browser. Private
links stay local and can be opened by the user themselves where appropriate.
Unsupported address/playlist choices explain the refusal and disable direct
creation. Existing explicit provider and local source paths remain.

The create view scrolls at compact desktop heights, and the optional
whole-file instruction expands rather than forcing a large form. Rendered
900×600 and 1280×800 Chromium fixture: 16 route/disabled/confirmation paths,
zero external requests or exceptions. This exercises the production React
view through an isolated recording IPC harness, not provider live playback.

## Regression discovered during verification

A native WebM seek initially published 1,250 ms before mpv's decoded frame
settled at 1,300 ms, failing the existing exact replay invariant despite an
unchanged operation count. The direct decoder now reports actual asynchronous
`seeking` status; the polling loop detects a direct projection overwritten by
intermediate command state even if the previous physical sample already had
the settled position. The replay test waits for the actual owned paused
decoder AND its matching published position before replay, then preserves the
original exact invariants. Real MP4/WebM two-peer cases passed at 1,266/1,300 ms,
respectively, with commit count unchanged at four after the three original
commits were delivered in reverse order. Physical seek tolerances remain
unchanged; no arbitrary sleep substituted for readiness.

## 5. Performance acceptance and final gates

### Measured on the owner's M2 Mac (8 GB, T7 SSD)

Both transports used one generated, high-detail, 640×360, 30 fps, 45-second
H.264/AAC source (45,529,677 B; actual 8.09 Mbps; SHA-256
`097d788cf8f95e42191ca86459ca9f54827b801d854c9f2afa1f605ffc635ca0`),
a loopback fixture with 12 ms request delay and 64 KiB per 20 ms (~26 Mbps),
six repeated/varied seeks and a continuous 32-second decoded playback.
No real account URL, commercial content, remote service or owner microphone
was used. These are local observations, not WAN or all-platform benchmarks.

| Measure | Prior per-range process | Persistent macOS |
| --- | ---: | ---: |
| HTTP requests | 58 | 64 |
| TCP connections | 58 | 2 |
| curl child processes | 58 | 0 |
| Origin bytes | 54,686,874 | 60,978,330 |
| Initial probe | 202 ms | 4,056 ms |
| First decoded frame | 7,519 ms | 9,397 ms |
| Post-probe first frame | 7,317 ms | 5,341 ms |
| Six seek samples (ms) | 168, 505, 516, 485, 547, 484 | 1307, 897, 941, 1325, 891, 1351 |
| Nearest-rank seek p95 | 547 ms | 1,351 ms |
| Sustained playback | 32,012 ms | 32,003 ms |
| Rendered updates | 925 | 960 |
| Buffering transitions | 0 | 0 |
| Decoder drops | 1 | 1 |
| Process + child CPU | 10.403 s | 11.329 s |
| Peak main process RSS | 296,927,232 B | 318,652,416 B |
| Child peak RSS | 3,014,656 B | no child |

The cold whole-playback result is slower, not a claimed overall speedup.
The corrected seek gate waits for the actual decoded/published position, unlike
the earlier projection; the two p95 values are therefore not comparable
settle-latency measurements. The complete run also did more origin requests.
There is a genuine native initialization cost (1,260 ms measured separately);
it is not hidden by speculative pre-warming unrelated app startup.

A second same-process alternating A/B test isolates the transport itself:
24 nonsequential 1 MiB ranges (25,165,824 exact bytes per run), same generated
source and same 12 ms request delay, identical response validation. The two
prior transport runs took 969/954 ms, .250/.257 s total CPU, 24 sockets and
24 subprocesses each. The two warm native runs took 471/461 ms,
.031/.029 s CPU, one socket and zero child processes each. That is ~51.5%
less warm transfer time and ~88.2% less combined CPU in this bounded probe,
not a claim of lower whole-app CPU/RSS or latency on the public internet.

### Regression gates and reproducibility

- Native: 196 applicable tests passed, no failures (two benchmark-only tests
  ignored in the broad run and each separately run/passed; 1,318 unrelated
  tests filtered). Locked/offline one-worker all-feature library Clippy with
  warnings denied passed. Coverage includes real loopback IPv4/IPv6 pin
  guards, rejection of a bad TLS trust chain, DNS change/pool retirement,
  header/body/range bounds, redirects, true in-flight cancellation
  (~1,011 ms), exact same-validator block mutation refusal, decoder
  local/MP4/WebM cases, authenticated two-peer exact-fingerprint Ready and
  replay, cache/resume/transfer and legacy negotiation.
- Frontend: 934/934 tests (88 files), strict TypeScript and ESLint passed.
  Native C shim only uses the existing macOS libcurl and already locked
  `cc` build dependency. No new native runtime download.
- Production-minified browser harness: 38 rendered scenes across light/dark
  and 900×600/1280×800 coverage, plus 16 Paste Link journeys; zero uncaught
  exceptions or external requests. This covers actual product React/CSS with
  generated recording IPC, not real provider playback or final Tauri shell.
- Production control inventory: 637 rows, 134 reachable modules, all 189 IPC
  registrations represented, zero missing. Exact production build repeated
  from the isolated locked dependency set produced **all 12 output artifacts
  byte-for-byte identical**.
- The inherited production JS byte budget was already failing: prior output
  787,055 B against 778,240 B. After feature work the existing esbuild route
  emitted 791,328 B. An approved build-only, integrity-pinned Terser 5.51.4
  uses standard three-pass compression, one worker and the unchanged
  Safari 13/Chrome 105 target; no unsafe flags, property mangling, debug
  changes or budget increase. Identical repeated CSS class strings are
  shared without removing controls. The authoritative registry-resolved
  pnpm lock added six pinned packages with only necessary peer-context
  changes, not upgrades of existing dependencies. A clean disposable T7
  `pnpm install --frozen-lockfile --ignore-scripts` resolved successfully (235
  installed packages, 229 cached; no lifecycle execution); official-registry
  graph audit recorded zero vulnerabilities across 295 lock dependencies.
  No owner checkout dependency mutation. Exact release builds took 4.69/4.29 s
  vs 3.11 s earlier esbuild observation; the size benefit has a modest
  measured build-time cost.

  | Unchanged workflow gate | Actual bytes | Limit | Remaining bytes |
  | --- | ---: | ---: | ---: |
  | All production JS | 777,400 | 778,240 | 840 |
  | All production CSS | 163,667 | 163,840 | 173 |
  | Largest non-code asset | 40,404 | 131,072 | 90,668 |

  The existing >500 kB main-chunk advisory remains. These tiny aggregate
  margins must be rechecked in every subsequent batch, not hidden by chunk
  splitting, relaxed limits or omitted assets.

Exact source-level commands (T7 generated media and scratch, no owner
checkout changes): `cargo +1.98.0 test --locked --offline -j1 -p movie-party
--lib --no-run`, the resulting binary with filters `media::
app_runtime::direct_video:: continue_watching:: previous_direct_clients
m33a_ m37a_replacing_creation_owner --test-threads=1 --nocapture`, separately
the two `m37a_` benchmark tests, `cargo +1.98.0 clippy --locked --offline -j1
-p movie-party --lib --all-features -- -D warnings`, `vitest run
--maxWorkers=1`, `tsc --noEmit`, `eslint . --max-warnings=0`,
`vite build --outDir <isolated-output>`, `node
scripts/verify-m37a-production-ui.mjs` and the source-index generator.
The browser harness receives the existing T7 Playwright/local Chromium
paths. Real native Windows, official provider, live adaptive, physical
device and WAN evidence remain explicitly outside this local gate.

## Remaining limits

Native HLS/DASH and live unsupported as above; website/manual/provider and
actual Safari/Windows compatibility require later owner-authorized batches.
Only macOS system-library TLS negative trust and loopback HTTP positive
transport were reproduced; actual internet HTTPS/CDN/WAN, Windows runtime,
physical device and final app release/CI remain unverified. Tests do not
contact an external provider or private production endpoint. No hosted action,
installer, signing, push or application replacement. Only the approved
build-time minifier graph was fetched from the official registry.
