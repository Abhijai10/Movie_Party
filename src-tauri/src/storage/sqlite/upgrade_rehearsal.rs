//! Explicitly invoked rehearsal on synthetic databases only. No installer,
//! user profile, OS key store, network or release artifact is touched.
use super::{exec_sql, read_schema_version, MoviePartyDb, CURRENT_SCHEMA_VERSION};
use rusqlite::Connection;
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
thread_local! {
    static TRIP: RefCell<Option<(i32, &'static str, PathBuf)>> = const { RefCell::new(None) };
}
pub(super) fn point(version: i32, phase: &'static str) {
    TRIP.with(|state| {
        let state = state.borrow();
        let Some((target, at, dir)) = state.as_ref() else {
            return;
        };
        if *target != version || *at != phase {
            return;
        }
        fs::write(dir.join("writing"), format!("{version}:{phase}")).unwrap();
        fs::rename(dir.join("writing"), dir.join("at-boundary")).unwrap();
        // The parent owns this exact child and kills it. Bound the wait in case
        // the parent itself terminates; never leave a dormant test process.
        let expires = Instant::now() + Duration::from_secs(45);
        loop {
            std::thread::park_timeout(Duration::from_millis(100));
            assert!(Instant::now() < expires, "rehearsal parent disappeared");
        }
    });
}
#[test]
#[ignore = "child only: launched by the disposable migration rehearsal"]
fn m41i_owned_upgrade_child() {
    let Some(case) = std::env::var_os("MP_M41I_CASE") else {
        // Running all ignored tests does not assign a child to a fixture.
        return;
    };
    let dir = fs::canonicalize(case).unwrap();
    let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
    let root = dir.parent().unwrap();
    assert_eq!(root.parent(), Some(temp.as_path()));
    assert!(root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("movie-party-m41i-"));
    let input = fs::read_to_string(dir.join("case")).unwrap();
    let (v, phase) = input.split_once(':').unwrap();
    let phase = match phase {
        "before" => "before",
        "in" => "in",
        "after" => "after",
        _ => panic!("bad phase"),
    };
    let v: i32 = v.parse().unwrap();
    assert!((1..=CURRENT_SCHEMA_VERSION).contains(&v));
    TRIP.with(|state| *state.borrow_mut() = Some((v, phase, dir.clone())));
    let _ = MoviePartyDb::open(dir.join("fixture.sqlite")).expect("open disposable profile");
    panic!("expected to stop at requested boundary");
}
struct Reap(Child);
impl Drop for Reap {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn shape(c: &Connection) -> Vec<(String, String, String)> {
    c.prepare("SELECT type,name,coalesce(sql,'') FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type,name").unwrap()
       .query_map([],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap().collect::<Result<Vec<_>,_>>().unwrap()
}
fn raw(path: &Path) -> Connection {
    let c = Connection::open(path).unwrap();
    exec_sql(&c, "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;").unwrap();
    c
}
fn seed(c: &Connection) {
    exec_sql(c,"CREATE TABLE rehearsal_canary(value TEXT NOT NULL); INSERT INTO rehearsal_canary VALUES ('prior synthetic write');").unwrap();
}
fn rows(c: &Connection) -> Vec<String> {
    c.prepare("SELECT value FROM rehearsal_canary ORDER BY rowid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}
#[test]
#[ignore = "explicit file-backed crash matrix; kills only children it launched"]
fn m41i_owned_upgrade_crash_matrix() {
    let tmp = fs::canonicalize(std::env::temp_dir()).unwrap();
    let root = tmp.join(format!("movie-party-m41i-{}", uuid::Uuid::now_v7()));
    fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let control = raw(&root.join("uninterrupted.sqlite"));
    seed(&control);
    let mut shapes = vec![shape(&control)];
    for v in 1..=CURRENT_SCHEMA_VERSION {
        MoviePartyDb::apply_migration(&control, v).unwrap();
        shapes.push(shape(&control));
    }
    drop(control);
    let src = std::env::current_exe().unwrap();
    let bin = root.join(format!("owned-test-worker{}", std::env::consts::EXE_SUFFIX));
    if fs::hard_link(&src, &bin).is_err() {
        fs::copy(&src, &bin).unwrap();
    }
    let mut runs = 0;
    for v in 1..=CURRENT_SCHEMA_VERSION {
        for phase in ["before", "in", "after"] {
            let dir = root.join(format!("step-{v}-{phase}"));
            fs::create_dir(&dir).unwrap();
            let db = dir.join("fixture.sqlite");
            let initial = raw(&db);
            seed(&initial);
            for previous in 1..v {
                MoviePartyDb::apply_migration(&initial, previous).unwrap();
            }
            let baseline = shape(&initial);
            assert_eq!(baseline, shapes[(v - 1) as usize]);
            drop(initial);
            fs::write(dir.join("case"), format!("{v}:{phase}")).unwrap();
            let mut worker = Reap(
                Command::new(&bin)
                    .args([
                        "--exact",
                        "--ignored",
                        "--test-threads=1",
                        "storage::sqlite::upgrade_rehearsal::m41i_owned_upgrade_child",
                    ])
                    .env("MP_M41I_CASE", &dir)
                    .stdin(Stdio::null())
                    .stdout(fs::File::create(dir.join("child-out")).unwrap())
                    .stderr(fs::File::create(dir.join("child-err")).unwrap())
                    .spawn()
                    .unwrap(),
            );
            let started = Instant::now();
            while !dir.join("at-boundary").exists() {
                assert!(
                    worker.0.try_wait().unwrap().is_none(),
                    "child stopped before {v}:{phase}: {} {}",
                    fs::read_to_string(dir.join("child-out")).unwrap(),
                    fs::read_to_string(dir.join("child-err")).unwrap()
                );
                assert!(
                    started.elapsed() < Duration::from_secs(180),
                    "could not reach {v}:{phase}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(
                fs::read_to_string(dir.join("at-boundary")).unwrap(),
                format!("{v}:{phase}")
            );
            worker.0.kill().unwrap();
            let stopped = worker.0.wait().unwrap();
            assert!(!stopped.success());
            drop(worker);
            let expected = if phase == "after" { v } else { v - 1 };
            {
                let after = raw(&db);
                assert_eq!(read_schema_version(&after).unwrap(), expected);
                assert_eq!(
                    shape(&after),
                    shapes[expected as usize],
                    "{v}:{phase} partial DDL survived"
                );
                assert_eq!(rows(&after), ["prior synthetic write"]);
                assert_eq!(
                    after
                        .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                        .unwrap(),
                    "ok"
                );
            }
            {
                let real = MoviePartyDb::open(&db).unwrap();
                assert_eq!(real.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
            }
            {
                let c = raw(&db);
                assert_eq!(shape(&c), *shapes.last().unwrap());
                exec_sql(
                    &c,
                    "INSERT INTO rehearsal_canary VALUES ('post-upgrade synthetic write');",
                )
                .unwrap();
            }
            {
                let real = MoviePartyDb::open(&db).unwrap();
                assert_eq!(real.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
            }
            let after = raw(&db);
            assert_eq!(
                rows(&after),
                ["prior synthetic write", "post-upgrade synthetic write"]
            );
            assert_eq!(
                after
                    .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
                    .optional()
                    .unwrap(),
                None
            );
            runs += 1;
            println!("M41I checkpoint {v}:{phase}: abrupt child death, recovered header={expected}, current={CURRENT_SCHEMA_VERSION}, both writes preserved");
        }
    }
    assert_eq!(runs, CURRENT_SCHEMA_VERSION * 3);
}
use rusqlite::OptionalExtension;

#[test]
fn m41i_refusing_future_profile_keeps_file_bytes_and_journal_mode() {
    let root =
        std::env::temp_dir().join(format!("movie-party-m41i-future-{}", uuid::Uuid::now_v7()));
    fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let file = root.join("synthetic.sqlite");
    {
        let c = Connection::open(&file).unwrap();
        c.execute_batch("PRAGMA journal_mode=DELETE; CREATE TABLE newer_only (value TEXT); INSERT INTO newer_only VALUES ('fictional existing row');").unwrap();
        c.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION + 1)
            .unwrap();
    }
    let old = fs::read(&file).unwrap();
    assert!(
        matches!(MoviePartyDb::open(&file),Err(super::StorageError::SchemaTooNew{found,supported}) if found==CURRENT_SCHEMA_VERSION+1 && supported==CURRENT_SCHEMA_VERSION)
    );
    let new = fs::read(&file).unwrap();
    assert!(
        new == old,
        "opening an unsupported profile changed its database bytes (header changed: {} -> {})",
        old[18],
        new[18]
    );
    let c = Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        c.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "delete"
    );
    assert_eq!(
        c.query_row("SELECT value FROM newer_only", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "fictional existing row"
    );
}

#[test]
fn m41i_legacy_schema_twelve_profile_data_survives_current_upgrade_and_reopen() {
    // Recorded schema fixture, not a claim about either historic packaged binary.
    let root = std::env::temp_dir().join(format!(
        "movie-party-m41i-recorded-{}",
        uuid::Uuid::now_v7()
    ));
    fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let file = root.join("synthetic.sqlite");
    let media = root.join("retained.fixture");
    fs::write(&media, b"test-only-media-sentinel").unwrap();
    {
        let c = raw(&file);
        for v in 1..=12 {
            MoviePartyDb::apply_migration(&c, v).unwrap();
        }
        c.execute_batch("
            INSERT INTO device_identity VALUES ('test-host','Test Host','test-only-public','macos',1,'test-only-key-reference');
            INSERT INTO friends(peer_key,display_name,added_at_ms,connection_state,trust_state) VALUES ('test.invalid.','Test Friend',1,'MOVIE_PARTY_VERIFIED','ACCEPTED');
            INSERT INTO mobile_devices VALUES ('test-phone','Test Phone','test','fixture-hash-never-a-token',3,1,2);
            INSERT INTO watchlist_entries VALUES ('test-entry','{}',1,0,0,2,1);
            INSERT INTO schedules VALUES ('test-schedule','test-room','test-film',10,5,'test-peer','Accepted',1);
            INSERT INTO continue_watching VALUES ('test-session','{}',3);
            INSERT INTO social_preferences VALUES (0,1,0);
            INSERT INTO cache_entries VALUES ('test-film','retained.fixture',24,'test-only-hash','fixture-root',24,1);
            INSERT INTO chat_messages VALUES ('test-message','test-room','Test Host','test-message-body',1);").unwrap();
    }
    for i in 0..2 {
        let real = MoviePartyDb::open(&file).unwrap();
        assert_eq!(real.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
        drop(real);
        let c = raw(&file);
        for (sql, value) in [
            (
                "SELECT key_label FROM device_identity WHERE device_id='test-host'",
                "test-only-key-reference",
            ),
            (
                "SELECT trust_state FROM friends WHERE peer_key='test.invalid.'",
                "ACCEPTED",
            ),
            (
                "SELECT printf('%d',capabilities) FROM mobile_devices WHERE device_id='test-phone'",
                "3",
            ),
            (
                "SELECT payload FROM watchlist_entries WHERE entry_id='test-entry'",
                "{}",
            ),
            (
                "SELECT invitation_answer FROM schedules WHERE schedule_id='test-schedule'",
                "Accepted",
            ),
            (
                "SELECT payload FROM continue_watching WHERE session_id='test-session'",
                "{}",
            ),
            (
                "SELECT printf('%d%d',share_history,share_stats) FROM social_preferences",
                "10",
            ),
            (
                "SELECT filename FROM cache_entries WHERE media_id='test-film'",
                "retained.fixture",
            ),
            (
                "SELECT body FROM chat_messages WHERE message_id='test-message'",
                "test-message-body",
            ),
        ] {
            assert_eq!(
                c.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap(),
                value
            );
        }
        if i == 0 {
            c.execute("INSERT INTO chat_messages VALUES ('new-after-upgrade','test-room','Test Host','preserve me',2)",[]).unwrap();
        } else {
            assert_eq!(
                c.query_row(
                    "SELECT body FROM chat_messages WHERE message_id='new-after-upgrade'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
                "preserve me"
            );
        }
        assert_eq!(fs::read(&media).unwrap(), b"test-only-media-sentinel");
    }
}

#[test]
fn m41i_failed_startup_recovers_using_a_distinct_compatible_backup_without_losing_new_writes() {
    use crate::{
        app_runtime::AppRuntime,
        identity::DeviceIdentity,
        secure::{FakeKeyStore, SecureKeyStore},
    };
    use std::sync::Arc;
    let root =
        std::env::temp_dir().join(format!("movie-party-m41i-recover-{}", uuid::Uuid::now_v7()));
    fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let live = root.join("newer.sqlite");
    let baseline = root.join("backup-v12.sqlite");
    let restore = root.join("restored-copy.sqlite");
    let owner = Arc::new(FakeKeyStore::new());
    let id = DeviceIdentity::new_ephemeral();
    let label = "synthetic-rehearsal-only";
    owner.store_seed(label, &id.seed()).unwrap();
    {
        let c = raw(&live);
        for version in 1..=12 {
            MoviePartyDb::apply_migration(&c, version).unwrap();
        }
        c.execute("INSERT INTO device_identity(device_id,display_name,public_key,platform,created_at_ms,key_label) VALUES(?1,'Fixture owner',?2,'test',1,?3)",
          rusqlite::params![id.device_id,id.public_key_base64(),label]).unwrap();
        c.execute_batch(
            "INSERT INTO chat_messages VALUES ('old','fixture-room','test owner','prior work',1);",
        )
        .unwrap();
        // Use a coherent SQLite snapshot, including committed WAL data.
        c.execute("VACUUM INTO ?1", [baseline.to_str().unwrap()])
            .unwrap();
    }
    let original = fs::read(&baseline).unwrap();
    let app = AppRuntime::new_with_key_store_for_test(owner.clone());
    app.init_db_at_path(&live);
    assert!(app.snapshot().error.is_none());
    assert_eq!(app.device_identity_for_test().device_id, id.device_id);
    drop(app);
    {
        let c = raw(&live);
        assert_eq!(read_schema_version(&c).unwrap(), CURRENT_SCHEMA_VERSION);
        c.execute_batch("INSERT INTO chat_messages VALUES ('new','fixture-room','test owner','post-upgrade work',2);").unwrap();
    }
    // A subsequent startup really fails before activation (missing fake store).
    // Do not swap older media or database bytes into this newer profile.
    let failed = AppRuntime::new_with_key_store_for_test(Arc::new(FakeKeyStore::new()));
    failed.init_db_at_path(&live);
    assert!(failed
        .snapshot()
        .error
        .as_deref()
        .is_some_and(|e| e.starts_with("MP-SECURE-001")));
    drop(failed);
    fs::copy(&baseline, &restore).unwrap();
    {
        let old = Connection::open_with_flags(&restore, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
        assert_eq!(read_schema_version(&old).unwrap(), 12);
        assert_eq!(
            old.query_row("SELECT body FROM chat_messages", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "prior work"
        );
    }
    let restored = AppRuntime::new_with_key_store_for_test(owner.clone());
    restored.init_db_at_path(&restore);
    assert!(restored.snapshot().error.is_none());
    assert_eq!(restored.device_identity_for_test().device_id, id.device_id);
    drop(restored);
    let reopened = AppRuntime::new_with_key_store_for_test(owner);
    reopened.init_db_at_path(&live);
    assert!(reopened.snapshot().error.is_none());
    assert_eq!(reopened.device_identity_for_test().device_id, id.device_id);
    drop(reopened);
    let current = raw(&live);
    assert_eq!(
        current
            .query_row("SELECT count(*) FROM chat_messages", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        current
            .query_row(
                "SELECT body FROM chat_messages WHERE message_id='new'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
        "post-upgrade work"
    );
    assert!(
        fs::read(&baseline).unwrap() == original,
        "the recovery must not consume or rewrite the original backup"
    );
}
