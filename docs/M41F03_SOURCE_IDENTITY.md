# F03 local serving identity: scoped source candidate (not physical acceptance)

The old Windows file stamp used only length, modified time and creation time. A
same-size replacement or a write followed by restoration of those timestamps
could therefore retain the earlier manifest identity. The host previously
computed the hash of a newly read block and labelled it with the requested
media ID without comparing it to the original manifest's content authority.

The candidate now queries the actual opened Windows handle using the existing
locked windows-sys 0.61.2 FileIdInfo (volume plus 128-bit file ID) and
FileBasicInfo change time. Unix retains device/inode/ctime. It reopens after the
manifest gate, checks the same opened handle and current path at completion,
and fails closed on unsupported identity or changed file. A private immutable
block-digest list is generated with the ordinary full and edge fingerprints in
one streaming pass on the same file. The public wire MediaManifest is
unchanged. The list is bounded by the existing cache cap of 2^22 1MiB blocks,
uses one 1MiB scratch buffer, and is shared through Arc rather than cloned
for each request. Before bytes can leave the serving helper, their block
digest must match the admitted private manifest. Header/geometry and existing
overflow/error handling retain their contracts.

**Actual evidence:** an isolated native Mac Rust fixture imports the exact
production manifest, file stamp and served-block modules (not copied mock
implementations); 21 target-resolved registry archives were hash checked
against the existing Cargo.lock. The locked offline library tests with one
thread passed all 6 registered tests. This includes wire equality for short,
overlapping-edge and >8MiB partially aligned inputs; exact block hashes;
oversize/empty/stale geometry; overflow; stale private digest and same-path
replacement refusal before returning bytes. Actual log SHA256
defcaf634d98e057f3c38d91f6fcc45555981894faaef45647b012d0a190481f.
These are scoped source checks, not the complete native QUIC product build.

The actual Windows ARM64 VM now has an independently rehashed portable
Rust/Cargo 1.98.0 + AMD64 target toolchain and actual compiled/linked/executed
AMD64 PE proof (not native x64 hardware). Two exact Windows-specific production
FileStamp tests are registered to demonstrate the previous predicate accepting
same-size same-times replacement and in-place rewrite, and the new
handle ID/change-time predicate rejecting them. Their isolated harness uses
the two checksum-verified locked windows-sys/windows-link crates only and no
product build. The guest refused the preflight (581,424KiB free physical RAM,
recheck 617,088KiB, required 786,432KiB). **No Windows identity test executed**;
the exact harness remains ready, no threshold change/VM configuration change.
Full Windows product/native serving test and physical peer matrix remain
required. This source candidate does not increase the accepted original prompt
count, enable Windows HLS, or update the installed app.

## 2026-12-30 02:07 IST — actual Windows AMD64 source fixture PASS

The owner ran the exact previously staged and hash-verified ordinary-sign-in console fixture on the existing Windows 11 ARM64 guest after real capacity passed. Actual compiled AMD64 PE binary SHA-256 `7b4d612a582246112efa9f98b98b9df2ac4dafa7ff94d29a924c7e957029750e`, exact production `file_stamp.rs` SHA-256 `31fd89f59d6a28784b88baf0ba64f7ccbf12a0ae9627c8e5c36db7b8fb94aae4`, matching locked windows-sys 0.61.2 and windows-link 0.2.1. Both actual tests passed (2/2, zero failed/ignored, 0.22 s): same-handle rewrite with restored times (legacy accepts; change-time refuses) and same-path same-size same-times replacement (legacy accepts; opened handle identity refuses). The exact owner console output is retained verbatim; SHA-256 `1034fa46e3c1d525bb4c60cdcf2201b797ac8d753ad58b0fbe6d57586e338565` (3,426 bytes). This supersedes the previous RAM-blocked identity test attempt. It proves the scoped production FileStamp source regression on actual Windows AMD64 emulation, not native x64 hardware, a product build, full native serving/QUIC, package or physical peers. No rerun.
