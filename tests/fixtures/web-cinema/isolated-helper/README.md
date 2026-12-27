# Owned, non-shipping Cinema helper prototype

This is a normal render test for a page owned by this project. No new website or playback option is enabled in Movie Party. Production never invokes Docker. This is not a general browser proxy or a solution for DRM, paid sites, unapproved publishers, logins or advertisements.

The host owns a catalog of one fixture identifier, never accepts URLs, and talks only to the exact loopback listener it created, with a fixed byte limit, content type, hash and no redirect. An unmapped identifier returns before a connection. The guest receives only the validated public fields via a one-use argument; it does not get a host listener, generic fetch API, clipboard, profile, directory or Docker socket. Chromium uses a pipe inside the guest, not a TCP debugging port. Content Security Policy disallows subresources. The guest's network namespace has only loopback, enforced outside Chromium, not by navigation interception.

Two independent checks are required for the actual helper result: host inspection of the created but not started container, plus a receipt from inside the guest showing nonroot, read-only root, no new privileges, zero effective capabilities, loopback-only interfaces, and a successful Chromium layout. A preflight or green policy test is not a browser result. Code does not pull an image or modify other containers.

    node --test tests/fixtures/web-cinema/isolated-helper/helper.test.mjs
    node tests/fixtures/web-cinema/isolated-helper/helper.mjs --owned-offline

The first command checks policy and the actual local resource broker only. The second is an explicit private test on a running local OrbStack, with the pre-reviewed Linux ARM64 Microsoft Playwright 1.66.0 image already cached (digest in source). Failure is not an instruction to weaken seccomp, grant capabilities, disable the Chromium sandbox or publish a debugging port. The image is not redistributed or suitable here for non-owned sites.

## Real publisher enablement is separate

A production adapter must have publisher permission for the specific embedded route; exact reviewed HTTPS authority and case-sensitive path/resource IDs, methods, media type, byte limit and authentication policy must be declared. The guest still has no socket. A separately reviewed trusted host adapter would map narrow resource IDs (never arbitrary URLs) to that allowlist, verify every DNS answer before connection, pin the approved public address while checking TLS hostname/certificate, and recheck exact peer and scope on every new connection. For the first rollout, reject all redirects, arbitrary queries, cookies, WebSocket, downloads, popups, off-origin scripts/subresources, and any capability not in the finite declaration. Privileged room commands and provider tokens are not available to rendered sites. Revocation and room/privacy changes must retire all existing grants. Sites needing unsupported dynamic navigation, third-party services, or vendor-protected playback remain manual/unsupported unless a separate authorized integration meets these prerequisites.

No production broker or remote grant has been implemented. The current fixture deliberately has no live catalogue entries. A local Settings wishlist is not an authorization record.

Primary references: [Docker none networking](https://docs.docker.com/engine/network/drivers/none/), [Microsoft Playwright Docker test images](https://playwright.dev/docs/docker), [Apple local network privacy](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy).

### Owned HTTPS integration proof (still no web playback)

`node tests/fixtures/web-cinema/isolated-helper/verify-owned-https.mjs` performs a separate host-broker integration test. It needs Node and an OpenSSL CLI. It creates a one-day, test-only TLS identity in its own temporary directory and removes that directory; no trust-store installation, external DNS, packages or real publisher request occurs.

Inside that test the only resource identifier is `owned-scene-v1`. The only destination is the one loopback HTTPS listener the fixture itself bound, with fixed host/SNI, exact path and sealed response size/type/hash. The trusted lookup callback supplies only its approved address. TLS hostname and certificate verification remain on. A second independent listener counts TCP connections before HTTP, so a rejected redirect cannot be mistaken for a page that was visited but ignored later. The eight cases check the single admitted request, unknown resource, unlisted address set, unsupported redirect, changed bytes, wrong certificate hostname, and grant retirement before and during a read. Registry entries cannot enter this fixture. No guest browser was launched by this test; it does not claim production DNS enforcement, media support or eligibility for remote sites.


### Browser profile is not browser permission

The two development recipes use different Node and Chromium paths. The closed profile table generates the fixed guest program for the reviewed Playwright image or, for source review only, the Debian headless recipe. No caller-supplied binary, environment variable, image tag or digest selects a guest. A Debian plan requires all three recipe file hashes, but is **not** a launch approval. There is no runnable Debian identity or launcher flag. A separate review must bind the eventual verified image ID, platform, browser version and independent containment results before it could be admitted.

An actual future guest receipt must include the Chromium DevTools-reported product version as well as the expected executable. Inside the Linux test guest, the running browser process's executable inode and device must match the reviewed binary; failure is not bypassed. Source/unit fixtures cannot certify that the guest can run, that the browser sandbox starts, or that any website works.
