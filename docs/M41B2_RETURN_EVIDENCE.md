# What returning from a provider website proves

Scope: one user's explicit navigation back to streaming setup. A local continuation records a confirmed handoff, not a provider account, entitlement, source playback or participant readiness. The original B2/B5 provider-release gates remain open.

| Current source | In-app account connection | Playback path | What a return actually does |
| --- | --- | --- | --- |
| Public YouTube title | None | Eligible official embed must be checked in Cinema | Saved public titles still use **Check saved video in Cinema**. A browser handoff is neither an embed check nor an account connection. |
| Netflix, Prime Video and JioHotstar catalogue/saved title | None | Official site in each viewer's own browser; a manual room coordinates people, not the service's player | A click after returning to the original setup can start a **manual** room. No automatic return from the service and no entitlement, title or readiness report to the other viewer. |
| Arbitrary/unknown site | None | No newly enabled site, callback or privileged embed | No new auto-open or automatic return. Existing independently authorized direct-file/HLS playback is a different path. |

The native matrix is authoritative for these statements: `providers/sync.rs::provider_capabilities` sets `UNLINKED` and `NOT_LIVE_VERIFIED`, categorizes only YouTube as a public embed candidate, and does not advertise provider-video sharing. Browser preferences, selecting a different browser and browser-extension pairing do not change that account field.

## Evidence and limits

- Native fake-opener checks: default-off, explicit Yes/No, native open failure, one use, supersession, wrong receipt, expiry, changing privacy/browser/current room, and local saved-history deletion. A new process or a different local instance cannot consume a prior receipt even if both choose the same browser. Reloading the local preference file restores preferences, not the receipt. No live site or credentials were involved.
- Real compiled streaming setup rendered at 390, 900 and 1280 px, mocked catalogue and local IPC, all outbound requests blocked. Focus alone did not create a room or consume a receipt. Explicit continuation created only a manual website room; a refused return did not. Current title editing, switching region and returning A→B→A could not revive the original action. These checks do not establish that any streaming service accepted a login.
- Not demonstrated: provider-issued authorization, an approved redirect and client registration, account/token persistence or revocation, MFA/expiry at a provider, native account linking, real website session reuse, commercial title access or packaged Windows playback. There is no credential or provider callback path to claim tested here. Clean-install, two-account physical and licensed-provider verification must not be inferred from mocks.
- The existing stable build has no provider video rebroadcast capability. A local diagnostic does not authorize or enable one. Local files/direct HLS, public authorized embeds, calls and room chat retain their separate capabilities and evidence.
