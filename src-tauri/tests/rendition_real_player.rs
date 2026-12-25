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
    use std::sync::{atomic::Ordering, Arc};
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
        wait_until(guest, "current authenticated guest clock", |s| {
            s.network.connected && s.sync.clock_calibrated
        })
        .await;
        wait_until(
            host,
            "actual current roster/seat clock and ballot consensus",
            |_| host.quality_roster_ready_for_test(),
        )
        .await;
        eprintln!("M41D_ACTUAL_CONSENSUS {phase}");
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
        host.grant_rendition_share()
            .expect("current scoped explicit grant");
        let prepared = host
            .prepare_rendition(tier, SwitchJustification::ManualDecodeCost)
            .expect("prepare rendition");
        let run = EncodeRun::start(&prepared.request, prepared.cancel_token())
            .expect("start real encode");
        let encoded = run.wait(|_| {}).expect("finish real encode");
        (prepared, encoded)
    }

    async fn verify_served(guest: &AppRuntime, path: &Path, expected: &str) {
        let client = guest
            .client_for_test()
            .expect("authenticated synthetic guest");
        let manifest = client
            .fetch_local_media_manifest()
            .await
            .expect("actual served manifest");
        assert_eq!(manifest.media_id, expected);
        let bytes = std::fs::read(path).unwrap();
        let mut actual = Vec::new();
        for index in 0..manifest.chunk_count {
            let packet = client
                .fetch_local_media_chunk(&manifest.media_id, index)
                .await
                .expect("actual served chunk");
            actual.extend_from_slice(&packet.payload);
        }
        assert_eq!(
            actual, bytes,
            "every served byte must match the exact local file"
        );
        assert_eq!(
            movie_party_lib::media::manifest::full_hash(path).unwrap(),
            manifest.full_hash
        );
        eprintln!(
            "M41D_SERVED_EXACT id={} bytes={} hash={}",
            manifest.media_id,
            bytes.len(),
            manifest.full_hash
        );
    }

    async fn actual_picture(runtime: &AppRuntime, height: u32, who: &str) -> Vec<(String, String)> {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some((measured, proven, properties)) = runtime.native_picture_readback_for_test()
            {
                if measured == height && proven {
                    eprintln!("M41D_NATIVE_FRAME {who} actual_height={measured} properties={properties:?}");
                    return properties;
                }
            }
            assert!(
                Instant::now() < deadline,
                "{who}: actual decoded height {height} missing"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn expect_device(
        runtime: &AppRuntime,
        options: movie_party_lib::app_runtime::DevicePlaybackOptions,
        scale: f32,
    ) {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let c = runtime.advanced_context();
            let lookup = |name: &str| {
                c.device_effective
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, v)| v.as_str())
            };
            let actual_scale = c
                .subtitle_effective
                .iter()
                .find(|(key, _)| key == "sub-scale")
                .and_then(|(_, v)| v.parse::<f32>().ok());
            if lookup("volume")
                .and_then(|v| v.parse::<f32>().ok())
                .is_some_and(|v| (v - options.volume as f32).abs() <= 1.0)
                && lookup("mute") == Some(if options.muted { "yes" } else { "no" })
                && lookup("sub-delay")
                    .and_then(|v| v.parse::<f32>().ok())
                    .is_some_and(|v| (v - options.subtitle_delay_ms as f32 / 1000.0).abs() < 0.02)
                && lookup("video-aspect-override")
                    .and_then(|v| v.parse::<f64>().ok())
                    .is_some_and(|v| {
                        (v - match options.aspect {
                            movie_party_lib::app_runtime::PictureAspect::Auto => -1.0,
                            movie_party_lib::app_runtime::PictureAspect::Wide => 16.0 / 9.0,
                            movie_party_lib::app_runtime::PictureAspect::Classic => 4.0 / 3.0,
                        })
                        .abs()
                            < 0.01
                    })
                && actual_scale.is_some_and(|v| (v - scale).abs() < 0.02)
            {
                eprintln!(
                    "M41D_DEVICE_READBACK {:?} {:?}",
                    c.device_effective, c.subtitle_effective
                );
                return;
            }
            assert!(
                Instant::now() < deadline,
                "local device readback not settled: {:?} {:?}, native {:?}, attempt {:?}",
                c.device_effective,
                c.subtitle_effective,
                runtime.native_picture_readback_for_test(),
                runtime.presentation_diagnostic_for_test()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn wait_phase(flag: &std::sync::atomic::AtomicBool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !flag.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "actual rendition transaction did not reach held phase"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn real_players_switch_rendition_and_fall_back_when_it_is_unavailable() {
        let (bundled, _) = common::require_runtime_and_fixture();
        std::env::set_var(
            "MOVIE_PARTY_LIBMPV_PATH",
            bundled.to_str().expect("bundled path"),
        );
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

        let fixture = indexed_fixture();
        let dir = scratch_dir("switch");
        let source = dir.join("original.mp4");
        std::fs::copy(&fixture, &source).expect("isolated original bytes");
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

        let (actual, projected) = host.quality_dimensions_under_decoder_contention_for_test();
        println!("M41D_REAL_DECODER_BUSY actual_height={actual} projected={projected:?}");
        assert_eq!(
            projected,
            Some(actual),
            "a temporarily busy owned decoder is not an unknown source"
        );

        let original_height = actual;
        for _ in 0..7 {
            let (observed, projected) = host.quality_dimensions_under_decoder_contention_for_test();
            assert_eq!(Some(observed), projected);
        }
        let extended = std::env::var("MP_D_EXTENDED_RENDITION").as_deref() == Ok("1");
        use movie_party_lib::app_runtime::{DevicePlaybackOptions, PictureAspect};
        use movie_party_lib::media::player::TrackKind;
        use movie_party_lib::playback::subtitles::SubtitleStyle;
        let host_options = DevicePlaybackOptions {
            volume: 38,
            muted: true,
            subtitle_delay_ms: 350,
            aspect: PictureAspect::Wide,
        };
        let guest_options = DevicePlaybackOptions {
            volume: 72,
            muted: false,
            subtitle_delay_ms: -100,
            aspect: PictureAspect::Classic,
        };
        if extended {
            assert!(original_height > 480);
            host.set_device_playback_options(host_options).unwrap();
            guest.set_device_playback_options(guest_options).unwrap();
            host.remember_native_subtitle_style(SubtitleStyle {
                font_scale: 1.1,
                ..SubtitleStyle::default()
            });
            guest.remember_native_subtitle_style(SubtitleStyle {
                font_scale: 1.4,
                ..SubtitleStyle::default()
            });
            expect_device(&host, host_options, 1.1).await;
            expect_device(&guest, guest_options, 1.4).await;
            host.first_style_attempt_busy_for_test(SubtitleStyle {
                font_scale: 1.25,
                ..SubtitleStyle::default()
            });
            expect_device(&host, host_options, 1.25).await;
            eprintln!("M41D_STYLE_RETRY actual first attempt busy then actual applied");
            let tracks = host.playback_tracks().unwrap();
            assert!(
                !tracks.subtitles.is_empty(),
                "actual embedded subtitle was not enumerated"
            );
            let unsupported = tracks
                .subtitles
                .iter()
                .find(|t| t.codec.as_deref() == Some("mov_text"))
                .expect("owned MP4 embedded mov_text")
                .id;
            let host_caption = dir.join("local-host.srt");
            std::fs::write(
                &host_caption,
                "1\n00:00:00,000 --> 00:00:12,000\nM41D host caption\n",
            )
            .unwrap();
            let selected = host
                .add_external_subtitle(&host_caption, true)
                .unwrap()
                .selected_subtitle
                .expect("actual native selected external");
            let error = host
                .select_playback_track(TrackKind::Subtitle, Some(unsupported))
                .expect_err("unsupported embedded codec fails honestly");
            assert!(error.contains("mov_text"), "{error}");
            assert_eq!(
                host.playback_tracks().unwrap().selected_subtitle,
                Some(selected),
                "unsupported embedded request kept previous actual local caption"
            );
            eprintln!("M41D_UNSUPPORTED_MOV_TEXT {error}");
            // This headless worker's production auto audio driver genuinely
            // rejects its physical output. Prove actual decoder selection on
            // an explicit player-local null sink instead; never change system audio.
            guest.use_null_audio_sink_for_test().unwrap();
            eprintln!(
                "M41D_NULL_AUDIO_SINK explicit synthetic only; physical audible acceptance NOT RUN"
            );
            let guest_audio = guest
                .playback_tracks()
                .unwrap()
                .audio
                .first()
                .expect("actual AAC track")
                .id;
            guest
                .select_playback_track(TrackKind::Audio, Some(guest_audio))
                .unwrap();
            host.select_playback_track(TrackKind::Audio, None).unwrap();
            let caption = dir.join("local-guest.srt");
            std::fs::write(
                &caption,
                "1\n00:00:00,000 --> 00:00:12,000\nM41D guest caption\n",
            )
            .unwrap();
            guest.add_external_subtitle(&caption, true).unwrap();
            assert!(guest.playback_tracks().unwrap().selected_subtitle.is_some());
            assert_eq!(host.playback_tracks().unwrap().selected_audio, None);
            assert!(guest.playback_tracks().unwrap().selected_audio.is_some());
            assert!(
                guest.restore_original_quality().is_err(),
                "guest cannot change delivered source"
            );
            // A newer Original is admitted before the older encoder can publish.
            host.grant_rendition_share().unwrap();
            let a = host
                .prepare_rendition(QualityTier::P480, SwitchJustification::ManualDecodeCost)
                .unwrap();
            let old_grant = host.advanced_context().sharing.active.unwrap().grant_id;
            host.grant_rendition_share().unwrap();
            assert!(a.cancel_token().load(Ordering::Acquire));
            assert_ne!(
                old_grant,
                host.advanced_context().sharing.active.unwrap().grant_id
            );
            let b = host
                .prepare_rendition(QualityTier::P480, SwitchJustification::ManualDecodeCost)
                .unwrap();
            assert_ne!(a.request.output, b.request.output);
            let run = EncodeRun::start(&b.request, b.cancel_token()).unwrap();
            assert!(host.restore_original_quality().unwrap().is_none());
            assert!(run.wait(|_| {}).is_err());
            assert!(!b.request.output.exists());
            host.revoke_rendition_share();
            assert!(host
                .prepare_rendition(QualityTier::P480, SwitchJustification::ManualDecodeCost)
                .is_err());
            let blocked = dir.join("blocked-cache-root");
            std::fs::write(&blocked, b"owned fixture").unwrap();
            host.init_cache_root_for_test(blocked);
            host.grant_rendition_share().unwrap();
            let blocked_job = host
                .prepare_rendition(QualityTier::P480, SwitchJustification::ManualDecodeCost)
                .unwrap();
            assert!(EncodeRun::start(&blocked_job.request, blocked_job.cancel_token()).is_err());
            host.finish_quality_request(&blocked_job.cancel_token());
            host.init_cache_root_for_test(dir.join("host-cache"));
            let mut quota_job = host
                .prepare_rendition(QualityTier::P480, SwitchJustification::ManualDecodeCost)
                .unwrap();
            let quota_path = quota_job.request.output.clone();
            assert!(!quota_path.parent().unwrap().exists());
            quota_job.request.min_free_bytes = Some(u64::MAX / 2);
            assert!(matches!(
                EncodeRun::start(&quota_job.request, quota_job.cancel_token()),
                Err(movie_party_lib::media::encode::EncodeError::QuotaExceeded { .. })
            ));
            host.finish_quality_request(&quota_job.cancel_token());
            assert!(!quota_path.exists());
            verify_served(&guest, &source, &original_media_id).await;
            eprintln!("M41D_FRESH_DESTINATION_QUOTA actual original preserved");
            verify_served(&guest, &source, &original_media_id).await;
            for (phase, revoke) in [("prepare", false), ("final", false), ("final", true)] {
                let (prepared, encoded) = encode(&host, QualityTier::P480);
                let path = encoded.path.clone();
                let stale_id = movie_party_lib::media::manifest::build_manifest(&path)
                    .unwrap()
                    .media_id;
                let (entered, release) = host.hold_quality_phase_for_test(phase);
                let worker_host = host.clone();
                let worker = tokio::task::spawn_blocking(move || {
                    worker_host.apply_rendition(&prepared, &encoded)
                });
                wait_phase(&entered).await;
                if !revoke {
                    assert!(host.restore_original_quality().unwrap().is_none());
                } else {
                    host.revoke_rendition_share();
                    host.grant_rendition_share().unwrap();
                }
                release.store(true, Ordering::Release);
                assert!(
                    worker.await.unwrap().is_err(),
                    "a retired {phase} could not publish"
                );
                assert!(!path.exists(), "retired file is cleaned");
                let client = guest.client_for_test().unwrap();
                assert!(
                    client
                        .fetch_local_media_manifest_for(Some(&stale_id))
                        .await
                        .is_err(),
                    "retired offer cannot be read"
                );
                assert!(
                    client.fetch_local_media_chunk(&stale_id, 0).await.is_err(),
                    "retired bytes cannot be served"
                );
                assert_eq!(
                    host.snapshot().media.as_ref().unwrap().media_id,
                    original_media_id
                );
                assert_eq!(
                    guest.snapshot().media.as_ref().unwrap().media_id,
                    original_media_id
                );
                verify_served(&guest, &source, &original_media_id).await;
                eprintln!("M41D_SCOPE_CANCEL {phase} exact original unchanged");
            }
        }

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
        assert!(
            guest_fallback.error.is_none(),
            "guest fallback retained {:?} after cancelled offers",
            guest_fallback.error
        );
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

        if extended {
            verify_served(&guest, &encoded.path, &switched.media_id).await;
            actual_picture(&host, 480, "host lower").await;
            actual_picture(&guest, 480, "guest lower").await;
            guest.use_null_audio_sink_for_test().unwrap();
            expect_device(&host, host_options, 1.25).await;
            expect_device(&guest, guest_options, 1.4).await;
            assert_eq!(host.playback_tracks().unwrap().selected_audio, None);
            assert!(guest.playback_tracks().unwrap().selected_audio.is_some());
            assert!(
                guest.playback_tracks().unwrap().selected_subtitle.is_some(),
                "local external subtitle survives rendition"
            );
            assert!(
                !host.advanced_context().sharing.sharing,
                "the old source grant is historical"
            );
        }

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

        if extended {
            host.host_pause();
            wait_until(&host, "host paused for Original", |s| {
                s.room.state == "PAUSED" && s.sync.pending_operation.is_none()
            })
            .await;
            wait_until(&guest, "guest paused for Original", |s| {
                s.room.state == "PAUSED" && s.sync.pending_operation.is_none()
            })
            .await;
            let temporarily_missing = dir.join("original-held.mp4");
            std::fs::rename(&source, &temporarily_missing).unwrap();
            assert!(
                host.restore_original_quality().is_err(),
                "missing Original does not falsely change the tier"
            );
            verify_served(&guest, &encoded.path, &switched.media_id).await;
            std::fs::rename(&temporarily_missing, &source).unwrap();
            let pos = host.snapshot().player.position_ms;
            let returned = host.restore_original_quality().unwrap().unwrap();
            assert_eq!(returned.tier, QualityTier::Original);
            wait_until(&guest, "guest returned to original", |s| {
                s.media
                    .as_ref()
                    .is_some_and(|m| m.media_id == original_media_id)
            })
            .await;
            verify_served(&guest, &source, &original_media_id).await;
            actual_picture(&host, original_height, "host original").await;
            actual_picture(&guest, original_height, "guest original").await;
            guest.use_null_audio_sink_for_test().unwrap();
            expect_device(&host, host_options, 1.25).await;
            expect_device(&guest, guest_options, 1.4).await;
            assert!(host.advanced_context().delivered.is_none());
            assert!(
                !encoded.path.exists(),
                "obsolete generated file retired, original remains"
            );
            assert!(
                host.playback_tracks().unwrap().selected_subtitle.is_some(),
                "host external selection restored"
            );
            assert!(
                guest.playback_tracks().unwrap().selected_subtitle.is_some(),
                "guest local external selection restored independently"
            );
            assert_eq!(host.playback_tracks().unwrap().selected_audio, None);
            assert!(guest.playback_tracks().unwrap().selected_audio.is_some());
            assert!(host.snapshot().player.position_ms.abs_diff(pos) <= 750);
            assert!(guest.snapshot().player.position_ms.abs_diff(pos) <= 750);
            // Repeated real switch after the existing anti-oscillation
            // cooldown, not a weakened timing threshold.
            tokio::time::sleep(Duration::from_millis(
                movie_party_lib::media::quality::TIER_OSCILLATION_COOLDOWN_MS + 100,
            ))
            .await;
            let (second_prepared, second_encoded) = encode(&host, QualityTier::P480);
            let second = host
                .apply_rendition(&second_prepared, &second_encoded)
                .unwrap();
            wait_until(&guest, "second lower source", |s| {
                s.media
                    .as_ref()
                    .is_some_and(|m| m.media_id == second.media_id)
            })
            .await;
            verify_served(&guest, &second_encoded.path, &second.media_id).await;
            actual_picture(&host, 480, "host second lower").await;
            actual_picture(&guest, 480, "guest second lower").await;
            host.restore_original_quality().unwrap().unwrap();
            wait_until(&guest, "second Original source", |s| {
                s.media
                    .as_ref()
                    .is_some_and(|m| m.media_id == original_media_id)
            })
            .await;
            verify_served(&guest, &source, &original_media_id).await;
            actual_picture(&host, original_height, "host second Original").await;
            actual_picture(&guest, original_height, "guest second Original").await;
            assert!(!second_encoded.path.exists());
            // Same file in a new room requires a new grant. The base selected
            // local-transfer consent remains separate from a rendition grant.
            host.grant_rendition_share().unwrap();
            host.leave_party();
            guest.leave_party();
            let recreated = host
                .create_local_party(Some(source.to_string_lossy().into_owned()), false)
                .await
                .unwrap();
            assert_eq!(
                recreated.media.as_ref().unwrap().media_id,
                original_media_id
            );
            assert!(!host.advanced_context().sharing.sharing);
            assert!(host
                .prepare_rendition(QualityTier::P480, SwitchJustification::ManualDecodeCost)
                .is_err());
        }
        host.leave_party();
        guest.leave_party();
        std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Requires an explicitly generated owned Matroska H.264/SubRip fixture.
    /// All real-offscreen assertions run, but normal CI cannot fabricate it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "explicit M41D owned embedded fixture and native decoder gate"]
    async fn m41d_actual_supported_embedded_caption_episode_and_pixels() {
        use movie_party_lib::media::player::{LocalPlayer, MpvPlayer, TrackKind};
        use movie_party_lib::playback::subtitles::SubtitleStyle;
        use movie_party_lib::social::episodes::{EpisodeInput, EpisodeTransition};
        let (bundled, _) = common::require_runtime_and_fixture();
        std::env::set_var("MOVIE_PARTY_LIBMPV_PATH", bundled);
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        let fixture =
            PathBuf::from(std::env::var("MP_D_EMBEDDED_SOURCE").expect("owned embedded fixture"));
        let dir = scratch_dir("m41d-embedded");
        let first = dir.join("episode-one.mkv");
        let second = dir.join("episode-two.mkv");
        let bytes = std::fs::read(&fixture).unwrap();
        let old = b"M41D owned embedded text";
        let new = b"M41D newer embedded text";
        assert_eq!(old.len(), new.len());
        let offset = bytes
            .windows(old.len())
            .position(|x| x == old)
            .expect("owned exact caption");
        let mut changed = bytes.clone();
        changed[offset..offset + new.len()].copy_from_slice(new);
        std::fs::write(&first, &bytes).unwrap();
        std::fs::write(&second, &changed).unwrap();
        {
            // Actual software pixels at the one paused frame, not a mock DOM
            // or a selected-property-only demonstration.
            let layer = RealLayer::new();
            let mut player = MpvPlayer::new();
            player.open(&first).unwrap();
            player.attach_native_surface(layer.layer as usize).unwrap();
            player.play().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while player.snapshot().position_ms < 700 {
                assert!(Instant::now() < deadline);
                let _ = player.render_next_frame();
                std::thread::sleep(Duration::from_millis(20));
            }
            player.pause().unwrap();
            std::thread::sleep(Duration::from_millis(150));
            let tracks = player.tracks().unwrap();
            let id = tracks
                .subtitles
                .iter()
                .find(|t| t.codec.as_deref() == Some("subrip"))
                .unwrap()
                .id;
            fn frame(player: &mut MpvPlayer) -> (Vec<u8>, usize, usize, usize) {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    if let Some((_, pixels, w, h, stride)) = player.render_next_frame() {
                        return (pixels, w, h, stride);
                    }
                    assert!(Instant::now() < deadline, "no actual software frame");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            let _ = frame(&mut player);
            player
                .set_properties(&[("sid".into(), id.to_string())])
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while player.tracks().unwrap().selected_subtitle != Some(id) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
            let shown = frame(&mut player);
            assert_eq!(
                player.property_text("sub-text").as_deref(),
                Some("M41D owned embedded text")
            );
            player
                .set_properties(&[("sid".into(), "no".into())])
                .unwrap();
            let hidden = frame(&mut player);
            assert_eq!((shown.1, shown.2, shown.3), (hidden.1, hidden.2, hidden.3));
            let changed = shown
                .0
                .iter()
                .zip(&hidden.0)
                .filter(|(a, b)| a.abs_diff(**b) > 24)
                .count();
            assert!(
                changed > 100,
                "selected embedded caption did not alter the actual frame"
            );
            eprintln!(
                "M41D_RENDERED_EMBEDDED {}x{} changed_channels={changed}",
                shown.1, shown.2
            );
            player.close();
        }
        let host = participant(&dir, "host");
        let guest = participant(&dir, "guest");
        let created = host
            .create_local_party(Some(first.to_string_lossy().into_owned()), false)
            .await
            .unwrap();
        let h = RealLayer::new();
        host.attach_native_video_surface(h.layer as usize);
        guest
            .join_party(created.room.invite_code.unwrap())
            .await
            .unwrap();
        let g = RealLayer::new();
        guest.attach_native_video_surface(g.layer as usize);
        wait_until(&host, "embedded guest attached", |s| {
            s.participants
                .iter()
                .any(|p| p.role == "GUEST" && p.connected)
        })
        .await;
        ready_real_guest(&host, &guest, "first embedded headroom").await;
        host.set_ready();
        host.host_play();
        wait_until(&host, "embedded first playing", |s| {
            s.room.state == "PLAYING"
        })
        .await;
        wait_until(&guest, "embedded guest playing", |s| {
            s.room.state == "PLAYING"
        })
        .await;
        wait_for_position(&host, 0, "embedded host").await;
        wait_for_position(&guest, 0, "embedded guest").await;
        let id = host
            .playback_tracks()
            .unwrap()
            .subtitles
            .iter()
            .find(|t| t.codec.as_deref() == Some("subrip"))
            .unwrap()
            .id;
        host.select_playback_track(TrackKind::Subtitle, Some(id))
            .unwrap();
        guest
            .select_playback_track(TrackKind::Subtitle, None)
            .unwrap();
        host.remember_native_subtitle_style(SubtitleStyle {
            font_scale: 1.3,
            ..SubtitleStyle::default()
        });
        let list = host
            .create_episode_playlist(
                "M41D owned embedded sequence",
                vec![EpisodeInput {
                    title: "Next".into(),
                    source_kind: "localFile".into(),
                    media_id: Some(second.to_string_lossy().into_owned()),
                    duration_ms: None,
                }],
            )
            .unwrap();
        let playlist = list.playlists.first().unwrap().playlist_id.clone();
        let transition = host.advance_episode(&playlist, None).unwrap();
        let EpisodeTransition::Advance { episode_id, .. } = transition else {
            panic!("{transition:?}")
        };
        host.start_owned_episode_playback_for_test(&playlist, &episode_id)
            .await
            .unwrap();
        let expected = movie_party_lib::media::manifest::build_manifest(&second)
            .unwrap()
            .media_id;
        wait_until(&guest, "second embedded source", |s| {
            s.media.as_ref().is_some_and(|m| m.media_id == expected)
        })
        .await;
        ready_real_guest(&host, &guest, "second embedded headroom").await;
        wait_until(&host, "second embedded playing", |s| {
            s.media.as_ref().is_some_and(|m| m.media_id == expected) && s.room.state == "PLAYING"
        })
        .await;
        wait_until(&guest, "second embedded guest playing", |s| {
            s.room.state == "PLAYING"
        })
        .await;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let props = host
                .native_picture_readback_for_test()
                .unwrap_or_default()
                .2;
            if host.playback_tracks().unwrap().selected_subtitle.is_some()
                && props
                    .iter()
                    .any(|(k, v)| k == "sub-text" && v == "M41D newer embedded text")
            {
                assert_eq!(guest.playback_tracks().unwrap().selected_subtitle, None);
                assert!(props.iter().any(|(k, v)| k == "sub-scale"
                    && v.parse::<f32>().is_ok_and(|f| (f - 1.3).abs() < 0.01)));
                eprintln!("M41D_REAL_EPISODE_EMBEDDED exact new source and independent selected tracks {expected}");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "new actual embedded selection never settled: {props:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        host.leave_party();
        guest.leave_party();
        std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
