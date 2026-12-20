use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use crate::media::manifest::MediaManifest;

pub const CACHE_METADATA_FILE: &str = "metadata.cbor";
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

    fn to_bytes(&self) -> Vec<u8> {
        self.chunks
            .iter()
            .map(|available| u8::from(*available))
            .collect()
    }

    fn from_bytes(bytes: Vec<u8>) -> Self {
        Self {
            chunks: bytes.into_iter().map(|value| value != 0).collect(),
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
    /// A write changed the in-memory map since the last full rewrite.
    map_dirty: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("MP-MEDIA-002 chunk index out of range")]
    ChunkOutOfRange,
    #[error("MP-MEDIA-002 chunk length is invalid")]
    InvalidChunkLength,
    #[error("MP-MEDIA-002 cache IO failed: {0}")]
    Io(#[from] std::io::Error),
}

impl SparseCache {
    pub fn open(root: impl AsRef<Path>, manifest: MediaManifest) -> Result<Self, CacheError> {
        let root = root.as_ref().join(&manifest.media_id);
        fs::create_dir_all(&root)?;
        let data_path = root.join(CACHE_DATA_FILE);
        let data = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .open(&data_path)?;
        data.set_len(manifest.file_size)?;

        let chunk_map = match read_chunk_map(&root) {
            Ok(map) if map.chunks.len() == manifest.chunk_count as usize => map,
            _ => {
                // A full-length zero map lets each write persist one byte at
                // its own offset instead of rewriting the whole bitmap.
                fs::write(
                    root.join(CACHE_CHUNK_MAP_FILE),
                    vec![0u8; manifest.chunk_count as usize],
                )?;
                ChunkMap::new(manifest.chunk_count)
            }
        };
        let available_bytes = chunk_map.bytes_available(&manifest);

        Ok(Self {
            root,
            manifest,
            chunk_map,
            available_bytes,
            map_dirty: false,
        })
    }

    /// Publish a new staged cache to its permanent media slot. Reserve that
    /// slot exclusively; never replace cache files another owner created.
    /// The caller holds the cache mutex throughout this same-volume move.
    pub(crate) fn publish_to(&mut self, permanent_root: &Path) -> Result<(), CacheError> {
        let target = permanent_root.join(&self.manifest.media_id);
        fs::create_dir(&target)?;
        let mut moved_data = false;
        let result = (|| {
            fs::rename(
                self.root.join(CACHE_DATA_FILE),
                target.join(CACHE_DATA_FILE),
            )?;
            moved_data = true;
            fs::rename(
                self.root.join(CACHE_CHUNK_MAP_FILE),
                target.join(CACHE_CHUNK_MAP_FILE),
            )
        })();
        if let Err(error) = result {
            if moved_data {
                let _ = fs::rename(
                    target.join(CACHE_DATA_FILE),
                    self.root.join(CACHE_DATA_FILE),
                );
            }
            let _ = fs::remove_dir(&target);
            return Err(error.into());
        }
        self.root = target;
        Ok(())
    }

    pub fn write_chunk(&mut self, index: u64, bytes: &[u8]) -> Result<(), CacheError> {
        if index >= self.manifest.chunk_count {
            return Err(CacheError::ChunkOutOfRange);
        }

        let expected = chunk_len(&self.manifest, index);
        if bytes.len() as u64 != expected {
            return Err(CacheError::InvalidChunkLength);
        }

        let mut data = OpenOptions::new()
            .write(true)
            .open(self.root.join(CACHE_DATA_FILE))?;
        data.seek(SeekFrom::Start(index * self.manifest.chunk_size))?;
        data.write_all(bytes)?;
        if self.chunk_map.mark_available(index)? {
            self.available_bytes += expected;
            self.persist_chunk_index(index)?;
            self.map_dirty = true;
        }
        Ok(())
    }

    pub fn read_range(&self, start: u64, len: u64) -> Result<Option<Vec<u8>>, CacheError> {
        if len == 0 {
            return Ok(Some(Vec::new()));
        }

        let end = start.saturating_add(len).min(self.manifest.file_size);
        let first_chunk = start / self.manifest.chunk_size;
        let last_chunk = (end - 1) / self.manifest.chunk_size;
        for index in first_chunk..=last_chunk {
            if !self.chunk_map.is_available(index) {
                return Ok(None);
            }
        }

        let mut data = File::open(self.root.join(CACHE_DATA_FILE))?;
        data.seek(SeekFrom::Start(start))?;
        let mut bytes = vec![0; (end - start) as usize];
        data.read_exact(&mut bytes)?;
        Ok(Some(bytes))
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

    fn persist_chunk_map(&self) -> Result<(), CacheError> {
        fs::write(
            self.root.join(CACHE_CHUNK_MAP_FILE),
            self.chunk_map.to_bytes(),
        )?;
        Ok(())
    }
    /// Write the one byte this chunk owns, so the on-disk map matches the
    /// in-memory map after every chunk without rewriting the whole bitmap.
    fn persist_chunk_index(&self, index: u64) -> Result<(), CacheError> {
        let mut map = OpenOptions::new()
            .write(true)
            .open(self.root.join(CACHE_CHUNK_MAP_FILE))?;
        map.seek(SeekFrom::Start(index))?;
        map.write_all(&[1])?;
        Ok(())
    }
}

impl Drop for SparseCache {
    /// Rewrite the map once when the cache goes away, so a torn or short byte
    /// write cannot leave a resume point that claims unwritten data.
    fn drop(&mut self) {
        if self.map_dirty {
            let _ = self.persist_chunk_map();
        }
    }
}

pub fn chunk_len(manifest: &MediaManifest, index: u64) -> u64 {
    let start = index.saturating_mul(manifest.chunk_size);
    let remaining = manifest.file_size.saturating_sub(start);
    remaining.min(manifest.chunk_size)
}

fn read_chunk_map(root: &Path) -> Result<ChunkMap, CacheError> {
    let bytes = fs::read(root.join(CACHE_CHUNK_MAP_FILE))?;
    Ok(ChunkMap::from_bytes(bytes))
}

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
