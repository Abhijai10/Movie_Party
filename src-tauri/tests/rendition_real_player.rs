//! M28A follow-up: real bundled-libmpv verification of a room rendition
//! switch and of the graceful fallback when the encoded rendition is
//! unreadable. Loopback QUIC, in-memory key store, real H.264 source and a
//! real CALayer so libmpv decodes rather than simulating.
//!
//! The switch encodes a real P480 rendition, so the source clip must be at
//! least 480 px tall (a shorter source caps every tier to `Original`), carry
//! an audio track (the guest preflight rejects a rendition with zero audio
//! tracks) and be long enough to cover the encode pauses around the switch,
//! resume and reconnect stages. Supply it with `MP_RENDITION_SOURCE`, or
//! prepare it at the repo-relative default
//! `target/tmp/m28a-verify/media/source_640x480_12s.mp4`; the committed
//! 320x240 fixture cannot satisfy the 480p rendition. Prepare the clip with
//! the committed generator from the repository root:
//!
//!   ./scripts/make-test-media-macos.sh 12 \
//!       target/tmp/m28a-verify/media/source_640x480_12s.mp4 \
//!       --width 640 --height 480 --with-audio
//!   cargo test --offline --test rendition_real_player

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

    /// This is a real decoder/rendition test, not the headless protocol
    /// double. Wait for the currently published decoder's genuine eligible
    /// headroom, and the authenticated Ready receipt, before clicking Play.
    async fn ready_real_guest(host: &AppRuntime, guest: &AppRuntime, phase: &str) {
        let media_id = host.snapshot().media.expect("host current media").media_id;
        wait_until(guest, phase, |s| {
            let headroom = s.player.buffered_ahead_ms
                .unwrap_or(s.buffer.guest_buffer_ahead_ms);
            let complete = s.transfer.as_ref().is_some_and(|t| {
                t.media_id == media_id && t.bytes_total > 0 && t.bytes_available == t.bytes_total
            });
            let complete_tail = complete && s.player.duration_ms.is_some_and(|d| {
                let remaining = d.saturating_sub(s.player.position_ms);
                remaining > 0 && headroom > 0 && headroom.saturating_add(100) >= remaining
            });
            s.media.as_ref().is_some_and(|m| m.media_id == media_id)
                && s.player.presentation.mode == movie_party_lib::media::player::presentation::PlayerPresentationMode::EmbeddedNative
                && matches!(s.player.state.as_str(), "READY" | "PAUSED" | "PLAYING")
                && s.player.error_message.is_none()
                && (headroom >= 5_000 || complete_tail)
        }).await;
        let expected_source = host.ready_source_key_for_test();
        let observed_source = guest.ready_source_key_for_test();
        assert!(
            expected_source.is_some(),
            "{phase}: the host published an exact source key"
        );
        assert_eq!(observed_source, expected_source, "{phase}: host and guest must publish the same exact media + switch source key before Ready");
        guest.set_ready();
        wait_until(
            guest,
            &format!("{phase}: guest's current Ready receipt"),
            |s| s.ready_vote == "accepted",
        )
        .await;
        wait_until(host, "host received current genuine guest vote", |s| {
            s.participants
                .iter()
                .any(|p| p.role == "GUEST" && p.connected && p.media_ready)
        })
        .await;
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
                "{who} position never advanced from {from_ms} ms (at {} ms, room {:?}, player {:?}, error {:?}, pending {:?})",
                snapshot.player.position_ms,
                snapshot.room.state,
                snapshot.player.state,
                snapshot.error,
                snapshot.sync.pending_operation
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// P480 is only committed when the source is taller than the tier.
    const MIN_SOURCE_HEIGHT: u32 = 480;
    /// The switch, resume and reconnect stages need enough clip to survive
    /// the real-time encode pause without running to EOF.
    const MIN_SOURCE_DURATION_MS: u64 = 4_000;

    fn indexed_fixture() -> PathBuf {
        let default_prepared = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../target/tmp/m28a-verify/media/source_640x480_12s.mp4");
        let instructions = "prepare an H.264 clip at least 480 px tall, with an \
audio track and at least 4 s long, from the repository root with: \
./scripts/make-test-media-macos.sh 12 \
target/tmp/m28a-verify/media/source_640x480_12s.mp4 \
--width 640 --height 480 --with-audio or point MP_RENDITION_SOURCE at one";
        let path =
            match std::env::var_os("MP_RENDITION_SOURCE").filter(|value| !value.is_empty()) {
                Some(value) => PathBuf::from(value),
                None if default_prepared.is_file() => default_prepared,
                None => panic!(
                    "no rendition source fixture ({} is missing and MP_RENDITION_SOURCE is not set): {instructions}",
                    default_prepared.display()
                ),
            };
        assert!(
            path.is_file(),
            "MP_RENDITION_SOURCE {} is not a file: {instructions}",
            path.display()
        );
        let probe = movie_party_lib::media::encode::probe_media(&path).unwrap_or_else(|error| {
            panic!(
                "MP_RENDITION_SOURCE {} could not be opened by the bundled decoder: {error}",
                path.display()
            )
        });
        assert!(
            probe.height >= MIN_SOURCE_HEIGHT,
            "MP_RENDITION_SOURCE {} is {}x{}; P480 needs a source at least {MIN_SOURCE_HEIGHT} px tall: {instructions}",
            path.display(),
            probe.width,
            probe.height
        );
        assert!(
            probe.duration_ms >= MIN_SOURCE_DURATION_MS,
            "MP_RENDITION_SOURCE {} is {} ms; the switch and reconnect stages need at least {MIN_SOURCE_DURATION_MS} ms: {instructions}",
            path.display(),
            probe.duration_ms
        );
        assert!(
            probe.audio_tracks > 0,
            "MP_RENDITION_SOURCE {} has no audio track; the guest rendition preflight rejects a rendition with zero audio tracks: {instructions}",
            path.display()
        );
        path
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
        ready_real_guest(&host, &guest, "original actual guest headroom").await;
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
        host.host_pause();
        wait_until(&host, "host paused", |s| s.room.state == "PAUSED").await;
        wait_until(&guest, "guest paused", |s| s.room.state == "PAUSED").await;
        wait_until(&host, "pause settled", |s| {
            s.sync.pending_operation.is_none()
        })
        .await;
        wait_until(&guest, "guest pause settled", |s| {
            s.sync.pending_operation.is_none()
        })
        .await;
        tokio::time::sleep(Duration::from_millis(500)).await;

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
        tokio::time::sleep(Duration::from_millis(300)).await;
        let host_settled = host.snapshot();
        assert!(
            host_settled.player.position_ms + 750 >= host_before_switch,
            "host settled playhead dropped to {} from {}",
            host_settled.player.position_ms,
            host_before_switch
        );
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
        wait_until(&host, "switch operation settled", |s| {
            s.sync.pending_operation.is_none()
        })
        .await;
        wait_until(&guest, "guest switch operation settled", |s| {
            s.sync.pending_operation.is_none()
        })
        .await;
        host.pause_playback();
        wait_until(&host, "host rendition player paused", |s| {
            s.player.state == "PAUSED"
        })
        .await;
        wait_until(&guest, "guest rendition player paused", |s| {
            s.player.state == "PAUSED"
        })
        .await;
        ready_real_guest(&host, &guest, "rendition actual guest headroom").await;
        host.set_ready();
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

        // 4. Ordinary reconnect on the rendition: drop the guest transport,
        // let the real reconnect worker recover, and prove the guest player is
        // reconciled in place (no duplicate reload, no backward jump) before
        // fresh readiness + play restarts both players.
        host.host_pause();
        wait_until(&host, "host paused before reconnect", |s| {
            s.room.state == "PAUSED" && s.player.state == "PAUSED"
        })
        .await;
        wait_until(&guest, "guest paused before reconnect", |s| {
            s.room.state == "PAUSED" && s.player.state == "PAUSED"
        })
        .await;
        let before_reconnect = guest.snapshot();
        let guest_player_before = guest.player_handle_for_test();
        let guest_position_before = before_reconnect.player.position_ms;
        let rendition_id = switched.media_id.clone();
        let client = guest.client_for_test().expect("guest transport");
        client.wait_idle().await;
        let reconnected = wait_until(&guest, "guest transport reconnected", |s| {
            s.network.connected && s.network.path.starts_with("Reconnected")
        })
        .await;
        assert_eq!(
            reconnected.media.as_ref().map(|m| m.media_id.as_str()),
            Some(rendition_id.as_str()),
            "guest must reconcile to the rendition on reconnect"
        );
        assert!(
            reconnected.error.is_none(),
            "guest reconnect error {:?}",
            reconnected.error
        );
        assert_eq!(
            guest.player_handle_for_test(),
            guest_player_before,
            "reconnect must not reload or replace the player for the same rendition"
        );
        assert_eq!(
            reconnected.player.state, "PAUSED",
            "reconnect must keep the guest paused without reloading"
        );
        assert!(
            reconnected.player.position_ms + 250 >= guest_position_before,
            "guest jumped backward across reconnect: {} -> {}",
            guest_position_before,
            reconnected.player.position_ms
        );
        assert_ne!(
            reconnected.room.state, "PLAYING",
            "reconnect must not resume playback blindly"
        );
        wait_until(&host, "host observed guest disconnect", |s| {
            s.room.state == "RECONNECTING" || !s.network.connected
        })
        .await;
        let host_reconnected = wait_until(&host, "host accepted guest reconnect", |s| {
            s.network.connected
        })
        .await;
        assert_ne!(
            host_reconnected.room.state, "PLAYING",
            "host must wait for fresh consensus after reconnect"
        );
        ready_real_guest(&host, &guest, "reconnected actual guest headroom").await;
        host.set_ready();
        host.host_play();
        wait_until(&host, "host played after reconnect", |s| {
            s.room.state == "PLAYING"
        })
        .await;
        wait_until(&guest, "guest playing after reconnect", |s| {
            s.room.state == "PLAYING"
        })
        .await;
        wait_for_position(
            &host,
            host_reconnected.player.position_ms,
            "host after reconnect",
        )
        .await;
        wait_for_position(
            &guest,
            reconnected.player.position_ms,
            "guest after reconnect",
        )
        .await;
        let host_after_reconnect = host.snapshot();
        let guest_after_reconnect = guest.snapshot();
        assert!(
            host_after_reconnect.error.is_none(),
            "host reconnect error {:?}",
            host_after_reconnect.error
        );
        assert!(
            guest_after_reconnect.error.is_none(),
            "guest reconnect resume error {:?}",
            guest_after_reconnect.error
        );

        host.leave_party();
        guest.leave_party();
        std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
