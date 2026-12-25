use super::*;
use crate::media::manifest::QuickFingerprint;
use uuid::Uuid;

// All hooks exist only in the test executable, are scoped to one generated
// cache directory, and never terminate an owner process.
pub(super) fn interrupt(root: &Path, point: &str) -> std::io::Result<()> {
    if std::env::var_os("MOVIE_PARTY_CACHE_FIXTURE_CHILD").as_deref() == Some(root.as_os_str())
        && std::env::var("MOVIE_PARTY_CACHE_FIXTURE_AT").as_deref() == Ok(point)
    {
        if std::env::var_os("MOVIE_PARTY_FIXTURE_STORAGE_FULL").is_some() {
            return Err(std::io::Error::from(std::io::ErrorKind::StorageFull));
        }
        std::process::exit(86);
    }
    Ok(())
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("movie-party-cache-fixture-{}", Uuid::now_v7()));
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }
    fn open(&self) -> SparseCache {
        SparseCache::open(&self.0, manifest()).unwrap()
    }
    fn path(&self, file: &str) -> PathBuf {
        self.0.join("accepted-movie").join(file)
    }
    fn seeded(&self) {
        let mut c = self.open();
        for (i, bytes) in [b"aaaa", b"bbbb", b"cccc"].into_iter().enumerate() {
            c.write_chunk(i as u64, bytes).unwrap();
        }
        assert!(c.complete());
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn manifest() -> MediaManifest {
    MediaManifest {
        media_id: "accepted-movie".into(),
        filename: "example.mp4".into(),
        file_size: 12,
        container: None,
        full_hash: "fixture-identity".into(),
        quick_fingerprint: QuickFingerprint {
            file_size: 12,
            first_hash: "first".into(),
            last_hash: "last".into(),
        },
        chunk_size: 4,
        chunk_count: 3,
    }
}
#[test]
fn m36b_legacy_full_file_is_migrated_once_and_partial_or_wrong_data_is_not_trusted() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    for (bits, bytes, valid) in [
        ([1, 1, 1], b"aaaabbbbcccc", true),
        ([1, 0, 1], b"aaaabbbbcccc", false),
        ([1, 1, 1], b"aaaaXXXXcccc", false),
    ] {
        let f = Fixture::new();
        let mut m = manifest();
        m.full_hash = URL_SAFE_NO_PAD.encode(blake3::hash(b"aaaabbbbcccc").as_bytes());
        fs::create_dir(f.0.join(&m.media_id)).unwrap();
        fs::write(f.path(CACHE_DATA_FILE), bytes).unwrap();
        fs::write(f.path(CACHE_CHUNK_MAP_FILE), bits).unwrap();
        let mut c = SparseCache::open(&f.0, m.clone()).unwrap();
        assert_eq!(c.complete(), valid);
        assert_eq!(c.read_range(0, 4).unwrap(), valid.then(|| b"aaaa".to_vec()));
        drop(c);
        let c = SparseCache::open(&f.0, m).unwrap();
        assert_eq!(c.complete(), valid);
    }
}
#[test]
fn m36b_partial_legacy_cache_keeps_only_chunks_authenticated_by_complete_edges() {
    use crate::media::manifest::build_manifest;
    let f = Fixture::new();
    let file = f.0.join("source.bin");
    let bytes = (0..(10 * 1024 * 1024 + 13usize))
        .map(|i| (i % 251) as u8)
        .collect::<Vec<_>>();
    fs::write(&file, &bytes).unwrap();
    let m = build_manifest(&file).unwrap();
    let dir = f.0.join(&m.media_id);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join(CACHE_DATA_FILE), &bytes).unwrap();
    let mut bits = vec![1; m.chunk_count as usize];
    bits[5] = 0;
    fs::write(dir.join(CACHE_CHUNK_MAP_FILE), bits).unwrap();
    let mut c = SparseCache::open(&f.0, m.clone()).unwrap();
    // First edge covers chunks 0..3. Last edge starts 13 bytes inside chunk 6.
    assert_eq!(c.missing_chunks(), [4, 5, 6]);
    assert_eq!(c.read_range(0, 1).unwrap(), Some(vec![bytes[0]]));
    assert_eq!(
        c.read_range(m.file_size - 1, 1).unwrap(),
        Some(vec![*bytes.last().unwrap()])
    );
}
#[test]
fn m36b_missing_data_cannot_resurrect_old_bitmap() {
    let f = Fixture::new();
    f.seeded();
    fs::remove_file(f.path(CACHE_DATA_FILE)).unwrap();
    let mut c = f.open();
    assert!(
        c.read_range(0, 4).unwrap().is_none(),
        "cache returned fabricated zero bytes after data.part was removed"
    );
    assert_eq!(c.missing_chunks(), [0, 1, 2]);
}
#[test]
fn m36b_truncated_data_preserves_only_intact_chunks() {
    let f = Fixture::new();
    f.seeded();
    OpenOptions::new()
        .write(true)
        .open(f.path(CACHE_DATA_FILE))
        .unwrap()
        .set_len(6)
        .unwrap();
    let mut c = f.open();
    assert_eq!(c.read_range(0, 4).unwrap(), Some(b"aaaa".to_vec()));
    assert!(
        c.read_range(4, 4).unwrap().is_none(),
        "missing second half should never be returned as zeros"
    );
    assert_eq!(c.missing_chunks(), [1, 2]);
}
#[test]
fn m36b_corrupt_last_chunk_becomes_demand_not_bytes() {
    let f = Fixture::new();
    f.seeded();
    let mut file = OpenOptions::new()
        .write(true)
        .open(f.path(CACHE_DATA_FILE))
        .unwrap();
    file.seek(SeekFrom::Start(8)).unwrap();
    file.write_all(b"xxxx").unwrap();
    drop(file);
    let mut c = f.open();
    assert!(
        c.read_range(8, 4).unwrap().is_none(),
        "corrupt final chunk served"
    );
    assert_eq!(c.missing_chunks(), [2]);
    assert_eq!(c.read_range(0, 8).unwrap(), Some(b"aaaabbbb".to_vec()));
    c.write_chunk(2, b"cccc").unwrap();
    assert_eq!(c.read_range(8, 4).unwrap(), Some(b"cccc".to_vec()));
}
#[test]
fn m36b_map_values_and_source_generation_are_bound() {
    let f = Fixture::new();
    f.seeded();
    let map = f.path(CACHE_CHUNK_MAP_FILE);
    fs::write(&map, [1, 127, 1]).unwrap();
    {
        let mut c = f.open();
        assert!(
            c.read_range(4, 4).unwrap().is_none(),
            "non-binary map bytes are not available"
        );
        assert_eq!(c.missing_chunks(), [1]);
    }
    let mut different = manifest();
    different.full_hash = "different movie, same size and id".into();
    let mut c = SparseCache::open(&f.0, different).unwrap();
    assert!(
        c.read_range(0, 4).unwrap().is_none(),
        "old contents belonged to a different manifest"
    );
}
#[test]
fn m36b_live_cache_ownership_is_exclusive() {
    let f = Fixture::new();
    let owner = f.open();
    assert!(
        SparseCache::open(&f.0, manifest()).is_err(),
        "independent writers must not share a physical file"
    );
    drop(owner);
    let _next = f.open();
}

#[test]
fn m36b_crash_writer_child() {
    let Some(root) = std::env::var_os("MOVIE_PARTY_CACHE_FIXTURE_CHILD") else {
        return;
    };
    let dir = PathBuf::from(root);
    assert!(
        dir.starts_with(std::env::temp_dir())
            && dir.file_name() == Some(std::ffi::OsStr::new("accepted-movie"))
    );
    let mut c = SparseCache::open(dir.parent().unwrap(), manifest()).unwrap();
    if std::env::var_os("MOVIE_PARTY_FIXTURE_STORAGE_FULL").is_some() {
        assert!(
            matches!(c.write_chunk(2,b"cccc"),Err(CacheError::Io(e)) if e.kind()==std::io::ErrorKind::StorageFull)
        );
        assert!(!c.chunk_map().is_available(2));
        return;
    }
    c.write_chunk(2, b"cccc").unwrap();
    if std::env::var("MOVIE_PARTY_CACHE_FIXTURE_AT").is_ok_and(|v| v.ends_with("-publish")) {
        let dest = dir.parent().unwrap().join("permanent");
        fs::create_dir(&dest).unwrap();
        c.publish_to(&dest).unwrap();
    }
    panic!("expected fixture-only interruption");
}
#[test]
fn m36b_abrupt_exit_between_every_publication_boundary() {
    for point in [
        "before-data",
        "data",
        "before-digest",
        "digest",
        "before-marker",
        "marker",
    ] {
        let f = Fixture::new();
        {
            let mut c = f.open();
            c.write_chunk(0, b"aaaa").unwrap();
        }
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "media::cache::fault_tests::m36b_crash_writer_child",
                "--test-threads=1",
            ])
            .env(
                "MOVIE_PARTY_CACHE_FIXTURE_CHILD",
                f.0.join("accepted-movie"),
            )
            .env("MOVIE_PARTY_CACHE_FIXTURE_AT", point)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(86),
            "{point}: {}",
            String::from_utf8_lossy(&result.stdout)
        );
        let mut c = f.open();
        assert_eq!(c.read_range(0, 4).unwrap(), Some(b"aaaa".to_vec()));
        assert_eq!(
            c.read_range(8, 4).unwrap(),
            (point == "marker").then(|| b"cccc".to_vec())
        );
        c.write_chunk(2, b"cccc").unwrap();
        assert_eq!(c.read_range(8, 4).unwrap(), Some(b"cccc".to_vec()));
    }
}
#[test]
fn m36b_storage_full_before_marker_preserves_available_chunks() {
    let f = Fixture::new();
    {
        let mut c = f.open();
        c.write_chunk(0, b"aaaa").unwrap();
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "media::cache::fault_tests::m36b_crash_writer_child",
        ])
        .env(
            "MOVIE_PARTY_CACHE_FIXTURE_CHILD",
            f.0.join("accepted-movie"),
        )
        .env("MOVIE_PARTY_CACHE_FIXTURE_AT", "digest")
        .env("MOVIE_PARTY_FIXTURE_STORAGE_FULL", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let mut c = f.open();
    assert_eq!(c.bytes_available(), 4);
    assert_eq!(c.read_range(0, 4).unwrap(), Some(b"aaaa".to_vec()));
    assert_eq!(c.read_range(8, 4).unwrap(), None);
    c.write_chunk(2, b"cccc").unwrap();
}
#[test]
fn m36b_torn_metadata_failed_publish_external_drive_and_eof() {
    let f = Fixture::new();
    f.seeded();
    fs::OpenOptions::new()
        .write(true)
        .open(f.path(CACHE_CHUNK_MAP_FILE))
        .unwrap()
        .set_len(2)
        .unwrap();
    let mut c = f.open();
    assert_eq!(c.missing_chunks(), [2]);
    assert_eq!(c.read_range(0, 8).unwrap(), Some(b"aaaabbbb".to_vec()));
    assert_eq!(c.read_range(12, u64::MAX).unwrap(), Some(Vec::new()));
    assert_eq!(c.read_range(u64::MAX, 4).unwrap(), Some(Vec::new()));
    let permanent = Fixture::new();
    permanent.seeded();
    assert!(c.publish_to(&permanent.0).is_err());
    assert_eq!(c.read_range(0, 4).unwrap(), Some(b"aaaa".to_vec()));
    let displaced = f.0.join("displaced");
    fs::rename(&c.root, &displaced).unwrap();
    assert!(c.read_range(0, 4).is_err());
    assert!(c.write_chunk(2, b"cccc").is_err());
    assert_eq!(c.missing_chunks(), [2]);
    fs::rename(displaced, &c.root).unwrap();
    let mut other = permanent.open();
    assert_eq!(other.read_range(8, 4).unwrap(), Some(b"cccc".to_vec()));
}
#[test]
fn m36b_retention_never_evicts_a_live_writer_or_exports_corrupt_content() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let f = Fixture::new();
    f.seeded();
    let dir = f.path(CACHE_DATA_FILE).parent().unwrap().to_owned();
    let data = dir.join(CACHE_DATA_FILE);
    let dst = f.0.join("chosen.mkv");
    let want = URL_SAFE_NO_PAD.encode(blake3::hash(b"aaaabbbbcccc").as_bytes());
    let held = f.open();
    assert!(crate::storage::apply_retention_decision(
        &f.0,
        &dir,
        &data,
        crate::storage::RetentionDecision::Remove,
        None
    )
    .is_err());
    assert!(data.is_file());
    drop(held);
    fs::write(&data, b"aaaaXXXXcccc").unwrap();
    assert!(export_verified(&dir, &dst, 12, &want).is_err());
    assert!(!dst.exists());
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 1);
    fs::write(&data, b"aaaabbbbcccc").unwrap();
    export_verified(&dir, &dst, 12, &want).unwrap();
    assert_eq!(fs::read(&dst).unwrap(), b"aaaabbbbcccc");
    fs::write(&dst, b"owner-selected existing movie").unwrap();
    assert!(export_verified(&dir, &dst, 12, &want).is_err());
    assert_eq!(fs::read(&dst).unwrap(), b"owner-selected existing movie");
}

#[test]
fn m36b_marker_write_failure_never_claims_bytes_in_memory() {
    let f = Fixture::new();
    let mut c = f.open();
    let p = f.path(CACHE_CHUNK_MAP_FILE);
    let backup = f.path("untouched-map");
    fs::rename(&p, &backup).unwrap();
    fs::create_dir(&p).unwrap();
    assert!(c.write_chunk(0, b"aaaa").is_err());
    assert_eq!(c.bytes_available(), 0);
    fs::remove_dir(&p).unwrap();
    fs::rename(backup, p).unwrap();
    drop(c);
    assert_eq!(f.open().missing_chunks(), [0, 1, 2]);
}

#[test]
fn m41e_export_volume_replacement_preserves_unowned_files_and_refuses_publication() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let f = Fixture::new();
    f.seeded();
    let dir = f.path(CACHE_DATA_FILE).parent().unwrap().to_owned();
    let volume = f.0.join("destination-volume");
    let displaced = f.0.join("displaced-volume");
    fs::create_dir(&volume).unwrap();
    let dst = volume.join("chosen.mkv");
    let expected = URL_SAFE_NO_PAD.encode(blake3::hash(b"aaaabbbbcccc").as_bytes());
    let mut foreign = None;
    let result = export_verified_before_publish(&dir, &dst, 12, &expected, |tmp| {
        fs::rename(&volume, &displaced).unwrap();
        fs::create_dir(&volume).unwrap();
        fs::write(tmp, b"unrelated new volume contents").unwrap();
        foreign = Some(tmp.to_owned());
    });
    assert!(result.is_err(), "unverified replacement got published");
    assert!(!dst.exists());
    assert_eq!(
        fs::read(foreign.unwrap()).unwrap(),
        b"unrelated new volume contents"
    );
    assert_eq!(fs::read_dir(displaced).unwrap().count(), 1);
}

#[test]
fn m41e_abrupt_stage_publication_preserves_exact_verified_generation() {
    for point in ["before-publish", "after-publish"] {
        let f = Fixture::new();
        {
            let mut c = f.open();
            c.write_chunk(0, b"aaaa").unwrap();
        }
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "media::cache::fault_tests::m36b_crash_writer_child",
            ])
            .env(
                "MOVIE_PARTY_CACHE_FIXTURE_CHILD",
                f.0.join("accepted-movie"),
            )
            .env("MOVIE_PARTY_CACHE_FIXTURE_AT", point)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(86), "{point}");
        let permanent = f.0.join("permanent");
        let parent = if point == "before-publish" {
            &f.0
        } else {
            &permanent
        };
        let other = if point == "before-publish" {
            &permanent
        } else {
            &f.0
        };
        assert!(!other.join("accepted-movie").exists());
        let mut c = SparseCache::open(parent, manifest()).unwrap();
        assert_eq!(c.read_range(0, 4).unwrap(), Some(b"aaaa".to_vec()));
        assert_eq!(c.read_range(8, 4).unwrap(), Some(b"cccc".to_vec()));
        assert!(c.read_range(4, 4).unwrap().is_none());
    }
}
#[test]
fn m41e_sparse_offsets_above_four_gib_only_allocate_written_regions() {
    let f = Fixture::new();
    let mut m = manifest();
    m.chunk_size = 1024 * 1024;
    m.file_size = (1u64 << 32) + 19;
    m.chunk_count = m.file_size.div_ceil(m.chunk_size);
    m.quick_fingerprint.file_size = m.file_size;
    let mut c = SparseCache::open(&f.0, m.clone()).unwrap();
    let tail = b"ABCDEFGHIJKLMNOPQRS";
    c.write_chunk(m.chunk_count - 1, tail).unwrap();
    assert_eq!(c.read_range(1u64 << 32, 19).unwrap(), Some(tail.to_vec()));
    assert_eq!(c.read_range((1u64 << 32) - 1, 20).unwrap(), None);
    assert_eq!(c.read_range(0, 4).unwrap(), None);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(c.data_path()).unwrap();
        eprintln!(
            "M41E sparse logical={} actual={}",
            meta.len(),
            meta.blocks() * 512
        );
        assert!(meta.blocks() * 512 < 8 * 1024 * 1024);
    }
    drop(c);
    let mut resumed = SparseCache::open(&f.0, m).unwrap();
    assert_eq!(resumed.bytes_available(), 19);
    assert_eq!(
        resumed.read_range(1u64 << 32, 19).unwrap(),
        Some(tail.to_vec())
    );
}

#[cfg(unix)]
#[test]
fn m41e_read_only_directory_refuses_publication_without_touching_valid_cache() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let mut c = f.open();
    c.write_chunk(0, b"aaaa").unwrap();
    let permanent = f.0.join("readonly");
    fs::create_dir(&permanent).unwrap();
    fs::set_permissions(&permanent, fs::Permissions::from_mode(0o555)).unwrap();
    let res = c.publish_to(&permanent);
    fs::set_permissions(&permanent, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(res.is_err());
    assert_eq!(c.read_range(0, 4).unwrap(), Some(b"aaaa".to_vec()));
    assert_eq!(fs::read_dir(&permanent).unwrap().count(), 0);
}
