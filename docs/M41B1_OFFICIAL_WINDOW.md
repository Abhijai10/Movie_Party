# Explicit official-site windows (B1 slice)

**This is a local browser handoff, not a new in-app provider player or sign-in integration.** The normal YouTube embed and authorized native-media routes are unchanged. A guest joining, a content selection changing, pressing Ready, or enabling a preference must never open a separate browser.

| User action | Authority and effect |
| --- | --- |
| Open the current YouTube title separately in a room | Main window submits the expected room, generation, preview/selection and player lease. Native code validates the current host/guest role and exact canonical title. |
| Open a discovery listing’s official title or service home page | Native code resolves the canonical known service destination. Both the discovery home and exact title are playback fallbacks, even when no title URL is supplied. An active room rejects these entry points. |
| Open a saved official title | Native code resolves the locally stored resumable title/episode from its session ID, including a second read after confirmation. Removed, changed or ineligible history does not open. |
| Open the official site in account settings | Separate setup action. Only a fixed, native-known service home page may open without the playback-window preference; a supplied title never uses this exception. No account or entitlement is inferred. |
| Manual website rooms | Each viewer chooses a public page locally. Handoffs are off by default; after a native Yes/No confirmation, the existing public destination and live-room checks run before the OS may open it. A declined or stale prompt never even starts a DNS lookup. An independent manual page is not synchronized playback, and joining never enrolls or opens a site. |

The **Allow website handoffs** preference starts off, including when older local settings omit the field. If enabled, each playback handoff still needs the local native Yes/No confirmation; the dialog lists the exact destination. No, closing, missing approval, or changed settings/room/selection/privacy state do not dispatch. Confirmations are per app instance, never stacked or sent to a peer, single-use, and rejected after 60 seconds. Saved-title and manual URL forms read the same native preference when showing their local action. Their checks cannot open a site. Playback controls in the separate browser are not synchronized.

## Verification and limits

The native fixtures use real local runtime state, including a two-peer loopback room, and fake dialog/opener callbacks. The rendered discovery and settings fixtures use synthetic catalogue data and mock IPC, with outbound traffic refused. These establish which action is selected and whether it may reach the opener. They do **not** establish a real provider login, title access, a working remote website, a physical native dialog or Windows playback.

See [W1’s origin and platform inventory](M41W1_LINK_AUTHORITY.md) for route-specific evidence. Default-denied sites, title/region uncertainty and platform-specific gates are not relaxed by this change. Physical Windows and cross-platform W2 transport/playback remain separate from this slice.
