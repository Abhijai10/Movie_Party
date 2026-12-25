//! M41C actual libmpv + QUIC room lifecycle. No OS window, protected content,
//! owner keychain, actual Tailnet or physical power transitions. The caller
//! supplies the already generated owned, silent synthetic feature fixture.
mod common;
#[cfg(target_os = "macos")]
mod macos {
    use movie_party_lib::{
        app_runtime::{AppRuntime, AppSnapshot, DesktopClose},
        storage::sqlite::MoviePartyDb,
    };
    use std::{
        path::{Path, PathBuf},
        time::{Duration, Instant},
    };

    fn fixture() -> PathBuf {
        let path = PathBuf::from(
            std::env::var_os("MP_M41C_VIDEO").expect("explicit owned silent fixture"),
        );
        assert!(path.is_file());
        path
    }
    fn configure() {
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        std::env::set_var("MOVIE_PARTY_LIBMPV_PATH", super::common::require_libmpv());
    }
    fn participant(root: &Path, label: &str) -> AppRuntime {
        let r = super::common::isolated_runtime();
        r.require_native_preflight_for_test();
        r.init_db_at_path(&root.join(format!("{label}.sqlite")));
        r.init_cache_root_for_test(root.join(format!("{label}-cache")));
        r
    }
    async fn wait(
        r: &AppRuntime,
        label: &str,
        mut predicate: impl FnMut(&AppSnapshot) -> bool,
    ) -> AppSnapshot {
        let now = Instant::now();
        loop {
            let s = r.snapshot();
            if predicate(&s) {
                println!(
                    "M41C {label} elapsed={} room={} player={} ms={} ready={} clock={}",
                    now.elapsed().as_millis(),
                    s.room.state,
                    s.player.state,
                    s.player.position_ms,
                    s.ready_vote,
                    s.sync.clock_calibrated
                );
                return s;
            }
            assert!(
                now.elapsed() < Duration::from_secs(35),
                "{label}: screen={} room={} player={} ready={} clock={} error={:?}",
                s.screen,
                s.room.state,
                s.player.state,
                s.ready_vote,
                s.sync.clock_calibrated,
                s.error
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
    fn positions(participants: &[&AppRuntime]) -> Vec<u64> {
        participants
            .iter()
            .map(|r| {
                r.native_player_observation_for_test()
                    .expect("real decoder")
                    .position_ms
            })
            .collect()
    }
    async fn ready(participants: &[&AppRuntime]) {
        for r in participants.iter().rev() {
            r.set_ready();
        }
        for r in participants {
            wait(r, "verified ready receipt", |s| s.ready_vote == "accepted").await;
        }
    }
    async fn playing(participants: &[&AppRuntime]) {
        for r in participants {
            wait(r, "real playing", |s| {
                s.room.state == "PLAYING" && s.player.state == "PLAYING"
            })
            .await;
        }
    }
    async fn paused(participants: &[&AppRuntime]) {
        for r in participants {
            wait(r, "real paused", |s| s.player.state == "PAUSED").await;
        }
    }
    async fn create_room(host: &AppRuntime, guests: &[&AppRuntime], path: &Path) {
        host.set_party_uplink_bps(Some(250_000_000));
        let opened = host
            .create_local_party(Some(path.to_string_lossy().into_owned()), false)
            .await
            .unwrap();
        let invite = opened.room.invite_code.unwrap();
        for guest in guests {
            guest.join_party(invite.clone()).await.unwrap();
            wait(guest, "owned source", |s| {
                s.media.is_some() && s.player.error_message.is_none()
            })
            .await;
        }
        let mut peers = vec![host];
        peers.extend_from_slice(guests);
        ready(&peers).await;
        host.request_play_countdown();
        playing(&peers).await;
        for r in &peers {
            r.enter_cinema();
        }
        assert!(peers
            .iter()
            .all(|r| r.native_player_observation_for_test().is_some()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "explicit owned silent feature fixture and bounded 70.9s awake continuation; no physical power or window events"]
    async fn three_actual_decoders_awake_sleep_reconnect_and_quit() {
        configure();
        let root = std::env::temp_dir().join(format!("m41c-native-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&root).unwrap();
        let host = participant(&root, "host");
        let a = participant(&root, "a");
        let b = participant(&root, "b");
        let peers = [&host, &a, &b];
        create_room(&host, &[&a, &b], &fixture()).await;
        let initial_decoders: Vec<_> = peers
            .iter()
            .map(|r| r.native_decoder_generation_for_test().unwrap())
            .collect();
        let initial_handles: Vec<_> = peers
            .iter()
            .map(|r| r.player_handle_for_test().unwrap())
            .collect();
        let same_decoders = || {
            assert_eq!(
                peers
                    .iter()
                    .map(|r| r.player_handle_for_test().unwrap())
                    .collect::<Vec<_>>(),
                initial_handles,
                "authenticated same-source replacement must reuse the exact native player handles"
            );
            assert_eq!(
                peers
                    .iter()
                    .map(|r| r.native_decoder_generation_for_test().unwrap())
                    .collect::<Vec<_>>(),
                initial_decoders
            );
        };
        for gap in [4900u64, 6000, 60000] {
            let prior = positions(&peers);
            tokio::time::sleep(Duration::from_millis(gap)).await;
            for r in peers {
                assert!(!r.sample_power_transition_for_test(gap, gap));
            }
            let after = positions(&peers);
            assert!(
                after
                    .iter()
                    .zip(&prior)
                    .all(|(end, start)| *end >= start + gap.saturating_sub(1500)),
                "awake progress lost: {prior:?} -> {after:?}"
            );
            assert!(peers.iter().all(|r| r.snapshot().room.state == "PLAYING"));
            println!("M41C AWAKE_GAP={gap}ms actual_before={prior:?} actual_after={after:?} no_recovery=true");
        }
        // One guest's true suspension must not interrupt the two healthy
        // decoders. The same room ID does not imply its old transport still owns work.
        let healthy = [&host, &b];
        let before = positions(&healthy);
        assert!(a.sample_power_transition_for_test(1000, 10000));
        wait(&a, "retired guest decoder", |s| {
            s.player.state != "PLAYING" && s.ready_vote != "accepted"
        })
        .await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let after = positions(&healthy);
        assert!(after
            .iter()
            .zip(before.iter())
            .all(|(end, start)| *end >= start + 750));
        assert!(healthy.iter().all(|r| r.snapshot().room.state == "PLAYING"));
        wait(&a, "new guest transport clock", |s| {
            s.network.connected && s.sync.clock_calibrated
        })
        .await;
        println!("M41C SINGLE_GUEST_DROPPED healthy_before={before:?} healthy_after={after:?}");
        same_decoders();
        host.host_pause();
        paused(&peers).await;
        ready(&peers).await;
        host.host_play();
        playing(&peers).await;

        let before = positions(&peers);
        assert!(host.sample_power_transition_for_test(1000, 10000));
        paused(&peers).await;
        let stopped = positions(&peers);
        tokio::time::sleep(Duration::from_millis(350)).await;
        let settled = positions(&peers);
        assert!(settled
            .iter()
            .zip(stopped.iter())
            .all(|(end, start)| end.abs_diff(*start) <= 200));
        // Even successful reconnection isn't permission to replay an old Play.
        for r in peers {
            wait(r, "fresh authenticated clock", |s| {
                s.sync.clock_calibrated && s.network.connected
            })
            .await;
        }
        assert!(peers.iter().all(|r| r.snapshot().room.state != "PLAYING"));
        same_decoders();
        let fully_reauthed = positions(&peers);
        assert!(
            fully_reauthed
                .iter()
                .zip(settled.iter())
                .all(|(end, start)| end.abs_diff(*start) <= 200),
            "actual paused positions moved after authentication: {settled:?} -> {fully_reauthed:?}"
        );
        let early = host.host_play();
        assert!(
            early.sync.pending_operation.is_none(),
            "old readiness unexpectedly granted Play: {}",
            early.room.state
        );
        println!("M41C HOST_SUSPEND actual_before={before:?} stopped={stopped:?} settled={settled:?} refused_stale_ready=true");
        ready(&peers).await;
        host.host_play();
        playing(&peers).await;
        assert_eq!(
            host.native_decoder_generation_for_test(),
            Some(initial_decoders[0])
        );
        tokio::time::sleep(Duration::from_millis(800)).await;
        host.host_pause();
        paused(&peers).await;
        let before_paused = positions(&peers);
        assert!(host.sample_power_transition_for_test(1000, 10000));
        paused(&peers).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let after_paused = positions(&peers);
        assert!(after_paused
            .iter()
            .zip(before_paused.iter())
            .all(|(end, start)| end.abs_diff(*start) <= 250));
        assert!(peers.iter().all(|r| r.snapshot().room.state != "PLAYING"));
        for r in peers {
            wait(r, "re-authenticated after paused suspend", |s| {
                s.sync.clock_calibrated && s.network.connected
            })
            .await;
        }
        let after_full_reauth = positions(&peers);
        same_decoders();
        assert!(after_full_reauth.iter().zip(before_paused.iter()).all(|(end,start)| end.abs_diff(*start)<=250),
            "fully reauthenticated paused actual decoder moved: {before_paused:?} -> {after_full_reauth:?}");
        println!("M41C PAUSED_SUSPEND before={before_paused:?} after={after_paused:?} full_reauth={after_full_reauth:?} same_exact_native_players=true no_auto_resume=true");
        assert!(host.begin_desktop_shutdown());
        assert!(!host.begin_desktop_shutdown());
        host.finish_desktop_shutdown(DesktopClose::Window).await;
        host.finish_desktop_shutdown(DesktopClose::Quit).await;
        assert!(host.desktop_shutdown_finished());
        assert!(host.player_handle_for_test().is_none());
        for r in [&a, &b] {
            wait(r, "explicit host close reached remaining peer", |s| {
                s.screen == "PARTY_ENDED"
            })
            .await;
        }
        let db = MoviePartyDb::open(root.join("host.sqlite")).unwrap();
        let saved = db.list_continue_watching().unwrap();
        assert_eq!(saved.len(), 1);
        assert!(saved[0].position_ms > 0);
        assert!(
            saved[0].position_ms.abs_diff(after_paused[0]) <= 1500,
            "graceful observed history was not retained: saved={} paused={}",
            saved[0].position_ms,
            after_paused[0]
        );
        println!(
            "M41C graceful observed position={} closed_repeated_once=true",
            saved[0].position_ms
        );
        for r in [&a, &b] {
            r.finish_desktop_shutdown(DesktopClose::Quit).await;
        }
        drop(db);
        drop(host);
        drop(a);
        drop(b);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "child-only abrupt-process fixture started by checkpoint parent"]
    async fn checkpoint_crash_child() {
        configure();
        let root =
            PathBuf::from(std::env::var_os("MP_M41C_CRASH_ROOT").expect("child fixture root"));
        let host = participant(&root, "host");
        let guest = participant(&root, "guest");
        create_room(&host, &[&guest], &fixture()).await;
        let db = MoviePartyDb::open(root.join("host.sqlite")).unwrap();
        let started = Instant::now();
        loop {
            if let Some(saved) = db.list_continue_watching().unwrap().first() {
                assert!(saved.position_ms > 0 && saved.position_ms <= positions(&[&host])[0] + 200);
                std::fs::write(
                    root.join("observed-checkpoint.txt"),
                    saved.position_ms.to_string(),
                )
                .unwrap();
                println!("M41C ABRUPT_EXIT checkpoint_ms={}", saved.position_ms);
                // No graceful room retirement or app close handler executes.
                std::process::exit(47);
            }
            assert!(started.elapsed() < Duration::from_secs(12));
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    #[test]
    #[ignore = "explicit owned silent feature fixture with separate abrupt-process child"]
    fn checkpoint_survives_abrupt_process_without_replaying_commands() {
        let root = std::env::temp_dir().join(format!("m41c-crash-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&root).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "macos::checkpoint_crash_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("MP_M41C_CRASH_ROOT", &root)
            .env("MP_M41C_VIDEO", fixture())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(47),
            "child output: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let observed = std::fs::read_to_string(root.join("observed-checkpoint.txt"))
            .unwrap()
            .parse::<u64>()
            .unwrap();
        let db = MoviePartyDb::open(root.join("host.sqlite")).unwrap();
        let saved = db.list_continue_watching().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].position_ms, observed);
        let restarted = super::common::isolated_runtime();
        restarted.init_db_at_path(&root.join("host.sqlite"));
        let snapshot = restarted.snapshot();
        assert!(!snapshot.room.active && snapshot.screen == "HOME");
        assert!(snapshot.sync.pending_operation.is_none());
        assert!(restarted.player_handle_for_test().is_none());
        println!("M41C forced exit 47, exact durable observed position={observed}, restarted HOME no stale operation");
        drop(db);
        drop(restarted);
        let _ = std::fs::remove_dir_all(root);
    }
}
