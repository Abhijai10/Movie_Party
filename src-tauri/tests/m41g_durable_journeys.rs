//! Isolated three-device actual QUIC + SQLite regression. No real accounts,
//! networks, physical notifications, camera or owner files.
mod common;
use movie_party_lib::{
    app_runtime::AppRuntime,
    network::quic::ServerResponse,
    storage::sqlite::MoviePartyDb,
    watchlist::{WatchlistEntry, WatchlistInput},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("m41g-journeys-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(format!("{name}.sqlite"))
    }
    fn participant(&self, name: &str) -> AppRuntime {
        let r = common::isolated_runtime();
        r.init_db_at_path(&self.path(name));
        r.init_cache_root_for_test(self.0.join(format!("{name}-cache")));
        r
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn row(id: &str, actor: &str, priority: u32) -> WatchlistEntry {
    WatchlistEntry {
        entry_id: id.into(),
        title: format!("Synthetic {id}"),
        year: Some(2025),
        tmdb_id: None,
        poster_path: None,
        source_kind: "online".into(),
        media_id: None,
        priority,
        watched: false,
        added_by_device_id: actor.into(),
        added_by_name: "Synthetic observer".into(),
        created_at_ms: 1000,
        updated_at_ms: 1000,
        updated_by_device_id: actor.into(),
        deleted: false,
    }
}
async fn eventually(mut predicate: impl FnMut() -> bool, reason: &str) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while !predicate() {
        assert!(Instant::now() < deadline, "{reason}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m41g_three_actual_peers_overflow_and_slow_db_does_not_block_room_chat() {
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let scratch = Scratch::new();
    let host = scratch.participant("host");
    let a = scratch.participant("a");
    let b = scratch.participant("b");
    let h = host.device_identity_for_test().device_id;
    let a_id = a.device_identity_for_test().device_id;
    let b_id = b.device_identity_for_test().device_id;
    let host_db = MoviePartyDb::open(scratch.path("host")).unwrap();
    for i in 0..200 {
        host_db
            .upsert_watchlist_entry(&row(&format!("host-{i:03}"), &h, i))
            .unwrap();
    }
    let a_db = MoviePartyDb::open(scratch.path("a")).unwrap();
    a_db.upsert_watchlist_entry(&row("a-new", &a_id, 500))
        .unwrap();
    host.set_party_uplink_bps(Some(250_000_000));
    let room = host.create_local_party(None, false).await.unwrap();
    let invite = room.room.invite_code.unwrap();
    a.join_party(invite.clone()).await.unwrap();
    b.join_party(invite.clone()).await.unwrap();
    eventually(
        || {
            [&host, &a, &b].iter().all(|r| {
                r.list_watchlist()
                    .is_ok_and(|rows| rows.len() == 201 && rows[0].entry_id == "a-new")
            })
        },
        "all three durable active plus overflow converge",
    )
    .await;
    let expected = host.list_watchlist().unwrap();
    assert_eq!(a.list_watchlist().unwrap(), expected);
    assert_eq!(b.list_watchlist().unwrap(), expected);
    assert_eq!(host.snapshot().watchlist.len(), 200);
    assert_eq!(
        MoviePartyDb::open(scratch.path("b"))
            .unwrap()
            .list_watchlist_entries()
            .unwrap(),
        expected
    );
    // Deny one member's exact frame transaction after its preceding valid row.
    let conn = rusqlite::Connection::open(scratch.path("host")).unwrap();
    conn.execute_batch("CREATE TRIGGER g_denied BEFORE INSERT ON watchlist_entries WHEN NEW.entry_id='zzz-denied' BEGIN SELECT RAISE(ABORT,'synthetic storage refusal'); END;").unwrap();
    let fault = b
        .client_for_test()
        .unwrap()
        .send_watchlist_sync(vec![
            row("aaa-first", &b_id, 900),
            row("zzz-denied", &b_id, 901),
        ])
        .await
        .unwrap();
    assert!(
        !matches!(
            fault,
            ServerResponse::WatchlistAck {
                accepted: true,
                committed: true
            }
        ),
        "failed storage cannot confirm durability"
    );
    assert_eq!(host.list_watchlist().unwrap(), expected);
    assert_eq!(a.list_watchlist().unwrap(), expected);
    // A real write lock held by a separate SQLite connection while a guest
    // requests a watchlist merge; another authenticated peer's real chat must
    // still traverse the distinct transport/state path before lock release.
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let client = b.client_for_test().unwrap();
    let queued = tokio::spawn(async move {
        client
            .send_watchlist_sync(vec![row("pressure", &b_id, 901)])
            .await
    });
    tokio::time::sleep(Duration::from_millis(90)).await;
    let started = Instant::now();
    a.send_chat_message("Synthetic concurrent chat".into())
        .await
        .unwrap();
    eventually(
        || {
            host.snapshot()
                .chat
                .iter()
                .any(|m| m.body == "Synthetic concurrent chat")
        },
        "independent peer chat while SQLite unavailable",
    )
    .await;
    let latency = started.elapsed();
    assert!(
        latency < Duration::from_secs(2),
        "chat stalled by unrelated DB: {latency:?}"
    );
    conn.execute_batch("ROLLBACK").unwrap();
    let result = queued.await.unwrap().unwrap();
    // A refusal is possible on the intentionally short busy timeout. Exact
    // retry must work and no partial row can be visible.
    if !matches!(
        result,
        ServerResponse::WatchlistAck {
            accepted: true,
            committed: true
        }
    ) {
        let b_id = b.device_identity_for_test().device_id;
        let retry = b
            .client_for_test()
            .unwrap()
            .send_watchlist_sync(vec![row("pressure", &b_id, 901)])
            .await
            .unwrap();
        assert!(matches!(
            retry,
            ServerResponse::WatchlistAck {
                accepted: true,
                committed: true
            }
        ));
    }
    eventually(
        || {
            [&host, &a, &b].iter().all(|r| {
                r.list_watchlist().is_ok_and(|rows| {
                    rows.len() == 202 && rows.iter().any(|e| e.entry_id == "pressure")
                })
            })
        },
        "pressure recovery reaches all durable replicas",
    )
    .await;
    println!("M41G actual three QUIC peers: 201/202 preserved, host storage trigger refused, control/chat during held DB {:.2}ms, exact retry/reopen verified",latency.as_secs_f64()*1000.0);
    host.leave_party();
    a.leave_party();
    b.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}
#[test]
fn m41g_actual_local_file_association_reopen_replacement_and_remote_metadata() {
    let scratch = Scratch::new();
    let runtime = scratch.participant("local");
    let path = scratch.0.join("synthetic-owned.mp4");
    std::fs::write(&path, b"owned harmless synthetic file bytes").unwrap();
    let choice = runtime
        .register_watchlist_file_choice(path.clone())
        .unwrap();
    let input = WatchlistInput {
        title: "Local movie".into(),
        year: Some(2025),
        tmdb_id: None,
        poster_path: None,
        source_kind: "localFile".into(),
        media_id: Some(choice.basename),
    };
    let rows = runtime
        .add_watchlist_entry_with_choice(input.clone(), Some(choice.choice_id.clone()))
        .unwrap();
    let id = &rows[0].entry_id;
    assert_eq!(
        runtime.resolve_watchlist_file(id).unwrap(),
        Some(path.to_string_lossy().into())
    );
    assert!(
        runtime
            .add_watchlist_entry_with_choice(input.clone(), Some(choice.choice_id))
            .is_err(),
        "consumed native choice not reusable"
    );
    let wire = serde_json::to_string(&rows).unwrap();
    assert!(!wire.contains(scratch.0.to_str().unwrap()));
    let reopened = scratch.participant("local");
    assert_eq!(
        reopened.resolve_watchlist_file(id).unwrap(),
        Some(path.to_string_lossy().into())
    );
    let peer = scratch.participant("peer");
    peer.merge_peer_watchlist(rows.clone()).unwrap();
    assert_eq!(peer.resolve_watchlist_file(id).unwrap(), None);
    let temp = scratch.0.join("replacement");
    std::fs::write(&temp, b"owned harmless synthetic file bytes").unwrap();
    std::fs::rename(temp, &path).unwrap();
    #[cfg(unix)]
    assert_eq!(
        reopened.resolve_watchlist_file(id).unwrap(),
        None,
        "same byte/path different file identity"
    );
    let choice = reopened.register_watchlist_file_choice(path).unwrap();
    reopened
        .add_watchlist_entry_with_choice(input, Some(choice.choice_id))
        .unwrap();
    let mut changed = rows[0].clone();
    changed.title = "Distinct film".into();
    changed.updated_at_ms += 1;
    changed.updated_by_device_id = "remote".into();
    reopened.merge_peer_watchlist(vec![changed]).unwrap();
    assert_eq!(
        reopened.resolve_watchlist_file(id).unwrap(),
        None,
        "metadata change invalidates the private local association"
    );
    println!("M41G actual picker proof storage/reopen, no path sent or peer-resolved, same-path replacement and remote metadata invalidation");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn m41g_actual_schedule_retime_cancel_missed_delivery_and_recipient_replay() {
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let scratch = Scratch::new();
    let host = scratch.participant("host-schedule");
    let guest = scratch.participant("guest-schedule");
    let other = scratch.participant("other-schedule");
    host.set_party_uplink_bps(Some(250_000_000));
    let room = host.create_local_party(None, false).await.unwrap();
    let invite = room.room.invite_code.unwrap();
    let room_id = room.room.room_id.unwrap();
    guest.join_party(invite.clone()).await.unwrap();
    other.join_party(invite.clone()).await.unwrap();
    let intended = guest.device_identity_for_test().device_id;
    let id = host
        .create_and_broadcast_schedule(
            &room_id,
            "owned-film",
            2_000_000_000_000,
            1_999_999_900_000,
            &intended,
            "VOICE_ONLY",
        )
        .unwrap();
    eventually(
        || {
            guest
                .snapshot()
                .pending_guest_schedule
                .as_ref()
                .is_some_and(|p| p.schedule_id == id && p.revision == 0)
        },
        "initial real recipient invitation",
    )
    .await;
    assert!(!other
        .list_schedules()
        .unwrap()
        .iter()
        .any(|r| r.schedule_id == id));
    let host_path = scratch.path("host-schedule");
    let guest_path = scratch.path("guest-schedule");
    let mode = |path: &std::path::Path, id: &str| -> Option<String> {
        rusqlite::Connection::open(path)
            .unwrap()
            .query_row(
                "SELECT schedule_call_mode FROM schedules WHERE schedule_id=?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(mode(&host_path, &id).as_deref(), Some("VOICE_ONLY"));
    assert_eq!(mode(&guest_path, &id).as_deref(), Some("VOICE_ONLY"));
    guest.leave_party();
    eventually(
        || {
            host.snapshot()
                .participants
                .iter()
                .find(|p| p.id == intended)
                .is_none_or(|p| !p.connected)
        },
        "guest disconnected",
    )
    .await;
    host.update_and_broadcast_schedule_media(
        &id,
        "owned-film-v2",
        1_999_999_990_000,
        2_000_000_090_000,
    )
    .unwrap();
    let queued = host
        .create_and_broadcast_schedule(
            &room_id,
            "second-owned-film",
            2_000_000_180_000,
            2_000_000_120_000,
            &intended,
            "OFF",
        )
        .unwrap();
    guest.join_party(invite.clone()).await.unwrap();
    eventually(
        || {
            guest
                .snapshot()
                .pending_guest_schedule
                .as_ref()
                .is_some_and(|p| p.schedule_id == id && p.revision == 1)
        },
        "same-room exact revision replay",
    )
    .await;
    assert_eq!(mode(&guest_path, &id).as_deref(), Some("VOICE_ONLY"));
    let stale = guest
        .client_for_test()
        .unwrap()
        .send_schedule_accept_revision(id.clone(), true, Some(0))
        .await
        .unwrap();
    assert!(!matches!(stale, ServerResponse::ScheduleAcceptAck { .. }));
    let accepted = guest
        .guest_accept_schedule_revision(&id, true, Some(1))
        .await
        .unwrap();
    eventually(
        || {
            guest
                .snapshot()
                .pending_guest_schedule
                .as_ref()
                .is_some_and(|p| p.schedule_id == queued)
        },
        "queued second survives first exact acceptance",
    )
    .await;
    assert!(
        accepted.pending_guest_schedule.is_none()
            || accepted
                .pending_guest_schedule
                .as_ref()
                .is_some_and(|p| p.schedule_id == queued)
    );
    guest.leave_party();
    eventually(
        || {
            host.snapshot()
                .participants
                .iter()
                .find(|p| p.id == intended)
                .is_none_or(|p| !p.connected)
        },
        "guest disconnected before cancellation",
    )
    .await;
    host.delete_and_broadcast_schedule(&id).unwrap();
    guest.join_party(invite).await.unwrap();
    eventually(
        || {
            guest
                .list_schedules()
                .unwrap()
                .iter()
                .any(|row| row.schedule_id == id && row.status == "Cancelled")
        },
        "same room durable cancellation replay",
    )
    .await;
    eventually(
        || {
            guest
                .snapshot()
                .pending_guest_schedule
                .as_ref()
                .is_some_and(|p| p.schedule_id == queued)
        },
        "second unresolved plan restored after reconnect and first cancellation",
    )
    .await;
    guest
        .guest_accept_schedule_revision(&queued, false, Some(0))
        .await
        .unwrap();
    assert!(guest.snapshot().pending_guest_schedule.is_none());
    assert!(MoviePartyDb::open(&guest_path)
        .unwrap()
        .list_schedules()
        .unwrap()
        .iter()
        .any(|r| r.schedule_id == queued && r.status == "Declined"));
    assert!(!other
        .list_schedules()
        .unwrap()
        .iter()
        .any(|r| r.schedule_id == id));
    let local = host
        .create_and_broadcast_schedule(
            "local-placeholder",
            "not-shared",
            2_000_000_000_000,
            1_999_999_900_000,
            &intended,
            "OFF",
        )
        .unwrap();
    assert!(!guest
        .list_schedules()
        .unwrap()
        .iter()
        .any(|r| r.schedule_id == local));
    println!("M41G actual retime during disconnect, revision1 and original call preference replay, legacy/old rejected, exact accepted, missed delete reconciled only intended recipient; unrelated local placeholder remained local");
    host.leave_party();
    guest.leave_party();
    other.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}

#[cfg(all(feature = "mpv", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "explicit owned synthetic media, actual offscreen decoder and held SQLite integration"]
async fn m41g_actual_playing_decoders_schedule_call_and_db_pressure() {
    use movie_party_lib::call::{CallMode, CallSignal, CallSignalType};
    use movie_party_lib::media::player::PlayerState;
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    std::env::set_var("MOVIE_PARTY_LIBMPV_PATH", common::require_libmpv());
    let media = PathBuf::from(
        std::env::var_os("MP_G_SYNTHETIC_MEDIA").expect("explicit generated harmless fixture"),
    );
    assert!(media.is_file());
    let scratch = Scratch::new();
    let host = scratch.participant("playing-host");
    let guest = scratch.participant("playing-guest");
    host.require_native_preflight_for_test();
    guest.require_native_preflight_for_test();
    host.set_party_uplink_bps(Some(250_000_000));
    let created = host
        .create_local_party(Some(media.to_string_lossy().into()), false)
        .await
        .unwrap();
    let room = created.room.room_id.unwrap();
    guest
        .join_party(created.room.invite_code.unwrap())
        .await
        .unwrap();
    async fn wait(
        runtime: &AppRuntime,
        mut predicate: impl FnMut(&movie_party_lib::app_runtime::AppSnapshot) -> bool,
        reason: &str,
    ) {
        let start = Instant::now();
        loop {
            let s = runtime.snapshot();
            if predicate(&s) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(45),
                "{reason}: room={}, player={}, vote={}, error={:?}",
                s.room.state,
                s.player.state,
                s.ready_vote,
                s.error
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    wait(
        &guest,
        |s| s.media.is_some() && guest.player_handle_for_test().is_some(),
        "native source selected",
    )
    .await;
    guest.set_ready();
    host.set_ready();
    wait(&guest, |s| s.ready_vote == "accepted", "actual guest ready").await;
    wait(&host, |s| s.ready_vote == "accepted", "actual host ready").await;
    host.request_play_countdown();
    wait(
        &host,
        |s| s.room.state == "PLAYING" && s.player.state == "PLAYING",
        "real host playback",
    )
    .await;
    wait(
        &guest,
        |s| s.room.state == "PLAYING" && s.player.state == "PLAYING",
        "real guest playback",
    )
    .await;
    host.enter_cinema();
    guest.enter_cinema();
    let id = guest.device_identity_for_test().device_id;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let plan = host
        .create_and_broadcast_schedule(
            &room,
            "next-owned-film",
            now + 600000,
            now + 300000,
            &id,
            "VOICE_ONLY",
        )
        .unwrap();
    wait(
        &guest,
        |s| {
            s.pending_guest_schedule
                .as_ref()
                .is_some_and(|p| p.schedule_id == plan)
        },
        "actual during-play invitation",
    )
    .await;
    host.set_call_mode(CallMode::VoiceOnly);
    guest.set_call_mode(CallMode::VoiceOnly);
    let conn = rusqlite::Connection::open(scratch.path("playing-host")).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let client = guest.client_for_test().unwrap();
    let owner = id.clone();
    let queued = tokio::spawn(async move {
        client
            .send_watchlist_sync(vec![row("playing-pressure", &owner, 1)])
            .await
    });
    let before = host.native_player_observation_for_test().unwrap();
    let start = Instant::now();
    host.submit_call_signal(
        CallSignal {
            signal_type: CallSignalType::Offer,
            data: r#"{"type":"offer","sdp":"v=0\r\n"}"#.to_owned(),
        },
        Some(id.clone()),
    )
    .unwrap();
    guest
        .send_chat_message("Synthetic active-player pressure".into())
        .await
        .unwrap();
    eventually(
        || {
            host.snapshot()
                .chat
                .iter()
                .any(|m| m.body == "Synthetic active-player pressure")
                && guest
                    .snapshot()
                    .call_signals
                    .iter()
                    .any(|s| s.signal_type == "OFFER")
        },
        "independent actual native call signaling and chat",
    )
    .await;
    let latency = start.elapsed();
    assert!(latency < Duration::from_secs(2));
    tokio::time::sleep(Duration::from_millis(400)).await;
    let after = host.native_player_observation_for_test().unwrap();
    assert_eq!(after.state, PlayerState::Playing);
    assert!(
        after.position_ms > before.position_ms + 150,
        "actual decoder advances during storage refusal"
    );
    conn.execute_batch("ROLLBACK").unwrap();
    let _ = queued.await;
    println!("M41G actual playing native frame progression {}→{}ms, authorized synthetic call signaling+chat {:.2}ms while DB write locked; addressed live schedule delivered; no camera/audio hardware claim",before.position_ms,after.position_ms,latency.as_secs_f64()*1000.0);
    host.leave_party();
    guest.leave_party();
    std::env::remove_var("MOVIE_PARTY_LIBMPV_PATH");
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
}
