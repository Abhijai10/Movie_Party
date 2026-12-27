# W4: native remote Cinema remains off

**Mac engineering disposition: documented blocker, not a supported remote player.** The app's main window is local; its privileged capability is confined to that shell. The only embedded-frame origin in the shipping declaration is the existing loopback bridge. There is no generic remote document in the shell. The legacy arbitrary-site IPC entry returns an unavailable result.

The [earlier native isolation report](M37B_WEB_CINEMA_ISOLATION_GATE.md) recorded a failed zero-forbidden-connection gate. The [architecture review](M37B_NATIVE_ISOLATION_ARCHITECTURE_RESEARCH.md) explains why separate views, UI callbacks, document policies and an ephemeral browser profile do not establish OS-level isolation of the process actually doing networking. No new enforceable product boundary has been established. The fail-closed decision therefore stands, including after the owned W3/B3 fixture passed. We did not repeat the unsafe old experiment, enable a real website or change system policies.

| Route | Current disposition |
| --- | --- |
| Reviewed/app-owned fixture | Separately sandboxed local browser users, original silent test video. See the [reference harness](../tests/fixtures/web-cinema/reference/README.md). Not a packaged app, native networking proof, or authorized live site. |
| Existing YouTube embed / checked direct media | Existing paths remain separate and unchanged. Their support does not enable the generic remote shell. |
| Netflix, Prime Video, JioHotstar | No new synchronized in-app route. Any supported official separate-site path remains explicit and is not presented as in-app playback. |
| Cinejoy | Excluded from integration per owner; not visited or enrolled. |
| Catflix, 7Movies, other unreviewed sites | No origin, authorization, delegated player or protocol inferred from a name. No integration enabled. |
| Windows/WebView2 | Deferred to the Windows verification phase. No claim made on behalf of a Windows build. |

`node --test tests/fixtures/web-cinema/shipping-declaration.test.mjs` checks the actual source declarations and seven synthetic policy regressions without network access. This does **not** test native process containment. Revisit real embedding only with a supported isolated surface, an independently verified enforcement boundary covering the networking processes, and a specifically authorized origin/player. A live-provider or release GO requires its own evidence.
