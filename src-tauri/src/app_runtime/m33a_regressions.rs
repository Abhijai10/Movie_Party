//! Deterministic room/source ownership regressions. No outside accounts,
//! browser processes, physical files, or production key store are used.
use super::guest_media_tx::{GuestMediaClaim, RuntimeCheckpoint};
use super::*;
use std::io::Write;
use tokio::io::AsyncWriteExt;

pub(super) struct Scratch(PathBuf);
impl Scratch {
    pub(super) fn new() -> Self {
        let path = std::env::temp_dir().join(format!("movie-party-m33a-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    pub(super) fn file(&self, filename: &str, byte: u8, chunks: usize) -> PathBuf {
        let path = self.0.join(filename);
        let mut file = std::fs::File::create(&path).unwrap();
        let data = vec![byte; crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES as usize];
        for _ in 0..chunks {
            file.write_all(&data).unwrap();
        }
        path
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Loopback(Option<std::ffi::OsString>);
impl Loopback {
    fn start() -> Self {
        let old = std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK");
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        Self(old)
    }
}
impl Drop for Loopback {
    fn drop(&mut self) {
        if let Some(old) = self.0.take() {
            std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", old);
        } else {
            std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
        }
    }
}

fn runtime(path: &Path, name: &str) -> AppRuntime {
    let r = AppRuntime::new_with_key_store_for_test(Arc::new(crate::secure::FakeKeyStore::new()));
    r.init_db_at_path(&path.join(format!("{name}.sqlite")));
    r.init_cache_root_for_test(path.join(format!("{name}-cache")));
    r
}

async fn wait_for(mut test: impl FnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async move {
        while !test() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("owned test operation reached its checkpoint");
}

#[tokio::test]
async fn m33a_delayed_canonical_success_and_failure_cannot_restore_old_media() {
    let dir = Scratch::new();
    let old = build_manifest(&dir.file("old.mp4", 41, 1)).unwrap();
    let replacement = build_manifest(&dir.file("replacement.mp4", 72, 1)).unwrap();
    for fetched in [Ok(old.clone()), Err("fixture manifest unavailable".into())] {
        let r = runtime(&dir.0, "stale");
        let old_player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> = Arc::new(Mutex::new(
            crate::media::player::LibMpvPlayer::with_availability(true),
        ));
        let new_player: Arc<Mutex<dyn LocalPlayer + Send + Sync>> = Arc::new(Mutex::new(
            crate::media::player::LibMpvPlayer::with_availability(true),
        ));
        let claim = {
            let mut state = r.lock();
            state.media = Some(old.clone());
            state.player = Some(old_player);
            GuestMediaClaim::begin(&mut state, true)
        };
        let (hook, reached, release) = RuntimeCheckpoint::pair();
        let recover = async {
            hook.hold().await;
            r.finish_canonical_reconciliation(claim, fetched, 1200, true, 0)
                .await
        };
        let switch = async {
            reached.await.unwrap();
            {
                let mut state = r.lock();
                bump_session_generation(&mut state);
                state.media = Some(replacement.clone());
                state.player = Some(new_player.clone());
                state.error = Some("new room's own diagnostic".into());
                state.transfer = Some(transfer_progress(&replacement, 321, 0, 0));
            }
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(recover, switch);
        assert!(result.unwrap_err().contains("MP-NET-004"));
        let state = r.lock();
        assert_eq!(state.media.as_ref().unwrap().media_id, replacement.media_id);
        assert!(Arc::ptr_eq(&new_player, state.player.as_ref().unwrap()));
        assert_eq!(state.transfer.as_ref().unwrap().bytes_available, 321);
        assert_eq!(state.error.as_deref(), Some("new room's own diagnostic"));
    }
}

#[tokio::test]
async fn m33a_partial_original_is_preserved_but_not_declared_ready() {
    let dir = Scratch::new();
    let original = build_manifest(&dir.file("sparse.mp4", 93, 2)).unwrap();
    let r = runtime(&dir.0, "partial");
    let mut cache =
        crate::media::cache::SparseCache::open(dir.0.join("guest"), original.clone()).unwrap();
    cache
        .write_chunk(0, &vec![93; original.chunk_size as usize])
        .unwrap();
    let cache = Arc::new(tokio::sync::Mutex::new(cache));
    let claim = {
        let mut state = r.lock();
        state.local_participant.role = "Guest".into();
        state.local_participant.media_ready = true;
        state.media = Some(original.clone());
        state.guest_cache = Some(cache.clone());
        GuestMediaClaim::begin(&mut state, true)
    };
    let error = r
        .finish_canonical_reconciliation(
            claim,
            Err("fixture cannot serve that rendition".into()),
            0,
            true,
            0,
        )
        .await
        .unwrap_err();
    assert!(error.contains("MP-RENDITION-008"));
    let state = r.lock();
    assert!(Arc::ptr_eq(state.guest_cache.as_ref().unwrap(), &cache));
    assert_eq!(state.media.as_ref().unwrap().media_id, original.media_id);
    assert!(state.guest_source_recovery_required && state.sync.strict_sync_paused);
    assert!(!state.local_participant.media_ready);
    assert!(state.error.as_deref().unwrap().contains("missing chunks"));
}

#[tokio::test]
async fn m33a_source_launch_failure_and_both_cancel_windows_leave_no_room() {
    let _network = super::tests::loopback_env_lock().lock().await;
    let _loopback = Loopback::start();
    let dir = Scratch::new();
    let r = runtime(&dir.0, "create");
    let missing = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let failed = r.begin_owned_creation(missing).unwrap();
    let error = r
        .create_owned_generic(&failed, "https://example.invalid/title".into(), || {
            Err("isolated browser source launch failed".into())
        })
        .await
        .unwrap_err();
    assert_eq!(error, "isolated browser source launch failed");
    r.cancel_owned_creation(missing);
    {
        let after_failure = r.lock();
        assert!(
            after_failure.host_session.is_none()
                && after_failure.invite.is_none()
                && after_failure.chrome_session.is_none()
        );
    }

    let media = dir
        .file("local-source.mp4", 122, 1)
        .to_string_lossy()
        .into_owned();
    let cancelled = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let first = r.begin_owned_creation(cancelled).unwrap();
    let (checkpoint, reached, release) = RuntimeCheckpoint::pair();
    r.lock().creation_before_publish = Some(checkpoint);
    let pending = r.create_owned_local(&first, media.clone(), None);
    let cancel = async {
        reached.await.unwrap();
        r.cancel_owned_creation(cancelled);
        release.send(()).unwrap();
    };
    let (outcome, ()) = tokio::join!(pending, cancel);
    assert!(outcome.unwrap_err().contains("MP-ROOM-019"));
    assert!(r.lock().host_session.is_none());
    assert!(
        r.begin_owned_creation(cancelled).is_err(),
        "a cancel that overtook its command is remembered"
    );

    let before_receipt = "cccccccccccccccccccccccccccccccc";
    let second = r.begin_owned_creation(before_receipt).unwrap();
    let prepared = r
        .create_owned_local(&second, media.clone(), None)
        .await
        .unwrap();
    assert_eq!(prepared.screen, "LOBBY");
    assert!(r.lock().host_session.is_some());
    r.cancel_owned_creation(before_receipt);
    assert!(
        r.lock().host_session.is_none() && r.lock().invite.is_none() && r.lock().player.is_none()
    );

    let accepted = "dddddddddddddddddddddddddddddddd";
    let third = r.begin_owned_creation(accepted).unwrap();
    r.create_owned_local(&third, media, None).await.unwrap();
    let received = r.complete_owned_creation(accepted).unwrap();
    r.cancel_owned_creation(cancelled);
    r.cancel_owned_creation(before_receipt);
    assert!(r.lock().host_session.is_some());
    assert_eq!(r.snapshot().session_generation, received.session_generation);
    r.leave_party();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m36b_random_cold_http_seeks_drive_only_the_owned_guest_worker() {
    use tokio::io::AsyncReadExt;
    let _network = super::tests::loopback_env_lock().lock().await;
    let _loopback = Loopback::start();
    let dir = Scratch::new();
    let chunk = crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES as usize;
    let byte = |offset: usize| ((offset / chunk * 41 + offset % chunk % 251) % 256) as u8;
    let path = dir.0.join("random-seek-fixture.mp4");
    let file_len = 5 * chunk + 173;
    {
        let mut f = std::fs::File::create(&path).unwrap();
        for first in (0..file_len).step_by(8192) {
            f.write_all(
                &(first..(first + 8192).min(file_len))
                    .map(byte)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        }
    }
    let host = runtime(&dir.0, "seek-host");
    let guest = runtime(&dir.0, "seek-guest");
    let room = host
        .create_local_party(Some(path.to_string_lossy().into_owned()), false)
        .await
        .unwrap();
    let invite = room::parse_invite(&room.room.invite_code.unwrap()).unwrap();
    let (client, _) = QuicClient::connect(
        room::invite_socket_addr(&invite).unwrap(),
        invite.server_certificate_fingerprint.clone(),
        room::invite_to_credentials(&invite),
        guest.inner.identity(),
        "Seek fixture guest".into(),
    )
    .await
    .unwrap();
    guest.inject_client_for_test(client);
    guest.guest_fetch_media().await.unwrap();
    let (addr, route, cache) = {
        let s = guest.lock();
        let h = s.range_server_handle.as_ref().unwrap();
        let url = url::Url::parse(&h.media_url).unwrap();
        (
            h.addr,
            format!("{}?{}", url.path(), url.query().unwrap()),
            s.guest_cache.as_ref().unwrap().clone(),
        )
    };
    assert_eq!(cache.lock().await.missing_chunks(), [1, 2, 3, 4, 5]);
    let start_attempts = guest.lock().media_chunk_fetch_attempts;
    // Each first request jumps into a demonstrably absent, distinct region.
    // The last cell is short, with the requested range ending at exact EOF.
    // Repeating chunk 4 must use admitted bytes and no additional fetch.
    for (i, index) in [4usize, 1, 5, 2, 3, 4].into_iter().enumerate() {
        let cold = i < 5;
        assert_eq!(
            cache.lock().await.chunk_map().is_available(index as u64),
            !cold
        );
        let start = index * chunk + if index == 5 { 140 } else { 997 };
        let len = 33usize;
        let end = start + len - 1;
        if index == 5 {
            assert_eq!(end + 1, file_len);
        }
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("GET {route} HTTP/1.1\r\nHost: localhost\r\nRange: bytes={start}-{end}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut reply = Vec::new();
        tokio::time::timeout(Duration::from_secs(8), s.read_to_end(&mut reply))
            .await
            .unwrap()
            .unwrap();
        let split = reply.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        assert!(reply[..split].starts_with(b"HTTP/1.1 206"));
        let headers = std::str::from_utf8(&reply[..split])
            .unwrap()
            .to_ascii_lowercase();
        assert!(headers.contains(&format!("content-range: bytes {start}-{end}/{file_len}")));
        assert_eq!(
            reply[split + 4..],
            (start..=end).map(byte).collect::<Vec<_>>()
        );
        assert!(cache.lock().await.chunk_map().is_available(index as u64));
        assert_eq!(
            guest.lock().media_chunk_fetch_attempts,
            start_attempts + (i as u32 + 1).min(5)
        );
    }
    assert!(cache.lock().await.complete());
    guest.leave_party();
    host.leave_party();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m36b_real_worker_caps_unavailable_host_and_resumes_on_new_connection() {
    use tokio::io::AsyncReadExt;
    let _network = super::tests::loopback_env_lock().lock().await;
    let _loopback = Loopback::start();
    let dir = Scratch::new();
    let path = dir.file("owner-fixture.mp4", 77, 3);
    let host = runtime(&dir.0, "host");
    let guest = runtime(&dir.0, "guest");
    let created = host
        .create_local_party(Some(path.to_string_lossy().into_owned()), false)
        .await
        .unwrap();
    let invite = room::parse_invite(&created.room.invite_code.unwrap()).unwrap();
    let connect = || {
        QuicClient::connect(
            room::invite_socket_addr(&invite).unwrap(),
            invite.server_certificate_fingerprint.clone(),
            room::invite_to_credentials(&invite),
            guest.inner.identity(),
            "Fixture participant".to_string(),
        )
    };
    let (old, _) = connect().await.unwrap();
    guest.inject_client_for_test(old.clone());
    let m = guest.guest_fetch_media().await.unwrap().media.unwrap();
    let (addr, route) = {
        let s = guest.lock();
        let range = s.range_server_handle.as_ref().unwrap();
        let url = url::Url::parse(&range.media_url).unwrap();
        (
            range.addr,
            format!("{}?{}", url.path(), url.query().unwrap()),
        )
    };
    let hidden = dir.0.join("temporarily-offline.mp4");
    std::fs::rename(&path, &hidden).unwrap();
    let ask = || {
        let route = route.clone();
        async move {
            let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
            let offset = crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES;
            s.write_all(format!("GET {route} HTTP/1.1\r\nHost: localhost\r\nRange: bytes={offset}-{offset}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            let mut reply = Vec::new();
            s.read_to_end(&mut reply).await.unwrap();
            reply
        }
    };
    let first = tokio::spawn(ask());
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if guest.snapshot().error.as_deref() == Some(TRANSFER_HOST_UNAVAILABLE) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("bounded attempts must report the disconnected host");
    assert_eq!(guest.lock().media_chunk_fetch_attempts, 4);
    std::fs::rename(&hidden, &path).unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        guest.lock().media_chunk_fetch_attempts,
        4,
        "an exhausted transport must not fetch again"
    );
    old.wait_idle().await;
    let (new, _) = connect().await.unwrap();
    guest.inject_client_for_test(new.clone());
    let owner = guest.player_handle_for_test().unwrap();
    // A new authenticated socket alone cannot acquire the old range source.
    // The existing worker stops at four attempts until exact manifest recovery.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(guest.lock().media_chunk_fetch_attempts, 4);
    assert!(guest.lock().guest_range_transport.is_none());
    guest.reconcile_guest_canonical_media().await.unwrap();
    assert_eq!(guest.player_handle_for_test(), Some(owner));
    assert!(guest
        .lock()
        .guest_range_transport
        .as_ref()
        .is_some_and(|bound| bound.is_same_connection(&new)));
    let reply = tokio::time::timeout(Duration::from_secs(10), ask())
        .await
        .unwrap();
    assert!(reply.starts_with(b"HTTP/1.1 206"));
    assert_eq!(*reply.last().unwrap(), 77);
    assert_eq!(guest.lock().media_chunk_fetch_attempts, 5);
    assert_ne!(
        guest.snapshot().error.as_deref(),
        Some(TRANSFER_HOST_UNAVAILABLE)
    );
    assert_eq!(
        guest.snapshot().media.as_ref().unwrap().media_id,
        m.media_id
    );
    let _ = first.await;
    guest.leave_party();
    host.leave_party();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m41c_same_id_manifest_conflict_cannot_bind_new_transport() {
    let _network = super::tests::loopback_env_lock().lock().await;
    let _loopback = Loopback::start();
    let dir = Scratch::new();
    let path = dir.file("same-id-fixture.mp4", 73, 3);
    let host = runtime(&dir.0, "conflict-host");
    let guest = runtime(&dir.0, "conflict-guest");
    let invited = host
        .create_local_party(Some(path.to_string_lossy().into_owned()), false)
        .await
        .unwrap();
    let invite = room::parse_invite(invited.room.invite_code.as_ref().unwrap()).unwrap();
    guest
        .join_party(invited.room.invite_code.unwrap())
        .await
        .unwrap();
    wait_for(|| guest.lock().range_server_handle.is_some()).await;
    let original = guest.lock().media.clone().unwrap();
    let owner = guest.player_handle_for_test().unwrap();
    let old_cache = guest.lock().guest_cache.clone().unwrap();
    let (new, _) = QuicClient::connect(
        room::invite_socket_addr(&invite).unwrap(),
        invite.server_certificate_fingerprint.clone(),
        room::invite_to_credentials(&invite),
        guest.inner.identity(),
        "Fixture participant".into(),
    )
    .await
    .unwrap();
    guest.inject_client_for_test(new.clone());
    let mut fetched = new.fetch_local_media_manifest().await.unwrap();
    assert_eq!(original, fetched);
    // Adversarial typed response at the production canonical reconciliation
    // boundary: exact media ID, contradictory payload hash.
    fetched.full_hash = "0".repeat(64);
    assert_ne!(original, fetched);
    let claim = GuestMediaClaim::begin(&mut guest.lock(), true);
    let err = guest
        .finish_canonical_reconciliation(claim, Ok(fetched), 0, false, 0)
        .await
        .unwrap_err();
    assert!(err.contains("same media ID returned a different canonical manifest"));
    let state = guest.lock();
    assert!(state.guest_range_transport.is_none());
    assert!(state.guest_source_recovery_required && !state.local_participant.media_ready);
    assert_eq!(state.media.as_ref(), Some(&original));
    assert!(Arc::ptr_eq(state.guest_cache.as_ref().unwrap(), &old_cache));
    drop(state);
    assert_eq!(guest.player_handle_for_test(), Some(owner));
    guest.leave_party();
    host.leave_party();
}

#[tokio::test]
async fn m33a_mid_transfer_role_switch_retires_the_exact_old_worker() {
    let _network = super::tests::loopback_env_lock().lock().await;
    let _loopback = Loopback::start();
    let dir = Scratch::new();
    let original = dir.file("old-guest-movie.mp4", 66, 3);
    let replacement = dir.file("new-host-movie.mp4", 224, 1);
    let host = runtime(&dir.0, "host");
    let guest = runtime(&dir.0, "guest");
    let room = host
        .create_local_party(Some(original.to_string_lossy().into_owned()), false)
        .await
        .unwrap();
    // The snapshot's overall invite object is intentionally not in test logs.
    let invite = room
        .room
        .invite_code
        .clone()
        .expect("owned host invitation");
    guest.join_party(invite).await.unwrap();
    wait_for(|| guest.lock().range_server_handle.is_some()).await;
    let (checkpoint, reached, release) = RuntimeCheckpoint::pair();
    let (address, route, old_generation) = {
        let mut state = guest.lock();
        state.transfer_before_write = Some(checkpoint);
        let range = state.range_server_handle.as_ref().unwrap();
        let url = url::Url::parse(&range.media_url).unwrap();
        (
            range.addr,
            format!("{}?{}", url.path(), url.query().unwrap()),
            state.session_generation,
        )
    };
    let mut local_reader = tokio::net::TcpStream::connect(address).await.unwrap();
    let first_missing = crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES;
    local_reader.write_all(format!(
        "GET {route} HTTP/1.1\r\nHost: localhost\r\nRange: bytes={first_missing}-{first_missing}\r\n\r\n"
    ).as_bytes()).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), reached)
        .await
        .unwrap()
        .unwrap();
    let new_room = guest
        .create_local_party(Some(replacement.to_string_lossy().into_owned()), false)
        .await
        .unwrap();
    let _ = release.send(());
    drop(local_reader);
    wait_for(|| !guest.debug_session_owned().old_worker_alive).await;
    assert!(new_room.session_generation > old_generation);
    let after = guest.snapshot();
    assert_eq!(after.room.role, "HOST");
    assert_eq!(after.media.as_ref().unwrap().filename, "new-host-movie.mp4");
    assert!(after.error.is_none());
    assert_eq!(after.transfer.as_ref().unwrap().bytes_available, 0);
    let owned = guest.debug_session_owned();
    assert!(!owned.range_server_owned && !owned.transfer_worker_owned && owned.player_owned);
    guest.leave_party();
    host.leave_party();
}

#[tokio::test]
async fn m33a_same_room_newer_request_owns_final_recovery_and_disk_stage() {
    let dir = Scratch::new();
    let original = build_manifest(&dir.file("same-room.mp4", 21, 1)).unwrap();
    let r = runtime(&dir.0, "supersession");
    let obsolete = {
        let mut state = r.lock();
        state.media = Some(original.clone());
        GuestMediaClaim::begin(&mut state, true)
    };
    let (checkpoint, entered, release) = RuntimeCheckpoint::pair();
    let older = async {
        checkpoint.hold().await;
        r.finish_canonical_reconciliation(obsolete, Err("old outcome".into()), 0, true, 0)
            .await
    };
    let newer = async {
        entered.await.unwrap();
        {
            let mut state = r.lock();
            let _newer = GuestMediaClaim::begin(&mut state, true);
            state.error = Some("only newer result belongs here".into());
        }
        release.send(()).unwrap();
    };
    let (older, ()) = tokio::join!(older, newer);
    assert!(older.unwrap_err().contains("MP-NET-004"));
    assert_eq!(
        r.lock().error.as_deref(),
        Some("only newer result belongs here")
    );

    let root = dir.0.join("stage-test");
    let stage = guest_media_tx::GuestStageCache::create(&root).unwrap();
    let stage_path = stage.path().to_owned();
    let mut available = crate::media::cache::SparseCache::open(&root, original.clone()).unwrap();
    let mut candidate =
        crate::media::cache::SparseCache::open(stage.path(), original.clone()).unwrap();
    let chunk = vec![21; original.chunk_size as usize];
    available.write_chunk(0, &chunk).unwrap();
    candidate
        .write_chunk(0, &vec![0; original.chunk_size as usize])
        .unwrap();
    assert!(
        candidate.publish_to(&root).is_err(),
        "must not replace another cache owner"
    );
    assert_eq!(available.read_range(0, 1).unwrap().unwrap(), [21]);
    drop(candidate);
    drop(stage);
    assert!(
        !stage_path.exists(),
        "a refused staged cache leaves no temporary payload"
    );
}

#[test]
fn m33a_revocation_during_room_prepare_withdraws_only_the_offer() {
    let dir = Scratch::new();
    let original = build_manifest(&dir.file("original.mp4", 93, 1)).unwrap();
    let candidate_path = dir.file("candidate.mp4", 19, 1);
    let candidate = build_manifest(&candidate_path).unwrap();
    let r = runtime(&dir.0, "cancel-rendition");
    let served = Arc::new(Mutex::new(None));
    let offer = {
        let mut state = r.lock();
        state.media = Some(original.clone());
        state.served_rendition = Some(served.clone());
        state.peers.upsert(ParticipantSnapshot {
            id: "fixture-guest".into(),
            display_name: "Fixture guest".into(),
            role: "Guest".into(),
            connected: true,
            media_ready: true,
            camera_enabled: false,
            microphone_enabled: false,
            buffer_ahead_ms: 1_000,
        });
        crate::playback::rendition::RenditionAnnouncement {
            switch_id: "fixture-cancelled-switch".into(),
            media_id: candidate.media_id.clone(),
            source_media_id: original.media_id.clone(),
            height: 480,
            duration_ms: 10_000,
            position_ms: 1000,
            was_playing: false,
            room_generation: state.session_generation,
        }
    };
    let cancel = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let sequence = scope.spawn(|| {
            r.prepare_room_rendition_cancellable(
                offer,
                &candidate,
                candidate_path.to_str().unwrap(),
                vec!["fixture-guest".into()],
                3_000,
                Some(&cancel),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while r.lock().rendition_switch.is_none() {
            assert!(
                Instant::now() < deadline,
                "host should publish only the prepared offer"
            );
            std::thread::yield_now();
        }
        assert!(served.lock().unwrap().is_some());
        cancel.store(true, Ordering::Release);
        let error = sequence.join().unwrap().unwrap_err();
        assert!(error.contains("cancelled"));
    });
    let state = r.lock();
    assert_eq!(state.media.as_ref().unwrap().media_id, original.media_id);
    assert!(state.rendition_commit.is_none());
    assert!(served.lock().unwrap().is_none());
}

#[tokio::test]
async fn m33a_play_waits_for_exact_rendition_proof_and_readiness_in_either_order() {
    let _network = super::tests::loopback_env_lock().lock().await;
    let _loopback = Loopback::start();
    let dir = Scratch::new();
    for (index, ack_first, cancel) in [(0, false, false), (1, true, false), (2, false, true)] {
        let r = runtime(&dir.0, &format!("deferred-{index}"));
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/movie_party_test_320x240.mp4"
        );
        let host = r
            .create_local_party(Some(path.to_owned()), false)
            .await
            .unwrap();
        let invite = room::parse_invite(&host.room.invite_code.unwrap()).unwrap();
        let peer = DeviceIdentity::new_ephemeral();
        let guest_id_owned = peer.device_id.clone();
        let guest_id = guest_id_owned.as_str();
        let (wire, _) = QuicClient::connect(
            room::invite_socket_addr(&invite).unwrap(),
            invite.server_certificate_fingerprint.clone(),
            room::invite_to_credentials(&invite),
            peer,
            "Fixture participant".into(),
        )
        .await
        .unwrap();
        wait_for(|| r.lock().peers.get(guest_id).is_some_and(|p| p.connected)).await;
        let media_id = {
            let mut s = r.lock();
            s.room_state = RoomState::Paused;
            s.sync_coordinator.lock().unwrap().room_state = RoomState::Paused;
            s.media.as_ref().unwrap().media_id.clone()
        };
        r.arm_rendition_commit("committed", &media_id, 500, false);
        r.host_play();
        assert!(
            r.lock()
                .last_rendition_commit
                .as_ref()
                .unwrap()
                .resume_requested
        );
        assert!(r.lock().pending_operation_id.is_none());
        r.record_rendition_commit_ack(guest_id, "old-switch", &media_id);
        r.record_rendition_commit_ack(guest_id, "committed", "old-file");
        assert!(r.pending_commit_for_device(guest_id).is_some());
        if cancel {
            r.host_pause();
            assert!(
                !r.lock()
                    .last_rendition_commit
                    .as_ref()
                    .unwrap()
                    .resume_requested
            );
        }
        // Legacy UI readiness is not an authenticated vote for this rendition.
        r.apply_host_event(QuicHostEvent::GuestReadyState {
            broadcaster_device_id: guest_id.into(),
            coordinator_play_state: "PAUSED".into(),
            coordinator_ready: true,
            coordinator_buffer_ahead_ms: 8_000,
        });
        let source = AppRuntime::ballot_source(&r.lock()).unwrap();
        let room_id = r.lock().credentials.as_ref().unwrap().room_id.clone();
        let scope = quic::ReadinessBallot {
            round: None,
            revision: wire.reserve_ready_revision(),
            room: room_id,
            source,
            ready: true,
            buffer_ms: Some(8_000),
            complete_tail: false,
            adapter_ready: true,
            direct: None,
        };
        let mut stale = scope.clone();
        stale.source.push_str("/old");
        assert!(
            !wire.send_scoped_ready(&stale).await.unwrap(),
            "stale source cannot satisfy the gate"
        );
        if ack_first {
            wire.report_rendition_commit_ack("committed", &media_id)
                .await
                .unwrap();
            assert!(
                r.lock().pending_operation_id.is_none(),
                "explicit proof without a current vote cannot start Play"
            );
            assert!(wire.send_scoped_ready(&scope).await.unwrap());
        } else {
            assert!(wire.send_scoped_ready(&scope).await.unwrap());
            assert!(
                r.lock().pending_operation_id.is_none(),
                "scoped vote without proof cannot start Play"
            );
            wire.report_rendition_commit_ack("committed", &media_id)
                .await
                .unwrap();
        }
        {
            let s = r.lock();
            assert_eq!(
                s.pending_operation_kind.as_deref(),
                (!cancel).then_some("PLAY")
            );
            assert!(s.rendition_commit.is_none());
            assert!(!s.last_rendition_commit.as_ref().unwrap().resume_requested);
        }
        wire.wait_idle().await;
        r.leave_party();
    }
}

#[tokio::test]
async fn a1_closeout_repeated_loopback_rooms_release_their_owned_players_workers_and_ports() {
    let _network = super::tests::loopback_env_lock().lock().await;
    let _loopback = Loopback::start();
    let dir = Scratch::new();
    let media = dir.file("repeated-owned-loopback.mp4", 42, 2);
    let host = runtime(&dir.0, "repeated-host");
    let guest = runtime(&dir.0, "repeated-guest");
    let mut generations = None;
    for round in 0..3 {
        let live = host
            .create_local_party(Some(media.display().to_string()), false)
            .await
            .unwrap();
        let invite = live.room.invite_code.clone().expect("owned invite");
        guest.join_party(invite).await.unwrap();
        wait_for(|| guest.lock().range_server_handle.is_some()).await;
        let (tcp, guest_player, guest_generation) = {
            let state = guest.lock();
            (
                state.range_server_handle.as_ref().unwrap().addr,
                Arc::downgrade(state.player.as_ref().unwrap()),
                state.session_generation,
            )
        };
        let (udp, host_player, host_generation) = {
            let state = host.lock();
            (
                state.host_session.as_ref().unwrap().bound_addr,
                Arc::downgrade(state.player.as_ref().unwrap()),
                state.session_generation,
            )
        };
        if let Some((old_guest, old_host)) = generations {
            assert!(guest_generation > old_guest && host_generation > old_host);
        }
        generations = Some((guest_generation, host_generation));
        let started = Instant::now();
        guest.leave_party();
        host.leave_party();
        let ownership = || {
            let owners = [guest.debug_session_owned(), host.debug_session_owned()];
            (
                owners.iter().all(|s| {
                    !s.cache_owned
                        && !s.range_server_owned
                        && !s.transfer_worker_owned
                        && !s.player_event_worker_owned
                        && !s.player_owned
                        && !s.old_worker_alive
                }),
                guest_player.strong_count(),
                host_player.strong_count(),
                std::net::TcpListener::bind(tcp).is_ok(),
                std::net::UdpSocket::bind(udp).is_ok(),
            )
        };
        let settled = tokio::time::timeout(Duration::from_secs(5), async {
            while ownership() != (true, 0, 0, true, true) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(settled.is_ok(),
            "cycle {} failed to release (runtime resources, guest player owners, host player owners, TCP port, UDP port): {:?}",
            round + 1, ownership());
        assert!(guest.client_for_test().is_none() && host.client_for_test().is_none());
        assert!(host.lock().member_control.is_none());
        println!(
            "cycle {}: room owners, player handles and listener ports released in {} ms",
            round + 1,
            started.elapsed().as_millis()
        );
    }
}
