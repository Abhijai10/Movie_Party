# M31B — Unified appearance and responsive desktop controls

**Conditional GO locally; hosted visual and packaged acceptance are pending.**
Scope: prompt 03 only. Baseline `53e138bc13b552abbca084f6ae3e1c84538b362c`.
The final SHA is the commit containing this report; use that exact SHA for
hosted checks. No workflow, installer, release, browser setup or later prompt
was started from the owner's machine.

| Requirement | Implementation / local evidence |
| --- | --- |
| R-220: dark default, warm light, same session | The CSP-compatible `public/mp-theme.js` reads the local preference before React and selects the matching boot palette. `src/app/theme.ts`, Home's toggle and Settings → General → Appearance share the root attribute and preference. Only the two controls subscribe; no `AppShell` key/state, provider session, playback API or Rust changed. Restricted storage falls back to dark on next boot; the current window can still switch. Native window paint before its HTML loads remains OS-owned. |
| R-221: all desktop surfaces use the same palette | `src/styles.css` semantic text, surface, accent, warning, success and focus roles reach Home/First Run, Tailscale, Friends, Watchlist, Discover, Schedule, Create/Join, Lobby/Ready, cinema chrome, dialogs, error/loading, provider/browser and phone pairing settings. Existing typography, film artwork, purple Dark identity, ivory and terracotta Light character remain. QR white quiet-zones and high-contrast type on photographs are intentional. The cinema backing is black in both themes; no movie pixels, media color transform, renderer or native surface IPC changed. |
| R-222: consistent accessible controls | `Button` and `CinemaButton` share visual variants and 38/42/46/54px control sizing, growing for labels, plus 44px coarse-pointer minimum. Equal-action groups, restrained focus states, updated form controls, theme toggles with `aria-pressed`, and reduced-motion settings. Verified 22 representative token contrast pairs (11 roles × 2 palettes, text ≥4.5:1; focus ≥3:1), not a claim that screen contrast was measured pixel by pixel. |
| R-223: setup and Friends | Tailscale: scrollable centered layout, one primary explanation, secondary troubleshooting, visible open/check actions and normal error handling. React markup tests verify both buttons and separated diagnostics. Friends: no competing top-level Guided Setup; existing Tailscale help remains under a disclosure and beside the relevant friend. Corrected install wording without changing link copy, QR, paste, revoke, or friend commands. |
| R-224: Create, Lobby and Discover | Local-file experience retains the actual picker, drag-drop, clearing, advanced path and Create IPC. One selected filename, wrap plus full title, equal Change/Create actions. Lobby has one scroll container, wrap-safe roster and optional connection details, with chat/call in flow after readiness; Cinema's movable call tile is unchanged. The real Lobby component test exercises the resulting order. Discover's full-window canvas surrounds a bounded inner shell and adds separate wide recommendation columns. |
| R-225: Settings and visual gate | Compact provider cards, same existing provider handlers, and direct Browser setup and Phone remote sections with unchanged paired-device commands. Reproducible hosted-only Chromium matrix in `scripts/test-m31b-visual.mjs`, independent from the ten existing playback browser scenarios. Exercises real React views with isolated synthetic IPC, screenshots at 900×600 and 1440×900, all requested viewport sizes and 1.25/1.5 emulated display scales. Test includes persistence/navigation, keyboard focus, button state, long files, no Lobby overlap, black backing and responsive surface geometry. **Not run here:** no screenshot, real Chromium, Safari, actual OS fullscreen/DPI or installed app was opened on the owner's Mac. The synthetic cinema fixture is not libmpv footage. |

## Local checks

- Frozen/offline pnpm 11.10.0 lock consistency; no dependency or package lock
  changes. Strict lint with zero warnings. Vitest **838 / 838** in **73** files;
  TypeScript and Vite production build passed. The checked production document
  loads the same-origin boot script before the app module.
- Existing bundle budgets passed: **744.5 / 760 KiB** JS, **151.3 / 160 KiB**
  CSS, **39.5 / 128 KiB** largest media/font asset. Vite's advisory for a
  minified chunk over 500 kB still appears; the CI thresholds were not changed.
  Existing release artifacts were preserved by the existing build guard.
- The visual script accepts only an isolated GitHub-hosted runner and does not
  start a browser locally. No browser or account authorization was attempted.
  The standard workflow is manual, does not run on push and must be dispatched
  for the accepted SHA. Browser screenshots and matrix output are separate
  from local contrast/unit evidence.
- `git diff --check` passed. The existing unrelated untracked file was not
  modified or staged. Exact Mac/GitHub ref synchronization and hosted status
  are recorded separately in the work-in-progress execution transcript.

## Owner acceptance to close

1. Dispatch standard GitHub CI once on the final M31B main SHA and inspect the
   `m31b-visual` evidence. No local result substitutes for that run.
2. On installed macOS/Windows, toggle Dark/Light, restart, open or keep a live
   party, check actual fullscreen and DPI scaling, and inspect video, controls
   and keyboard interaction. These are distinct from the headless fixture.
3. Later browser/provider workflow changes are explicitly out of scope here.
