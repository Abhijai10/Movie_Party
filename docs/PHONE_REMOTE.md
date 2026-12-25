# Phone remote on a private Tailscale connection

1. Put the laptop and phone on the authorized Tailscale network. Leave Movie Party open on the laptop.
2. On the laptop, open **Phone remote** from Home or Settings and choose **Start remote**. Scan its QR code on the phone, or copy the displayed private address into Safari or an Android browser.
3. Enter the current six-digit code and a name for the phone. A code pairs one phone and expires. Use **New code** on the laptop when needed.
4. The phone controls the laptop only; it cannot play a movie or become the host. Playback depends on both the phone’s permission and the laptop’s current room authority. To remove it, use **Revoke access** in the laptop’s paired phones list. **Turn remote off** stops the desktop listener.

Keep the listener on Tailscale; do not forward its port, expose it on a public proxy, or publish these files as a remote access service. The code is not part of the copied address or QR. The operational page is served by the desktop at the displayed private HTTP address and only works while that desktop is reachable.

## Scoped phone remote (protocol 2)

The page reads the current desktop instance, ordered state and allowed controls. It does not offer controls for an absent, ended, error, manual/unsupported, loading or unverified movie. A host may grant shared controls to a compatible guest; the host remains the sole authority and checks the exact current source and grant for every request. A guest on an older build lacking the verified shared-control grant/source fields stays host-only. Normal authorized room discovery, membership and host-operated playback are unchanged; mixed-version physical acceptance is not implied.

Every tap is bound to the desktop instance, phone grant, applicable room/role and (for transport) its current source, before it is queued. Watchlist ticks are global to that paired desktop, not to the current room. If a response is lost or malformed, the same intent is used for reconciliation; a successful HTTP status alone never means a message was sent. An ambiguous result is shown honestly. A committed request's bounded retry receipt stays available for five minutes; expired intents, old room/source/grant scopes and previous listener/runtime instances cannot apply to a replacement.

After upgrading the desktop, reload an older phone tab from the same private address. Older page mutations without protocol 2 scope are refused, not silently retargeted; existing valid pairing credentials can be reused on reload. Stopping/restarting the listener retains the paired-device rows but retires old taps. Revoking or forgetting a phone clears its displayed sensitive content and cancels its local pending actions; another authorized paired phone is independent. Drafts are retained after an uncertain failure, never cleared by a stale reply or saved to local storage.

## Optional browser shortcut

- iPhone Safari: use the Share menu’s **Add to Home Screen** action ([Apple guide](https://support.apple.com/guide/iphone/bookmark-a-website-iph42ab2f3a7/ios)).
- Android Chrome: use the menu’s **Add to home screen** / **Create shortcut** action if available ([Chrome guide](https://support.google.com/chrome/answer/15085120?co=GENIE.Platform%3DAndroid)).

This is an optional bookmark to the private address, not an APK, IPA, offline app, or PWA. The private HTTP service does not ship a service worker; a shortcut does not make a private HTTP address a browser secure context.

## Isolated developer preview and artifact

- `pnpm dev --host 127.0.0.1` → `/src/test-ui/mobile-remote.html` loads the shipped HTML, stylesheet and JS with clearly marked synthetic room responses. The fixture cannot pair with or control a real laptop. Do not use your personal profile for automated testing.
- `node scripts/export-mobile-web.mjs target/m33b-remote` exports those same three files, a copy of these instructions and a checksummed manifest. It refuses an existing destination or one outside the repo’s ignored `target/` directory. These files on their own are not an operational remote: the commands still need the approved Movie Party desktop binary. Do not put release packages in Downloads before release acceptance.
