//! Bounded real-feature-duration native scenario, using generated silent
//! 75-minute low-resolution fixtures only. Exact seeks exercise film timeline
//! boundaries without claiming the full 150 minutes were watched in real time.
mod common;
#[cfg(target_os = "macos")]
mod macos {
    use movie_party_lib::{
        app_runtime::{AppRuntime, AppSnapshot},
        media::manifest::build_manifest,
    };
    use std::{
        ffi::c_void,
        path::PathBuf,
        time::{Duration, Instant},
    };

    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const i8) -> *mut c_void;
        fn sel_registerName(name: *const i8) -> *mut c_void;
        fn objc_msgSend();
    }
    struct Layer(*mut c_void);
    impl Layer {
        fn new() -> Self {
            unsafe {
                let f: extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                    std::mem::transmute(objc_msgSend as *const ());
                let layer = f(
                    objc_getClass(c"CALayer".as_ptr()),
                    sel_registerName(c"layer".as_ptr()),
                );
                assert!(!layer.is_null());
                f(layer, sel_registerName(c"retain".as_ptr()));
                Self(layer)
            }
        }
    }
    impl Drop for Layer {
        fn drop(&mut self) {
            unsafe {
                let f: extern "C" fn(*mut c_void, *mut c_void) =
                    std::mem::transmute(objc_msgSend as *const ());
                f(self.0, sel_registerName(c"release".as_ptr()));
            }
        }
    }

    async fn wait(
        label: &str,
        runtime: &AppRuntime,
        mut predicate: impl FnMut(&AppSnapshot) -> bool,
    ) -> AppSnapshot {
        let start = Instant::now();
        loop {
            let s = runtime.snapshot();
            if predicate(&s) {
                println!(
                    "STEP {label} elapsed_ms={} room={} player={} pos={} buffer={} {:?}",
                    start.elapsed().as_millis(),
                    s.room.state,
                    s.player.state,
                    s.player.position_ms,
                    s.buffer.guest_buffer_ahead_ms,
                    s.error
                );
                return s;
            }
            assert!(
                start.elapsed() < Duration::from_secs(35),
                "{label}: room={}, player={}, pos={}, buffer={}, ready={}, error={:?}, p={:?}",
                s.room.state,
                s.player.state,
                s.player.position_ms,
                s.buffer.guest_buffer_ahead_ms,
                s.ready_vote,
                s.error,
                s.player.error_message
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn ready(host: &AppRuntime, guest: &AppRuntime, label: &str) {
        let source = host.snapshot().media.unwrap().media_id;
        wait("source is selected", guest, |s| {
            s.media.as_ref().is_some_and(|m| m.media_id == source)
                && guest.player_handle_for_test().is_some()
        })
        .await;
        // In the actual ReadyCheck path the native surface does not exist
        // yet. Readiness starts the real offscreen preflight, then votes.
        guest.set_ready();
        wait(label, guest, |s| {
            let headroom = s
                .player
                .buffered_ahead_ms
                .unwrap_or(s.buffer.guest_buffer_ahead_ms);
            s.media.as_ref().is_some_and(|m| m.media_id == source)
                && s.player.duration_ms.is_some_and(|d| d >= 4_490_000)
                && s.player.error_message.is_none()
                && matches!(s.player.state.as_str(), "READY" | "PAUSED" | "PLAYING")
                && headroom >= 5000
        })
        .await;
        assert_eq!(
            guest.ready_source_key_for_test(),
            host.ready_source_key_for_test()
        );
        wait("guest actual ready receipt", guest, |s| {
            s.ready_vote == "accepted"
        })
        .await;
    }

    async fn playing(peers: &[&AppRuntime]) {
        for (i, p) in peers.iter().enumerate() {
            wait(&format!("player-{i} actual play"), p, |s| {
                s.room.state == "PLAYING" && s.player.state == "PLAYING"
            })
            .await;
        }
    }

    async fn paused(peers: &[&AppRuntime]) {
        for (i, p) in peers.iter().enumerate() {
            wait(&format!("player-{i} actual pause"), p, |s| {
                s.room.state == "PAUSED" && s.player.state == "PAUSED"
            })
            .await;
        }
    }

    async fn drift(peers: &[&AppRuntime], label: &str) -> (u64, u64) {
        let mut readings = Vec::new();
        let mut projections = Vec::new();
        // Read real libmpv timelines, not just independently timed 200 ms
        // UI projections; retain the latter as separate jitter evidence.
        let start_positions: Vec<_> = peers
            .iter()
            .map(|p| p.native_player_observation_for_test().unwrap().position_ms)
            .collect();
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let sample_start = Instant::now();
            let observations: Vec<_> = peers
                .iter()
                .map(|p| p.native_player_observation_for_test().unwrap())
                .collect();
            let positions: Vec<_> = peers.iter().map(|p| p.snapshot()).collect();
            assert!(
                observations
                    .iter()
                    .all(|s| s.state == movie_party_lib::media::player::PlayerState::Playing),
                "{label} real decoder not playing: {observations:?}"
            );
            assert!(
                positions.iter().all(|s| s.room.state == "PLAYING"),
                "{label} not in committed playing room"
            );
            let actual: Vec<_> = observations.iter().map(|s| s.position_ms).collect();
            let pos: Vec<_> = positions.iter().map(|s| s.player.position_ms).collect();
            let spread = actual.iter().max().unwrap() - actual.iter().min().unwrap();
            let ui = pos.iter().max().unwrap() - pos.iter().min().unwrap();
            let drift: Vec<_> = positions
                .iter()
                .map(|s| {
                    (
                        s.sync.estimated_drift_ms,
                        s.sync.clock_calibrated,
                        s.sync.correction_count,
                    )
                })
                .collect();
            println!(
                "SAMPLE {label} actual={actual:?} ui={pos:?} clock={drift:?} collection_us={}",
                sample_start.elapsed().as_micros()
            );
            readings.push(spread);
            projections.push(ui);
        }
        for (i, p) in peers.iter().enumerate() {
            assert!(
                p.native_player_observation_for_test().unwrap().position_ms
                    >= start_positions[i] + 1500,
                "{label}: player {i} not advancing"
            );
        }
        readings.sort_unstable();
        projections.sort_unstable();
        let p95 = readings[18];
        let max = readings[19];
        println!(
            "DRIFT {label} p95_ms={p95} max_ms={max} n={} ui_p95_ms={} ui_max_ms={}",
            readings.len(),
            projections[18],
            projections[19]
        );
        (p95, max)
    }

    fn fixture(key: &str) -> PathBuf {
        let p = PathBuf::from(
            std::env::var_os(key).expect("explicit generated silent feature fixture required"),
        );
        assert!(p.is_file());
        p
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "explicit owner-side bounded feature-duration soak; requires generated synthetic silent films"]
    async fn two_feature_duration_movies_three_actual_native_players() {
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        std::env::set_var("MOVIE_PARTY_LIBMPV_PATH", super::common::require_libmpv());
        let first = fixture("MP_M40A_FEATURE_ONE");
        let second = fixture("MP_M40A_FEATURE_TWO");
        let ids = [
            build_manifest(&first).unwrap().media_id,
            build_manifest(&second).unwrap().media_id,
        ];
        assert_ne!(ids[0], ids[1]);
        let root =
            std::env::temp_dir().join(format!("m40a-native-sessions-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&root).unwrap();
        let participant = |id: &str| {
            let r = super::common::isolated_runtime();
            r.require_native_preflight_for_test();
            r.init_db_at_path(&root.join(format!("{id}.sqlite")));
            r.init_cache_root_for_test(root.join(format!("{id}-cache")));
            assert!(r.set_display_name(&format!("Fixture {id}")).error.is_none());
            r
        };
        let host = participant("host");
        let one = participant("guest1");
        let two = participant("guest2");
        let layers = [Layer::new(), Layer::new(), Layer::new()];
        host.set_party_uplink_bps(Some(250_000_000));
        let invalid = root.join("invalid-local-video.mp4");
        std::fs::write(&invalid, vec![0x23; 16384]).unwrap();
        host.create_local_party(Some(invalid.to_string_lossy().into_owned()), false)
            .await
            .unwrap();
        let first_vote = host.set_ready();
        assert_ne!(
            first_vote.ready_vote, "accepted",
            "metadata alone must never satisfy a native Ready"
        );
        host.back_to_lobby();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(host.snapshot().screen, "LOBBY");
        assert_ne!(
            host.snapshot().ready_vote,
            "accepted",
            "cancelled native preparation must not vote later"
        );
        host.set_ready();
        wait("invalid movie preflight refuses", &host, |s| {
            s.error
                .as_ref()
                .is_some_and(|e| e.contains("Could not prepare a playable movie frame"))
        })
        .await;
        assert_ne!(host.snapshot().ready_vote, "accepted");
        assert!(!host.snapshot().participants[0].media_ready);
        // A real attached preview surface also cannot make a non-video
        // source ready. The test layer is not an OS window.
        host.enter_cinema();
        host.attach_native_video_surface(layers[0].0 as usize);
        let preview_vote = host.set_ready();
        assert_ne!(
            preview_vote.ready_vote, "accepted",
            "attached surface must not masquerade as decoded media"
        );
        wait("invalid attached preview refuses", &host, |s| {
            s.error
                .as_ref()
                .is_some_and(|e| e.contains("Could not prepare a playable movie frame"))
        })
        .await;
        assert!(!host.snapshot().participants[0].media_ready);
        host.leave_party();
        host.detach_native_video_surface();
        println!("INVALID_NATIVE_AND_ATTACHED_PREVIEW_READY_REFUSED no fabricated acceptance");
        let mut maxima = Vec::new();
        let mut watched = Vec::new();
        for (i, path) in [first, second].iter().enumerate() {
            let started = Instant::now();
            let created = host
                .create_local_party(Some(path.to_string_lossy().into_owned()), false)
                .await
                .unwrap();
            let invite = created.room.invite_code.unwrap();
            one.join_party(invite.clone()).await.unwrap();
            assert!(host.native_decoder_generation_for_test().is_none());
            ready(&host, &one, "first guest source").await;
            let guest_generation = one
                .native_decoder_generation_for_test()
                .expect("actual guest decoder preflight");
            host.set_ready();
            wait("pair consensus", &host, |s| {
                s.room.state == "READYCHECK" && s.ready_vote == "accepted"
            })
            .await;
            let host_generation = host
                .native_decoder_generation_for_test()
                .expect("actual host decoder preflight");
            assert_eq!(
                host.snapshot().player.presentation.mode,
                movie_party_lib::media::player::presentation::PlayerPresentationMode::Unavailable
            );
            assert_eq!(
                one.snapshot().player.presentation.mode,
                movie_party_lib::media::player::presentation::PlayerPresentationMode::Unavailable
            );
            // Exact production Start/ReadyCheck entry, not the Cinema Play
            // shortcut. No native window/surface until the real commit.
            let pressed = Instant::now();
            let preparing = host.request_play_countdown();
            assert!(!preparing.sync.pending_operation.unwrap().committed);
            let confirmation = wait("host confirmed real countdown", &host, |s| {
                s.sync
                    .pending_operation
                    .as_ref()
                    .is_some_and(|p| p.committed)
            })
            .await;
            let host_deadline = confirmation.sync.pending_operation.unwrap();
            let guest_deadline = wait("guest confirmed same countdown", &one, |s| {
                s.sync
                    .pending_operation
                    .as_ref()
                    .is_some_and(|p| p.committed)
            })
            .await
            .sync
            .pending_operation
            .unwrap();
            assert_eq!(
                host_deadline.execute_at_host_mono_us,
                guest_deadline.execute_at_host_mono_us
            );
            assert!(host_deadline.execute_at_wall_ms > 1_700_000_000_000);
            assert!(
                host_deadline
                    .execute_at_wall_ms
                    .abs_diff(guest_deadline.execute_at_wall_ms)
                    <= 100
            );
            let lead = host_deadline
                .execute_at_host_mono_us
                .saturating_sub(movie_party_lib::network::quic::monotonic_us());
            assert!(
                lead >= 2_700_000,
                "confirmed initial countdown was shortened: {lead}"
            );
            assert!(![&host, &one].iter().any(|p| p
                .native_player_observation_for_test()
                .unwrap()
                .state
                == movie_party_lib::media::player::PlayerState::Playing));
            playing(&[&host, &one]).await;
            println!(
                "CONFIRMED_COUNTDOWN feature={} lead_us={lead} start_to_commit_ms={}",
                i + 1,
                pressed.elapsed().as_millis()
            );
            for (p, layer, generation) in [
                (&host, &layers[0], host_generation),
                (&one, &layers[1], guest_generation),
            ] {
                p.enter_cinema();
                p.attach_native_video_surface(layer.0 as usize);
                assert_eq!(
                    p.native_decoder_generation_for_test(),
                    Some(generation),
                    "Cinema must adopt the original prepared decoder"
                );
            }
            println!(
                "FEATURE {} startup_ms={} native_adopted_without_reopen=true",
                i + 1,
                started.elapsed().as_millis()
            );
            maxima.push(drift(&[&host, &one], "initial pair").await);
            // Actual late arrival while the ongoing native movie is playing;
            // its readiness is new, not borrowed from guest1.
            let join_start = Instant::now();
            two.join_party(invite).await.unwrap();
            if host.snapshot().player.state == "PLAYING" {
                host.host_pause();
            }
            ready(&host, &two, "late guest source").await;
            // Make both guest ballots current after the late join, no injected buffer.
            ready(&host, &one, "existing guest retains exact source").await;
            host.set_ready();
            wait("three live ready participants", &host, |s| {
                s.participants
                    .iter()
                    .filter(|p| p.connected && p.media_ready && p.role == "GUEST")
                    .count()
                    == 2
            })
            .await;
            let late_generation = two
                .native_decoder_generation_for_test()
                .expect("late guest preflight");
            host.host_play();
            playing(&[&host, &one, &two]).await;
            two.enter_cinema();
            two.attach_native_video_surface(layers[2].0 as usize);
            assert_eq!(
                two.native_decoder_generation_for_test(),
                Some(late_generation)
            );
            println!(
                "LATE_JOIN feature={} recovery_ms={} native_adopted_without_reopen=true",
                i + 1,
                join_start.elapsed().as_millis()
            );
            maxima.push(drift(&[&host, &one, &two], "late-joined group").await);
            // Drive the first guest's request counter above the host stream.
            // The relayed reaction must not suppress the next host pause/seek
            // on the third participant.
            let client = one.client_for_test().unwrap();
            for _ in 0..64 {
                client.heartbeat().await.unwrap();
            }
            let reaction = movie_party_lib::chat::allowed_reactions()[0];
            let received = two.snapshot().reactions.len();
            one.send_reaction_confirmed(reaction.into()).await.unwrap();
            wait(
                "third participant receives high-sequence reaction",
                &two,
                |s| s.reactions.len() > received,
            )
            .await;

            for target in [123_400, 2_250_000, 4_200_000, 600_000] {
                host.host_pause();
                paused(&[&host, &one, &two]).await;
                let started_seek = Instant::now();
                host.host_seek(target, false);
                for p in [&host, &one, &two] {
                    wait("actual seek target", p, |s| {
                        s.player.position_ms.abs_diff(target) <= 400 && s.player.state == "PAUSED"
                    })
                    .await;
                }
                println!(
                    "SEEK target={target} recovery_ms={}",
                    started_seek.elapsed().as_millis()
                );
                ready(&host, &one, "first guest seek headroom").await;
                ready(&host, &two, "second guest seek headroom").await;
                host.set_ready();
                host.host_play();
                playing(&[&host, &one, &two]).await;
                maxima.push(drift(&[&host, &one, &two], "after seek").await);
            }

            // A real seek from Playing must freeze the current movie, settle
            // all three decoders at the new frame, then perform a fresh Play.
            // No caller/UI repeats Ready or Play to hide a failed auto-resume.
            let auto_seek = Instant::now();
            let result = host.host_seek(720_000, true);
            assert_eq!(result.room.state, "SEEKING");
            assert_eq!(result.sync.pending_operation.as_ref().unwrap().kind, "SEEK");
            for p in [&host, &one, &two] {
                wait("seek resumes on new actual timeline", p, |s| {
                    s.room.state == "PLAYING"
                        && s.player.state == "PLAYING"
                        && s.player.position_ms >= 719_850
                        && s.player.position_ms < 725_000
                })
                .await;
            }
            println!(
                "SEEK_AUTO_RESUME target=720000 recovery_ms={} seats=3",
                auto_seek.elapsed().as_millis()
            );
            maxima.push(drift(&[&host, &one, &two], "seek auto-resume").await);
            host.host_pause();
            paused(&[&host, &one, &two]).await;
            let old = one.player_handle_for_test();
            let reconnect = Instant::now();
            one.client_for_test().unwrap().wait_idle().await;
            wait("actual reconnect", &one, |s| {
                s.network.connected && s.network.path.starts_with("Reconnected")
            })
            .await;
            assert_eq!(
                old,
                one.player_handle_for_test(),
                "same media must retain decoder on reconnect"
            );
            assert_ne!(host.snapshot().room.state, "PLAYING");
            ready(&host, &one, "reconnected fresh guest ballot").await;
            ready(&host, &two, "other fresh guest ballot").await;
            host.set_ready();
            // The actual ReadyCheck Start control requires the host's
            // projected current-seat quorum. Clock and Ready can arrive
            // in either order after reconnect: no forced extra Ready or
            // retrying Play to disguise an unready seat.
            wait(
                "current authenticated roster quorum after reconnect",
                &host,
                |s| {
                    s.ready_vote == "accepted"
                        && s.participants.iter().filter(|p| p.connected).count() == 3
                        && s.participants
                            .iter()
                            .filter(|p| p.connected)
                            .all(|p| p.media_ready)
                },
            )
            .await;
            host.host_play();
            playing(&[&host, &one, &two]).await;
            println!(
                "RECONNECT feature={} recovery_ms={}",
                i + 1,
                reconnect.elapsed().as_millis()
            );
            maxima.push(drift(&[&host, &one, &two], "recovered group").await);
            for p in [&host, &one, &two] {
                assert_eq!(p.snapshot().media.as_ref().unwrap().media_id, ids[i]);
            }
            // Retreat before the pending seek can schedule or automatically
            // resume. The exact former operation must not revive the room.
            let played_position = host
                .native_player_observation_for_test()
                .unwrap()
                .position_ms;
            watched.push((ids[i].clone(), played_position));
            host.host_seek(960_000, true);
            host.back_to_lobby();
            tokio::time::sleep(Duration::from_millis(1300)).await;
            let retreat = host.snapshot();
            assert_eq!(retreat.room.state, "LOBBY");
            assert!(retreat.sync.pending_operation.is_none());
            assert_eq!(
                host.native_player_observation_for_test().unwrap().state,
                movie_party_lib::media::player::PlayerState::Paused
            );
            println!(
                "SEEK_CANCELLED_BY_BACK feature={} no_late_resume=true",
                i + 1
            );
            let teardown = Instant::now();
            host.leave_party();
            for p in [&one, &two] {
                wait("remote host-close retires guest", p, |s| {
                    s.room.state == "ENDED"
                })
                .await;
                p.leave_party();
            }
            for (j, p) in [&host, &one, &two].into_iter().enumerate() {
                p.detach_native_video_surface();
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    let evidence = p.debug_session_owned();
                    if !evidence.cache_owned
                        && !evidence.range_server_owned
                        && !evidence.transfer_worker_owned
                        && !evidence.player_event_worker_owned
                        && !evidence.player_owned
                        && !evidence.old_worker_alive
                    {
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "feature {} participant {j} still owns resources: {evidence:?}",
                        i + 1
                    );
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                println!(
                    "TEARDOWN feature={} participant={j} all_scoped_resources_released",
                    i + 1
                );
            }
            println!(
                "TEARDOWN feature={} elapsed_ms={}",
                i + 1,
                teardown.elapsed().as_millis()
            );
        }
        // Fresh process-equivalent runtime reads the same durable host
        // Continue Watching database, without copying account or token state.
        let restarted = participant("host");
        let history = restarted.refresh_continue_watching().unwrap();
        assert_eq!(
            history.len(),
            2,
            "both genuinely played features must persist after Back and restart"
        );
        for (id, played) in watched {
            let row = history
                .iter()
                .find(|r| r.candidate.media_id.as_deref() == Some(id.as_str()))
                .expect("exact previously played movie survives, not a proposed seek");
            assert!(row.candidate.position_ms.abs_diff(played)<=1000,
                "resume must use actually observed movie rather than cancelled 960000 seek: saved={} observed={played}",row.candidate.position_ms);
            assert!(row.can_resume);
            println!(
                "RESTART_OBSERVED_HISTORY exact_source={id} saved_ms={} actual_ms={played}",
                row.candidate.position_ms
            );
        }
        println!("RESTART history_count={}", history.len());
        assert!(
            maxima.iter().all(|(p95, max)| *p95 <= 250 && *max <= 700),
            "do not average away a serious drift interval: {maxima:?}"
        );
        drop(restarted);
        drop(two);
        drop(one);
        drop(host);
        let _ = std::fs::remove_dir_all(root);
        std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    }
}
