// ─── M4 Closure tests ──────────────────────────────────────────────────────────
// AppRuntime identity restart, schedule CRUD, real scheduler worker, notification
// abstraction, and retention runtime paths.
// ──────────────────────────────────────────────────────────────────────────────

use std::sync::OnceLock;

use tokio::sync::Mutex;

use movie_party_lib::app_runtime::AppRuntime;
use movie_party_lib::storage::sqlite::MoviePartyDb;

static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
fn env_lock() -> &'static Mutex<()> {
    ENV_LOCK.get_or_init(|| Mutex::new(()))
}

fn temp_db_path(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("m4c_{tag}_{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir.join("movie_party.db")
}

/// Bounded wait for a schedule to rest in `expected`. A retrying schedule is
/// re-claimed on every scheduler tick, so a fixed-delay sample can land inside
/// the transient Claimed window between the atomic claim and the status
/// update — exactly what the Windows CI runner observed. Claimed is never
/// accepted as success: the wait returns only on `expected` and names the last
/// observed status on timeout, so a missing transition fails loudly.
async fn wait_for_schedule_status(
    runtime: &AppRuntime,
    id: &str,
    expected: &str,
    timeout: std::time::Duration,
) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let list = runtime.list_schedules().expect("list");
        let status = list
            .iter()
            .find(|s| s.schedule_id == id)
            .expect("schedule")
            .status
            .clone();
        if status == expected {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "schedule {id} never rested in {expected}: last observed {status}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// Runtime with a fake key store + fake notifier — tests never touch the
/// real Keychain/Credential Manager or display OS notifications.
fn test_runtime() -> AppRuntime {
    AppRuntime::new_with_key_store_for_test(std::sync::Arc::new(
        movie_party_lib::secure::FakeKeyStore::new(),
    ))
}

// ──────────────────────────────────────────────────────────────────────────────
// M4.1 — AppRuntime identity restoration across a full runtime restart.
// ──────────────────────────────────────────────────────────────────────────────

#[test]
fn appruntime_identity_restart_matches_exact_device_id() {
    let _guard = env_lock().lock();
    let db_path = temp_db_path("identity");

    // Both runtimes share the same OS-protected key store (as production
    // would with the real Keychain/Credential Manager).
    let key_store: std::sync::Arc<dyn movie_party_lib::secure::SecureKeyStore> =
        std::sync::Arc::new(movie_party_lib::secure::FakeKeyStore::new());

    let device_id_a;
    let public_key_a;
    {
        let runtime_a = AppRuntime::new_with_key_store_for_test(key_store.clone());
        runtime_a.init_db_at_path(&db_path);
        let identity_a = runtime_a.device_identity_for_test();
        device_id_a = identity_a.device_id.clone();
        public_key_a = identity_a.public_key_base64();
        assert!(
            !device_id_a.is_empty(),
            "identity must be created exactly once"
        );
    }

    // Runtime B uses the same database — the exact same identity must come back.
    let (device_id_b, public_key_b);
    {
        let runtime_b = AppRuntime::new_with_key_store_for_test(key_store.clone());
        runtime_b.init_db_at_path(&db_path);
        let identity_b = runtime_b.device_identity_for_test();
        device_id_b = identity_b.device_id.clone();
        public_key_b = identity_b.public_key_base64();
    }

    assert_eq!(
        device_id_a, device_id_b,
        "device id must survive an AppRuntime restart"
    );
    assert_eq!(
        public_key_a, public_key_b,
        "signing key must be restored from the protected store"
    );

    // Exactly one identity row exists (never created a replacement), and it
    // only references the key by label — never by raw material.
    let db = MoviePartyDb::open(&db_path).expect("open");
    let stored = db.get_identity().expect("get").expect("identity");
    assert_eq!(stored.device_id, device_id_b);
    assert!(stored
        .key_label
        .starts_with("movie-party-device-signing-key-"));

    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

#[test]
fn appruntime_identity_is_created_exactly_once() {
    let _guard = env_lock().lock();
    let db_path = temp_db_path("identity_once");

    let (id1, id2);
    {
        let runtime = test_runtime();
        runtime.init_db_at_path(&db_path);
        id1 = runtime.device_identity_for_test().device_id.clone();
        // Second init on the same runtime must not create a replacement.
        runtime.init_db_at_path(&db_path);
        id2 = runtime.device_identity_for_test().device_id.clone();
    }

    assert_eq!(id1, id2, "init_db must never replace an existing identity");
    let db = MoviePartyDb::open(&db_path).expect("open");
    assert_eq!(db.list_schedules().expect("schedules").len(), 0);
    assert!(db.get_identity().expect("get").is_some());

    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

#[test]
fn appruntime_identity_requires_the_original_store_and_preserves_existing_profile() {
    use movie_party_lib::secure::{FakeKeyStore, SecureKeyStore};
    let _guard = env_lock().lock();
    let file = temp_db_path("owner_key_recovery");
    let original = std::sync::Arc::new(FakeKeyStore::new());
    let first = AppRuntime::new_with_key_store_for_test(original.clone());
    first.init_db_at_path(&file);
    let old = MoviePartyDb::open(&file)
        .unwrap()
        .get_identity()
        .unwrap()
        .unwrap();
    assert_eq!(first.device_identity_for_test().device_id, old.device_id);
    drop(first);
    for mismatch in [false, true] {
        let other = std::sync::Arc::new(FakeKeyStore::new());
        if mismatch {
            other.store_seed(&old.key_label, &[3; 32]).unwrap();
        }
        let blocked = AppRuntime::new_with_key_store_for_test(other.clone());
        blocked.init_db_at_path(&file);
        let view = blocked.snapshot();
        assert!(
            view.error
                .as_deref()
                .is_some_and(|e| e.starts_with("MP-SECURE-001") && e.contains("original")),
            "missing or different protected entry must request owner recovery"
        );
        let current = MoviePartyDb::open(&file)
            .unwrap()
            .get_identity()
            .unwrap()
            .unwrap();
        assert_eq!(
            (current.device_id, current.public_key, current.key_label),
            (
                old.device_id.clone(),
                old.public_key.clone(),
                old.key_label.clone()
            )
        );
        assert_eq!(other.load_seed(&old.key_label).unwrap().is_some(), mismatch);
        if mismatch {
            assert!(
                other.load_seed(&old.key_label).unwrap() == Some([3; 32]),
                "a different stored entry must not be overwritten"
            );
        }
    }
    // The user restores the original OS account/store and relaunches. No reset or replacement key.
    let recovered = AppRuntime::new_with_key_store_for_test(original);
    recovered.init_db_at_path(&file);
    assert!(recovered.snapshot().error.is_none());
    assert_eq!(
        recovered.device_identity_for_test().device_id,
        old.device_id
    );
    std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn appruntime_identity_store_read_failure_is_surfaced_not_rotated() {
    let _guard = env_lock().lock();
    let db_path = temp_db_path("identity_store_err");

    let key_store = std::sync::Arc::new(ErroringKeyStore);
    let runtime = AppRuntime::new_with_key_store_for_test(key_store);
    runtime.init_db_at_path(&db_path);

    let snapshot = runtime.snapshot();
    assert!(
        snapshot
            .error
            .as_deref()
            .is_some_and(|e| e.contains("MP-SECURE-001")),
        "key store failure must surface MP-SECURE-001, not silently rotate: {:?}",
        snapshot.error
    );

    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

/// Key store whose reads always fail.
#[derive(Debug)]
struct ErroringKeyStore;
impl movie_party_lib::secure::SecureKeyStore for ErroringKeyStore {
    fn store_seed(&self, _label: &str, _seed: &[u8; 32]) -> Result<(), String> {
        Err("MP-SECURE-001 injected store failure".to_string())
    }
    fn load_seed(&self, _label: &str) -> Result<Option<[u8; 32]>, String> {
        Err("MP-SECURE-001 injected store failure".to_string())
    }
    fn delete_seed(&self, _label: &str) -> Result<(), String> {
        Err("MP-SECURE-001 injected store failure".to_string())
    }
}

// ──────────────────────────────────────────────────────────────────────────────
// M4.2 — Schedule CRUD through AppRuntime (persist real data, survive restart).
// ──────────────────────────────────────────────────────────────────────────────

#[test]
fn appruntime_schedule_crud_persists_and_survives_restart() {
    let _guard = env_lock().lock();
    let db_path = temp_db_path("schedule_crud");

    let created_id;
    {
        let runtime = test_runtime();
        runtime.init_db_at_path(&db_path);
        let now_ms = now_utc_ms();
        let scheduled_ms = now_ms + 3_600_000;
        let preload_ms = now_ms + 1_800_000;

        created_id = runtime
            .create_schedule("room-1", "media-1", scheduled_ms, preload_ms, "guest-1")
            .expect("create");
        assert!(!created_id.is_empty());

        let list = runtime.list_schedules().expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].media_id, "media-1");
        assert_eq!(list[0].scheduled_start_utc_ms, scheduled_ms);
        assert_eq!(list[0].guest_device_id, "guest-1");
        assert_eq!(list[0].status, "Planned");
    }

    // Restart: schedule must survive.
    {
        let runtime = test_runtime();
        runtime.init_db_at_path(&db_path);

        let list = runtime.list_schedules().expect("list2");
        assert_eq!(list.len(), 1, "schedule must survive restart");
        assert_eq!(list[0].schedule_id, created_id);

        // Update: media and timing change.
        runtime
            .update_schedule_media(&created_id, "media-2")
            .expect("update");
        let updated = runtime.list_schedules().expect("list3");
        assert_eq!(updated[0].media_id, "media-2");

        // Delete prevents later execution.
        runtime.delete_schedule(&created_id).expect("delete");
        assert!(runtime.list_schedules().expect("list4").is_empty());
    }

    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

#[test]
fn appruntime_schedule_create_validates_dto() {
    let _guard = env_lock().lock();
    let db_path = temp_db_path("schedule_validate");
    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);

    let now_ms = now_utc_ms();
    // Empty media id is invalid.
    assert!(runtime
        .create_schedule(
            "room-1",
            "",
            now_ms + 3_600_000,
            now_ms + 1_800_000,
            "guest-1"
        )
        .is_err());
    // Preload after scheduled start is invalid.
    assert!(runtime
        .create_schedule(
            "room-1",
            "media-1",
            now_ms + 3_600_000,
            now_ms + 7_200_000,
            "guest-1"
        )
        .is_err());
    assert!(runtime.list_schedules().expect("list").is_empty());

    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

// ──────────────────────────────────────────────────────────────────────────────
// M4.3 — Real scheduler worker: deadline wait, execution, once-only, reschedule,
// delete prevention, overdue recovery after restart.
// ──────────────────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler_future_schedule_does_not_run_early() {
    let _guard = env_lock().lock().await;
    let db_path = temp_db_path("sched_future");
    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);

    let now_ms = now_utc_ms();
    let scheduled_ms = now_ms + 3_600_000;
    let preload_ms = now_ms + 1_800_000;
    let id = runtime
        .create_schedule(
            "room-1",
            "media-future",
            scheduled_ms,
            preload_ms,
            "guest-1",
        )
        .expect("create");

    runtime.spawn_scheduler_worker_for_test(now_utc_ms(), 120);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;

    let list = runtime.list_schedules().expect("list");
    let s = list.iter().find(|s| s.schedule_id == id).expect("schedule");
    assert_eq!(s.status, "Planned", "future schedule must not run early");

    runtime.stop_scheduler_for_test();
    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler_due_schedule_executes_once() {
    let _guard = env_lock().lock().await;
    let db_path = temp_db_path("sched_due");
    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);

    let fake_executor =
        std::sync::Arc::new(movie_party_lib::scheduling::preload::FakePreloadExecutor::default());
    runtime.install_preload_executor_for_test(fake_executor.clone());

    let now_ms = now_utc_ms();
    let preload_ms = now_ms + 200;
    let scheduled_ms = now_ms + 3_600_000;
    let id = runtime
        .create_schedule("room-1", "media-due", scheduled_ms, preload_ms, "guest-1")
        .expect("create");

    // Preload deadline has passed → executes immediately (exactly once).
    runtime.spawn_scheduler_worker_for_test(now_utc_ms(), 60);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    let list = runtime.list_schedules().expect("list");
    let s = list.iter().find(|s| s.schedule_id == id).expect("schedule");
    assert_eq!(
        s.status, "Transferring",
        "due schedule must transition to Transferring: got {}",
        s.status
    );
    assert_eq!(
        runtime.preload_execution_count(),
        1,
        "due schedule must execute exactly once"
    );
    assert_eq!(
        fake_executor.invocation_count(),
        1,
        "the REAL preload executor must be invoked, not merely counted"
    );

    runtime.stop_scheduler_for_test();
    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler_waiting_for_peer_persists_and_retries() {
    let _guard = env_lock().lock().await;
    let db_path = temp_db_path("sched_waiting");
    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);

    let fake_executor = std::sync::Arc::new(
        movie_party_lib::scheduling::preload::FakePreloadExecutor::with_outcome(
            movie_party_lib::scheduling::preload::PreloadOutcome::WaitingForPrerequisites,
        ),
    );
    runtime.install_preload_executor_for_test(fake_executor.clone());

    let now_ms = now_utc_ms();
    let preload_ms = now_ms + 200;
    let scheduled_ms = now_ms + 3_600_000;
    let id = runtime
        .create_schedule("room-1", "media-wait", scheduled_ms, preload_ms, "guest-1")
        .expect("create");

    runtime.spawn_scheduler_worker_for_test(now_utc_ms(), 60);
    wait_for_schedule_status(
        &runtime,
        &id,
        "WaitingForPeer",
        std::time::Duration::from_secs(10),
    )
    .await;

    // The waiting state persists and the scheduler retries it: the executor
    // runs again while the row rests in WaitingForPeer between retries.
    let first_runs = fake_executor.invocation_count();
    assert!(first_runs >= 1, "the executor must have run at least once");
    let retried = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while fake_executor.invocation_count() == first_runs {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(
        retried.is_ok(),
        "the scheduler never retried the waiting schedule"
    );
    wait_for_schedule_status(
        &runtime,
        &id,
        "WaitingForPeer",
        std::time::Duration::from_secs(10),
    )
    .await;

    // Prerequisites now available → retry succeeds and starts real preload.
    fake_executor.set_outcome(movie_party_lib::scheduling::preload::PreloadOutcome::Started);
    wait_for_schedule_status(
        &runtime,
        &id,
        "Transferring",
        std::time::Duration::from_secs(10),
    )
    .await;
    assert_eq!(runtime.preload_execution_count(), 1);

    runtime.stop_scheduler_for_test();
    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler_executor_failure_is_recoverable() {
    let _guard = env_lock().lock().await;
    let db_path = temp_db_path("sched_fail");
    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);

    runtime.install_preload_executor_for_test(std::sync::Arc::new(
        movie_party_lib::scheduling::preload::FailingPreloadExecutor,
    ));

    let now_ms = now_utc_ms();
    let preload_ms = now_ms + 200;
    let scheduled_ms = now_ms + 3_600_000;
    let id = runtime
        .create_schedule("room-1", "media-fail", scheduled_ms, preload_ms, "guest-1")
        .expect("create");

    runtime.spawn_scheduler_worker_for_test(now_utc_ms(), 60);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let list = runtime.list_schedules().expect("list");
    let s = list.iter().find(|s| s.schedule_id == id).expect("schedule");
    assert_eq!(
        s.status, "PreloadFailed",
        "executor failure must be recorded"
    );
    // Runtime remains usable and the scheduler keeps running.
    assert!(runtime.list_schedules().expect("list2").len() == 1);

    runtime.stop_scheduler_for_test();
    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn production_startup_executes_overdue_schedule_exactly_once() {
    let _guard = env_lock().lock().await;
    let db_path = temp_db_path("sched_startup");

    // Phase 1: create an overdue (Planned) schedule in the DB.
    let id;
    {
        let runtime = test_runtime();
        runtime.init_db_at_path(&db_path);
        let now_ms = now_utc_ms();
        id = runtime
            .create_schedule(
                "room-1",
                "media-overdue-startup",
                now_ms + 3_600_000,
                now_ms - 2_000,
                "guest-1",
            )
            .expect("create");
    }

    // Phase 2: REAL production startup ordering:
    //   init_db → check_overdue_schedules → setup_real_preload_executor →
    //   spawn_scheduler_worker
    // The notification scan must NOT consume the schedule, so the executor
    // still runs exactly once.
    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);
    let fake_executor =
        std::sync::Arc::new(movie_party_lib::scheduling::preload::FakePreloadExecutor::default());
    runtime.install_preload_executor_for_test(fake_executor.clone());
    runtime.check_overdue_schedules();
    runtime.spawn_scheduler_worker_for_test(now_utc_ms(), 60);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    let list = runtime.list_schedules().expect("list");
    let s = list.iter().find(|s| s.schedule_id == id).expect("schedule");
    assert_eq!(
        s.status, "Transferring",
        "production startup must execute the overdue schedule: got {}",
        s.status
    );
    assert_eq!(
        fake_executor.invocation_count(),
        1,
        "preload executor must be invoked exactly once after startup"
    );
    assert_eq!(runtime.preload_execution_count(), 1);

    runtime.stop_scheduler_for_test();
    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler_overdue_schedule_executes_after_restart() {
    let _guard = env_lock().lock().await;
    let db_path = temp_db_path("sched_overdue");

    let id;
    {
        let runtime = test_runtime();
        runtime.init_db_at_path(&db_path);
        let now_ms = now_utc_ms();
        id = runtime
            .create_schedule(
                "room-1",
                "media-overdue",
                now_ms + 3_600_000,
                now_ms - 1_000,
                "guest-1",
            )
            .expect("create");
    }

    // Restart: the overdue schedule (still Planned) must be recovered and
    // executed by the new scheduler.
    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);
    let overdue = runtime.list_schedules().expect("list");
    assert_eq!(overdue[0].status, "Planned", "still Planned before run");

    runtime.spawn_scheduler_worker_for_test(now_utc_ms(), 60);
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    let list = runtime.list_schedules().expect("list2");
    let s = list.iter().find(|s| s.schedule_id == id).expect("schedule");
    assert_eq!(s.status, "Transferring", "overdue executes after restart");
    assert_eq!(runtime.preload_execution_count(), 1);

    runtime.stop_scheduler_for_test();
    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduler_update_changes_deadline_and_delete_prevents_execution() {
    let _guard = env_lock().lock().await;
    let db_path = temp_db_path("sched_update_delete");
    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);

    let now_ms = now_utc_ms();
    let id = runtime
        .create_schedule(
            "room-1",
            "media-ud",
            now_ms + 3_600_000,
            now_ms + 2_000,
            "guest-1",
        )
        .expect("create");

    // Push the preload deadline far into the future; the schedule must NOT
    // execute at the old deadline.
    runtime
        .update_schedule_preload(&id, now_ms + 3_000_000)
        .expect("update");
    runtime.spawn_scheduler_worker_for_test(now_utc_ms(), 100);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let list = runtime.list_schedules().expect("list");
    let s = list.iter().find(|s| s.schedule_id == id).expect("schedule");
    assert_eq!(
        s.status, "Planned",
        "update must shift the execution deadline"
    );
    assert_eq!(runtime.preload_execution_count(), 0);

    // Delete the schedule — it must never execute.
    runtime.delete_schedule(&id).expect("delete");
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(runtime.preload_execution_count(), 0, "deleted must not run");

    runtime.stop_scheduler_for_test();
    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

// ──────────────────────────────────────────────────────────────────────────────
// M4.4 — Notifications: fake notifier records events; failure is recoverable.
// ──────────────────────────────────────────────────────────────────────────────

#[test]
fn scheduler_notifications_use_mock_and_recover_on_failure() {
    let _guard = env_lock().lock();
    let db_path = temp_db_path("notify");

    let runtime =
        AppRuntime::new_with_notifier(movie_party_lib::notifications::FakeNotifier::new());
    runtime.init_db_at_path(&db_path);
    let now_ms = now_utc_ms();
    let id = runtime
        .create_schedule(
            "room-1",
            "media-notify",
            now_ms + 3_600_000,
            now_ms - 1,
            "guest-1",
        )
        .expect("create");

    // Overdue preload detection must send a notification through the mock.
    let notified = runtime.check_overdue_schedules_with_notifier();
    assert!(notified, "overdue schedule must be notified");

    // A failing notifier must not crash the scheduler or the runtime.
    let failing_runtime =
        AppRuntime::new_with_notifier(movie_party_lib::notifications::FailingNotifier);
    failing_runtime.init_db_at_path(&db_path);
    let _ = failing_runtime.check_overdue_schedules_with_notifier();
    assert_eq!(
        failing_runtime.list_schedules().expect("list")[0].schedule_id,
        id,
        "runtime must stay usable after a notification failure"
    );

    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

// ──────────────────────────────────────────────────────────────────────────────
// M4.5 — Retention runtime paths: Keep / Remove / Save As never touch the
// host's original source file.
// ──────────────────────────────────────────────────────────────────────────────

#[test]
fn retention_runtime_keep_remove_save_as_preserve_host_source() {
    let _guard = env_lock().lock();
    let db_path = temp_db_path("retention");

    let root = db_path.parent().expect("parent");
    let host_source = root.join("host_original.mkv");
    std::fs::write(&host_source, b"original host file").expect("host source");

    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);
    runtime.init_cache_root_for_test(root.to_path_buf());

    // Exercise a cache actually admitted by the current sparse writer. A bare
    // directory plus fake DB hash is intentionally rejected by M41E.
    let fixture = root.join("owned-cache-fixture.mkv");
    let bytes = b"cached movie bytes";
    std::fs::write(&fixture, bytes).expect("owned cache fixture");
    let manifest =
        movie_party_lib::media::manifest::build_manifest(&fixture).expect("real manifest");
    let media_id = manifest.media_id.as_str();
    let cache_dir = root.join(media_id);
    let seed = || {
        let mut cache = movie_party_lib::media::cache::SparseCache::open(root, manifest.clone())
            .expect("owned sparse cache");
        cache.write_chunk(0, bytes).expect("verified chunk");
        assert_eq!(
            cache
                .read_range(0, bytes.len() as u64)
                .expect("read admitted bytes"),
            Some(bytes.to_vec())
        );
        drop(cache);
        runtime
            .register_cached_media(
                media_id,
                &manifest.filename,
                manifest.file_size,
                &manifest.full_hash,
            )
            .expect("register exact cache");
    };
    seed();

    // Keep: cache remains.
    runtime.retention_keep(media_id).expect("keep");
    assert!(cache_dir.exists(), "Keep must retain the cache");
    assert!(
        host_source.exists(),
        "Keep must never touch the host source"
    );

    // Remove: cache deleted, host source untouched.
    runtime.retention_remove(media_id).expect("remove");
    assert!(
        !cache_dir.exists(),
        "Remove must delete only Movie Party cache"
    );
    assert!(
        host_source.exists(),
        "Remove must never delete the host source"
    );
    assert!(
        runtime.list_cached_media().expect("list").is_empty(),
        "cache metadata must be removed"
    );

    // Save As: reproduce an admitted complete cache, export exact bytes and
    // leave the host original intact.
    seed();
    let destination = root.join("exported.mkv");
    runtime
        .retention_save_as(media_id, &destination)
        .expect("save as");
    assert_eq!(
        std::fs::read(&destination).expect("export"),
        b"cached movie bytes"
    );
    assert!(
        host_source.exists(),
        "Save As must never touch the host source"
    );

    let _ = std::fs::remove_dir_all(root);
}

fn now_utc_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64
}

#[derive(Debug)]
struct DeleteDuringPreload {
    runtime: AppRuntime,
    invocations: std::sync::atomic::AtomicU64,
}

impl movie_party_lib::scheduling::preload::PreloadExecutor for DeleteDuringPreload {
    fn execute(
        &self,
        schedule: &movie_party_lib::storage::sqlite::StoredSchedule,
    ) -> Result<movie_party_lib::scheduling::preload::PreloadOutcome, String> {
        self.invocations
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = self.runtime.delete_schedule(&schedule.schedule_id);
        Ok(movie_party_lib::scheduling::preload::PreloadOutcome::Started)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn schedule_deleted_while_preload_starts_is_not_announced_as_transferring() {
    let _guard = env_lock().lock().await;
    let db_path = temp_db_path("sched_delete_during_preload");
    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);

    let executor = std::sync::Arc::new(DeleteDuringPreload {
        runtime: runtime.clone(),
        invocations: std::sync::atomic::AtomicU64::new(0),
    });
    runtime.install_preload_executor_for_test(executor.clone());

    let now_ms = now_utc_ms();
    let preload_ms = now_ms + 200;
    let scheduled_ms = now_ms + 3_600_000;
    let id = runtime
        .create_schedule(
            "room-1",
            "media-delete",
            scheduled_ms,
            preload_ms,
            "guest-1",
        )
        .expect("create");

    runtime.spawn_scheduler_worker_for_test(now_utc_ms(), 60);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let db = MoviePartyDb::open(&db_path).expect("open");
    assert_eq!(
        db.schedule_status(&id).expect("status").as_deref(),
        Some("Deleted"),
        "the tombstone must stick"
    );
    assert!(
        db.list_schedules()
            .expect("list")
            .iter()
            .all(|s| s.schedule_id != id),
        "a deleted schedule must not be offered as live"
    );
    assert_eq!(
        runtime.preload_execution_count(),
        0,
        "a transfer for a dead schedule must not be counted or announced"
    );

    runtime.stop_scheduler_for_test();
    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

// ──────────────────────────────────────────────────────────────────────────────
// M28B follow-up — real cancellation boundary for a running preload worker.
// The delete-during-preload test above only proves the row, visibility and
// execution counter. This one observes the worker task itself: a real tokio
// task whose drop guard marks the moment its in-flight state is released.
// ──────────────────────────────────────────────────────────────────────────────

struct WorkerReleaseGuard(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl Drop for WorkerReleaseGuard {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

struct RunningWorker {
    started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    released: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl RunningWorker {
    fn spawn() -> (Self, tokio::task::JoinHandle<()>) {
        let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let released = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started_task = started.clone();
        let released_task = released.clone();
        let handle = tokio::spawn(async move {
            let _guard = WorkerReleaseGuard(released_task);
            started_task.store(true, std::sync::atomic::Ordering::SeqCst);
            // Stand-in for an in-flight transfer: awaits like a real worker,
            // so abort() cancels it and runs the guard's Drop.
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        });
        (Self { started, released }, handle)
    }

    async fn wait_started(&self) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while !self.started.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the worker task never started"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    async fn wait_released(&self, what: &str) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while !self.released.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the running preload worker was not stopped/released: {what}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    fn is_released(&self) -> bool {
        self.released.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_delete_and_cancel_abort_a_running_preload_worker_and_release_it() {
    let _guard = env_lock().lock().await;
    let db_path = temp_db_path("preload_cancel_boundary");
    let runtime = test_runtime();
    runtime.init_db_at_path(&db_path);
    let now_ms = now_utc_ms();
    let preload_ms = now_ms + 200;
    let scheduled_ms = now_ms + 3_600_000;
    let create = |media: &str| {
        runtime
            .create_schedule("room-1", media, scheduled_ms, preload_ms, "guest-1")
            .expect("create schedule")
    };

    // 1. Host delete while the worker for that schedule is already running.
    let delete_id = create("media-delete-running");
    let (delete_worker, handle1) = RunningWorker::spawn();
    delete_worker.wait_started().await;
    runtime.track_preload_worker_for_test(&delete_id, handle1);
    assert_eq!(
        runtime.preload_worker_schedule_for_test().as_deref(),
        Some(delete_id.as_str())
    );
    runtime
        .delete_and_broadcast_schedule(&delete_id)
        .expect("delete");
    delete_worker
        .wait_released("delete must abort the already-running transfer worker")
        .await;
    assert_eq!(
        runtime.preload_worker_schedule_for_test(),
        None,
        "delete must clear the worker ownership marker"
    );

    // 2. Host cancel while the worker for that schedule is already running.
    let cancel_id = create("media-cancel-running");
    let (cancel_worker, handle2) = RunningWorker::spawn();
    cancel_worker.wait_started().await;
    runtime.track_preload_worker_for_test(&cancel_id, handle2);
    runtime
        .cancel_and_broadcast_schedule(&cancel_id)
        .expect("cancel");
    cancel_worker
        .wait_released("cancel must abort the already-running transfer worker")
        .await;
    assert_eq!(runtime.preload_worker_schedule_for_test(), None);

    // 3. Deleting a different schedule must not kill the live worker.
    let live_id = create("media-live");
    let other_id = create("media-other");
    let (live_worker, handle3) = RunningWorker::spawn();
    live_worker.wait_started().await;
    runtime.track_preload_worker_for_test(&live_id, handle3);
    runtime
        .delete_and_broadcast_schedule(&other_id)
        .expect("delete other");
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        !live_worker.is_released(),
        "deleting an unrelated schedule must leave the running worker alone"
    );
    assert_eq!(
        runtime.preload_worker_schedule_for_test().as_deref(),
        Some(live_id.as_str())
    );
    // Party-level teardown still aborts it regardless of owner.
    runtime.stop_scheduler_for_test();
    live_worker
        .wait_released("party teardown must release the worker")
        .await;
    assert_eq!(runtime.preload_worker_schedule_for_test(), None);

    // 4. Delete races the spawn: the row is tombstoned before the executor
    // records ownership, so the post-record status check must stop it.
    let race_id = create("media-race");
    runtime
        .delete_and_broadcast_schedule(&race_id)
        .expect("delete race");
    let (race_worker, handle4) = RunningWorker::spawn();
    race_worker.wait_started().await;
    runtime.track_preload_worker_for_test(&race_id, handle4);
    race_worker
        .wait_released("a worker recorded after its schedule went terminal must stop immediately")
        .await;
    assert_eq!(runtime.preload_worker_schedule_for_test(), None);

    runtime.stop_scheduler_for_test();
    let _ = std::fs::remove_dir_all(db_path.parent().expect("parent"));
}

#[test]
fn m41f_local_preload_notification_does_not_publish_private_media_identity() {
    use std::sync::{Arc, Mutex};
    #[derive(Clone, Debug)]
    struct Captured(Arc<Mutex<Vec<(String, String)>>>);
    impl movie_party_lib::notifications::Notifier for Captured {
        fn notify(&self, title: &str, body: &str) -> Result<(), String> {
            self.0
                .lock()
                .unwrap()
                .push((title.to_owned(), body.to_owned()));
            Ok(())
        }
    }
    let _guard = env_lock().lock();
    let db_path = temp_db_path("private_notify");
    let records = Arc::new(Mutex::new(vec![]));
    let runtime = AppRuntime::new_with_notifier(Captured(records.clone()));
    runtime.init_db_at_path(&db_path);
    let now = now_utc_ms();
    runtime
        .create_schedule(
            "fixture-room",
            "PRIVATE_FIXTURE_MEDIA_ID",
            now + 3_600_000,
            now - 1,
            "fixture-guest",
        )
        .unwrap();
    assert!(runtime.check_overdue_schedules_with_notifier());
    let rows = records.lock().unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].0.contains("Preload"));
    assert!(
        !rows[0].1.contains("PRIVATE_FIXTURE_MEDIA_ID"),
        "Lock-screen notification must not reveal a private media identity"
    );
    assert!(rows[0].1.contains("preload"));
}
