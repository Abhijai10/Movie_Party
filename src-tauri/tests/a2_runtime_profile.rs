//! Owned room lifecycle and snapshot-cost sample. This never starts the
//! packaged app, a browser, a camera, or an account. Timing values are evidence
//! only; teardown, history bounds and correctness remain hard assertions.
#![cfg(target_os = "macos")]

mod common;

use movie_party_lib::app_runtime::AppRuntime;
use movie_party_lib::room::{invite_socket_addr, parse_invite};
use std::{
    net::UdpSocket,
    path::PathBuf,
    time::{Duration, Instant},
};

fn p50(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

fn millis(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

struct Fixture {
    root: PathBuf,
    old_loopback: Option<std::ffi::OsString>,
}

impl Fixture {
    fn setup() -> Self {
        let root = std::env::temp_dir().join(format!("mp-a2-profile-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&root).unwrap();
        let old_loopback = std::env::var_os("MOVIE_PARTY_DEV_LOOPBACK");
        std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", "1");
        Self { root, old_loopback }
    }

    fn runtime(&self, name: &str) -> AppRuntime {
        let runtime = common::isolated_runtime();
        runtime.init_db_at_path(&self.root.join(format!("{name}.sqlite3")));
        runtime.init_cache_root_for_test(self.root.join(format!("{name}-cache")));
        runtime
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(previous) = self.old_loopback.take() {
            std::env::set_var("MOVIE_PARTY_DEV_LOOPBACK", previous);
        } else {
            std::env::remove_var("MOVIE_PARTY_DEV_LOOPBACK");
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn profile_snapshot(host: &AppRuntime, label: &str) -> usize {
    let mut snapshots = Vec::with_capacity(300);
    let mut serialization = Vec::with_capacity(300);
    let mut bytes = 0;
    for _ in 0..300 {
        let started = Instant::now();
        let snapshot = host.snapshot();
        snapshots.push(millis(started));
        let started = Instant::now();
        let next = serde_json::to_vec(&snapshot).expect("serialize actual runtime snapshot");
        serialization.push(millis(started));
        bytes = next.len();
    }
    eprintln!(
        "A2 SNAPSHOT {label}: payload={bytes} bytes, generation median={:.3} ms, JSON median={:.3} ms",
        p50(&snapshots), p50(&serialization)
    );
    bytes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2_repeated_owned_rooms_release_their_socket_and_measure_snapshot_cost() {
    let fixture = Fixture::setup();
    let start = Instant::now();
    let host = fixture.runtime("host");
    let cold = millis(start);
    let empty = profile_snapshot(&host, "empty");
    let guest = fixture.runtime("guest");
    let warmed = Instant::now();
    // The same file is reopened. This measures process-local setup, not an
    // installed app's startup or a hardware cold reboot.
    drop(fixture.runtime("host"));
    let warm = millis(warmed);

    let mut creates = Vec::new();
    let mut joins = Vec::new();
    let mut teardown = Vec::new();
    for round in 0..8 {
        let start = Instant::now();
        let draft = host
            .create_local_party(None, false)
            .await
            .expect("create room");
        creates.push(millis(start));
        let code = draft.room.invite_code.expect("owned room invite");
        let addr = invite_socket_addr(&parse_invite(&code).unwrap()).unwrap();
        assert!(addr.ip().is_loopback());
        let start = Instant::now();
        guest.join_party(code).await.expect("join room");
        joins.push(millis(start));

        if round == 0 {
            for index in 0..(movie_party_lib::chat::MAX_CHAT_HISTORY + 8) {
                host.host_send_chat(format!(
                    "Synthetic snapshot payload {index:03}: {}",
                    "test ".repeat(64)
                ))
                .unwrap();
            }
            let max_body = host.snapshot();
            assert_eq!(max_body.chat.len(), movie_party_lib::chat::MAX_CHAT_HISTORY);
            assert!(profile_snapshot(&host, "full-history") > empty);
        }
        let start = Instant::now();
        guest.leave_party();
        host.leave_party();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if UdpSocket::bind(addr).is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("retired room released its own UDP binding");
        teardown.push(millis(start));
        assert!(host.snapshot().chat.is_empty());
        assert!(!guest.snapshot().network.connected);
    }
    eprintln!(
        "A2 RUNTIME: cold/warm constructor+SQLite={cold:.2}/{warm:.2} ms; 8 rooms median create/join/release={:.2}/{:.2}/{:.2} ms",
        p50(&creates), p50(&joins), p50(&teardown)
    );
}
