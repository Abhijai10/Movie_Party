# Explicit official-site windows (B1 slice)

**This is a local browser handoff, not a new in-app provider player or sign-in integration.** The normal YouTube embed and authorized native-media routes are unchanged. A guest joining, a content selection changing, pressing Ready, or enabling a preference must never open a separate browser.

| User action | Authority and effect |
| --- | --- |
| Open the current YouTube title separately in a room | Main window submits the expected room, generation, preview/selection and player lease. Native code validates the current host/guest role and exact canonical title. |
| Open a discovery listing’s official title or service home page | Native code resolves the canonical known service destination. Both the discovery home and exact title are playback fallbacks, even when no title URL is supplied. An active room rejects these entry points. |
| Open a saved official title | Native code resolves the locally stored resumable title/episode from its session ID, including a second read after confirmation. Removed, changed or ineligible history does not open. |
| Open the official site in account settings | Separate setup action. Only a fixed, native-known service home page may open without the playback-window preference; a supplied title never uses this exception. No account or entitlement is inferred. |
| Switch the current verified public YouTube player to managed Chromium | Requires the same local opt-in, a fresh eligible compatibility error, and a separate native confirmation. A one-use native permit rechecks the title, player lease, preference and privacy generation at the process spawn boundary; returning to Cinema does not require external-window permission. No additional provider is enabled. |
| Manual website rooms | Each viewer chooses a public page locally. Handoffs are off by default; after a native Yes/No confirmation, the existing public destination and live-room checks run before the OS may open it. A declined or stale prompt never even starts a DNS lookup. An independent manual page is not synchronized playback, and joining never enrolls or opens a site. |

The **Allow website handoffs** preference starts off, including when older local settings omit the field. If enabled, each playback handoff still needs the local native Yes/No confirmation; the dialog lists the exact destination. No, closing, missing approval, or changed settings/room/selection/privacy state do not dispatch. Confirmations are per app instance, never stacked or sent to a peer, single-use, and rejected after 60 seconds. The room’s separate-site button, saved-title and manual URL forms read the same native preference when showing their local action. Their checks cannot open a site. Manual official-site windows do not synchronize playback. A separately confirmed managed YouTube player still needs fresh player evidence before it can synchronize.

## Verification and limits

The native fixtures use real local runtime state, including a two-peer loopback room, and fake dialog/opener callbacks. The rendered discovery and settings fixtures use synthetic catalogue data and mock IPC, with outbound traffic refused. These establish which action is selected and whether it may reach the opener. They do **not** establish a real provider login, title access, a working remote website, a physical native dialog or Windows playback.

See [W1’s origin and platform inventory](M41W1_LINK_AUTHORITY.md) for route-specific evidence. Default-denied sites, title/region uncertainty and platform-specific gates are not relaxed by this change. Physical Windows and cross-platform W2 transport/playback remain separate from this slice.

## Retained compatibility commands

The native `launch_provider` and `open_provider_browser` commands remain registered for the existing chooser/session contracts. Their exported frontend wrappers have no active production screen caller. A fresh compatibility browser or an existing-browser window now requires the primary window, the device's playback handoff opt-in and native Yes/No confirmation for the actual canonical destination. A native permit is checked again at the operating-system spawn; completion of a slow startup cannot attach to a different room or chooser. Reading status and attaching an already-present verified session do not spawn another window. These legacy browser commands retain their existing public YouTube-only managed admission. The separate fixed-homepage Account Settings action is unchanged. The implementation does not grant new providers, profile access or rights to a title.

## Playback details for a selected public YouTube title

Open **Playback details** below the current YouTube player. Its eight rows distinguish what this device knows about each viewer: account (never inspected), title access, selected title identity, in-app rendering, mirroring (not enabled), player readiness, the last evidenced playback command, and timeline match (not inferred). A guest receiving the selection has not thereby loaded the title. A match, a recent player observation, and a successful individual command each answer a different question. Preview, private and retired rooms do not show unsupported facts.

A host can attribute the other viewer’s report only to the single currently connected member, for the selected revision, within the receipt freshness window and against the current authenticated connection generation. A changed/reconnected member cannot inherit another seat’s proof. The room’s operation, source context, action and reported position must agree before a successful command is shown. The details never grant permissions, inspect credentials, open a site, or change synchronization. An official site or provider operating outside Movie Party remains independent.

## Returning from an ordinary service website

From a saved official title or a catalogue offer, explicitly open the service and approve the native dialog. The setup screen keeps the selected task and offers **Continue to manual room**. Sign in on the service if needed, return to Movie Party yourself, then choose whether to continue. Returning focus alone does nothing. An external website cannot redirect the app, prove your account signed in, prove this title is available, or synchronize video through this flow. For a supported public YouTube link, the normal in-Cinema check is unchanged.

The continuation is local to one running instance, valid once for at most ten minutes. Selecting another title, episode or region, editing the link, changing the native browser preference or privacy scope, removing the saved title, or creating another room invalidates the old action. A missed, refused or expired browser step never prevents starting a new manual room explicitly. There is no new callback scheme, cookie access, provider credential, persistent return token, or peer-to-peer account message.
