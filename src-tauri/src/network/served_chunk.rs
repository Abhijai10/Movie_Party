//! Serve one finite block only if the opened/path identity and private
//! content digest still match the admitted manifest authority.
use super::file_stamp::FileStamp;
use base64::Engine as _;

pub(super) fn read_bound_chunk(
    path: &std::path::Path,
    chunk_index: u64,
    expected: Option<(&FileStamp, &[blake3::Hash])>,
) -> Result<(String, Vec<u8>), std::io::Error> {
    use std::io::{Read, Seek, SeekFrom};

    const CHUNK_SIZE: u64 = crate::media::manifest::DEFAULT_CHUNK_SIZE_BYTES;

    let mut file = std::fs::File::open(path)?;
    let opened = FileStamp::of(&file)?;
    if expected.is_some_and(|(stamp, _)| stamp != &opened) {
        return Err(std::io::Error::other(
            "host movie changed; refresh its source",
        ));
    }
    let file_size = opened.len;
    // `chunk_index` is peer-controlled and unbounded; a plain `*` overflowed
    // (a panic in a debug build, a silently wrapped offset in release).
    let offset = chunk_index.checked_mul(CHUNK_SIZE).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "chunk index out of range")
    })?;
    if offset >= file_size {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "chunk index out of range",
        ));
    }
    let len = CHUNK_SIZE.min(file_size - offset) as usize;
    let mut buf = vec![0u8; len];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut buf)?;
    if FileStamp::of(&file)? != opened || FileStamp::at_path(path)? != opened {
        return Err(std::io::Error::other(
            "host movie changed while reading; retry the source",
        ));
    }
    let digest = blake3::hash(&buf);
    if let Some((_, block_hashes)) = expected {
        let index = usize::try_from(chunk_index)
            .map_err(|_| std::io::Error::other("chunk index out of range"))?;
        // Stat/identity checks cannot establish bytes by themselves. Bind
        // every delivered block to the exact private manifest snapshot.
        if block_hashes.get(index) != Some(&digest) {
            return Err(std::io::Error::other(
                "host movie block changed; refresh its source",
            ));
        }
    }
    let hash = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest.as_bytes());
    Ok((hash, buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::manifest::build_bound_manifest;
    use std::{fs, fs::File};

    #[test]
    fn private_authority_binds_each_block_before_returning_bytes() {
        let dir = std::env::temp_dir().join(uuid::Uuid::now_v7().to_string());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("movie.bin");
        fs::write(&path, b"authorized block").unwrap();
        let mut opened = File::open(&path).unwrap();
        let stamp = FileStamp::of(&opened).unwrap();
        let (_, hashes) = build_bound_manifest(&path, &mut opened, stamp.len).unwrap();
        drop(opened);
        let (_, bytes) = read_bound_chunk(&path, 0, Some((&stamp, &hashes))).unwrap();
        assert_eq!(bytes, b"authorized block");
        // Whatever the filesystem metadata says, a different authorized
        // digest cannot be relabelled as the newly-read payload.
        let stale = [blake3::hash(b"changed content!")];
        assert!(read_bound_chunk(&path, 0, Some((&stamp, &stale))).is_err());
        assert!(read_bound_chunk(&path, 1, Some((&stamp, &hashes))).is_err());
        assert!(read_bound_chunk(&path, u64::MAX, Some((&stamp, &hashes))).is_err());
        // Same-path same-size replacement is rejected, not a new label.
        let replacement = dir.join("replacement.bin");
        fs::write(&replacement, b"different bytes!").unwrap();
        fs::rename(&path, dir.join("old.bin")).unwrap();
        fs::rename(&replacement, &path).unwrap();
        assert!(read_bound_chunk(&path, 0, Some((&stamp, &hashes))).is_err());
        fs::remove_file(&path).unwrap();
        fs::remove_file(dir.join("old.bin")).unwrap();
        fs::remove_dir(&dir).unwrap();
    }
}
