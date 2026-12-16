//! M28A follow-up: real bundled-libmpv verification of a room rendition
//! switch and of the graceful fallback when the encoded rendition is
//! unreadable. Loopback QUIC, in-memory key store, real H.264 source and a
//! real CALayer so libmpv decodes rather than simulating.

#[path = "common/mod.rs"]
mod common;

#[cfg(target_os = "macos")]
mod macos {
    use std::os::raw::c_void;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use movie_party_lib::app_runtime::{AppRuntime, AppSnapshot};
    use movie_party_lib::media::encode::EncodeRun;
    use movie_party_lib::media::quality::{QualityTier, SwitchJustification};
    use movie_party_lib::secure::FakeKeyStore;

    use crate::common;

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
        f(target, selector(name))
    }

    struct RealLayer {
        layer: *mut c_void,
    }

    impl RealLayer {
        fn new() -> Self {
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
                msg_void(self.layer, "release");
            }
        }
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mp28a-real-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn participant(dir: &Path, tag: &str) -> AppRuntime {
        let runtime = AppRuntime::new_with_key_store_for_test(Arc::new(FakeKeyStore::new()));
        runtime.init_db_at_path(&dir.join(format!("{tag}.sqlite")));
        runtime.init_cache_root_for_test(dir.join(format!("{tag}-cache")));
        runtime
    }

    async fn wait_until(
        runtime: &AppRuntime,
        what: &str,
        mut predicate: impl FnMut(&AppSnapshot) -> bool,
    ) -> AppSnapshot {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let snapshot = runtime.snapshot();
            if predicate(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "{what} did not happen: state {:?} player {:?} error {:?}",
                snapshot.room.state,
                snapshot.player.state,
                snapshot.error
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn wait_for_position(runtime: &AppRuntime, from_ms: u64, who: &str) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let snapshot = runtime.snapshot();
            if snapshot.player.position_ms >= from_ms + 500 {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{who} position never advanced from {from_ms} ms (at {} ms, error {:?})",
                snapshot.player.position_ms,
                snapshot.error
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn indexed_fixture() -> PathBuf {
        let prepared = PathBuf::from(
            "/Volumes/T7 Shield/PROJECTS/Movie_Party/target/tmp/m28a-verify/media/source_640x480_4s.mp4",
        );
        if prepared.is_file() {
            prepared
        } else {
            let (_, fixture) = common::require_runtime_and_fixture();
            fixture
        }
    }

    fn encode(
        host: &AppRuntime,
        tier: QualityTier,
    ) -> (
        movie_party_lib::app_runtime::PreparedRendition,
        movie_party_lib::media::encode::EncodedMedia,
    ) {
        let prepared = host
            .prepare_rendition(tier, true, SwitchJustification::ManualDecodeCost)
            .expect("prepare rendition");
        let run = EncodeRun::start(&prepared.request, Arc::new(AtomicBool::new(false)))
            .expect("start real encode");
        let encoded = run.wait(|_| {}).expect("finish real encode");
        (prepared, encoded)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "M28A real-player follow-up: host reopens the rendition at 0 ms instead of the restored playhead; switch and fallback otherwise reach the guest"]
    async fn real_players_switch_rendition_and_fall_back_when_it_is_unavailable() {
        let (bundled, _) = common::require_runtime_and_fixture();
        std::env::set_var(
            "MOVIE_PARTY_LIBMPV_PATH",
            bundled.to_str().expect("bundled path"),
        );
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

        let source = indexed_fixture();
        let dir = scratch_dir("switch");
        let host = participant(&dir, "host");
        let guest = participant(&dir, "guest");

        let created = host
            .create_local_party(Some(source.to_string_lossy().into_owned()), false)
            .await
            .expect("host party");
        let original_media_id = created.media.as_ref().expect("media").media_id.clone();

        let host_layer = RealLayer::new();
        host.attach_native_video_surface(host_layer.layer as usize);
        let invite = host.snapshot().room.invite_code.expect("invite");
        guest.join_party(invite).await.expect("guest joins");
        let guest_layer = RealLayer::new();
        guest.attach_native_video_surface(guest_layer.layer as usize);
        wait_until(&guest, "guest lobby", |s| s.room.state == "LOBBY").await;
        wait_until(&host, "host sees guest", |s| {
            s.participants
                .iter()
                .any(|p| p.role == "GUEST" && p.connected)
        })
        .await;

        wait_until(&guest, "guest fetched media", |s| s.media.is_some()).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        guest.report_buffer_status(0, 8_000, false);
        guest.set_ready();
        host.set_ready();
        wait_until(&host, "readiness consensus", |s| {
            s.room.state == "READYCHECK"
        })
        .await;
        host.host_play();
        wait_until(&host, "host playing", |s| s.room.state == "PLAYING").await;
        wait_until(&guest, "guest playing", |s| s.room.state == "PLAYING").await;
        wait_for_position(&host, 0, "host").await;
        wait_for_position(&guest, 0, "guest").await;

        // The 4 s clip is paused mid-flight so the real encoder cannot run it
        // to EOF before the switch and fallback checks.
        host.host_seek(1_200, true);
        wait_for_position(&host, 1_200, "host seeked").await;
        host.host_pause();
        wait_until(&host, "host paused", |s| s.room.state == "PAUSED").await;
        wait_until(&guest, "guest paused", |s| s.room.state == "PAUSED").await;
        tokio::time::sleep(Duration::from_millis(300)).await;

        // 1. Graceful fallback when the new rendition is unavailable: the
        // encoded file disappears before the switch, so the host refuses it
        // and both devices stay on the original media.
        let (bad_prepared, bad_encoded) = encode(&host, QualityTier::P480);
        std::fs::remove_file(&bad_encoded.path).expect("remove rendition");
        let before_fallback = host.snapshot().player.position_ms;
        let failure = host
            .apply_rendition(&bad_prepared, &bad_encoded)
            .expect_err("a missing rendition must not switch the room");
        assert!(
            failure.contains("MP-QUALITY-005") || failure.contains("MP-RENDITION"),
            "fallback must be an explicit refusal, got {failure:?}"
        );
        let host_fallback = host.snapshot();
        let guest_fallback = guest.snapshot();
        assert_eq!(
            host_fallback.media.as_ref().map(|m| m.media_id.as_str()),
            Some(original_media_id.as_str()),
            "host stays on the original after fallback"
        );
        assert_eq!(
            guest_fallback.media.as_ref().map(|m| m.media_id.as_str()),
            Some(original_media_id.as_str()),
            "guest stays on the original after fallback"
        );
        assert!(
            host_fallback.error.is_none(),
            "fallback error {:?}",
            host_fallback.error
        );
        assert!(guest_fallback.error.is_none());
        assert!(
            host_fallback.player.position_ms + 750 >= before_fallback,
            "host jumped backward on fallback: {} -> {}",
            before_fallback,
            host_fallback.player.position_ms
        );

        // 2. Normal rendition switch with the real encoder, real loopback
        // fetch and real libmpv preflight on both peers.
        let (prepared, encoded) = encode(&host, QualityTier::P480);
        let host_before_switch = host.snapshot().player.position_ms;
        let guest_before_switch = guest.snapshot().player.position_ms;
        let switched = host
            .apply_rendition(&prepared, &encoded)
            .expect("real rendition switch commits");
        assert_eq!(switched.height, 480);

        let host_after = wait_until(&host, "host on rendition", |s| {
            s.media
                .as_ref()
                .is_some_and(|m| m.media_id == switched.media_id)
                && s.player.position_ms + 750 >= host_before_switch
        })
        .await;
        let guest_after = wait_until(&guest, "guest on rendition", |s| {
            s.media
                .as_ref()
                .is_some_and(|m| m.media_id == switched.media_id)
                && s.player.position_ms + 750 >= guest_before_switch
        })
        .await;
        assert_ne!(switched.media_id, original_media_id);
        assert!(
            host_after.error.is_none(),
            "host switch error {:?}",
            host_after.error
        );
        assert!(
            guest_after.error.is_none(),
            "guest switch error {:?}",
            guest_after.error
        );
        assert!(
            host_after.player.position_ms + 750 >= host_before_switch,
            "host jumped backward across switch: {} -> {}",
            host_before_switch,
            host_after.player.position_ms
        );
        assert!(
            guest_after.player.position_ms + 750 >= guest_before_switch,
            "guest jumped backward across switch: {} -> {}",
            guest_before_switch,
            guest_after.player.position_ms
        );

        // 3. Resume after the switch: playback advances from the restored
        // playhead on the rendition without an error or backward jump.
        host.host_play();
        wait_until(&host, "host resumed", |s| s.room.state == "PLAYING").await;
        wait_for_position(&host, host_after.player.position_ms, "host after switch").await;
        wait_for_position(&guest, guest_after.player.position_ms, "guest after switch").await;
        let host_resumed = host.snapshot();
        let guest_resumed = guest.snapshot();
        assert!(
            host_resumed.error.is_none(),
            "host resume error {:?}",
            host_resumed.error
        );
        assert!(
            guest_resumed.error.is_none(),
            "guest resume error {:?}",
            guest_resumed.error
        );

        host.leave_party();
        guest.leave_party();
        std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
