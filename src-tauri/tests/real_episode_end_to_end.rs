//! End of an episode through the **production** player and the real room.
//!
//! M19A follow-up: the request asks the host to move an episodic playlist on at
//! the end of its media. Everything below the decision — the announcement, the
//! teardown of the old session, the load, readiness, playback — existed and was
//! tested; nothing connected the end of a real file to it, and a host that
//! loaded the next episode without opening it could never pass its own
//! readiness gate.
//!
//! This test drives the shipped path with a real clip and a real player: the
//! clip is played to its end, and from that moment on the room is on its own.
//! Every command it issues stops at the first episode. Both peers must be
//! decoding the next episode afterwards — a room that only reports `PLAYING`
//! while a player sits at 0 ms is exactly the MP-098 stall this pins.
//!
//! Prerequisites fail loudly (missing libmpv runtime or fixture), like the
//! other `real_*` targets: a silently skipped native test is worse than a
//! failing one.

#[path = "common/mod.rs"]
mod common;

#[cfg(target_os = "macos")]
mod macos {
    use std::os::raw::c_void;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use movie_party_lib::app_runtime::AppRuntime;
    use movie_party_lib::secure::FakeKeyStore;
    use movie_party_lib::social::episodes::EpisodeInput;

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

    /// The layer Cinema would give the player. It must outlive the player.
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

    /// Two short local clips, both playable, from the committed fixture.
    fn two_short_clips(fixture: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mp-m19a-real-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let bytes = std::fs::read(fixture).expect("fixture");
        let one = dir.join("episode-one.mp4");
        let two = dir.join("episode-two.mp4");
        std::fs::write(&one, &bytes).expect("clip one");
        // Add a valid harmless top-level MP4 free box. Both clips are the
        // existing silent playable fixture, but the exact source bytes and
        // manifest IDs differ, so serving the previous file cannot pass.
        let mut distinct = bytes;
        distinct.extend_from_slice(&16_u32.to_be_bytes());
        distinct.extend_from_slice(b"freeEPTWO001");
        std::fs::write(&two, &distinct).expect("clip two");
        (one, two)
    }

    /// The play protocol reaches PLAYING on its own schedule (the guest's
    /// PLAY_READY schedules the shared commit); wait for it rather than
    /// assuming.
    async fn wait_until_playing(runtime: &AppRuntime, what: &str) {
        wait_until(runtime, what, |snapshot| snapshot.room.state == "PLAYING").await;
    }

    /// A room can report PLAYING while its player is stuck at zero; playback is
    /// proven by the position moving, not by the state string.
    ///
    /// The host's canonical `sync.position_ms` follows its live player. A
    /// guest's `sync` field is the commit-derived anchor by design (the drift
    /// projection is never written into it), so the guest's own player
    /// position is what proves it is decoding the new episode.
    async fn wait_for_position(
        runtime: &AppRuntime,
        from_ms: u64,
        who: &str,
        position: impl Fn(&movie_party_lib::app_runtime::AppSnapshot) -> u64,
    ) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let snapshot = runtime.snapshot();
            if position(&snapshot) >= from_ms + 750 {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{who} position never advanced from {from_ms} ms (at {} ms, room {:?}, \
                 player {:?} at {} ms, error {:?})",
                position(&snapshot),
                snapshot.room.state,
                snapshot.player.state,
                snapshot.player.position_ms,
                snapshot.error
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn wait_until(
        runtime: &AppRuntime,
        what: &str,
        mut predicate: impl FnMut(&movie_party_lib::app_runtime::AppSnapshot) -> bool,
    ) -> movie_party_lib::app_runtime::AppSnapshot {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let snapshot = runtime.snapshot();
            if predicate(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "{what} did not happen within the deadline: room {:?}, player {:?}, player diagnostic {:?}, media present {}, transfer {:?}, room diagnostic {:?}",
                snapshot.room.state,
                snapshot.player.state,
                snapshot.player.error_message,
                snapshot.media.is_some(),
                snapshot.transfer.as_ref().map(|transfer| transfer.bytes_available),
                snapshot.error
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// MP-098: the two-peer regression. It asserts that the announced episode
    /// really starts on both devices, that both positions advance, that the
    /// launch leaves `Loading` only then, that exactly one advance happens and
    /// that selection alone does not mark the episode watched.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_end_of_a_real_episode_advances_the_room_on_its_own() {
        let (bundled, fixture) = common::require_runtime_and_fixture();
        std::env::set_var(
            "MOVIE_PARTY_LIBMPV_PATH",
            bundled.to_str().expect("bundled path"),
        );
        // A real room on loopback, the way the wiring tests host one.
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");

        let (first_clip, second_clip) = two_short_clips(&fixture);
        let intro = first_clip.with_file_name("party-intro.mp4");
        let mut intro_bytes = std::fs::read(&first_clip).unwrap();
        intro_bytes.extend_from_slice(&16_u32.to_be_bytes());
        intro_bytes.extend_from_slice(b"freeINTRO001");
        std::fs::write(&intro, intro_bytes).unwrap();
        let first_manifest = movie_party_lib::media::manifest::build_manifest(&first_clip).unwrap();
        let second_manifest =
            movie_party_lib::media::manifest::build_manifest(&second_clip).unwrap();
        let intro_manifest = movie_party_lib::media::manifest::build_manifest(&intro).unwrap();
        assert_ne!(first_manifest.media_id, intro_manifest.media_id);
        assert_ne!(first_manifest.media_id, second_manifest.media_id);
        // Never the production key store: this test must not touch the OS
        // keychain (project rule), so both devices get the in-memory store.
        let runtime = AppRuntime::new_with_key_store_for_test(Arc::new(FakeKeyStore::new()));
        runtime.require_native_preflight_for_test();
        let db_path = first_clip.with_file_name("movie-party-m19a.sqlite");
        runtime.init_db_at_path(&db_path);
        runtime.init_cache_root_for_test(first_clip.with_file_name("host-cache"));
        runtime
            .create_local_party(Some(intro.to_string_lossy().into_owned()), false)
            .await
            .expect("host a room with a real clip");

        // Cinema's surface: this is what makes libmpv decode instead of
        // simulating.
        let layer = RealLayer::new();
        runtime.attach_native_video_surface(layer.layer as usize);

        let view = runtime
            .create_episode_playlist(
                "Season one",
                vec![
                    EpisodeInput {
                        title: "One".into(),
                        source_kind: "localFile".into(),
                        media_id: Some(first_clip.to_string_lossy().into_owned()),
                        duration_ms: None,
                    },
                    EpisodeInput {
                        title: "Two".into(),
                        source_kind: "localFile".into(),
                        media_id: Some(second_clip.to_string_lossy().into_owned()),
                        duration_ms: None,
                    },
                ],
            )
            .expect("playlist");
        let playlist_id = view
            .playlists
            .first()
            .map(|playlist| playlist.playlist_id.clone())
            .expect("the playlist is listed");

        // A second device in the room: the play protocol needs its ready vote,
        // exactly as it does in the app.
        let invite = runtime.snapshot().room.invite_code.expect("invite code");
        let guest = AppRuntime::new_with_key_store_for_test(Arc::new(FakeKeyStore::new()));
        guest.require_native_preflight_for_test();
        let guest_db = first_clip.with_file_name("movie-party-m19a-guest.sqlite");
        guest.init_db_at_path(&guest_db);
        guest.init_cache_root_for_test(first_clip.with_file_name("guest-cache"));
        guest.join_party(invite).await.expect("the guest joins");
        // The guest is a real device too. Cinema's surface arrives with the
        // view, before the guest has any player; a player opened later (the
        // next episode) must attach that same surface or libmpv decodes no
        // frames and reports PLAYING at 0 ms forever (MP-098).
        let guest_layer = RealLayer::new();
        guest.attach_native_video_surface(guest_layer.layer as usize);
        wait_until(&guest, "the guest sees the room", |snapshot| {
            snapshot.room.state == "LOBBY"
        })
        .await;
        wait_until(&runtime, "the host sees the guest", |snapshot| {
            snapshot
                .participants
                .iter()
                .any(|participant| participant.role == "GUEST" && participant.connected)
        })
        .await;
        // A fresh guest cannot cast a genuine Ready vote while its
        // transactional source is still staged. Wait on published source and
        // player identity, not a fixed sleep since the transport connected.
        wait_until(
            &guest,
            "the guest's original player is published",
            |snapshot| {
                snapshot.media.is_some()
                    && guest.player_handle_for_test().is_some()
                    && snapshot.player.error_message.is_none()
            },
        )
        .await;
        // The entire short fixture must actually be verified in the
        // sparse cache, and the embedded decoder must have opened its
        // timeline. Do not invent 8 seconds of buffer for a 3-second clip.
        wait_until(&guest, "the genuine complete short tail", |snapshot| {
            snapshot.transfer.as_ref().is_some_and(|t| {
                t.bytes_total > 0 && t.bytes_available == t.bytes_total
            }) && snapshot.player.duration_ms.is_some_and(|duration| {
                let remaining = duration.saturating_sub(snapshot.player.position_ms);
                remaining > 0
                    && snapshot.buffer.guest_buffer_ahead_ms > 0
                    && snapshot.buffer.guest_buffer_ahead_ms.saturating_add(100) >= remaining
            }) && snapshot.player.presentation.mode
                == movie_party_lib::media::player::presentation::PlayerPresentationMode::EmbeddedNative
        })
        .await;
        guest.set_ready();

        // The room is playing the party's own media first — the state a host
        // picks an episode from.
        runtime.set_ready();
        wait_until(&runtime, "readiness consensus", |snapshot| {
            snapshot.room.state == "READYCHECK"
        })
        .await;
        runtime.host_play();
        wait_until_playing(&runtime, "the party's own media").await;

        // Open the sitting on episode one and start it: the only commands
        // issued before the end of the clip.
        let opened = runtime
            .advance_episode(&playlist_id, None)
            .expect("announce the first episode");
        let first_episode = match opened {
            movie_party_lib::social::episodes::EpisodeTransition::Advance {
                episode_id, ..
            } => episode_id,
            other => panic!("expected the first episode, got {other:?}"),
        };
        // Exercise the exact asynchronous production manual-advance path.
        // Cancel its original pending readiness before letting the new
        // participant finish. A superseded wait may not start playback.
        runtime
            .start_owned_episode_playback_for_test(&playlist_id, &first_episode)
            .await
            .expect("the manual episode action loads and queues readiness");
        runtime.back_to_lobby();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let cancelled = runtime.snapshot();
        assert_ne!(cancelled.room.state, "PLAYING");
        assert!(cancelled.sync.pending_operation.is_none());
        assert_ne!(
            runtime.episode_launch().unwrap().phase,
            movie_party_lib::social::episodes::LaunchPhase::Playing
        );
        println!("MANUAL_EPISODE_WAIT_CANCELLED_WITHOUT_PLAY");
        // The same actual source is available again. The guest explicitly
        // re-confirms after Back, then the production manual action starts
        // itself once the new exact quorum is ready; no host Play shortcut.
        wait_until(&guest, "the exact first episode is loaded", |snapshot| {
            snapshot
                .media
                .as_ref()
                .is_some_and(|m| m.media_id == first_manifest.media_id)
                && guest.player_handle_for_test().is_some()
        })
        .await;
        guest.set_ready();
        let guest_decoder = guest
            .native_decoder_generation_for_test()
            .expect("guest episode decoder");
        guest.detach_native_video_surface();
        runtime
            .start_owned_episode_playback_for_test(&playlist_id, &first_episode)
            .await
            .expect("retry the same manual episode action");
        wait_until(&runtime, "manual ReadyCheck before its commit", |s| {
            s.screen == "READY_CHECK"
        })
        .await;
        let host_decoder = runtime
            .native_decoder_generation_for_test()
            .expect("host episode decoder");
        runtime.detach_native_video_surface();
        wait_until_playing(&runtime, "the manual first episode starts itself").await;
        wait_until_playing(&guest, "the guest starts the manual episode").await;
        // Reproduce the actual view removal/reappearance during ReadyCheck.
        // Both peers must retain the very same prepared decoder generation.
        runtime.enter_cinema();
        runtime.attach_native_video_surface(layer.layer as usize);
        guest.enter_cinema();
        guest.attach_native_video_surface(guest_layer.layer as usize);
        assert_eq!(
            runtime.native_decoder_generation_for_test(),
            Some(host_decoder)
        );
        assert_eq!(
            guest.native_decoder_generation_for_test(),
            Some(guest_decoder)
        );
        println!("MANUAL_EPISODE_EXACT_NATIVE_READY_STARTED_WITH_CONTEXT_RETAINED");
        wait_until(&guest, "guest plays exact first episode", |snapshot| {
            snapshot.room.state == "PLAYING"
                && snapshot
                    .media
                    .as_ref()
                    .is_some_and(|m| m.media_id == first_manifest.media_id)
        })
        .await;
        assert_eq!(
            runtime.snapshot().media.unwrap().media_id,
            first_manifest.media_id
        );

        // From here on nothing is asked of the room: the clip reaches its end
        // and the host is expected to move the playlist on by itself.
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut last = runtime.snapshot();
        let mut advanced = None;
        while Instant::now() < deadline {
            let snapshot = runtime.snapshot();
            let ordinal = runtime
                .current_episode()
                .map(|cursor| cursor.ordinal)
                .unwrap_or_default();
            if ordinal >= 2 {
                advanced = Some(snapshot);
                break;
            }
            last = snapshot;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }

        let after = advanced.unwrap_or_else(|| {
            panic!(
                "the room never advanced past the first episode: room {:?}, launch {:?}, \
                 error {:?}",
                last.room.state,
                runtime.episode_launch().map(|launch| launch.phase),
                last.error
            )
        });

        let launch = runtime
            .episode_launch()
            .expect("the transition is recorded");
        assert_eq!(
            launch.identity.ordinal, 2,
            "the announcement names episode two"
        );
        assert_eq!(
            launch.from_episode_id.as_deref(),
            Some(first_episode.as_str()),
            "and the episode that finished"
        );
        assert_ne!(
            after.room.state, "ENDED",
            "the finished room is replaced by the next episode's session"
        );

        let source_deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < source_deadline && !runtime.has_live_player() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            runtime.has_live_player(),
            "the host opened the next episode's source rather than holding an empty player"
        );
        assert_ne!(
            runtime.episode_launch().map(|launch| launch.phase),
            Some(movie_party_lib::social::episodes::LaunchPhase::Refused),
            "the transition was not refused: {:?}; room diagnostic: {:?}; player diagnostic: {:?}",
            runtime.episode_launch().and_then(|launch| launch.refusal),
            runtime.snapshot().error,
            runtime.snapshot().player.error_message,
        );

        // Selecting (and announcing, and opening) the next episode is not
        // playing it: the watched flag is earned by playback, never by choice.
        let second_episode = launch.identity.episode_id.clone();
        let watched_on_selection = runtime
            .get_social_view()
            .playlists
            .into_iter()
            .find(|playlist| playlist.playlist_id == playlist_id)
            .is_some_and(|playlist| {
                playlist
                    .episode(&second_episode)
                    .is_some_and(|episode| episode.watched)
            });
        assert!(
            !watched_on_selection,
            "selecting episode two must not mark it watched"
        );

        // No injected buffer or new manual Ready here. The production
        // episode transition must publish the exact next source and cast/
        // receive its real buffered readiness itself before starting playback.

        // MP-098: the announced episode has to actually start, on both peers,
        // and its position has to advance. Opening the source and collecting
        // readiness votes is not playback.
        // The room was already PLAYING episode one, so a bare PLAYING wait is
        // satisfied by the old session. The launch phase belongs to this
        // transition and leaves Loading only at the commit that starts it.
        wait_until(&runtime, "the launch to start episode two", |snapshot| {
            snapshot.room.state == "PLAYING"
                && runtime.episode_launch().is_some_and(|launch| {
                    launch.phase == movie_party_lib::social::episodes::LaunchPhase::Playing
                })
        })
        .await;
        // The guest restarts from the top of the new episode: the PLAYING state
        // it already held proves nothing, a position at the start does.
        wait_until(&guest, "episode two's commit on the guest", |snapshot| {
            snapshot.room.state == "PLAYING"
                && snapshot.sync.position_ms <= 1_500
                && snapshot
                    .media
                    .as_ref()
                    .is_some_and(|m| m.media_id == second_manifest.media_id)
        })
        .await;
        assert_eq!(
            runtime.episode_launch().map(|launch| launch.phase),
            Some(movie_party_lib::social::episodes::LaunchPhase::Playing),
            "the launch leaves Loading only when the room really plays"
        );

        assert_eq!(
            runtime.snapshot().media.unwrap().media_id,
            second_manifest.media_id
        );
        assert_eq!(
            guest.snapshot().media.unwrap().media_id,
            second_manifest.media_id
        );
        let host_from = runtime.snapshot().sync.position_ms;
        let guest_from = guest.snapshot().player.position_ms;
        wait_for_position(&runtime, host_from, "the host", |snapshot| {
            snapshot.sync.position_ms
        })
        .await;
        wait_for_position(&guest, guest_from, "the guest", |snapshot| {
            snapshot.player.position_ms
        })
        .await;

        // Exactly one advance: the finished episode must not move the room on
        // again while the next one plays.
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        assert_eq!(
            runtime.current_episode().map(|cursor| cursor.ordinal),
            Some(2),
            "the room stays on episode two"
        );
        assert_eq!(
            runtime.episode_launch().map(|launch| launch.transition_id),
            Some(launch.transition_id.clone()),
            "no second transition replaced the one that is playing"
        );
        assert!(
            runtime
                .get_social_view()
                .playlists
                .into_iter()
                .find(|playlist| playlist.playlist_id == playlist_id)
                .is_some_and(|playlist| {
                    playlist
                        .episode(&second_episode)
                        .is_some_and(|episode| episode.watched)
                }),
            "playback began, so episode two is marked watched"
        );

        // The room, its QUIC server, the live libmpv render context and the
        // SQLite handle are all still running when the assertions are done.
        // Dropping them here makes the process hang inside SQLite's close,
        // waiting on a statement another task still holds; the test process
        // exits immediately after this returns, so leaking them is the honest
        // teardown for a native end-to-end check.
        std::mem::forget(guest);
        std::mem::forget(runtime);
        std::mem::forget(layer);
    }
}
