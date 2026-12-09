# Movie Party — Browser & Provider Compatibility Matrix

Created 2026-12-09 by batch M0A. This matrix states what Movie Party actually
supports — not what providers claim. PRD §110 defines "supported": observed
working, on a named OS and date, with the failure half also handled.

## Browsers (the extension's control surface)

| Browser | Status | Notes |
|---|---|---|
| Chrome (managed profile, launched by Movie Party) | **SUPPORTED** — macOS live-verified (Y1, 2026-10-26); automated elsewhere | The only sanctioned path. Movie Party launches its own managed Chrome profile; user profiles are never touched. |
| Chrome (user's own profile) | NOT SUPPORTED by design | Managed profiles isolate provider state; sharing a profile would couple sync to the user's logins. |
| Edge / Brave / Chromium forks | NOT IMPLEMENTED | MV3 extension would likely work, native-messaging host registration is Chrome-specific today. |
| Firefox | NOT IMPLEMENTED | Different extension model. |
| **Safari** | **NOT SUPPORTED for V1 (decision)** | Safari cannot be driven by the extension/native-messaging path; PRD notes Prime Video/JioHotstar officially support Safari *for their own sites*, which is irrelevant to our control path. Managed Chrome only. |

## Providers

| Provider | Adapter | Automated coverage | Real-page evidence | Real sync evidence | Verdict |
|---|---|---|---|---|---|
| YouTube | `YoutubeAdapter` + IFrame driver | yes | **LIVE-VERIFIED** (macOS, 2026-10-26): player detected, real `currentTime`, pause accepted, seek moved the playhead | not yet on two devices | **Supported (single-device verified)** |
| Netflix | `NetflixAdapter` | yes (localhost fixtures) | **none — never loaded a real page** | none | NOT YET SUPPORTED (MP-021) |
| Prime Video | `PrimeAdapter` | yes (localhost fixtures) | **none** | none | NOT YET SUPPORTED (MP-021) |
| JioHotstar | `HotstarAdapter` | yes (localhost fixtures) | **none** | none | NOT YET SUPPORTED (MP-021) |
| Generic (any URL) | `GenericProviderAdapter` | yes | none | none | **EXPLICITLY NOT UNIVERSAL** — single visible tab, refuses to guess, no catalogue-vs-error signal (S11 UNVERIFIED). The master instructions forbid claiming universal website compatibility; this row is the statement of that limit. |
| Any provider, Shared/capture mode | — | — | — | — | GATED OFF by design (MP-013); Widevine/PlayReady pages commonly capture as black frames |

## Rules this matrix enforces

1. No claim of provider compatibility moves a row above without a dated,
   named-OS live verification (PRD §110).
2. Subscription playback always renders in the real Chrome window; the in-app
   IFrame player is gated to YouTube only, so a DRM stream can never be
   silently replaced by a black webview (`BATCH6` requirement 10).
3. Each viewer plays in their own managed profile; accounts, entitlements and
   regions are never assumed shared (PRD §108).
