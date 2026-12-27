// Included inside the existing macOS libmpv unit-test module only. None of
// this path is registered as a command, provider adapter, or shipping route.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "opt-in: requires local Node, Playwright Chromium, and the macOS native playback runtime"]
async fn m41w3_native_room_drives_two_owned_reference_surfaces() {
    use crate::media::player::PlayerState;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let _guard = crate::app_runtime::tests::loopback_env_lock().lock().await;
    let f = FixtureDirectory::new();
    let host = f.runtime("owned-host");
    let guest = f.runtime("owned-guest");
    let bytes = include_bytes!("movie_party_test_with_audio_320x240.webm");
    let sha = format!("{:x}", Sha256::digest(bytes));
    let a = Origin::start(bytes.to_vec(), r#""owned-host""#, false);
    let b = Origin::start(bytes.to_vec(), r#""owned-guest""#, false);
    let url = |o: &Origin| format!("{}#sha256={sha}", o.url("/content"));
    let creation = host
        .begin_owned_creation("01020304050607080910111213141516")
        .unwrap();
    let opened = host
        .create_direct_with_destination(&creation, url(&a), a.route(), None)
        .await
        .unwrap();
    guest
        .join_party(opened.room.invite_code.unwrap())
        .await
        .unwrap();
    guest
        .supply_direct_with_destination(url(&b), b.route())
        .await
        .unwrap();
    let runtime_room = |app: &AppRuntime| app.lock().credentials.as_ref().unwrap().room_id.clone();
    let id = runtime_room(&host);
    assert_eq!(runtime_room(&guest), id);
    let room = format!("{:x}", Sha256::digest(id.as_bytes()));
    let apps = [&host, &guest];
    for app in apps {
        let d = app.lock().direct_video.as_ref().unwrap().vote().unwrap();
        assert!(d.is_exact());
        assert_eq!(d.fingerprint, sha);
        assert_eq!(d.byte_length, bytes.len() as u64);
        let player = app.lock().player.clone().unwrap();
        player.lock().unwrap().set_volume(0.0).unwrap();
    }
    assert!(a.calls() > 0 && b.calls() > 0);
    let scope = apps.map(|app| app.snapshot().session_generation);
    host.set_ready();
    guest.set_ready();
    check(
        "two authenticated ready votes and current independently decoded frames",
        || {
            let h = host.snapshot();
            let g = guest.snapshot();
            h.ready_vote == "accepted"
                && g.ready_vote == "accepted"
                && h.participants.len() == 2
                && h.participants.iter().all(|p| p.connected && p.media_ready)
                && apps.iter().all(|app| w2_owned_paused_frame(app).is_some())
        },
    )
    .await;
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/fixtures/web-cinema/reference/two-seat.mjs");
    // The child can serve only its committed silent fixture. No user URLs,
    // accounts, native invite, tokens or device identities cross this pipe.
    let mut child = tokio::process::Command::new("node")
        .arg(script)
        .args(["--native-room", &room, &sha])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut tx = child.stdin.take().unwrap();
    let mut rx = BufReader::new(child.stdout.take().unwrap()).lines();
    for (i, action) in ["ready", "play", "pause", "seek", "leave"]
        .iter()
        .copied()
        .enumerate()
    {
        let target = if action == "seek" { 1200_u64 } else { 0 };
        let positions = if action == "leave" {
            guest.leave_party();
            host.leave_party();
            assert!(apps
                .iter()
                .all(|app| !app.debug_session_owned().player_owned));
            vec![]
        } else {
            assert_eq!(apps.map(|app| app.snapshot().session_generation), scope);
            assert!(apps.iter().all(|app| runtime_room(app) == id
                && app
                    .lock()
                    .direct_video
                    .as_ref()
                    .unwrap()
                    .vote()
                    .unwrap()
                    .fingerprint
                    == sha));
            match action {
                "play" => {
                    host.host_play();
                    check(
                        "both committed to Play and actual native pictures advance",
                        || {
                            apps.iter().all(|app| {
                                let s = app.snapshot();
                                let owner = app.lock().player.clone().unwrap();
                                let p = owner.lock().unwrap();
                                s.sync.room_state == "PLAYING"
                                    && p.native_frame_proven()
                                    && p.snapshot().state == PlayerState::Playing
                                    && p.snapshot().position_ms > 50
                            })
                        },
                    )
                    .await;
                }
                "pause" | "seek" => {
                    if action == "pause" {
                        host.host_pause();
                    } else {
                        host.host_seek(target, false);
                    }
                    check(
                        "both authoritative and native paused pictures at requested position",
                        || {
                            apps.iter().all(|app| {
                                app.snapshot().sync.room_state == "PAUSED"
                                    && w2_owned_paused_frame(app).is_some_and(|n| {
                                        action == "pause" || n.abs_diff(target) <= 120
                                    })
                            })
                        },
                    )
                    .await;
                }
                _ => {}
            }
            apps.iter()
                .map(|app| {
                    let owner = app.lock().player.clone().unwrap();
                    let p = owner.lock().unwrap();
                    p.snapshot().position_ms
                })
                .collect()
        };
        let seq = i + 1;
        let msg = json!({"seq":seq,"action":action,"room":room,"sha":sha,"positions":positions,"target":target});
        tx.write_all(format!("{msg}\n").as_bytes()).await.unwrap();
        tx.flush().await.unwrap();
        let line = tokio::time::timeout(Duration::from_secs(12), rx.next_line())
            .await
            .expect("local browser witness timed out")
            .unwrap()
            .expect("browser returned no witness");
        assert!(line.len() < 4096);
        let ack: Value = serde_json::from_str(&line).unwrap();
        for k in ["seq", "action", "room", "sha"] {
            assert_eq!(ack[k], msg[k]);
        }
        let views = ack["witness"].as_array().unwrap();
        assert_eq!(views.len(), 2);
        for obs in views {
            if action == "leave" {
                assert_eq!(obs, &json!({"disposed":true}));
            } else {
                assert!(obs["frames"].as_u64().unwrap() > 0);
                let pos = obs["positionMs"].as_u64().unwrap();
                assert!(pos <= 4100);
                if action == "play" {
                    assert_eq!(obs["paused"], false);
                    assert!(pos > 0);
                }
                if action == "pause" || action == "seek" {
                    assert_eq!(obs["paused"], true);
                }
                if action == "seek" {
                    assert!(pos.abs_diff(target) < 120);
                }
            }
        }
        eprintln!("W3 owned native step={action} seq={seq} nativePositionsMs={positions:?} actualBrowserObservations={}",ack["witness"]);
    }
    drop(tx);
    assert!(tokio::time::timeout(Duration::from_secs(8), child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
}
