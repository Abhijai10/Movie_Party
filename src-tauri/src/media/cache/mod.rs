mod persist;
pub(crate) use persist::assert_same_file;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use crate::media::manifest::MediaManifest;

pub const CACHE_METADATA_FILE: &str = persist::HEADER;
pub const CACHE_DATA_FILE: &str = "data.part";
pub const CACHE_CHUNK_MAP_FILE: &str = "chunk-map.bin";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkMap {
    chunks: Vec<bool>,
}

impl ChunkMap {
    pub fn new(chunk_count: u64) -> Self {
        Self {
            chunks: vec![false; chunk_count as usize],
        }
    }

    /// Mark a chunk available. Returns true when this call changed the map
    /// (so callers can keep an O(1) running byte total without rescanning).
    pub fn mark_available(&mut self, index: u64) -> Result<bool, CacheError> {
        let chunk = self
            .chunks
            .get_mut(index as usize)
            .ok_or(CacheError::ChunkOutOfRange)?;
        let changed = !*chunk;
        *chunk = true;
        Ok(changed)
    }

    pub fn is_available(&self, index: u64) -> bool {
        self.chunks.get(index as usize).copied().unwrap_or(false)
    }

    pub fn bytes_available(&self, manifest: &MediaManifest) -> u64 {
        self.chunks
            .iter()
            .enumerate()
            .filter(|(_, available)| **available)
            .map(|(index, _)| chunk_len(manifest, index as u64))
            .sum()
    }

    pub fn complete(&self) -> bool {
        self.chunks.iter().all(|available| *available)
    }

    pub fn missing_chunks(&self) -> Vec<u64> {
        self.chunks
            .iter()
            .enumerate()
            .filter_map(|(index, available)| (!available).then_some(index as u64))
            .collect()
    }

    fn from_bytes(bytes: Vec<u8>) -> Self {
        Self {
            chunks: bytes.into_iter().map(|value| value == 1).collect(),
        }
    }
}

#[derive(Debug)]
pub struct SparseCache {
    root: PathBuf,
    manifest: MediaManifest,
    chunk_map: ChunkMap,
    /// Running total of available bytes, maintained on write so
    /// [`SparseCache::bytes_available`] is O(1) instead of O(chunk_count).
    available_bytes: u64,
    lease: File,
}

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("MP-MEDIA-002 this cache is already open; close its other session and retry")]
    InUse,
    #[error("MP-MEDIA-002 unrecognized cache identity or unsupported file geometry")]
    Geometry,
    #[error("MP-MEDIA-002 cache read exceeds the bounded range limit")]
    RangeTooLarge,
    #[error("MP-MEDIA-002 chunk index out of range")]
    ChunkOutOfRange,
    #[error("MP-MEDIA-002 chunk length is invalid")]
    InvalidChunkLength,
    #[error("MP-MEDIA-002 cache IO failed: {0}")]
    Io(#[from] std::io::Error),
}

impl SparseCache {
    pub fn open(root: impl AsRef<Path>, manifest: MediaManifest) -> Result<Self, CacheError> {
        let (root, lease, chunk_map) = persist::open(root.as_ref(), &manifest)?;
        let available_bytes = chunk_map.bytes_available(&manifest);
        Ok(Self {
            root,
            manifest,
            chunk_map,
            available_bytes,
            lease,
        })
    }
    /// Move the entire private generation atomically without overwriting an
    /// existing target. On failure the old generation stays usable; neither
    /// filesystem can observe a half-published permanent movie.
    pub(crate) fn publish_to(&mut self, permanent_root: &Path) -> Result<(), CacheError> {
        persist::assert_owner(&self.root, &self.lease)?;
        let target = permanent_root.join(&self.manifest.media_id);
        let staging_parent = self.root.parent().ok_or(CacheError::Geometry)?.to_owned();
        #[cfg(test)]
        fault_tests::interrupt(&self.root, "before-publish")?;
        persist::publish_no_replace(&self.root, &target)?;
        self.root = target;
        persist::assert_owner(&self.root, &self.lease)?;
        #[cfg(test)]
        fault_tests::interrupt(
            &staging_parent.join(&self.manifest.media_id),
            "after-publish",
        )?;
        persist::sync_parent(permanent_root)?;
        persist::sync_parent(&staging_parent)?;
        Ok(())
    }
    fn revoke(&mut self, index: u64) -> Result<(), CacheError> {
        if let Some(bit) = self.chunk_map.chunks.get_mut(index as usize) {
            if *bit {
                *bit = false;
                self.available_bytes -= chunk_len(&self.manifest, index);
            }
        }
        persist::slot(&self.root, CACHE_CHUNK_MAP_FILE, index, &[0])?;
        Ok(())
    }
    pub fn write_chunk(&mut self, index: u64, bytes: &[u8]) -> Result<(), CacheError> {
        if index >= self.manifest.chunk_count {
            return Err(CacheError::ChunkOutOfRange);
        }
        let n = chunk_len(&self.manifest, index);
        if bytes.len() as u64 != n {
            return Err(CacheError::InvalidChunkLength);
        }
        persist::assert_owner(&self.root, &self.lease)?;
        if self.chunk_map.is_available(index) {
            // Never change bytes behind a durable marker, even for a retry.
            if self
                .read_range(index * self.manifest.chunk_size, n)?
                .as_deref()
                == Some(bytes)
            {
                return Ok(());
            }
            self.revoke(index)?;
        }
        let digest = blake3::hash(bytes);
        #[cfg(test)]
        fault_tests::interrupt(&self.root, "before-data")?;
        persist::slot(
            &self.root,
            CACHE_DATA_FILE,
            index * self.manifest.chunk_size,
            bytes,
        )?;
        #[cfg(test)]
        fault_tests::interrupt(&self.root, "data")?;
        #[cfg(test)]
        fault_tests::interrupt(&self.root, "before-digest")?;
        persist::slot(&self.root, persist::SUMS, index * 32, digest.as_bytes())?;
        #[cfg(test)]
        fault_tests::interrupt(&self.root, "digest")?;
        #[cfg(test)]
        fault_tests::interrupt(&self.root, "before-marker")?;
        persist::slot(&self.root, CACHE_CHUNK_MAP_FILE, index, &[1])?;
        #[cfg(test)]
        fault_tests::interrupt(&self.root, "marker")?;
        if self.chunk_map.mark_available(index)? {
            self.available_bytes += n;
        }
        Ok(())
    }
    /// Verify the exact bytes returned, including their entire chunk. No
    /// stat/mtime shortcut can authorize bytes from an externally edited file.
    /// Invalid chunks are revoked so the existing range-demand worker repairs
    /// them. A storage I/O failure returns no payload.
    pub fn read_range(&mut self, start: u64, len: u64) -> Result<Option<Vec<u8>>, CacheError> {
        if len == 0 || start >= self.manifest.file_size {
            return Ok(Some(Vec::new()));
        }
        let end = start.saturating_add(len).min(self.manifest.file_size);
        if end - start > 16 * 1024 * 1024 {
            return Err(CacheError::RangeTooLarge);
        }
        persist::assert_owner(&self.root, &self.lease)?;
        let first = start / self.manifest.chunk_size;
        let last = (end - 1) / self.manifest.chunk_size;
        if !(first..=last).all(|i| self.chunk_map.is_available(i)) {
            return Ok(None);
        }
        let path = self.data_path();
        persist::plain(&path)?;
        let sums = self.root.join(persist::SUMS);
        persist::plain(&sums)?;
        let mut file = File::open(path)?;
        let mut digests = File::open(sums)?;
        file.seek(SeekFrom::Start(first * self.manifest.chunk_size))?;
        digests.seek(SeekFrom::Start(first * 32))?;
        let mut out = Vec::with_capacity((end - start) as usize);
        let mut chunk = vec![0; self.manifest.chunk_size as usize];
        for i in first..=last {
            let off = i * self.manifest.chunk_size;
            let n = chunk_len(&self.manifest, i);
            let data = &mut chunk[..n as usize];
            let mut expected = [0; 32];
            let got = file
                .read_exact(data)
                .and_then(|_| digests.read_exact(&mut expected));
            let bad = match got {
                Ok(()) => blake3::hash(data).as_bytes() != &expected,
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => true,
                Err(e) => return Err(e.into()),
            };
            if bad {
                self.revoke(i)?;
                return Ok(None);
            }
            out.extend_from_slice(
                &data[start.saturating_sub(off) as usize..(end - off).min(n) as usize],
            );
        }
        Ok(Some(out))
    }

    pub fn bytes_available(&self) -> u64 {
        self.available_bytes
    }

    /// Number of contiguous verified bytes beginning at `offset`. This is a
    /// playback-oriented value: sparse coverage elsewhere in the file does
    /// not count as headroom for the current playhead.
    pub fn contiguous_bytes_from(&self, offset: u64) -> u64 {
        if offset >= self.manifest.file_size {
            return 0;
        }
        let mut index = offset / self.manifest.chunk_size;
        if !self.chunk_map.is_available(index) {
            return 0;
        }
        let mut end = (index + 1)
            .saturating_mul(self.manifest.chunk_size)
            .min(self.manifest.file_size);
        index += 1;
        while index < self.manifest.chunk_count && self.chunk_map.is_available(index) {
            end = (index + 1)
                .saturating_mul(self.manifest.chunk_size)
                .min(self.manifest.file_size);
            index += 1;
        }
        end.saturating_sub(offset)
    }

    pub fn complete(&self) -> bool {
        self.chunk_map.complete()
    }

    pub fn chunk_map(&self) -> &ChunkMap {
        &self.chunk_map
    }

    pub fn missing_chunks(&self) -> Vec<u64> {
        self.chunk_map.missing_chunks()
    }

    /// Path of the sparse data file, for whole-file verification reads that
    /// must not block the range server behind the cache mutex.
    pub fn data_path(&self) -> PathBuf {
        self.root.join(CACHE_DATA_FILE)
    }
}

/// Retention and the active writer must not own the same physical path
/// independently. A lease is kept open across the destructive operation.
pub(crate) fn retention_lease(dir: &Path) -> Result<File, CacheError> {
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(CacheError::Geometry);
    }
    persist::acquire(dir)
}

pub(crate) fn remove_registered_cache(
    dir: &Path,
    entry: &crate::storage::sqlite::StoredCacheEntry,
) -> Result<(), String> {
    persist::remove_registered(dir,&entry.media_id,entry.file_size,&entry.full_hash)
        .map_err(|error|format!("Cache storage is unavailable, not registered, or contains unknown files. Reopen the same movie with the original storage before retrying: {error}"))
}
pub(crate) fn export_registered_cache(
    dir: &Path,
    destination: &Path,
    entry: &crate::storage::sqlite::StoredCacheEntry,
) -> Result<PathBuf, String> {
    let lease = persist::registered_lease(dir,&entry.media_id,entry.file_size,&entry.full_hash)
        .map_err(|error|format!("Cache storage is unavailable or not registered. Reopen the same movie before retrying: {error}"))?;
    export_with_lease(
        dir,
        destination,
        entry.file_size,
        &entry.full_hash,
        lease,
        |_| {},
    )
}

/// Export only a complete file matching the registered source identity.
/// Stream once into an exclusive temporary sibling, then publish without
/// replacing an existing destination. Never expose a partial export.
#[cfg(test)]
pub(crate) fn export_verified(
    dir: &Path,
    destination: &Path,
    expected_size: u64,
    expected_hash: &str,
) -> Result<PathBuf, String> {
    export_verified_before_publish(dir, destination, expected_size, expected_hash, |_| {})
}
#[cfg(test)]
fn export_verified_before_publish(
    dir: &Path,
    destination: &Path,
    expected_size: u64,
    expected_hash: &str,
    before_publish: impl FnOnce(&Path),
) -> Result<PathBuf, String> {
    let lease = retention_lease(dir).map_err(|e| e.to_string())?;
    export_with_lease(
        dir,
        destination,
        expected_size,
        expected_hash,
        lease,
        before_publish,
    )
}
fn export_with_lease(
    dir: &Path,
    destination: &Path,
    expected_size: u64,
    expected_hash: &str,
    lease: File,
    before_publish: impl FnOnce(&Path),
) -> Result<PathBuf, String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if destination.file_name().is_none() || destination.try_exists().map_err(|e| e.to_string())? {
        return Err("Choose a new file name; an existing destination is never overwritten.".into());
    }
    let data = dir.join(CACHE_DATA_FILE);
    if persist::plain(&data)
        .map_err(|e| e.to_string())?
        .is_none_or(|v| v.len() != expected_size)
    {
        return Err("The cached movie is incomplete. Reopen it while the host is available, then retry Save As.".into());
    }
    let tmp = parent.join(format!(".movie-party-export-{}.part", uuid::Uuid::now_v7()));
    let mut out = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    let result = (|| -> Result<(), String> {
        let mut data = File::open(&data).map_err(|e| e.to_string())?;
        let mut buf = vec![0; 1 << 20];
        let mut full = blake3::Hasher::new();
        let mut total = 0u64;
        loop {
            let n = data.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > expected_size {
                return Err(
                    "The cached movie changed during export. Retry when the transfer has finished."
                        .into(),
                );
            }
            full.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|e| format!("Check destination storage before retrying: {e}"))?;
        }
        if total != expected_size
            || URL_SAFE_NO_PAD.encode(full.finalize().as_bytes()) != expected_hash
        {
            return Err("The cached movie is incomplete or damaged. Reopen it with the host connected before exporting.".into());
        }
        out.sync_all().map_err(|e| e.to_string())?;
        before_publish(&tmp);
        persist::assert_owner(dir, &lease).map_err(|e| e.to_string())?;
        assert_same_file(&tmp, &out).map_err(|e| e.to_string())?;
        persist::publish_no_replace(&tmp, destination).map_err(|e| e.to_string())?;
        assert_same_file(destination, &out).map_err(|e| e.to_string())?;
        persist::sync_parent(parent).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if result.is_err() && assert_same_file(&tmp, &out).is_ok() {
        let _ = fs::remove_file(&tmp);
    }
    result.map(|()| destination.to_owned())
}

pub fn chunk_len(manifest: &MediaManifest, index: u64) -> u64 {
    let start = index.saturating_mul(manifest.chunk_size);
    let remaining = manifest.file_size.saturating_sub(start);
    remaining.min(manifest.chunk_size)
}

#[cfg(test)]
mod fault_tests;

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use uuid::Uuid;

    use crate::media::manifest::MediaManifest;

    use super::SparseCache;

    #[test]
    fn sparse_cache_writes_reads_and_resumes() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        fs::create_dir_all(&root).expect("temp");
        let manifest = manifest();
        let mut cache = SparseCache::open(&root, manifest.clone()).expect("open");

        cache.write_chunk(1, b"bbbb").expect("write");
        assert_eq!(cache.bytes_available(), 4);
        assert_eq!(
            cache.read_range(4, 4).expect("range"),
            Some(b"bbbb".to_vec())
        );
        assert_eq!(cache.read_range(0, 8).expect("range"), None);

        drop(cache);
        let resumed = SparseCache::open(&root, manifest).expect("resume");
        assert!(resumed.chunk_map().is_available(1));
        assert_eq!(resumed.missing_chunks(), vec![0, 2]);
        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn every_written_chunk_is_durable_for_a_reopened_cache() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        fs::create_dir_all(&root).expect("temp");
        let manifest = manifest();
        {
            let mut cache = SparseCache::open(&root, manifest.clone()).expect("open");
            // Several writes inside one burst must all be visible to a second
            // cache instance opened on the same directory (the reconnect path
            // compares the two byte totals).
            cache.write_chunk(0, b"aaaa").expect("write 0");
            assert_eq!(cache.bytes_available(), 4);
            cache.write_chunk(1, b"bbbb").expect("write 1");
            cache.write_chunk(2, b"cccc").expect("write 2");
            assert_eq!(cache.bytes_available(), 12);
            // Rewriting an available chunk must not inflate the O(1) total.
            cache.write_chunk(0, b"aaaa").expect("rewrite 0");
            assert_eq!(cache.bytes_available(), 12);
            drop(cache);
            let reopened = SparseCache::open(&root, manifest.clone()).expect("reopen");
            assert_eq!(reopened.bytes_available(), 12);
        }
        let resumed = SparseCache::open(&root, manifest).expect("resume");
        assert!(resumed.chunk_map().complete());
        assert_eq!(resumed.bytes_available(), 12);
        fs::remove_dir_all(&root).expect("cleanup");
    }

    fn manifest() -> MediaManifest {
        MediaManifest {
            media_id: "local-test".to_string(),
            filename: "movie.bin".to_string(),
            file_size: 12,
            container: None,
            full_hash: "hash".to_string(),
            quick_fingerprint: crate::media::manifest::QuickFingerprint {
                file_size: 12,
                first_hash: "first".to_string(),
                last_hash: "last".to_string(),
            },
            chunk_size: 4,
            chunk_count: 3,
        }
    }

    #[test]
    fn does_not_use_remote_paths() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        let manifest = manifest();
        let cache = SparseCache::open(&root, manifest).expect("open");
        assert!(cache.root.starts_with(Path::new(&root)));
        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn contiguous_bytes_ignore_unrelated_sparse_progress() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        let manifest = manifest();
        let mut cache = SparseCache::open(&root, manifest).expect("open");
        cache.write_chunk(1, b"bbbb").expect("write");
        cache.write_chunk(2, b"cccc").expect("write");
        assert_eq!(cache.bytes_available(), 8);
        assert_eq!(cache.contiguous_bytes_from(0), 0);
        assert_eq!(cache.contiguous_bytes_from(4), 8);
        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn contiguous_bytes_report_healthy_headroom_before_full_download() {
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        let manifest = manifest();
        let mut cache = SparseCache::open(&root, manifest).expect("open");
        cache.write_chunk(0, b"aaaa").expect("write");
        cache.write_chunk(1, b"bbbb").expect("write");
        // The file is only partially downloaded (8/12 bytes), yet the playhead
        // at byte 0 has a healthy contiguous run ahead of it.
        assert_eq!(cache.bytes_available(), 8);
        assert_eq!(cache.contiguous_bytes_from(0), 8);
        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn reads_across_the_four_gibibyte_boundary() {
        // Files larger than 4 GiB are an explicit M2A requirement: the byte
        // offset must stay u64 everywhere (no u32 truncation at seek time).
        const CHUNK: usize = crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES as usize;
        let five_gib = 5 * 1024 * 1024 * 1024u64;
        let manifest = MediaManifest {
            media_id: "large".to_string(),
            filename: "big.mkv".to_string(),
            file_size: five_gib,
            container: None,
            full_hash: "hash".to_string(),
            quick_fingerprint: crate::media::manifest::QuickFingerprint {
                file_size: five_gib,
                first_hash: "first".to_string(),
                last_hash: "last".to_string(),
            },
            chunk_size: CHUNK as u64,
            chunk_count: five_gib / CHUNK as u64,
        };
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        let mut cache = SparseCache::open(&root, manifest).expect("open");

        // Chunk 4095 ends exactly at 4 GiB; chunk 4096 starts there. The
        // data file is sparse, so this allocates only the two written chunks.
        let boundary_chunk = (4 * 1024 * 1024 * 1024u64) / CHUNK as u64;
        cache
            .write_chunk(boundary_chunk - 1, &vec![0xAB; CHUNK])
            .expect("chunk before 4 GiB");
        cache
            .write_chunk(boundary_chunk, &vec![0xCD; CHUNK])
            .expect("chunk after 4 GiB");

        let bytes = cache
            .read_range(4 * 1024 * 1024 * 1024 - 10, 20)
            .expect("read")
            .expect("range available");
        assert_eq!(&bytes[..10], &[0xAB; 10]);
        assert_eq!(&bytes[10..], &[0xCD; 10]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let m = fs::metadata(cache.data_path()).unwrap();
            let physical = m.blocks() * 512;
            assert!(
                physical < 16 * 1024 * 1024,
                "fixture must remain genuinely sparse"
            );
            eprintln!(
                "M36B sparse logical={} allocated={} written={}",
                m.len(),
                physical,
                cache.bytes_available()
            );
        }

        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn a_refused_chunk_write_leaves_the_cache_resumable() {
        // A full disk makes write_all fail with ENOSPC; a read-only data file
        // is the portable way to fail the same call. The chunk must not be
        // claimed, or a resumed transfer would serve zeros from a hole.
        let root = std::env::temp_dir().join(Uuid::now_v7().to_string());
        let manifest = manifest();
        let mut cache = SparseCache::open(&root, manifest.clone()).expect("open");
        let data = cache.data_path();
        let writable = fs::metadata(&data).expect("stat").permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&data, read_only).expect("read-only");

        assert!(cache.write_chunk(0, b"aaaa").is_err());
        assert_eq!(cache.bytes_available(), 0);
        assert!(!cache.chunk_map().is_available(0));

        drop(cache);
        fs::set_permissions(&data, writable).expect("restore");

        let mut resumed = SparseCache::open(&root, manifest).expect("reopen");
        assert_eq!(resumed.bytes_available(), 0);
        assert_eq!(resumed.missing_chunks(), vec![0, 1, 2]);
        resumed
            .write_chunk(0, b"aaaa")
            .expect("write after recovery");
        assert_eq!(resumed.bytes_available(), 4);
        fs::remove_dir_all(&root).expect("cleanup");
    }
}
