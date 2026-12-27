# Manual upgrade and recovery rehearsal

Movie Party does not download or replace itself. A notification, automatic installation or delta/resume flow is not part of this app. Finish the room and quit the app before replacing it. If the download is interrupted, offline or short on disk space, keep the working installation and retry the **download**, not the installation.

## Before replacing an installation

1. Use a trusted copy of the project and its pinned release authority. Verify the expected **version**, full **source commit**, signed **channel**, **protocol**, peer compatibility and platform before installation. Do not trust a public key supplied alongside an unknown download.
2. For a supported packaged set, match `Movie-Party-v<version>-<sha12>-macos-aarch64.app.zip` to an ARM64 Mac or `Movie-Party-v<version>-<sha12>-windows-x64-setup.exe` to a supported x64 Windows system. A release metadata signature and OS publisher trust are different checks. Use the [complete-set procedure](RELEASE_PROCESS.md) and [metadata verification](RELEASE_INTEGRITY.md). A checksum from the same unverified directory does not authenticate a package. An exact signed older release is still not the intended newer release.
3. Quit active sessions. Independently preserve and verify a consistent backup of the existing compatible profile and keep the working application version. Do not copy only a live SQLite main file while its WAL may still contain data. If space is inadequate for both copies or the platform evidence, trust, or compatible peer range is unknown, **stop before replacement**.

## If startup fails

- No profile upgrade or new writes: verify the original application and its independent compatible profile are still intact before reverting. Retain the failing candidate and relevant non-secret diagnostics separately.
- Data upgraded or new work exists: preserve the entire new profile separately and keep it unchanged. Never point an old application at a newer database or restore an old copy on top of later work. A rollback rehearsal uses a **separate matching backup copy**; it does not recover new writes into the older schema. If the original app/profile pairing or re-import path is unknown, stop and recover with a compatible newer build instead.
- A missing platform key is not an invitation to rotate identity. A copied key label does not prove the original OS key works. Keep the old profile and platform key available; do not try to recover by replacing either without a verified recovery method.

## Local evidence and limits

- Source snapshots `4245e83` (0.9.11) and `761a3a8` (0.9.12) both declare schema 12; their SQLite implementation files are identical. The initial 0.9.13 source at `0b64bc5` also declares 12. The current candidate declares 13. The test seeds recorded schema steps and synthetic records, **not** a real historic OS installation.
- Explicit native fixture: `cargo test -p movie-party --lib --locked --offline -- --ignored m41i_owned_upgrade_crash_matrix --nocapture`. It creates only a fresh disposable directory and its own child test processes. It interrupts every migration before its transaction, after its SQL/version stamp but before commit, and just after commit. Each of 39 cases checks exact schema shape, integrity, previous data and a later write across reopen.
- `m41i_legacy_schema_twelve_profile_data_survives_current_upgrade_and_reopen` checks synthetic identity metadata, friend trust, device grant bits, watchlist, schedule answer, recent session, privacy settings, cache metadata, retained file and chat. `m41i_refusing_future_profile_keeps_file_bytes_and_journal_mode` checks a refused future-schema file remains byte-identical with its original journal mode.
- Still **not verified by these fixtures**: existing OS Keychain/Credential Manager access, real binary replacement, OS deep-link/companion registration, compatible playback with a different installed peer, full Windows/macOS install and rollback, interrupted OS-level replacement, measured low-disk installation behavior. Do not mark a release ready based on the fixture matrix.
