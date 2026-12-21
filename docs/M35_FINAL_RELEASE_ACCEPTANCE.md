# Movie Party final acceptance: private candidate, public release NO-GO

**Subject:** Movie Party 0.9.10, independently confirmed GitHub main at
`d9e1d0a9b3f86b23eb655318c76b3efe98b998f0`, tree
`40e60401b11356459720da17b656418ed9c81cfd`. The later package-tooling commit
`bd7ac3f` corrects archive paths and Safari preparation; it does not change
the shipped application or dependency locks. This report closes the
independent audit, not the gates below. The private Mac/Windows candidates
are suitable for **owner-operated testing only**, subject to OS policy.

## Playback ownership and route trace

- Room authority is the host's `LocalSyncCoordinator` shared with the native
  QUIC server (`app_runtime.rs`, `network/quic.rs`, `sync/local.rs`).
  `RoomPlayback` owns one optional current backend, its `PlaybackSession`,
  and bounded receipts keyed by command and adapter generation. A receipt
  from an earlier room/source/transport cannot grant readiness for the
  replacement. A staged adapter is not a second scheduler; the two
  participants drive their own authorized decoders, not two host clocks.
- Confirmed local file playback and checked progressive MP4/WebM use the
  native route and existing room authority; verified links or files are
  participant-local. There is no playback command for an unattached route.
  WebM is a native single-player expansion, not a bundled browser or
  streaming-service integration. Keep existing unsupported-source behavior
  and the update-required response for old peers that lack WebM identity.
- A manual website room keeps chat and call state but has no media adapter,
  no video Ready state and no synced browser playback. Opening the chosen
  external site is explicit. A provider/browser observation is not a
  canonical operation until accepted by the room. The retained legacy
  provider-driver seams are not another app-owned clock; do not infer their
  live capability from static registrations or older reports.
- Eligible public YouTube uses the official embed and exact video/lease
  observation before committing control. No application-level provider
  login, account linking or persistent subscription credential was added.
  AppShell owns one room call across Lobby/Ready/Cinema, separate from player
  attach/replacement. This source/fixture trace is not proof of every
  installed browser or media/capture lifecycle.

## Independent verdicts

| Layer | Verdict | Actual evidence and limits |
| --- | --- | --- |
| Static/unit and build | **Pass in stated scope** | Fresh single-worker local run: 901 Vitest tests in 84 files (includes the newer archive regression), strict ESLint and TypeScript; exact product source, later packaging/test tooling only. [Exact-source hosted CI #63](https://github.com/Abhijai10/Movie_Party/actions/runs/50750600798) passed all 6 jobs, including dependency advisories, version check, frontend production build/budget and macOS/Windows Rust. This is not a post-`bd7ac3f` hosted run. |
| Native/integration | **Pass for owned, bounded media** | Inspected five exact-package runtime logs (3 WebM and 2 MP4; 0 failed/ignored) and linked dylib evidence. Real staged libmpv decodes and seeks; ordinary two-process QUIC covers independent source proofs, controls, chat and call signaling, reconnect and cleanup. Reran 25 selected existing tests (19 runtime ownership, 2 manual-room, 1 iframe receipt, 3 direct WebM), all pass, using the previously recorded harness and the verified packaged dylib in an isolated T7 home, not a new Rust build. Caption tests load/select SRT, ASS, SSA and VTT; physical rendering/capture and full-movie soak are separate. |
| Real browser fixtures | **Pass for controlled fixtures** | CI #63 Ubuntu's [Chromium themed matrix](https://github.com/Abhijai10/Movie_Party/actions/runs/50750600798/job/156606425828) passed. Its [macOS generic website fixture](https://github.com/Abhijai10/Movie_Party/actions/runs/50750600798/job/156606425871) passed all 10 cases, with source guards requiring execution of all ten. The Windows generic-browser step was skipped by design. Tests use synthetic pages/media, never a service account. |
| Real embedded webview | **Mac proof of concept only; product/Windows not verified** | [P2](P2_WEB_CINEMA_REPORT.md) is a distinct WKWebView test app that decoded real owned media, sought and rendered next to a native sibling. Installed Tauri YouTube, arbitrary third-party embeds, WebView2 pixels and long-session performance were not proven. Website rooms are manual; Vimeo did not exhibit a verified advancing timeline in the controlled feasibility work. |
| Connected streaming and entitlement | **Unavailable in app for named subscription providers** | [P3](P3_CONNECTED_SERVICES_REPORT.md) verifies discovery semantics and fixture lease/readiness for eligible YouTube, not actual provider authentication. Netflix, Prime Video and JioHotstar remain explicit external-provider paths, with no linked-account signoff or promise of synchronized playback. Public embed availability and entitlement are external decisions. |
| Physical two-device acceptance | **Pending owner** | Connect via existing private Tailscale on matching installs; check About SHA, full first and second movies, pause/seek/reconnect, built-in audio/calls/Ghost/Privacy, browser extension/remote pairing, plus hardware and behavior checklist. Loopback and first-frame fixtures do not satisfy this row. |
| Windows installer | **Private packaging passed; unsigned** | [RC #9](https://github.com/Abhijai10/Movie_Party/actions/runs/50764070731) retry produced the exact-source NSIS installer. Its content separately verifies AMD64 desktop and libmpv, version/source, notices and native registration strings. No Authenticode; no runtime acceptance. |
| Windows runtime | **Not verified on an installed PC** | Hosted Rust / compiler result and archive inspection do not attest to installed first launch, NSIS registration, clean dependency closure, WebView2, video/audio, long user sessions or real companion tests. |
| Mac platform signature/Safari | **Prepared, not public-authorized** | Strict verified ad-hoc ARM64 portable archive only. Companion Xcode lists real Mac app and extension targets, passes both Swift typechecks and matches all 11 shipped assets. No notarized desktop build, authorized signed Safari bundle, extension permissions or Safari pairing result. Surface the selected Apple signing identity through the normal owner-controlled process only. |
| Hosted release/integrity | **NO-GO** | RC #9 Mac archive failed. Fixed and reproduced the original ZIP locally byte for byte, but a fresh exact-SHA hosted packaging pass and signed release manifest are absent. Manifest signing, OS trust and checkums are independent. |

## Blocking work before public promotion

1. **Prevent premature publication and stale signed metadata (MP-221).**
   The existing `release.yml` attaches installers with `releaseDraft: false`
   *before* the separate signing job verifies anything. Missing signing
   authority or a later verification error does not retract earlier assets.
   Separately `build.yml` can attach a Windows artifact at a release tag
   without regenerating the manifest. Do not dispatch either live path.
   Test a draft-only pipeline and non-publishing Windows builder, verify the
   exact reference/platform inventory and signature in staging, then require
   deliberate approval for a single final promotion. Verify a failed signer
   or a missing platform cannot expose files; re-check the asset set just
   before promotion. Repair and gate with test-owned artifacts, not user keys.
2. **Make the normal hosted Mac package reproducible (MP-222).** The
   relative-path fix has a passing regression and an identical recovered
   archive. The accepted private build also used explicitly X11-free pinned
   FFmpeg and excluded a bundled staging placeholder before sealing. The
   otherwise reusable tracked build still does not disable unused X11
   auto-detection or prove the package's complete dependency closure.
   On a fresh private runner, guard staged loader paths and ensure archive
   exclusions do not remove signed resources. Require clean copied
   artifact/signature validation and exact native-media smoke on that
   runner. Do not replace the private originals or reuse results from
   `d9e1d0a` for a new build.
3. **Run external owner/platform gates (MP-220).** Verify normal launch
   on real Mac and Windows, Tailscale and full two-device checklist, plus
   authorized signing and installed Safari/phone/Chrome/Edge workflows for
   the support scope being advertised. Use actual compatible content.
   A subscription integration is separately scoped and remains unavailable,
   not something a broader audit can convert into a successful test.
4. **Confirm safe public configuration.** Review the catalogue credential
   distribution decision explicitly: the targeted tested private Mac
   bundle had no personal token, and a build-time `VITE_*` value is
   client-readable. If a key must remain private, do not bundle it. Test
   no-token local playback and explicit per-device configuration, or an
   approved public, rotatable key, before certifying those behaviors.
   The workflow advisory jobs are not a substitute for release review.

## Rollback and owner handoff

- Immutable originals and existing SHA-256 checks remain together. See
  [private inventory](M35B_PRIVATE_TEST_PACKAGES.md) and
  [handoff addendum](M35B_PACKAGE_STATUS_ADDENDUM.md). Don't use an artifact
  from another SHA to fill a missing platform. Private packages in Downloads
  are not a release and were not installed by this audit.
- Before any owner-operated upgrade, close Movie Party on each device and
  preserve the known-good bundle/installer and corresponding user data
  backups privately. Keep the new and previous artifacts distinct and
  verified; record each actual source SHA. Back up application data per
  [the existing rollback notes](M22A_REPORT.md). Do not restore by
  overlaying a live data store or assume an older build can open a newer
  schema. If the candidate fails, stop, keep failing state separate and
  restore the *previous package and its own matching backup* together, only
  under owner control. No rollback was rehearsed on the real devices.
- Do not mutate a published tag or substitute new binaries under an existing
  signed manifest. If a public promotion is later authorized and turns out
  faulty, stop distribution via owner-reviewed release operations and use a
  fresh source-bound artifact/version; retain audit evidence. This report
  issued no release/tag, push, GitHub job, installation, permission change
  or provider sign-in.
