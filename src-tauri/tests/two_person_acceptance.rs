//! M24A — two-person Local Perfect acceptance matrix.
//!
//! These tests drive the production `AppRuntime` over the loopback QUIC
//! transport with an injected `FakeKeyStore`, a fresh database per participant
//! and a fresh cache root per participant. They cover the edge cases that were
//! not already pinned by `m2_integration` (live play/pause/seek, readiness,
//! starvation, reconnect), `m3_closure` (range server, cache contention) and
//! `m3_m4_e2e` (manifest + transfer).
//!
//! Nothing here launches the packaged app or touches the keychain.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

mod common;

use movie_party_lib::app_runtime::{AppRuntime, AppSnapshot};
use movie_party_lib::network::tailscale::{readiness_from_error, TailscaleError};
use movie_party_lib::room::invite::parse_invite;
use movie_party_lib::storage::sqlite::MoviePartyDb;

static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// `MOVIE_PARTY_DEV_LOOPBACK` is process-global. Every test holds this lock for
/// its whole body so one test cannot flip the transport under another.
fn env_lock() -> &'static Mutex<()> {
    ENV_LOCK.get_or_init(|| Mutex::new(()))
}

fn unique_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("mp24a_{tag}_{}", uuid::Uuid::now_v7().simple()));
    std::fs::create_dir_all(&path).expect("create temp dir");
    path
}

/// A runtime with its own database and cache root — the "fresh isolated
/// database" a real participant starts from.
fn fresh_participant(tag: &str) -> (AppRuntime, PathBuf) {
    let dir = unique_dir(tag);
    let runtime = common::isolated_runtime();
    runtime.init_db_at_path(&dir.join("movie_party.db"));
    runtime.init_cache_root_for_test(dir.join("cache"));
    (runtime, dir)
}

fn write_media(tag: &str, size: usize) -> PathBuf {
    let path = std::env::temp_dir().join(format!("mp24a_{tag}_{}.mp4", uuid::Uuid::now_v7()));
    let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, data).expect("write media");
    path
}

async fn poll<F>(runtime: &AppRuntime, deadline: Duration, mut predicate: F) -> AppSnapshot
where
    F: FnMut(&AppSnapshot) -> bool,
{
    let start = Instant::now();
    loop {
        let snapshot = runtime.snapshot();
        if predicate(&snapshot) {
            return snapshot;
        }
        if start.elapsed() > deadline {
            return snapshot;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn invite_of(snapshot: &AppSnapshot) -> String {
    snapshot
        .room
        .invite_code
        .clone()
        .expect("a created room has an invite")
}

fn cleanup(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s01_fresh_isolated_databases_hold_separate_identities() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

    let media = write_media("s01", 2_500_000);
    let (host, host_dir) = fresh_participant("s01_host");
    let (guest, guest_dir) = fresh_participant("s01_guest");
    assert_ne!(
        host.device_identity_for_test().device_id,
        guest.device_identity_for_test().device_id
    );

    let host_snapshot = host
        .create_local_party(Some(media.to_string_lossy().to_string()), false)
        .await
        .expect("host creates the party");
    assert!(host_snapshot.media.is_some());
    assert!(host_snapshot.error.is_none());

    guest
        .join_party(invite_of(&host_snapshot))
        .await
        .expect("guest joins");

    // Each participant persisted its own identity in its own database.
    let host_db = MoviePartyDb::open(host_dir.join("movie_party.db")).expect("open host db");
    let guest_db = MoviePartyDb::open(guest_dir.join("movie_party.db")).expect("open guest db");
    let host_row = host_db.get_identity().expect("host identity").expect("row");
    let guest_row = guest_db
        .get_identity()
        .expect("guest identity")
        .expect("row");
    assert_eq!(
        host_row.device_id,
        host.device_identity_for_test().device_id
    );
    assert_eq!(
        guest_row.device_id,
        guest.device_identity_for_test().device_id
    );
    assert_ne!(host_row.device_id, guest_row.device_id);
    assert_ne!(host_row.public_key, guest_row.public_key);

    let guest_snapshot = guest.snapshot();
    assert_eq!(
        guest_snapshot.room.room_id, host_snapshot.room.room_id,
        "both sides agree on the room"
    );
    assert!(guest_snapshot.network.connected);

    host.leave_party();
    guest.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    let _ = std::fs::remove_file(&media);
    cleanup(&host_dir);
    cleanup(&guest_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s02_tailscale_offline_refuses_then_serves_when_available() {
    let _guard = env_lock().lock().await;
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    // The owner's Tailscale daemon may be running: force the unready readiness
    // through the runtime's test-only seam (compiled out of release builds)
    // instead of depending on ambient machine state.
    let media = write_media("s02", 512_000);
    let (host, host_dir) = fresh_participant("s02_host");
    host.force_tailscale_readiness_for_test(readiness_from_error(TailscaleError::CommandFailed(
        "forced unavailable for the acceptance test".to_string(),
    )));

    // With the transport unready the room must refuse with a structured
    // readiness error instead of advertising an invite nobody can reach.
    let offline = host
        .create_local_party(Some(media.to_string_lossy().to_string()), false)
        .await;
    match offline {
        Err(error) => assert!(
            error.starts_with("MP-NET-TS"),
            "offline refusal must be a stable code, got {error:?}"
        ),
        Ok(snapshot) => panic!(
            "created a room without a usable transport: {:?}",
            snapshot.room.invite_code
        ),
    }
    assert!(
        host.snapshot().room.invite_code.is_none(),
        "a refused creation must not leave an invite behind"
    );

    // "Tailscale becomes available": clear the forced-unready seam and let the
    // loopback transport stand in for a ready tailnet here because the owner's
    // Tailscale daemon is never started by a test.
    host.clear_tailscale_readiness_for_test();
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let snapshot = host
        .create_local_party(Some(media.to_string_lossy().to_string()), false)
        .await
        .expect("a ready transport serves the room");
    assert!(snapshot.room.invite_code.is_some());
    assert!(
        host.snapshot().error.is_none(),
        "the offline refusal must not stick to the new session"
    );

    host.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    let _ = std::fs::remove_file(&media);
    cleanup(&host_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s04_cold_start_invite_joins_before_anything_else_runs() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

    let media = write_media("s04", 512_000);
    let (host, host_dir) = fresh_participant("s04_host");
    let host_snapshot = host
        .create_local_party(Some(media.to_string_lossy().to_string()), false)
        .await
        .expect("host");
    let invite = invite_of(&host_snapshot);

    // The link the OS hands a not-yet-running app parses without any state.
    let parsed = parse_invite(&invite).expect("cold invite parses");
    assert_eq!(parsed.room_id, host_snapshot.room.room_id.clone().unwrap());

    // A brand-new runtime with an empty database joins straight from the link:
    // no onboarding call, no friend exchange, no earlier listener.
    let (guest, guest_dir) = fresh_participant("s04_guest");
    guest.join_party(invite).await.expect("cold-start join");
    let guest_snapshot = guest.snapshot();
    assert_eq!(guest_snapshot.room.role, "GUEST");
    assert_eq!(guest_snapshot.room.state, "LOBBY");
    assert_eq!(
        guest_snapshot.room.room_id,
        host_snapshot.room.room_id.clone()
    );

    host.leave_party();
    guest.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    let _ = std::fs::remove_file(&media);
    cleanup(&host_dir);
    cleanup(&guest_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s05_guest_joins_a_room_with_no_media_and_is_never_ready() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

    let (host, host_dir) = fresh_participant("s05_host");
    let host_snapshot = host
        .create_local_party(None, false)
        .await
        .expect("a room can exist before media is chosen");
    assert!(host_snapshot.media.is_none());

    let (guest, guest_dir) = fresh_participant("s05_guest");
    guest
        .join_party(invite_of(&host_snapshot))
        .await
        .expect("guest joins");

    // Give the guest every chance to wrongly claim readiness.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let guest_snapshot = guest.snapshot();
    assert!(guest_snapshot.media.is_none(), "no manifest to fetch");

    let ready = guest.set_ready();
    let ready_error = ready.error.clone().expect("readiness must be refused");
    assert_eq!(
        ready_error, "Media is not ready for playback. Wait for it to open, then try Ready again.",
        "must explain the current honest Ready refusal"
    );
    assert_eq!(ready.ready_vote, "waitingForMedia");
    assert!(!ready
        .participants
        .iter()
        .any(|p| p.role == "GUEST" && p.media_ready));
    assert!(!matches!(
        ready.room.state.as_str(),
        "READYCHECK" | "PLAYING"
    ));

    // The host cannot start either: there is nothing to play and the guest is
    // not ready.
    let played = host.host_play();
    assert!(played.error.is_some());
    assert_ne!(played.room.state, "PLAYING");

    host.leave_party();
    guest.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    cleanup(&host_dir);
    cleanup(&guest_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s06_play_is_refused_until_the_guest_is_ready() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

    let media = write_media("s06", 2_500_000);
    let (host, host_dir) = fresh_participant("s06_host");
    let (guest, guest_dir) = fresh_participant("s06_guest");
    let host_snapshot = host
        .create_local_party(Some(media.to_string_lossy().to_string()), false)
        .await
        .expect("host");
    guest
        .join_party(invite_of(&host_snapshot))
        .await
        .expect("guest joins");

    // The guest has not marked ready yet. Even if its media arrived, the host
    // must not enter the play protocol.
    let played = host.host_play();
    let error = played.error.clone().expect("play must be refused");
    assert!(
        error.starts_with("MP-SYNC-004"),
        "expected MP-SYNC-004, got {error:?}"
    );
    assert_ne!(played.room.state, "PLAYING");
    assert_ne!(guest.snapshot().sync.room_state, "PLAYING");

    host.leave_party();
    guest.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    let _ = std::fs::remove_file(&media);
    cleanup(&host_dir);
    cleanup(&guest_dir);
}

/// A runtime that was fetching as a guest can become a host on the next
/// command. The previous session's demand worker must die with its session:
/// it updates `state.transfer`/`state.error` without a generation check, so a
/// survivor writes the old download into the new room (M24A-M1).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s14_a_role_switch_cannot_inherit_the_old_transfer_worker() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

    let media = write_media("s14", 8_000_000);
    let (host, host_dir) = fresh_participant("s14_host");
    let host_snapshot = host
        .create_local_party(Some(media.to_string_lossy().to_string()), false)
        .await
        .expect("host");
    let invite = invite_of(&host_snapshot);
    let (guest, guest_dir) = fresh_participant("s14_guest");

    for round in 0..8 {
        guest.join_party(invite.clone()).await.expect("guest joins");
        // Let the auto-started transfer get into the chunk loop.
        tokio::time::sleep(Duration::from_millis(5 * round)).await;
        let before = guest.snapshot();
        let created = guest
            .create_local_party(None, false)
            .await
            .expect("the guest becomes a host");
        assert_eq!(created.room.role, "HOST");
        assert_ne!(created.room.room_id, before.room.room_id);
        tokio::time::sleep(Duration::from_millis(120)).await;
        let after = guest.snapshot();
        assert!(
            after.transfer.is_none(),
            "round {round}: the old download leaked into the new room: {:?}",
            after.transfer
        );
        assert!(
            after.error.is_none(),
            "round {round}: the old session's error leaked: {:?}",
            after.error
        );
        guest.leave_party();
    }

    host.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    let _ = std::fs::remove_file(&media);
    cleanup(&host_dir);
    cleanup(&guest_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s09_a_lost_source_fails_the_fetch_then_recovers() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

    let media = write_media("s09", 4_000_000);
    let bytes = std::fs::read(&media).expect("read media");
    let (host, host_dir) = fresh_participant("s09_host");
    let host_snapshot = host
        .create_local_party(Some(media.to_string_lossy().to_string()), false)
        .await
        .expect("host");

    // The source disappears before the guest can fetch a single chunk. This is
    // the deterministic form of "the transfer was interrupted": no chunk of
    // the file is reachable.
    std::fs::remove_file(&media).expect("remove source");
    let (guest, guest_dir) = fresh_participant("s09_guest");
    guest
        .join_party(invite_of(&host_snapshot))
        .await
        .expect("guest joins");

    let fetched = guest.guest_fetch_media().await;
    let error = fetched.expect_err("a missing source must not report success");
    assert!(
        error.starts_with("MP-"),
        "transfer failure must carry a stable code, got {error:?}"
    );
    let failed = guest.snapshot();
    assert!(failed.media.is_none() || failed.transfer.is_none());
    let ready = guest.set_ready();
    assert!(
        ready.error.is_some(),
        "an incomplete transfer must never mark the guest ready"
    );

    // The owner restores the file (or points at the same file again). The same
    // room recovers without a restart.
    std::fs::write(&media, &bytes).expect("restore source");
    guest
        .guest_fetch_media()
        .await
        .expect("fetch recovers once the source is back");
    let recovered = poll(&guest, Duration::from_secs(10), |snapshot| {
        snapshot.media.is_some()
    })
    .await;
    assert!(recovered.media.is_some());

    host.leave_party();
    guest.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    let _ = std::fs::remove_file(&media);
    cleanup(&host_dir);
    cleanup(&guest_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s10_a_second_runtime_resumes_from_the_shared_partial_cache() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

    let media = write_media("s10", 2_500_000);
    let (host, host_dir) = fresh_participant("s10_host");
    let host_snapshot = host
        .create_local_party(Some(media.to_string_lossy().to_string()), false)
        .await
        .expect("host");
    let invite = invite_of(&host_snapshot);

    let cache_root = unique_dir("s10_cache");
    let first_dir = unique_dir("s10_first");
    let first = common::isolated_runtime();
    first.init_db_at_path(&first_dir.join("movie_party.db"));
    first.init_cache_root_for_test(cache_root.clone());
    first.join_party(invite.clone()).await.expect("first join");
    let first_complete = poll(&first, Duration::from_secs(15), |snapshot| {
        snapshot
            .transfer
            .as_ref()
            .is_some_and(|transfer| transfer.bytes_available == transfer.bytes_total)
            || snapshot.transfer.is_none() && snapshot.media.is_some()
    })
    .await;
    assert!(first_complete.media.is_some(), "first transfer completes");
    first.leave_party();

    let data_file = find_file(&cache_root, "data.part").expect("cache data file");
    assert!(
        data_file.exists(),
        "the cache is on disk, not in the first runtime: {data_file:?}"
    );

    // A second runtime with a new database and the same cache root must replay
    // the room from the cache instead of downloading the file again.
    let second_dir = unique_dir("s10_second");
    let second = common::isolated_runtime();
    second.init_db_at_path(&second_dir.join("movie_party.db"));
    second.init_cache_root_for_test(cache_root.clone());
    second.join_party(invite).await.expect("second join");
    let resumed = poll(&second, Duration::from_secs(5), |snapshot| {
        snapshot.media.is_some()
    })
    .await;
    let manifest = resumed.media.clone().expect("manifest after resume");
    assert_eq!(manifest.file_size, 2_500_000);

    host.leave_party();
    second.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    let _ = std::fs::remove_file(&media);
    cleanup(&host_dir);
    cleanup(&first_dir);
    cleanup(&second_dir);
    cleanup(&cache_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s11_host_leaves_and_opens_a_new_room_immediately() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

    let first_media = write_media("s11_first", 512_000);
    let second_media = write_media("s11_second", 512_000);
    let (host, host_dir) = fresh_participant("s11_host");
    let first = host
        .create_local_party(Some(first_media.to_string_lossy().to_string()), false)
        .await
        .expect("first room");
    let first_invite = invite_of(&first);
    let first_room = first.room.room_id.clone().unwrap();

    let (guest, guest_dir) = fresh_participant("s11_guest");
    guest
        .join_party(first_invite.clone())
        .await
        .expect("guest joins the first room");

    // Host tears the party down and immediately starts another one. Teardown
    // keeps the old listener up for a short grace window so guests can be told
    // the room closed; wait that window out before checking the old invite.
    host.leave_party();
    guest.leave_party();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let second = host
        .create_local_party(Some(second_media.to_string_lossy().to_string()), false)
        .await
        .expect("second room opens");
    let second_invite = invite_of(&second);
    assert_ne!(first_room, second.room.room_id.clone().unwrap());
    assert_ne!(first_invite, second_invite);
    assert!(host.snapshot().error.is_none());

    if guest.snapshot().room.active {
        guest.leave_party();
    }
    guest
        .join_party(second_invite)
        .await
        .expect("guest joins the new room");
    assert_eq!(guest.snapshot().room.room_id, second.room.room_id.clone());

    // The retired invite belongs to a dead server and must not join.
    let (late, late_dir) = fresh_participant("s11_late");
    assert!(
        late.join_party(first_invite).await.is_err(),
        "a retired invite must not open the new room"
    );

    host.leave_party();
    guest.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    let _ = std::fs::remove_file(&first_media);
    let _ = std::fs::remove_file(&second_media);
    cleanup(&host_dir);
    cleanup(&guest_dir);
    cleanup(&late_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s12_a_previous_error_does_not_block_a_valid_session() {
    let _guard = env_lock().lock().await;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

    let media = write_media("s12", 512_000);
    let (host, host_dir) = fresh_participant("s12_host");
    let (guest, guest_dir) = fresh_participant("s12_guest");

    // A malformed invite is refused with a stable code and, by design, does
    // not touch the live session state (the caller shows the returned error).
    let bad = guest
        .join_party("movieparty://join/not-a-real-invite".to_string())
        .await
        .expect_err("a malformed invite must be refused");
    assert!(bad.starts_with("MP-ROOM"), "said: {bad}");
    assert!(guest.snapshot().error.is_none());

    // A valid room immediately afterwards must start clean.
    let host_snapshot = host
        .create_local_party(Some(media.to_string_lossy().to_string()), false)
        .await
        .expect("host");
    guest
        .join_party(invite_of(&host_snapshot))
        .await
        .expect("valid join");
    let joined = guest.snapshot();
    assert_eq!(joined.room.role, "GUEST");
    assert!(
        joined.error.is_none(),
        "stale error leaked into the new session: {:?}",
        joined.error
    );
    let fetched = guest.guest_fetch_media().await;
    assert!(fetched.is_ok(), "media fetch: {:?}", fetched.err());

    host.leave_party();
    guest.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    let _ = std::fs::remove_file(&media);
    cleanup(&host_dir);
    cleanup(&guest_dir);
}

/// Two participants, two production `MpvPlayer`s, one file. Each loads its own
/// subtitle file and picks its own audio track; neither player may observe the
/// other's choice. This is the libmpv half of "track choices are per device";
/// `AppRuntime::select_playback_track` writes only the local player and never a
/// room commit (`src-tauri/src/app_runtime.rs:9120`).
#[cfg(target_os = "macos")]
#[test]
fn s13_track_choices_are_independent_on_two_real_players() {
    use movie_party_lib::media::player::mpv_backend::MpvPlayer;
    use movie_party_lib::media::player::LocalPlayer;

    let (bundled, _video_only, audio_fixture) = common::require_runtime_fixture_and_audio();
    std::env::set_var(
        "MOVIE_PARTY_LIBMPV_PATH",
        bundled.to_str().expect("bundled path"),
    );
    let subtitle = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/movie_party_external_subtitle.srt");
    assert!(subtitle.exists(), "subtitle fixture missing");

    let layer_a = RealLayer::new();
    let layer_b = RealLayer::new();
    let mut player_a = MpvPlayer::new();
    let mut player_b = MpvPlayer::new();
    player_a.open(&audio_fixture).expect("open A");
    player_b.open(&audio_fixture).expect("open B");
    player_a
        .attach_native_surface(layer_a.layer as usize)
        .expect("attach A");
    player_b
        .attach_native_surface(layer_b.layer as usize)
        .expect("attach B");
    player_a.play().expect("play A");
    player_b.play().expect("play B");

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let a = player_a.tracks().expect("A tracks");
        let b = player_b.tracks().expect("B tracks");
        if !a.audio.is_empty() && !b.audio.is_empty() && a.subtitles.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let a_before = player_a.tracks().expect("A tracks");
    let b_before = player_b.tracks().expect("B tracks");
    assert!(!a_before.audio.is_empty(), "fixture must expose audio");

    // A loads its own subtitle file. B must not gain a track from it.
    player_a
        .add_subtitle_file(&subtitle, true)
        .expect("A loads its subtitle");
    std::thread::sleep(Duration::from_millis(200));
    let a_after = player_a.tracks().expect("A tracks");
    let b_after = player_b.tracks().expect("B tracks");
    assert!(
        a_after.subtitles.len() > a_before.subtitles.len(),
        "A should see its external subtitle"
    );
    assert_eq!(
        b_after.subtitles.len(),
        b_before.subtitles.len(),
        "A's subtitle file must not appear on B"
    );

    // B deselects its audio; A keeps its selection.
    player_b
        .set_properties(&[("aid".to_string(), "no".to_string())])
        .expect("B deselects audio");
    assert_eq!(
        player_b.tracks().expect("B tracks").selected_audio,
        None,
        "B's own choice takes effect"
    );
    assert_eq!(
        player_a.tracks().expect("A tracks").selected_audio,
        a_after.selected_audio,
        "B's choice must not reach A"
    );
}

// ── Minimal Objective-C bridge for an offscreen CALayer (no window, no GUI) ──

#[cfg(target_os = "macos")]
mod objc_layer {
    use std::ffi::c_void;

    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const i8) -> *mut c_void;
        fn sel_registerName(name: *const i8) -> *mut c_void;
        fn objc_msgSend();
    }

    unsafe fn selector(name: &str) -> *mut c_void {
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        sel_registerName(bytes.as_ptr().cast())
    }

    unsafe fn msg_id(target: *mut c_void, name: &str) -> *mut c_void {
        let f: extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        f(target, selector(name))
    }

    unsafe fn msg_void(target: *mut c_void, name: &str) {
        let f: extern "C" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(objc_msgSend as *const ());
        f(target, selector(name));
    }

    unsafe fn msg_void_id(target: *mut c_void, name: &str, value: *mut c_void) {
        let f: extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(objc_msgSend as *const ());
        f(target, selector(name), value);
    }

    pub struct RealLayer {
        pub layer: *mut c_void,
    }

    impl RealLayer {
        pub fn new() -> Self {
            unsafe {
                let cls = objc_getClass(c"CALayer".as_ptr());
                assert!(!cls.is_null(), "CALayer class must exist");
                let layer = msg_id(cls, "layer");
                assert!(!layer.is_null(), "[CALayer layer] returned null");
                msg_void(layer, "retain");
                RealLayer { layer }
            }
        }
    }

    impl Drop for RealLayer {
        fn drop(&mut self) {
            unsafe {
                msg_void_id(self.layer, "setContents:", std::ptr::null_mut());
                msg_void(self.layer, "release");
            }
        }
    }

    unsafe impl Send for RealLayer {}
}

#[cfg(target_os = "macos")]
use objc_layer::RealLayer;

fn find_file(root: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|value| value.to_str()) == Some(name) {
                return Some(path);
            }
        }
    }
    None
}
