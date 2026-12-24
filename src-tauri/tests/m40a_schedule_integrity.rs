//! Real three-runtime loopback schedule admission and durable acknowledgement.
//! All identities/databases/cache roots are disposable; no actual tailnet.
mod common;

use movie_party_lib::{app_runtime::AppRuntime, network::quic::ServerResponse};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("mp-m40a-schedule-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn participant(&self, name: &str) -> AppRuntime {
        let runtime = common::isolated_runtime();
        runtime.init_db_at_path(&self.0.join(format!("{name}.db")));
        runtime.init_cache_root_for_test(self.0.join(format!("{name}-cache")));
        runtime
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn status(runtime: &AppRuntime, schedule: &str) -> Option<String> {
    runtime
        .list_schedules()
        .unwrap()
        .into_iter()
        .find(|row| row.schedule_id == schedule)
        .map(|row| row.status)
}

async fn eventually(mut predicate: impl FnMut() -> bool, reason: &str) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !predicate() {
        assert!(Instant::now() < deadline, "{reason}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn m40a_only_the_invited_guest_can_answer_and_both_sides_record_the_receipt() {
    std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
    let scratch = Scratch::new();
    let host = scratch.participant("host");
    let intended = scratch.participant("intended");
    let other = scratch.participant("other");
    host.set_party_uplink_bps(Some(250_000_000));
    let room = host.create_local_party(None, false).await.unwrap();
    let room_id = room.room.room_id.unwrap();
    let invite = room.room.invite_code.unwrap();
    intended.join_party(invite.clone()).await.unwrap();
    other.join_party(invite).await.unwrap();
    let target = intended.device_identity_for_test().device_id;
    let make = |title: &str, device: &str| {
        movie_party_lib::social::Recommendation::new(
            movie_party_lib::social::RecommendationInput {
                title: title.into(),
                year: None,
                tmdb_id: None,
                source_kind: "online".into(),
                media_id: None,
                note: None,
            },
            device,
            "Synthetic participant",
            2_000_000_000_000,
        )
        .unwrap()
    };
    let forged = make("Forged recommendation", &target);
    let real = make(
        "Owned recommendation",
        &other.device_identity_for_test().device_id,
    );
    other
        .client_for_test()
        .unwrap()
        .send_social_sync(movie_party_lib::social::SocialSnapshot {
            recommendations: vec![forged.clone(), real.clone()],
            ..Default::default()
        })
        .await
        .unwrap();
    eventually(
        || {
            intended
                .get_social_view()
                .recommendations
                .iter()
                .any(|r| r.recommendation_id == real.recommendation_id)
        },
        "host-approved group social relay",
    )
    .await;
    for r in [&host, &intended] {
        assert!(
            !r.get_social_view()
                .recommendations
                .iter()
                .any(|row| row.recommendation_id == forged.recommendation_id),
            "unapproved raw guest proposal cannot impersonate another peer"
        );
    }
    let schedule = host
        .create_and_broadcast_schedule(
            &room_id,
            "synthetic-film",
            2_000_000_000_000,
            1_999_999_900_000,
            &target,
            "VOICE",
        )
        .unwrap();
    eventually(
        || status(&intended, &schedule).as_deref() == Some("Planned"),
        "positive target delivery",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let unrelated_delivery = status(&other, &schedule).is_some();

    let wrong = other
        .client_for_test()
        .unwrap()
        .send_schedule_accept(schedule.clone(), false)
        .await
        .unwrap();
    let wrong_changed = status(&host, &schedule).as_deref() != Some("Planned");

    let not_this_room = host
        .create_schedule(
            "different-local-plan",
            "another-synthetic-film",
            2_000_000_000_000,
            1_999_999_900_000,
            &target,
        )
        .unwrap();
    let cross_room = intended
        .client_for_test()
        .unwrap()
        .send_schedule_accept(not_this_room.clone(), true)
        .await
        .unwrap();
    let cross_room_changed = status(&host, &not_this_room).as_deref() != Some("Planned");

    let good = intended
        .client_for_test()
        .unwrap()
        .send_schedule_accept(schedule.clone(), true)
        .await
        .unwrap();
    eventually(
        || status(&host, &schedule).as_deref() == Some("Accepted"),
        "host records legitimate response",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let durable_guest = status(&intended, &schedule).as_deref() == Some("Accepted");
    let duplicate = intended
        .client_for_test()
        .unwrap()
        .send_schedule_accept(schedule.clone(), true)
        .await
        .unwrap();
    let changed = intended
        .client_for_test()
        .unwrap()
        .send_schedule_accept(schedule.clone(), false)
        .await
        .unwrap();
    let unchanged = status(&host, &schedule).as_deref() == Some("Accepted");
    let second = host
        .create_and_broadcast_schedule(
            &room_id,
            "next-synthetic-film",
            2_000_000_000_000,
            1_999_999_900_000,
            &target,
            "VOICE",
        )
        .unwrap();
    eventually(
        || {
            intended
                .snapshot()
                .pending_guest_schedule
                .as_ref()
                .is_some_and(|p| p.schedule_id == second)
        },
        "second intended invitation",
    )
    .await;
    let receipt = intended
        .guest_accept_schedule(&second, false)
        .await
        .unwrap();
    assert!(receipt.pending_guest_schedule.is_none());
    assert_eq!(status(&intended, &second).as_deref(), Some("Declined"));
    assert_eq!(status(&host, &second).as_deref(), Some("Declined"));

    host.leave_party();
    intended.leave_party();
    other.leave_party();
    std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
    println!("SCHEDULE: unrelated_delivery={unrelated_delivery}, wrong_changed={wrong_changed}, cross_room_changed={cross_room_changed}, guest_durable={durable_guest}, unchanged_after_conflict={unchanged}, wrong={wrong:?}, cross_room={cross_room:?}, valid={good:?}, duplicate={duplicate:?}, changed={changed:?}");
    assert!(
        !unrelated_delivery,
        "a schedule for one peer must not prompt a different guest"
    );
    assert!(
        !wrong_changed && !matches!(wrong, ServerResponse::ScheduleAcceptAck { .. }),
        "uninvited guest cannot spend a schedule"
    );
    assert!(
        !cross_room_changed && !matches!(cross_room, ServerResponse::ScheduleAcceptAck { .. }),
        "this room cannot mutate another plan"
    );
    assert!(matches!(
        good,
        ServerResponse::ScheduleAcceptAck { accepted: true, .. }
    ));
    assert!(
        durable_guest,
        "the confirmed guest must durably record the answer"
    );
    assert!(matches!(
        duplicate,
        ServerResponse::ScheduleAcceptAck { accepted: true, .. }
    ));
    assert!(
        unchanged && !matches!(changed, ServerResponse::ScheduleAcceptAck { .. }),
        "conflicting late answer cannot overwrite the decision"
    );
}
