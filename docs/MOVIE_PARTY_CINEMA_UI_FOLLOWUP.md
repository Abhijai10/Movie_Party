# Movie Party · compact chrome and YouTube Cinema handoff

The preserved prior Mac app and its backup on T7 both identify source
`be2b2e387d83`. The currently installed 0.9.10 app identifies `d9e1d0a9b3f8`.
Neither app was opened, closed or altered for comparison. The seven owner
screenshots and the corresponding tracked styles guided the correction.

- A successfully loaded featured cover has no initial over it. A missing
  or failed cover keeps a quiet gradient/monogram and readable title.
- Home navigation uses a compact, intrinsic-width app toolbar. Watchlist
  returns to a single coherent heading and prompt, with movie entry high
  in the window. The file confirmation uses compact, unstretched actions.
- Cinema status, room count, fullscreen and room modes occupy one top row.
  Track selection lives in the bottom transport dock. The peer camera is
  smaller, floats outside the dock, and reveals chrome on hover or focus.
  Touch users have visible controls; keyboard activation restores focus
  after minimization and can resize using the arrows. Ghost and Privacy
  retain the existing authority and capture behavior.
- The YouTube Lobby exposes **Open Cinema** before the user scrolls.
  Preview, verified video and provider refusal remain distinct. A verified
  exact player observation can become a selection even when optional
  oEmbed title/artwork fails. The official IFrame must still present the
  exact video with the current lease, a playable paused finite timeline
  and no refusal. The same verified preview lease stays attached when
  promoted; changed selection/room/lease still retires the transport.
  **Ready check** stays available for synchronized viewing. Open Cinema
  only changes the surface; it does not start or waive each participant's
  synchronized room readiness. Browser fallback is explicit and does not
  claim sync.

The separate playback expansion added verified seekable, individually
authorized WebM to the existing direct MP4 route. Eligible public YouTube
uses its official IFrame path, not that native decoder. Arbitrary websites
and unsupported subscription providers remain explicit manual/external
routes; there is no protected playback or account-linking workaround.

## Verification boundaries

- Real rendered Chromium tests use isolated profiles and controlled app
  IPC for local file selection, room and provider transitions, screenshot
  dimensions, and keyboard/call/privacy assertions. Those results are
  separate from native playback, physical microphone/camera behavior,
  OS fullscreen and actual devices.
- A separate disposable real Chromium session used the production bridge
  assets with unchanged IFrame policy, the official public documentation
  example, and a user-style mouse gesture. It observed the exact video ID,
  a 1,344-second duration, advancing playback, then verified paused playable
  evidence. No login, provider credentials, player-policy override or
  automatic external browser handoff. This is not the packaged Tauri WebView.
- A locally staged Mac candidate is for private engineering review only.
  No app was replaced, installed, pushed or published. The earlier public
  release blockers still apply.
