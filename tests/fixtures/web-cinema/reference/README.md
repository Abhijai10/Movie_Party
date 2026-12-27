# Application-owned reference Cinema
This is a developer-only rehearsal, not an enabled site, live provider SDK, Tauri browser surface, or app release. Both viewers independently load the repo's generated, silent three-second colour-field fixture. Neither sends video to the other.

The local host binds one current frame to a room, source revision, accepted fixture title/edition, unique lease and command serial. It accepts reports only from the assigned frame and exact loopback origin. Ready requires a presented frame. A play result requires new presented frames and an advancing clock; pause requires two stable paused samples across at least 100 ms. A seek must be in a real seekable range and finish within 120 ms of the target. These are short fixture action checks, not a sustained-drift or A/V-sync claim. Missing, blocked or stale evidence does not confer success. Privacy removes and discards the frame. Reopening acquires a new lease.

Run in a checkout with a local Node and Playwright Chromium setup:

    node --test tests/fixtures/web-cinema/reference/owned-surface.test.mjs
    node tests/fixtures/web-cinema/reference/two-seat.mjs

If Playwright lives outside the checkout or uses a separately installed Chromium, supply REFERENCE_PLAYWRIGHT (resolved local module file) and REFERENCE_CHROMIUM (local executable). The rehearsal uses temporary profiles, two loopback origins, and blocks non-loopback browser requests. It checks the controls dock at 480 and 1000 px. Do not point it at remote content or use it to infer publisher authorization, native process isolation, account entitlement, Windows success, or real room transport.
