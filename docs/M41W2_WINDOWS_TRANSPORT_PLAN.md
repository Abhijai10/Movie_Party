# W2: Windows direct-media transport decision

**Status: Mac-local pass and actual Windows AMD64-emulated static Schannel dependency/C ABI subgate pass; developer-only candidate remains disabled by default, full Windows product-native/TLS-positive, physical and release acceptance remain open.** The macOS code uses an in-process libcurl client per source. Default Windows still starts its system curl executable for each exact range. The separately pinned native candidate is not enabled by default or permitted for a release. Do not enable HLS, new origins or mixed-platform green status on this basis.

## Proposed implementation

Port the existing narrowly typed C/Rust adapter to Windows, statically linking a separately reviewed and pinned upstream libcurl built for x86-64 MSVC with Schannel. Retain the original HTTPS hostname in the URL; resolve through the application's existing approved-destination path and direct connections only to the selected address and port. In curl, a DNS override and a pre-connect socket check serve different purposes. Keep both. Reviewing the connected peer *after* a request is corroboration, not enforcement. Keep Schannel's ordinary chain, hostname and revocation verification; no portable trust-store replacement or change to user certificates. [Address overrides](https://curl.se/libcurl/c/CURLOPT_RESOLVE.html), [socket callback](https://curl.se/libcurl/c/CURLOPT_OPENSOCKETFUNCTION.html), [hostname verification](https://curl.se/libcurl/c/CURLOPT_SSL_VERIFYHOST.html), [Schannel and native CA stores](https://curl.se/docs/sslcerts.html).

- Keep the protocol and parser in Rust: HTTPS for production, HTTP only for the already-approved owned fixture, valid returned byte totals, validators, finite bodies and deadlines. Preserve no implicit proxy, cookies, credentials, automatic redirects or alternate protocols. A redirect is a new application decision and pool, never a libcurl-followed hop. Re-resolve/check the complete approved set before the next range; discard the old pool on changed origin, addresses, retirement, error or cancellation. Do not share sockets across rooms.
- Extract only portable adapter internals; separate Windows Winsock headers/socket type/lifetime from the macOS POSIX implementation. Avoid lossy pointer-size conversions. Use the fixed C callbacks/ABI already used by Rust, not variadic Rust calls. Match Windows CRT and target architecture across the C shim, static libcurl and final executable. Confirm explicit background initialization, bounded cancellation and destruction of both handles. No render/decoder network fallback.
- No runtime discovery of a DLL from PATH or current directory. A Windows-provided curl.exe does **not** establish an available or approved linkable SDK. Do not use an arbitrary workstation or package-manager libcurl. Record the chosen upstream version, immutable archive hash/signature evidence, reviewed build options, license and notices, transitive components, CI cache key and how the build reproduces from a clean checkout. This plan selects no verified archive yet. Keep existing Windows behavior unchanged until the candidate is verified.
- A second option is WinHTTP/Schannel. Microsoft documents an address-resolution hostname override, but using it alone proves neither an approved pre-connect endpoint nor matched hostname/TLS/reuse behavior across supported Windows versions. Additional OS-specific design/evidence would be required; don't substitute this solely to avoid packaging a dependency. [WinHTTP options](https://learn.microsoft.com/en-us/windows/win32/winhttp/option-flags). The current locked reqwest dependency lacks a TLS backend in this build. Adding a TLS feature alone would not implement the pin, the connection ownership or the response bounds.

## Concrete acceptance and handoff

1. On the Mac, source-check the exact shared adapter contract, stable-version bounds, C ABI, pair of independent source leases, normalized peer address/port and signed-manifest/package inventory. Compile a candidate against the actual Windows headers and target, not a Mac substitute. The Rust target is installed locally; by itself it is not MSVC, Windows SDK, the Schannel runtime or a physical machine.
2. In a clean Windows x64 build, use the pinned compiler and dependencies, build/link the full product and inspect the PE architecture/imports, packaged mpv and notices. Require non-skipped registered tests in the Windows workflow. The existing gate is `media::direct::windows_w2::w2_windows_owned_direct_link_transport_and_hls_refusal`, not proof of the new persistent client. The historical fixture closes each response and expects one CLI child per request; retain it to compare legacy behavior. Run the separate explicit strict persistent-range fixture (five precise ranges on two independent source owners and a reopened owner, connection identifiers 0/0/1/0/2, zero process starts). It must run alone to attribute process counts. It does not prove TLS. Add controlled HTTP/TLS loopback integration: adjacent ranges reuse one accepted connection, separate seats never reuse a pool, warm idle and active cancellation terminate under the original time limits, and re-open creates an independent pool. Use disposable trust only in an isolated test VM/user; never alter normal user trust.
3. Compare against the exact previous packaged Windows build with identical bytes, 100 ms/10 Mbps shaped source, cold/warm runs and retained failures. Retain existing signed direct MP4/WebM and still reject unsupported HLS. Exercise stale validators, changed pins, invalid/wrong-host test certificates, allowed fresh redirects, prohibited redirects and oversized/malformed range responses using controlled fixtures only. An ordinary explicit manual path remains distinct from in-app support.
4. Build and inspect the exact NSIS package at the reviewed commit; verify the installed transport, both independent native pictures and audio routes, seek/pause/rejoin and cancellation on Windows↔Windows and Mac↔Windows in both host directions. Keep physical approval and hosted provenance separate from local compilation. No installer, upload, signing, external site or live provider was used to write this plan.

### Additional scoped Mac evidence; Windows still pending

The explicit owned-origin test is in `media::direct::persistent_range_contract`. It records the server's accepted TCP connection IDs as well as response bytes, not just successful HTTP responses. Five exact ranges on two independent clients and a reopened client must produce **0,0,1,0,2**, with zero range child processes. Its acceptance listener is bound early but starts its finite 15-second work window **after** both clients initialize. macOS accepted sockets are explicitly switched to blocking before reading.

On the Mac, an isolated build of the actual scoped Rust session, destination policy, parser and C adapter (36 dependency versions/checksums matched the project lock) passed in 0.03 seconds, five exact ranges and zero child launches. A separate C ABI + real Rust fixture test independently saw the same socket sequence and exact bytes. A controlled comparison adding an identical, deliberately slow 16-second setup to both test arrangements reproduced `Connection` on the old first range and passed on the corrected arrangement; neither the server's 15-second window nor product's seven-second request budget was increased. This confirms a fixture lifetime defect. It does not prove that every historical integration failure had this cause. This was the earlier scoped proof. The later actual native library test build described below reran the fixture successfully; no full packaged application, Windows transport, installer, or Mac/Windows session was accepted.


### Shared transport owner: implemented and locally verified

The private `RangeBackend` / `OwnedRangeTransport` contract now centralizes request admission, bounded range geometry, deadlines, cancellation and retirement. Windows keeps exactly the existing bounded process request backend; the platform-specific persistent client, whose dependency/ABI/trust gate remains above, is **not** added or enabled. HLS resource switches and direct refreshes share validated pin admission. Failed revalidation, initialization, transport requests, cancellation and expired deadlines no longer leave an old pool available to a later request.

A new regression used the actual Mac in-process client, a finite owned loopback HTTP server and two exact ranges on a single owner. A pre-cancelled request returned Superseded but retained the previous socket in the old implementation: accepted connection sequence **[0,0]** rather than **[0,1]** (red log SHA256 `ac7363af67ec1e960fd0afd15966ff1db489ac76673c03b3c001e8fae8a67566`). On the fixed actual native library test build the sequence is **[0,1]**; no request is made during cancellation. Stable reuse and independent owners still produce **[0,0,1,0,2]**, zero subprocesses. This confirms a product lifecycle defect independently of the earlier fixture-lifetime defect.

The real locked/offline native test library ran 17 focused checks individually, all passed (receipt SHA256 `210a91420efae37b93e7d400145b1c1b71ec3f2c51eaa99f8f780a2ab58cb352`): cancellation before/after backend execution, retirement/errors/failed renewals, deadlines, all-address and changed-pin decisions, native IPv4/IPv6/HTTP limits, untrusted TLS, redirect/identity policy, idle cancellation and owned HLS concurrent/parallel/rendition/cold/active tests. Each actual network fixture permitted outbound loopback only. The final incremental native library also compiled the existing process adapter as a Mac test-only seam: four rechecks passed, including two actual exact curl ranges, proper headers/validator, two process launches, no child for the cancelled middle request, native cancel retirement and stable Mac socket reuse (final binary SHA256 `25814dfb9f75253a0570eff27d8409dfe58782e49cd38aedd3e3620cdc82d93f`; receipt SHA256 `d9228e6e55f559269e968f9d14e246bcf8f552a247256197cfd3a5b6320f2329`). The explicit process-count tests ran individually with their intentional ignore flags overridden. Compilation emitted the existing nonfatal rust-objcopy/libLLVM strip warning; this is not a verified release build.

The common private seam is ready for a separately pinned, built and verified native Windows backend. It does not certify Windows execution, immediate in-flight CLI cancellation, Schannel or physical readiness. The actual existing ARM64 Windows VM standalone AMD64 PE compiled/linked and launched, but exited 11 at an architecture self-check; the subsequent Winsock/SSPI checks did not run. Rust/Cargo and NSIS were absent. This is neither a native x64 physical test nor a product test. Keep original W2 and the corresponding packaging/mixed-platform qualification open.


The exact-case runner `scripts/verification/run-explicit-native-gates.mjs` now wires the Mac ignored strict persistent and legacy comparison tests into native source CI and staged RC. Windows source CI runs the runtime-independent migration test; the staged Windows plan separately retains the existing direct-media/CLI decode/refusal test with exact one-test selection and actual execution count. The missing persistent Windows implementation is not a staged pass and is not claimed by the legacy gate. On Mac the actual new runner passed its three selected tests (the 39-case migration crash matrix; TCP reuse 0/0/1/0/2 with zero child launches; two exact legacy ranges, two children and none on cancellation); every named test was listed and one pass, zero failed/ignored was required. Local receipt SHA256 `9b0848e68aa7f0c202f589acc17d9a0a841055cff685e968c1e2140736d0a6ee`. No hosted CI, native Windows or release action took place.


## December 29: actual portable toolchain prerequisite and gated native source

- Existing Windows 11 ARM64 VM: independently verified portable Rust/Cargo
  1.98.0 with ARM64 host and AMD64 target, existing MSVC 14.44.35207 and SDK
  10.0.26100.0. All four official signed-manifest-bound components installed
  into one local prefix, 190 files / 723,213,834 bytes, independently rehashed.
  An actual AMD64 PE 8664 / PE32+ target compiled, linked and launched:
  bits=64, target=x86_64, IsWow64Process2 success, process=0x0000,
  native=0xAA64, win32_error=0. This resolves the prior bad architecture
  assumption, not physical native x64 hardware. Guest receipt SHA256
  563dd8c78a8fde292e4cb0cf34c8a20c815f906da172854eb97168a44b37f8a8.
- [Pinned curl 8.24.0 source](../../scripts/release/windows-native-curl-pin.json)
  matches the official publisher archive (3,043,492 bytes, SHA256
  fc2186817a3966cc99567da5d7284bcd5ed0538d654a634f666ebeeeebe4b174), detached
  signature and separately pinned publisher key
  27EDEAF22F3ABCEB50DB9A125CC908FDB71E12C2. Actual gpgv exited 0; all
  4,612 archive entries, 22,659,349 expanded bytes, safe regular files and
  directories only, unique case-insensitive paths. This is the current
  security-fixed stable release, including the Schannel resumption fix
  [CVE-2026-115529](https://curl.se/docs/CVE-2026-115529.html). No unsigned
  substitute or package manager library. Full upstream COPYING retained.
- Candidate feature w2-windows-native-candidate is off by default and refuses
  release profile, approved release source marker, non-Windows build host,
  non-MSVC/non-AMD64 target and mismatched CRT. The explicit pinned-header
  inventory and locally reviewed static-library digest must match. The
  Windows C branch uses Winsock's socket type, fixed pre-connect address/port,
  version/Schannel/protocol checks, and ordinary chain/name/revocation
  verification. Proxy and netrc are compiled out and the two exact absent
  option families must return UNKNOWN_OPTION; unexpected setopt results are
  rejected, not ignored. No runtime DLL discovery, side fallback, or HLS on
  Windows. The same private Rust owner and no automatic redirects remain.
- Exact standalone Mac product C-shim + Rust C ABI harness: real 2/2
  loopback tests, TCP connections 0/0/1/0/2, zero forbidden-port sockets,
  active no-progress cancellation returned in 2ms; no media or provider
  request. Receipt SHA256 e88abdc65364151e12142c7ef2b56e1d6bc7db140173b38dc3555c69b43664b9.
  Exact build-contract Rust type-check against existing locked dependencies
  also passed under an isolated Tauri stub (not product build), log SHA256
  5b5732391524824ebe5f701e09edb12d5aa1eed28261cb90bd41b424cffd7ca1.
  The [F03 file identity/source repair](M41F03_SOURCE_IDENTITY.md) has separate
  actual Mac source test evidence; Windows-specific fixture remains pending.
- [Bounded static dependency recipe](../../scripts/verification/build-w2-windows-static-curl.ps1)
  uses already installed verified CMake 3.31.6-msvc6, Ninja 1.12.1, ARM64-host
  AMD64 MSVC linker/compiler and SDK executables, exact signed-source hash,
  one sequential build worker, static libcurl, Schannel-only HTTPS/HTTP,
  no optional third-party libraries, no external download or global changes,
  local owned prefix, exact generated CMake/headers/COFF inspections and
  actual standalone C ABI PE/runtime tests. It is prepared, **not run**.
  The actual guest RAM check (617,088KiB free versus 786,432KiB for F03
  and 1GiB for this dependency compile) prevents starting the next build.
  No threshold lowering, guest reconfiguration or user application shutdown.
  Static archive hash, actual Windows compiled option behavior, native
  loopback/TLS (including trust-positive test in an isolated authorized
  profile), product native test run, Windows package and physical peers
  remain distinct acceptance gates. No release, push or installed change.

The original strict persistent pool test and the native candidate's new
decoder test are registered under the explicit candidate feature. Run each
singly on the actual Windows target with the verified static prefix/digest,
never by matching zero tests or enabling a release build. The ordinary legacy
Windows test retains its original per-child expectation and default mode.
The existing Mac acceptance is not broadened by these candidate source
changes.

## 2026-12-30 02:07 IST — actual owner W2 controlled dependency configuration failed

Actual owner verified prepared portable Rust/Cargo and normal current-user session, fresh 1,192,104 KiB RAM free, C:139,477,577,728 bytes; the exact F03 identity fixture then passed 2/2 on actual Windows AMD64 emulation (separate [F03 evidence](M41F03_SOURCE_IDENTITY.md)). The same exact one-command handoff proceeded to W2 and verified archive-list, archive-types, archive-extract and vswhere. The CMake configure child actually exited 1 before any static dependency build or ABI test. Original owner console SHA-256 `1034fa46e3c1d525bb4c60cdcf2201b797ac8d753ad58b0fbe6d57586e338565` (3,426 bytes). The exact invocation-owned configure stdout/stderr are requested read-only; root cause not inferred and no repeat. Windows persistence remains disabled by default, no release/product compile/package/physical or TLS-positive acceptance. Earlier preflight refusal remains historical evidence.

### Actual configure-log diagnosis (02:09 IST) and narrow W2-only candidate

Read-only exact owner configure stdout 160 B SHA-256 `f4fb36f1f711d8d572f5c4c5768fb4baadffcb6625170b60550aea20dfcd1852`, stderr 1,278 B SHA-256 `ae448f0271c4e2bc183cff3e9623e56d154405e08c58788f6e3e93ecbc900187`: CMake 3.31.6-msvc6 detected MSVC 19.44.35228.0 and curl 8.24.0, then generated `CMakeRCCompiler.cmake:1` could not parse the ordinary Windows SDK RC executable path containing native `\P` (invalid character escape during Windows-MSVC enable_language). This is an observed CMake argument serialization defect rather than a Schannel/security/source failure. Actual owner diagnostic text SHA-256 `9ab589cca33d6aae8ea604334eebe2fd40c49e0b00e3faa0f6ac7f6c1627e5a3` (2,618 bytes).

The exact runner now normalizes only paths passed to CMake (the selected verified executable paths, source/build/install locations); native tool execution and hashes, dependency/source pin, profile, strict checks, capability and resource guards unchanged. The exact reverse transformation reproduces the original runner `8549b075db7a47fcf08459cce0af616433660e0f88f053170b5a450f969fd063`. Revised runner SHA-256 `34354857f48e85b74fe8b23450f21283c49e5e9eb8df3b49d164736e504365f7`, exact staged five-file manifest `169985023fbd10cec1bd71d3e495c8d2fe41ad50b6ff5da63c4a26844a81d397`. Pending actual W2-only run on the same signed-in guest with the fresh unchanged guards; F03 is not repeated. No static linkage or ABI pass is claimed in advance.

### Actual revised static Schannel dependency and C ABI gate PASS (02:16 IST)

The revised runner completed all 15 actual steps in the owner's ordinary Windows console on the existing ARM64 guest. CMake configure now passed, followed by static build, owned prefix, exact header/COFF inventory, actual C shim compile/archive, Rust AMD64 ABI link/PE/import checks, exact two test registrations and actual loopback execution. The retained original CMake configuration red and the actual narrowly revised green establish the path-representation correction, without changing the verified toolchain, source or security profile.

- Exact static archive: 2,436,736 bytes, SHA-256 `4e15e069a0e561efecb6e0b2b3f9ad58bd2ecb08631dd939c798ad184e89fbcf`, 12 exact public headers, 193 AMD64 COFF objects, owned local prefix. The pinned archive/source, pin, shared C shim and ABI probe digests match the reviewed inputs. No libcurl DLL substitution.
- Exact probe PE SHA-256 `06eaee0bf813cafbbfeba2aa66712464e4d11a2deabe5f766635bae21edd2c1c`. Both actual tests PASS, zero failed/ignored, 0.22 s. Cancellation 129 ms, exact reused connection IDs 0/0/1/0/2, forbidden pre-connect count 0.
- Exact owner console SHA-256 `45f4a068162f948cb25cd3fc6391bc38698edfd7072cb960c39c44ce735a07c2` (3,569 bytes); independently parsed and scope-checked owner-provided JSON line SHA-256 `b426c2b007623e343efe055c47177ceae7ef93be71a4bfa3fed89526e0c5b219`. Guest-produced binary and archive digests are reported from the verified runner, not independently re-read from a guest filesystem in this session.
- Receipt explicitly says GuestNativeX64Hardware=false, ProductBuild=false, ProductTest=false, ReleaseEnabled=false, TLSPositiveAcceptance=false. F03's separate exact Windows source fixture also passed2/2. This is a genuine Windows emulated source/ABI subgate, not complete Windows W2, Mac/Windows physical matrix, product linkage, TLS trust-positive acceptance or release evidence. The candidate's default-off and release refusal remain unchanged. Keep the precise tested prefix/receipt for any separately reviewed next developer-only product-native compile; do not promote the library digest to the release pin.
