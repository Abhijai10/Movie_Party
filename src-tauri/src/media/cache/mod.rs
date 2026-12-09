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

    pub fn mark_available(&mut self, index: u64) -> Result<(), CacheError> {
        let chunk = self
            .chunks
            .get_mut(index as usize)
            .ok_or(CacheError::ChunkOutOfRange)?;
        *chunk = true;
        Ok(())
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
            _ => ChunkMap::new(manifest.chunk_count),
        };

        Ok(Self {
            root,
            manifest,
            chunk_map,
        })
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
        self.chunk_map.mark_available(index)?;
        self.persist_chunk_map()?;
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
        self.chunk_map.bytes_available(&self.manifest)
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
}
