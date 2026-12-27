# Application-owned reference Cinema
This is a developer-only rehearsal, not an enabled site, live provider SDK, Tauri browser surface, or app release. Both viewers independently load the repo's generated, silent three-second colour-field fixture. Neither sends video to the other.

The local host binds one current frame to a room, source revision, accepted fixture title/edition, unique lease and command serial. It accepts reports only from the assigned frame and exact loopback origin. Ready requires a presented frame. A play result requires new presented frames and an advancing clock; pause requires two stable paused samples across at least 100 ms. A seek must be in a real seekable range and finish within 120 ms of the target. These are short fixture action checks, not a sustained-drift or A/V-sync claim. Missing, blocked or stale evidence does not confer success. Privacy removes and discards the frame. Reopening acquires a new lease.

Run in a checkout with a local Node and Playwright Chromium setup:

    node --test tests/fixtures/web-cinema/reference/owned-surface.test.mjs
    node tests/fixtures/web-cinema/reference/two-seat.mjs

If Playwright lives outside the checkout or uses a separately installed Chromium, supply REFERENCE_PLAYWRIGHT (resolved local module file) and REFERENCE_CHROMIUM (local executable). The rehearsal uses temporary profiles, two loopback origins, and blocks non-loopback browser requests. It checks the controls dock at 480 and 1000 px. Do not point it at remote content or use it to infer publisher authorization, native process isolation, account entitlement, Windows success, or real room transport.

## Mac native room rendezvous (developer test only)

The opt-in test `app_runtime::direct_video::tests::m41w3_native_room_drives_two_owned_reference_surfaces` creates two native app runtimes, each with its own disposable profile, in-memory key store, and independent loopback source. Both must verify the **same full SHA-256** and decode the committed checkerboard with independently measured silent Opus audio. The separate video-only H.264 fixture played in Chromium but its native prepare did not pass; this test does not establish native compatibility for that file. After the guest joins over the real local room transport, actual host/guest readiness, play, pause and seek observations control two separate browser contexts via an anonymous test pipe. The browser validates the room digest, content hash, message order, both native positions, and the current frame's returned receipts. A real native leave retires both sources and the test disposes the two browser frames. A stale command cannot restart either frame.

With a local Playwright Chromium setup as described above and the project's staged Mac libmpv runtime, run `cargo test --locked --offline -p movie-party --lib -- --exact --ignored --nocapture --test-threads=1 app_runtime::direct_video::tests::m41w3_native_room_drives_two_owned_reference_surfaces`. The browser fixture does not load remote content, take accounts, send media between seats, or become reachable through a shipping Tauri command. The measured native and browser positions are independent observations of the requested transitions, **not** cross-device clock alignment or physical A/V evidence. The native and browser players here are separate test subjects, not a production in-app web route.
