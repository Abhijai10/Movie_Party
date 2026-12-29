# M41 J: exact native release qualification

## Reproduced gap

The previous source/version/protocol marker did not qualify release profile, effective transport route, or explicit tracked-clean source authority. The actual Windows package inspector accepted an owned AMD64 PE fixture with only the old exact marker; this reproduced one red test. The analogous Mac native inspection used the same V1-only contract. Neither source/version nor an inspector record independently establishes a release profile. In particular, the newer W2 developer candidate must never be confused with the default release route.

## Source repair

- Emit an additive, exact `MP_BUILD_QUALIFICATION_V1` native marker from the actual build script's source, version, Cargo release profile, optimization, debug flags, effective transport feature and explicit tracked-clean-source build check. The old V1 source identity and protocol are untouched. Older runtime metadata remains compatible with the optional new frontend field.
- Native Mac/Windows package inspection requires the matching release-profile/default route/explicit authority marker, rejects missing and conflicting markers, and passes the inspected value into current candidate evidence. A duplicate identical marker is not a conflict. The complete candidate verifier also requires the exact marker for both current private and public candidates; older installed packages and historical records are not migrated.
- The release marker is a guard against wrong-build packaging, not cryptographic attestation. Existing exact artifact hashes, signed manifest/hosted provenance, resource/architecture/license checks and physical verification still apply. No staged W2 Windows feature is activated.

## Verification and boundaries

- Red: actual Windows package inspection unexpectedly accepted an old-marker-only owned synthetic PE, exit 1. Receipt SHA-256 `ff20ca27e5893d9e3d1e24829de6230557c26d11672186192439283c09f1a47e`.
- Green: three actual release verification suites, 69/69 tests; actual Windows fixture inspection and shared Mac marker check exercise missing, release/debug, wrong source/version/route, unattested and conflicting identity. Receipt SHA-256 `c179d4edd5887bf1ae32f92cf79adfd9bdb51d239f166b33959328a45e2599b8`.
- Pure actual Rust qualification source: 2/2 unit tests; receipt SHA-256 `f6389d98412350d9cd961d57414096c8636354e5d22a1b28bacf4b98faa8c06b`.
- Revised build script type-checked against the exact existing locked Rust dependency inputs with isolated stubbed Tauri build entry: receipt SHA-256 `bc9ae33dbb44f9f11813120a3bb71b0521f3b77841901dc25c10b5d94d72cc0a`. This is not a product build. Node syntax/diff checks passed; Cargo.lock unchanged SHA-256 `5651eed6d6d41806da09e38b14bf68588272b1ebf216c6012565f5a1e492bc35`.
- No actual new native package, install, signing, hosted dispatch, promotion, source push, provider or owner data access. J stays partial until actual matching native artifacts and hosted/physical qualification. Current original counts remain 10/22, separately Mac-local engineering 11/22.
