# Guarded native HLS: deliberately narrow Mac playback

**Scope.** This is a separately approved direct-source addition, not acceptance of arbitrary remote Web Cinema. Each person supplies an authorized HTTPS URL of their own. A .m3u8 suffix is a hint to check, not permission to play. The host never sends a signed URL or remote movie bytes to a guest. Old clients cannot claim the new capability. The installed Mac app and Windows release remain unchanged.

## Entry and authority

Paste link → inspect the finite VOD playlist → validate initialization and all fragment metadata → give the existing room-owned native player a local byte reader → require decoded media, an actual seekable timeline and frame → independently match each guest’s source → existing QUIC readiness/transport acknowledgement. One player, no HTML or hidden browser, no decoder URL access, no secondary MSE renderer and no extra renderer-to-room command channel.

The v5 room identity includes the full init digest and *sampled* fragment data, virtual sizes and time intervals. It is not a whole-movie hash. A supplied exact SHA cannot silently fall back to a sample. Each endpoint must support strict bounded HTTP ranges; fragment reads require the source's strong ETag and the established object size. A change invalidates that source. The native fetcher applies existing address/TLS/redirect policy per URI; Windows clients do not advertise this unverified Mac capability.

## Admitted subset and limits

One media playlist, versions 6–10, explicit VOD, independent segments, single initialization map, ENDLIST. No live, master/adaptive variants, separate tracks, encryption/DRM, byte ranges, nested references or discontinuities. Unknown EXT tags fail closed. Segments are independently decodable AVC fragmented MP4; optional in-band AAC uses the same initialization and clock checks. Metadata, media type, track IDs, codec/sample entries, data references, sequence, decode/presentation timing, independent first video sample, offsets and exact payload extent are checked. Timeline gaps are not filled; nonzero initial decode clocks remain outside this profile. M41E adds a 150 ms cumulative audio/video decode and presentation clock bound at each fragment, in addition to per-fragment checks. Up to 3840×2160 in AVC sample entry.

Manifest ≤64 KiB, ≤256 fragments, each ≤32 MiB, ≤120 s, total ≤4 h. The 256-object cap is only 25m 36s at 6 s per fragment; both endpoints require macOS with working mpv and negotiated v5 support. The optional whole-file SHA-256 input is for MP4/WebM, not HLS. Preflight reads an init ≤64 KiB and up to 16 KiB per fragment (≤4 MiB metadata prefixes). Strict, range-capable origins only. After playlist classification: 12 s preflight deadline checked before each object, redirect, and request; M41E clamps DNS and native range timeouts to the remaining budget. A system DNS worker may finish later but owns no origin connection or source result. Failure instead of scanning without limits. The supported segment count and latency budget make this a **limited preview profile**, not support for all HLS films. Malformed or slow sources do not earn Ready. Decoder demux and cache stay bounded. A single cache miss fetches at most one object's 1 MiB block. No recursive fetch or unbounded prefetch.

## Why not embed an entire provider website?

The earlier macOS remote-page work failed its required network-isolation boundary even with navigation restrictions. Scoped links and an embedded player are not a provider license or complete process isolation. The new path neither opens general provider pages nor accepts encrypted streams.

- [YouTube IFrame Player API](https://developers.google.com/youtube/iframe_api_reference): supported player for embeddable videos, already a distinct route.
- [Vimeo Player SDK](https://help.vimeo.com/hc/en-us/articles/12427952387601-Overview-Player-SDK) and [publisher domain controls](https://help.vimeo.com/hc/en-us/articles/30030693052305-How-do-I-set-up-domain-level-privacy/): credible next **separate**, publisher-authorized single-player adapter, with production-origin and privacy/isolation verification first. Not a generic external-page browser.
- [Netflix-supported devices](https://help.netflix.com/en/node/14361) and [Prime Video computer requirements](https://www.primevideo.com/help?nodeId=GUX9FYHU5D8LC9EJ): document their apps and supported browsers. No supported third-party desktop catalog-embedding pathway established by that documentation. [Fire TV deep links](https://www.developer.amazon.com/docs/fire-tv/glossary-fire-tv) launch the provider’s own app; not desktop playback rights.
- [Apple Group Activities](https://developer.apple.com/documentation/GroupActivities) and [AVPlayerPlaybackCoordinator](https://developer.apple.com/documentation/avfoundation/avplayerplaybackcoordinator): synchronize a player and media the app already has access to. Not a way to obtain subscription video, not a cross-platform substitute for the existing room authority.
- JioHotstar and other subscription catalogs remain external unless a provider-sanctioned desktop integration can be demonstrated. No private APIs, accounts, tokens, DRM reversal, third-party titles or media scraping were used in this work.

See source tests and the sequential execution transcript for gate results, limitations and deferred physical/cross-platform acceptance.

## Verification on the Mac

| Requirement | Evidence |
| --- | --- |
| One real player for a whole party | Two real local QUIC peers independently inspect authorized fixture URLs and decode locally. Missing/malformed sources cannot acknowledge Ready. Matching v5 sources reach Ready then Playing through the existing room protocol. |
| Decode and seek rather than merely parse | Native offscreen 320×240 H.264: 67 rendered frames over 2.8 s spanning two fragment boundaries; seeks to four nonsequential points confirmed in 215–217 ms. Real muxed H.264/AAC: verified 44,100 Hz decoded audio with a muted null output after seeking to 1,750 ms. |
| Keep fetch costs bounded | Warm reusable fixture origin: 15 ms inspection, 1.056 s to first frame, 8 inspection requests, 14 HTTP requests total, 1 TCP connection. With a fresh socket forced for each request, the same six-second fixture previously measured 9.97 s inspection and 13.80 s first frame. These are synthetic loopback results, not an internet latency promise. |
| Reject unsupported and changed sources | Negative fixtures cover truncated/malformed boxes, broken timeline, unsafe URLs, ignored/unknown playlist extensions, encryption and live/master playlists; a changed ETag or contradictory pinned prefix after approval creates a sticky error. No whole-source digest is claimed. |
| Preserve other entry points | Full frontend Vitest: 934/934. Headless browser: 18/18 paste/source-selection paths. Type checking, touched ESLint and production Vite build pass. Existing native MP4, WebM, exact digest identity, ordinary QUIC ACK/roster, source cache and cancellation exercised separately. |
| Keep product and platform limits explicit | Made on a local Mac engineering branch; not shipped or installed. No protected provider, WAN, Windows, packaged-app or real two-device acceptance claimed. The pre-existing generic-browser GUI test is not counted as a native HLS pass. Original unrestricted M37B/M37C remain held. |

The synthetic video fixture can be regenerated with the Swift helper; the optional AAC fixture reuses existing packet bytes. Both procedures are documented beside the media fixtures.
