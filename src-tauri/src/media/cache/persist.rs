//! On-disk format v2. The checksum sidecar is only evidence for a chunk that
//! passed the transport validator; bytes are independently checked before use.
use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

pub(super) const HEADER: &str = "cache-manifest-v2.json";
pub(super) const SUMS: &str = "chunk-digests-v2.bin";
const LEASE: &str = ".cache-writer.lock";
const MAX_CHUNKS: u64 = crate::media::manifest::MAX_MEDIA_CHUNKS; // 4 TiB at 1 MiB
pub(super) fn plain(path: &Path) -> std::io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(m)),
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "cache component is not a regular file",
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
fn fsync_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}
fn atomic_bytes(root: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = root.join(format!(".{}.new", name));
    // Owner lease serializes recovery and a prior interrupted temp is inert.
    plain(&tmp)?;
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, root.join(name))?;
    fsync_dir(root)
}
pub(super) fn slot(root: &Path, name: &str, offset: u64, bytes: &[u8]) -> std::io::Result<()> {
    let path = root.join(name);
    plain(&path)?;
    let mut f = OpenOptions::new().write(true).open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    f.write_all(bytes)?;
    f.sync_data()
}
fn bounded(path: &Path, n: usize) -> std::io::Result<Vec<u8>> {
    let Some(m) = plain(path)? else {
        return Ok(Vec::new());
    };
    if m.len() > n as u64 {
        return Ok(Vec::new());
    }
    let mut bytes = Vec::with_capacity(m.len() as usize);
    File::open(path)?.take(n as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}
pub(super) fn acquire(root: &Path) -> Result<File, CacheError> {
    let path = root.join(LEASE);
    plain(&path)?;
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    f.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => CacheError::InUse,
        std::fs::TryLockError::Error(e) => CacheError::Io(e),
    })?;
    Ok(f)
}
pub(crate) fn assert_same_file(path: &Path, owned: &File) -> std::io::Result<()> {
    let changed = || {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Storage was removed or replaced; reopen the movie and retry.",
        )
    };
    let active = plain(path)?.ok_or_else(changed)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mine = owned.metadata()?;
        if (mine.dev(), mine.ino()) != (active.dev(), active.ino()) {
            return Err(changed());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
        };
        fn identity(file: &File) -> std::io::Result<(u64, [u8; 16])> {
            let mut info = std::mem::MaybeUninit::<FILE_ID_INFO>::zeroed();
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FileIdInfo,
                    info.as_mut_ptr().cast(),
                    std::mem::size_of::<FILE_ID_INFO>() as u32,
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let info = unsafe { info.assume_init() };
            Ok((info.VolumeSerialNumber, info.FileId.Identifier))
        }
        let _ = active;
        let current = File::open(path)?;
        if identity(owned)? != identity(&current)? {
            return Err(changed());
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (active, owned);
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Storage identity is not supported on this platform.",
        ));
    }
    Ok(())
}
fn validate_registration(root: &Path, id: &str, size: u64, hash: &str) -> Result<(), CacheError> {
    if !fs::symlink_metadata(root)?.is_dir()
        || root.file_name().and_then(|n| n.to_str()) != Some(id)
        || plain(&root.join(LEASE))?.is_none()
    {
        return Err(CacheError::Geometry);
    }
    let bytes = bounded(&root.join(HEADER), 16 * 1024)?;
    let (kind, version, media_id, file_size, chunk_size, chunk_count, full_hash, quick): (
        String,
        u64,
        String,
        u64,
        u64,
        u64,
        String,
        crate::media::manifest::QuickFingerprint,
    ) = serde_json::from_slice(&bytes).map_err(|_| CacheError::Geometry)?;
    if kind != "MoviePartySparse"
        || version != 2
        || media_id != id
        || file_size != size
        || full_hash != hash
        || chunk_size == 0
        || chunk_size > crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES
        || chunk_count > MAX_CHUNKS
        || chunk_count != file_size.div_ceil(chunk_size)
        || quick.file_size != size
    {
        return Err(CacheError::Geometry);
    }
    Ok(())
}

/// Registration is read-only until an existing owned lease is located. A
/// replacement volume cannot acquire authority merely from a cache pathname.
pub(super) fn registered_lease(
    root: &Path,
    id: &str,
    size: u64,
    hash: &str,
) -> Result<File, CacheError> {
    validate_registration(root, id, size, hash)?;
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join(LEASE))?;
    f.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => CacheError::InUse,
        std::fs::TryLockError::Error(e) => CacheError::Io(e),
    })?;
    assert_owner(root, &f)?;
    validate_registration(root, id, size, hash)?;
    Ok(f)
}
pub(super) fn remove_registered(
    root: &Path,
    id: &str,
    size: u64,
    hash: &str,
) -> Result<(), CacheError> {
    let lease = registered_lease(root, id, size, hash)?;
    // Verify the complete direct-child inventory before deleting anything.
    // No recursive removal of foreign contents, symlinks or unknown files.
    let mut owned = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(CacheError::Geometry);
        }
        let name = entry.file_name();
        if !matches!(
            name.to_str(),
            Some(
                CACHE_DATA_FILE
                    | CACHE_CHUNK_MAP_FILE
                    | HEADER
                    | SUMS
                    | LEASE
                    | ".cache-manifest-v2.json.new"
                    | ".chunk-map.bin.new"
                    | ".legacy-digests-v2.new"
                    | ".legacy-edge-digests-v2.new"
            )
        ) {
            return Err(CacheError::Geometry);
        }
        if name != LEASE {
            owned.push(entry.path());
        }
    }
    assert_owner(root, &lease)?;
    owned.sort_by_key(|path| path.file_name().is_some_and(|name| name == HEADER));
    for path in owned {
        assert_owner(root, &lease)?;
        plain(&path)?;
        fs::remove_file(path)?;
    }
    assert_owner(root, &lease)?;
    fs::remove_file(root.join(LEASE))?;
    fs::remove_dir(root)?;
    if let Some(parent) = root.parent() {
        fsync_dir(parent)?;
    }
    Ok(())
}
pub(super) fn assert_owner(root: &Path, lease: &File) -> std::io::Result<()> {
    assert_same_file(&root.join(LEASE), lease)
}
fn geometry(m: &MediaManifest) -> bool {
    crate::media::manifest::is_safe_media_id(&m.media_id)
        && m.file_size > 0
        && m.chunk_size > 0
        && m.chunk_size <= crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES
        && m.chunk_count <= MAX_CHUNKS
        && m.chunk_count == m.file_size.div_ceil(m.chunk_size)
        && m.quick_fingerprint.file_size == m.file_size
}
pub(super) fn open(
    parent: &Path,
    m: &MediaManifest,
) -> Result<(PathBuf, File, ChunkMap), CacheError> {
    if !geometry(m) {
        return Err(CacheError::Geometry);
    }
    let root = parent.join(&m.media_id);
    fs::create_dir_all(&root)?;
    if !fs::symlink_metadata(&root)?.is_dir() {
        return Err(CacheError::Geometry);
    }
    let lease = acquire(&root)?;
    let expected = serde_json::to_vec(&(
        "MoviePartySparse",
        2,
        &m.media_id,
        m.file_size,
        m.chunk_size,
        m.chunk_count,
        &m.full_hash,
        &m.quick_fingerprint,
    ))
    .map_err(std::io::Error::other)?;
    let header_path = root.join(HEADER);
    let data = root.join(CACHE_DATA_FILE);
    let map = root.join(CACHE_CHUNK_MAP_FILE);
    let sums = root.join(SUMS);
    let original = plain(&data)?.map_or(0, |f| f.len());
    let had_header = plain(&header_path)?.is_some();
    let bound = bounded(&header_path, expected.len())? == expected;
    let digest_extent = plain(&sums)?.map_or(0, |f| f.len());
    let file_map = bounded(&map, m.chunk_count as usize)?;
    let mut normalized = vec![0u8; m.chunk_count as usize];
    if bound {
        for (i, &v) in file_map.iter().enumerate() {
            let i = i as u64;
            if v == 1
                && i * m.chunk_size + chunk_len(m, i) <= original
                && (i + 1) * 32 <= digest_extent
            {
                normalized[i as usize] = 1;
            }
        }
    } else if !had_header
        && original == m.file_size
        && file_map.len() == normalized.len()
        && file_map.iter().all(|&b| b == 1)
    {
        // Only a complete legacy cache can be authenticated without a trusted per-chunk map.
        // One streaming pass migrates a genuine full legacy file; later opens are metadata-only.
        let mut file = File::open(&data)?;
        let mut full = blake3::Hasher::new();
        let mut buf = vec![0; m.chunk_size as usize];
        let tmp = root.join(".legacy-digests-v2.new");
        plain(&tmp)?;
        let mut digest_file = std::io::BufWriter::new(
            OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp)?,
        );
        for i in 0..m.chunk_count {
            let b = &mut buf[..chunk_len(m, i) as usize];
            file.read_exact(b)?;
            full.update(b);
            digest_file.write_all(blake3::hash(b).as_bytes())?;
        }
        digest_file.flush()?;
        digest_file.get_ref().sync_all()?;
        drop(digest_file);
        if URL_SAFE_NO_PAD.encode(full.finalize().as_bytes()) == m.full_hash {
            fs::rename(tmp, &sums)?;
            fsync_dir(&root)?;
            normalized.fill(1);
        } else {
            fs::remove_file(tmp)?;
        }
    }
    // A partial v1 map is not a proof, but the expected manifest separately
    // authenticates both edges. Salvage only whole chunks covered by an
    // intact, matching edge; an unaligned boundary chunk still must refill.
    if !had_header && original > 0 && !file_map.is_empty() && !normalized.contains(&1) {
        let edge = m
            .file_size
            .min(crate::media::manifest::FINGERPRINT_EDGE_BYTES);
        let mut src = File::open(&data)?;
        let mut buf = vec![0; edge as usize];
        let mut migrated = false;
        let tmp = root.join(".legacy-edge-digests-v2.new");
        plain(&tmp)?;
        let mut digest = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        for (start, expected_hash) in [
            (0, &m.quick_fingerprint.first_hash),
            (m.file_size - edge, &m.quick_fingerprint.last_hash),
        ] {
            let end = start + edge;
            if end > original {
                continue;
            }
            let first = start / m.chunk_size;
            let last = (end - 1) / m.chunk_size;
            if !(first..=last).all(|i| file_map.get(i as usize) == Some(&1)) {
                continue;
            }
            src.seek(SeekFrom::Start(start))?;
            src.read_exact(&mut buf)?;
            if URL_SAFE_NO_PAD.encode(blake3::hash(&buf).as_bytes()) != *expected_hash {
                continue;
            }
            for i in first..=last {
                let off = i * m.chunk_size;
                let n = chunk_len(m, i);
                if off < start || off + n > end {
                    continue;
                }
                let off = (off - start) as usize;
                digest.seek(SeekFrom::Start(i * 32))?;
                digest.write_all(blake3::hash(&buf[off..off + n as usize]).as_bytes())?;
                normalized[i as usize] = 1;
                migrated = true;
            }
        }
        if migrated {
            digest.sync_all()?;
            drop(digest);
            fs::rename(&tmp, &sums)?;
            fsync_dir(&root)?;
        } else {
            drop(digest);
            fs::remove_file(tmp)?;
        }
    }
    // Revoke obsolete claims *before* recreating/expanding data. If we crash now, the
    // previous header cannot revive lost bytes.
    if file_map != normalized || !bound {
        atomic_bytes(&root, CACHE_CHUNK_MAP_FILE, &normalized)?;
    }
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&data)?;
    if original != m.file_size {
        f.set_len(m.file_size)?;
        f.sync_data()?;
    }
    let d = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&sums)?;
    if d.metadata()?.len() != m.chunk_count * 32 {
        d.set_len(m.chunk_count * 32)?;
        d.sync_data()?;
    }
    if !bound {
        atomic_bytes(&root, HEADER, &expected)?;
    } else if original != m.file_size {
        fsync_dir(&root)?;
    }
    Ok((root, lease, ChunkMap::from_bytes(normalized)))
}
pub(super) fn publish_no_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let from = CString::new(src.as_os_str().as_bytes())?;
        let to = CString::new(dst.as_os_str().as_bytes())?;
        #[cfg(target_os = "macos")]
        let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
        #[cfg(target_os = "linux")]
        let rc = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(old: *const u16, new: *const u16, flags: u32) -> i32;
        }
        let from: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 8) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "atomic cache promotion unavailable",
        ));
    }
    Ok(())
}
pub(super) fn sync_parent(root: &Path) -> std::io::Result<()> {
    fsync_dir(root)
}
