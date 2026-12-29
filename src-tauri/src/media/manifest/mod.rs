use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};

pub const DEFAULT_CHUNK_SIZE_BYTES: u64 = 1_048_576;
pub const FINGERPRINT_EDGE_BYTES: u64 = 4 * 1_048_576;
// Shared with the cache geometry cap: at most 4 TiB at 1 MiB per block.
pub(crate) const MAX_MEDIA_CHUNKS: u64 = 1 << 22;

/// True when `media_id` is safe to use as a single path component.
///
/// A media id names a directory inside Movie Party's cache, so it must be one
/// ordinary component: non-empty, not the current-directory entry, and free of
/// `..` and of either separator. Extracted from the guest-side manifest check
/// so the retention IPC paths enforce exactly the same contract instead of
/// re-deriving it (F45).
///
/// `"."` is rejected explicitly: `contains("..")` does not catch it, and
/// `root.join(".")` resolves to the cache root itself, so a bare `.` would
/// name the whole cache rather than an entry inside it. (The cache path check
/// also rejects it — this keeps the rule honest on its own.)
pub fn is_safe_media_id(media_id: &str) -> bool {
    !media_id.is_empty()
        && media_id != "."
        && !media_id.contains("..")
        && !media_id.contains(['/', '\\'])
}

/// True when `filename` is safe to keep as metadata. Same rule as a media id;
/// the filename is never used as a path by Movie Party.
pub fn is_safe_media_filename(filename: &str) -> bool {
    !filename.is_empty()
        && filename != "."
        && !filename.contains("..")
        && !filename.contains(['/', '\\'])
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickFingerprint {
    pub file_size: u64,
    pub first_hash: String,
    pub last_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaManifest {
    pub media_id: String,
    pub filename: String,
    pub file_size: u64,
    pub container: Option<String>,
    pub full_hash: String,
    pub quick_fingerprint: QuickFingerprint,
    pub chunk_size: u64,
    pub chunk_count: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("MP-MEDIA-001 media file could not be read: {0}")]
    Io(#[from] std::io::Error),
    #[error("MP-MEDIA-001 media path has no filename")]
    MissingFilename,
    #[error("MP-MEDIA-002 media manifest is invalid: {0}")]
    InvalidManifest(&'static str),
}

impl MediaManifest {
    /// Validate a manifest received from a peer before it is allowed to name
    /// any local cache resources. The filename remains metadata only, but it
    /// must never be a path supplied by the remote host.
    pub fn validate_for_guest(&self) -> Result<(), ManifestError> {
        if !is_safe_media_id(&self.media_id) {
            return Err(ManifestError::InvalidManifest("unsafe media id"));
        }
        if !is_safe_media_filename(&self.filename) {
            return Err(ManifestError::InvalidManifest("unsafe filename"));
        }
        if self.file_size == 0 || self.chunk_size != DEFAULT_CHUNK_SIZE_BYTES {
            return Err(ManifestError::InvalidManifest(
                "invalid media size or chunk size",
            ));
        }
        if self.chunk_count != self.file_size.div_ceil(self.chunk_size) {
            return Err(ManifestError::InvalidManifest("inconsistent chunk count"));
        }
        if self.quick_fingerprint.file_size != self.file_size {
            return Err(ManifestError::InvalidManifest(
                "inconsistent fingerprint size",
            ));
        }
        Ok(())
    }
}

pub fn build_manifest(path: &Path) -> Result<MediaManifest, ManifestError> {
    let filename = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or(ManifestError::MissingFilename)?
        .to_string();
    let quick_fingerprint = quick_fingerprint(path)?;
    let full_hash = full_hash(path)?;
    let file_size = quick_fingerprint.file_size;
    let chunk_count = file_size.div_ceil(DEFAULT_CHUNK_SIZE_BYTES);
    let media_id = media_id(file_size, &full_hash);

    Ok(MediaManifest {
        media_id,
        filename,
        file_size,
        container: path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase),
        full_hash,
        quick_fingerprint,
        chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
        chunk_count,
    })
}

// Private host snapshot for authorized chunk serving. Full, edge and block
// hashes cover the same single opened file, in one bounded streaming pass.
// The private block list is not part of the existing wire MediaManifest.
pub(crate) fn build_bound_manifest(
    path: &Path,
    file: &mut File,
    file_size: u64,
) -> Result<(MediaManifest, Vec<blake3::Hash>), ManifestError> {
    let filename = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or(ManifestError::MissingFilename)?
        .to_string();
    let chunk_count = file_size.div_ceil(DEFAULT_CHUNK_SIZE_BYTES);
    if chunk_count == 0 || chunk_count > MAX_MEDIA_CHUNKS {
        return Err(ManifestError::InvalidManifest(
            "invalid served media geometry",
        ));
    }
    let capacity = usize::try_from(chunk_count)
        .map_err(|_| ManifestError::InvalidManifest("invalid served chunk count"))?;
    let mut block_hashes = Vec::new();
    block_hashes
        .try_reserve_exact(capacity)
        .map_err(|_| std::io::Error::other("host movie chunk identity allocation failed"))?;
    let mut buffer = vec![0u8; DEFAULT_CHUNK_SIZE_BYTES as usize];
    let mut full = blake3::Hasher::new();
    let mut first = blake3::Hasher::new();
    let mut last = blake3::Hasher::new();
    let edge_len = file_size.min(FINGERPRINT_EDGE_BYTES);
    let last_start = file_size - edge_len;
    let mut offset = 0u64;
    file.seek(SeekFrom::Start(0))?;
    while offset < file_size {
        let n = DEFAULT_CHUNK_SIZE_BYTES.min(file_size - offset) as usize;
        let bytes = &mut buffer[..n];
        file.read_exact(bytes)?;
        full.update(bytes);
        block_hashes.push(blake3::hash(bytes));
        if offset < edge_len {
            let remaining = (edge_len - offset).min(n as u64) as usize;
            first.update(&bytes[..remaining]);
        }
        let end = offset + n as u64;
        if end > last_start {
            let start = last_start.saturating_sub(offset) as usize;
            last.update(&bytes[start..]);
        }
        offset = end;
    }
    if file.read(&mut [0u8; 1])? != 0 {
        return Err(ManifestError::InvalidManifest(
            "served media grew while hashing",
        ));
    }
    debug_assert_eq!(block_hashes.len(), capacity);
    let full_hash = URL_SAFE_NO_PAD.encode(full.finalize().as_bytes());
    let quick_fingerprint = QuickFingerprint {
        file_size,
        first_hash: URL_SAFE_NO_PAD.encode(first.finalize().as_bytes()),
        last_hash: URL_SAFE_NO_PAD.encode(last.finalize().as_bytes()),
    };
    Ok((
        MediaManifest {
            media_id: media_id(file_size, &full_hash),
            filename,
            file_size,
            container: path
                .extension()
                .and_then(|value| value.to_str())
                .map(str::to_ascii_lowercase),
            full_hash,
            quick_fingerprint,
            chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
            chunk_count,
        },
        block_hashes,
    ))
}

pub fn quick_fingerprint(path: &Path) -> Result<QuickFingerprint, ManifestError> {
    let mut file = File::open(path)?;
    let file_size = file.metadata()?.len();
    let first_len = file_size.min(FINGERPRINT_EDGE_BYTES) as usize;
    let mut first = vec![0; first_len];
    file.read_exact(&mut first)?;

    let last_len = file_size.min(FINGERPRINT_EDGE_BYTES) as usize;
    let mut last = vec![0; last_len];
    if last_len > 0 {
        file.seek(SeekFrom::Start(file_size.saturating_sub(last_len as u64)))?;
        file.read_exact(&mut last)?;
    }

    Ok(QuickFingerprint {
        file_size,
        first_hash: blake3_base64(&first),
        last_hash: blake3_base64(&last),
    })
}

pub fn full_hash(path: &Path) -> Result<String, ManifestError> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0_u8; 64 * 1024];

    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    Ok(URL_SAFE_NO_PAD.encode(hasher.finalize().as_bytes()))
}

pub fn definitely_identical(left: &MediaManifest, right: &MediaManifest) -> bool {
    left.file_size == right.file_size && left.full_hash == right.full_hash
}

fn media_id(file_size: u64, full_hash: &str) -> String {
    let hash_prefix = full_hash.get(..16).unwrap_or(full_hash);
    format!("local-{file_size}-{hash_prefix}")
}

fn blake3_base64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(blake3::hash(bytes).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::{is_safe_media_filename, is_safe_media_id};
    use std::{
        fs::{self, File},
        io::Write,
    };

    use uuid::Uuid;

    use super::{
        build_manifest, definitely_identical, MediaManifest, QuickFingerprint,
        DEFAULT_CHUNK_SIZE_BYTES,
    };

    #[test]
    fn private_bound_snapshot_matches_wire_manifest_and_exact_fixed_blocks() {
        let dir = std::env::temp_dir().join(Uuid::now_v7().to_string());
        fs::create_dir(&dir).expect("temp dir");
        let path = dir.join("movie.mkv");
        // Include a short file, overlapping edge fingerprints and a partial
        // last 1MiB block beyond both 4MiB edges.
        for size in [27usize, 5 * 1_048_576 + 17, 9 * 1_048_576 + 123] {
            let bytes: Vec<u8> = (0..size)
                .map(|i| (i.wrapping_mul(31) % 251) as u8)
                .collect();
            fs::write(&path, &bytes).unwrap();
            let mut opened = File::open(&path).unwrap();
            let (wire, digests) = super::build_bound_manifest(&path, &mut opened, size as u64)
                .expect("bounded manifest");
            assert_eq!(wire, build_manifest(&path).unwrap());
            assert_eq!(
                digests,
                bytes
                    .chunks(DEFAULT_CHUNK_SIZE_BYTES as usize)
                    .map(blake3::hash)
                    .collect::<Vec<_>>()
            );
        }
        let mut opened = File::open(&path).unwrap();
        assert!(super::build_bound_manifest(&path, &mut opened, 0).is_err());
        assert!(super::build_bound_manifest(
            &path,
            &mut opened,
            (super::MAX_MEDIA_CHUNKS + 1) * DEFAULT_CHUNK_SIZE_BYTES,
        )
        .is_err());
        // A stale admitted size must not silently accept extra/truncated data.
        let actual = opened.metadata().unwrap().len();
        assert!(super::build_bound_manifest(&path, &mut opened, actual - 1).is_err());
        assert!(super::build_bound_manifest(&path, &mut opened, actual + 1).is_err());
        drop(opened);
        fs::remove_file(&path).unwrap();
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn detects_identical_and_different_files() {
        let dir = std::env::temp_dir().join(Uuid::now_v7().to_string());
        fs::create_dir_all(&dir).expect("temp dir");
        let a = dir.join("movie-a.mkv");
        let b = dir.join("movie-b.mkv");
        let c = dir.join("movie-c.mkv");
        write_file(&a, b"same bytes");
        write_file(&b, b"same bytes");
        write_file(&c, b"different bytes");

        let manifest_a = build_manifest(&a).expect("a");
        let manifest_b = build_manifest(&b).expect("b");
        let manifest_c = build_manifest(&c).expect("c");

        assert!(definitely_identical(&manifest_a, &manifest_b));
        assert!(!definitely_identical(&manifest_a, &manifest_c));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn rejects_remote_path_like_manifest_metadata() {
        let mut manifest = MediaManifest {
            media_id: "local-12-safe".to_string(),
            filename: "movie.mkv".to_string(),
            file_size: DEFAULT_CHUNK_SIZE_BYTES,
            container: Some("mkv".to_string()),
            full_hash: "hash".to_string(),
            quick_fingerprint: QuickFingerprint {
                file_size: DEFAULT_CHUNK_SIZE_BYTES,
                first_hash: "first".to_string(),
                last_hash: "last".to_string(),
            },
            chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
            chunk_count: 1,
        };
        assert!(manifest.validate_for_guest().is_ok());
        manifest.filename = "../host-file.mkv".to_string();
        assert!(manifest.validate_for_guest().is_err());
    }

    fn write_file(path: &std::path::Path, bytes: &[u8]) {
        let mut file = File::create(path).expect("create");
        file.write_all(bytes).expect("write");
    }

    /// F45: the shared path-component rule the cache and retention paths use.
    #[test]
    fn media_id_rule_refuses_separators_and_parent_segments() {
        for hostile in [
            "",
            ".",
            "..",
            "../..",
            "../../tmp/test",
            "a/../../etc",
            "/etc/passwd",
            "a\\..\\b",
            "a/b",
            "a\\b",
            "..hidden",
        ] {
            assert!(
                !is_safe_media_id(hostile),
                "{hostile:?} must not be a usable media id"
            );
        }

        for valid in [
            "media-abc123",
            "0123456789abcdef",
            "a",
            "with space",
            "dash-and_underscore",
        ] {
            assert!(
                is_safe_media_id(valid),
                "{valid:?} must be a usable media id"
            );
        }
    }

    #[test]
    fn filename_rule_refuses_separators_and_parent_segments() {
        for hostile in ["", ".", "..", "a/b", "a\\b", "../../etc/passwd"] {
            assert!(
                !is_safe_media_filename(hostile),
                "{hostile:?} must be refused"
            );
        }
        for valid in ["Dune.mkv", "Movie (2024).mp4", "a"] {
            assert!(is_safe_media_filename(valid), "{valid:?} must be accepted");
        }
    }
}
