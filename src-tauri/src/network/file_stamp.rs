//! Identity of an opened, authorized local media source. Metadata alone
//! cannot distinguish a Windows same-path replacement with copied times.
use std::{fs::File, io, path::Path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileStamp {
    pub(super) len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    identity: (u64, [u8; 16]),
    #[cfg(windows)]
    created: i64,
    #[cfg(windows)]
    change_time: i64,
}

impl FileStamp {
    /// All identity queries use one real file handle. A filesystem which
    /// cannot supply the required identity must fail closed.
    pub(super) fn of(file: &File) -> io::Result<Self> {
        let m = file.metadata()?;
        if !m.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "host movie is not a regular file",
            ));
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        let (identity, created, change_time) = windows_identity(file)?;
        #[cfg(not(any(unix, windows)))]
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "host movie file identity is not supported",
        ));
        #[cfg(any(unix, windows))]
        Ok(Self {
            len: m.len(),
            modified: m.modified().ok(),
            #[cfg(unix)]
            identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
            #[cfg(windows)]
            identity,
            #[cfg(windows)]
            created,
            #[cfg(windows)]
            change_time,
        })
    }

    pub(super) fn at_path(path: &Path) -> io::Result<Self> {
        Self::of(&File::open(path)?)
    }
}

#[cfg(windows)]
fn windows_identity(file: &File) -> io::Result<((u64, [u8; 16]), i64, i64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO, FILE_ID_INFO,
    };
    let mut id = std::mem::MaybeUninit::<FILE_ID_INFO>::zeroed();
    let mut basic = std::mem::MaybeUninit::<FILE_BASIC_INFO>::zeroed();
    let handle = file.as_raw_handle();
    // FileIdInfo provides the volume + full 128-bit file ID; creation and
    // modified times alone can be restored by ordinary file APIs.
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            id.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            basic.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let id = unsafe { id.assume_init() };
    let basic = unsafe { basic.assume_init() };
    // LastAccessTime is not a change authority: reading the file can update
    // it. ChangeTime is the filesystem's metadata/data change observation.
    Ok((
        (id.VolumeSerialNumber, id.FileId.Identifier),
        basic.CreationTime,
        basic.ChangeTime,
    ))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        os::windows::{fs::MetadataExt, io::AsRawHandle},
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    use windows_sys::Win32::{
        Foundation::FILETIME,
        Storage::FileSystem::{GetFileTime, SetFileTime},
    };

    struct Fixture(std::path::PathBuf);
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mp-f03-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn path(&self, name: &str) -> std::path::PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            for name in ["movie.bin", "replacement.bin", "original.bin"] {
                let _ = fs::remove_file(self.path(name));
            }
            let _ = fs::remove_dir(&self.0);
        }
    }

    // This is precisely the previous Windows predicate, not a replacement
    // model for it: len + modified SystemTime + creation time.
    fn legacy(path: &Path) -> (u64, Option<SystemTime>, u64) {
        let m = fs::metadata(path).unwrap();
        (m.len(), m.modified().ok(), m.creation_time())
    }
    fn times(file: &File) -> (FILETIME, FILETIME) {
        let mut created = FILETIME::default();
        let mut modified = FILETIME::default();
        assert_ne!(
            unsafe {
                GetFileTime(
                    file.as_raw_handle(),
                    &mut created,
                    std::ptr::null_mut(),
                    &mut modified,
                )
            },
            0,
            "GetFileTime: {}",
            io::Error::last_os_error()
        );
        (created, modified)
    }
    fn restore_times(path: &Path, original: &(FILETIME, FILETIME)) {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        assert_ne!(
            unsafe {
                SetFileTime(
                    file.as_raw_handle(),
                    &original.0,
                    std::ptr::null(),
                    &original.1,
                )
            },
            0,
            "SetFileTime: {}",
            io::Error::last_os_error()
        );
    }

    #[test]
    fn windows_same_path_same_size_same_times_replacement_refused() {
        let f = Fixture::new();
        let path = f.path("movie.bin");
        fs::write(&path, b"authorized").unwrap();
        let old_handle = File::open(&path).unwrap();
        let old_times = times(&old_handle);
        let old_legacy = legacy(&path);
        let old_stamp = FileStamp::of(&old_handle).unwrap();
        let replacement = f.path("replacement.bin");
        fs::write(&replacement, b"unapproved").unwrap();
        fs::rename(&path, f.path("original.bin")).unwrap();
        fs::rename(&replacement, &path).unwrap();
        restore_times(&path, &old_times);
        assert_eq!(old_legacy, legacy(&path), "legacy red must reproduce");
        let current = FileStamp::at_path(&path).unwrap();
        assert_ne!(old_stamp.identity, current.identity);
        assert_ne!(old_stamp, current);
        assert_eq!(
            FileStamp::of(&old_handle).unwrap().identity,
            old_stamp.identity
        );
        assert_eq!(fs::read(&path).unwrap(), b"unapproved");
        println!("F03_REPLACEMENT legacy_accepts=true handle_identity_refuses=true");
    }

    #[test]
    fn windows_same_file_rewrite_restored_times_refused() {
        let f = Fixture::new();
        let path = f.path("movie.bin");
        fs::write(&path, b"authorized").unwrap();
        let handle = File::open(&path).unwrap();
        let old_times = times(&handle);
        let old_legacy = legacy(&path);
        let old = FileStamp::of(&handle).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        let mut writable = OpenOptions::new().write(true).open(&path).unwrap();
        writable.write_all(b"unapproved").unwrap();
        writable.sync_all().unwrap();
        drop(writable);
        restore_times(&path, &old_times);
        assert_eq!(old_legacy, legacy(&path), "legacy red must reproduce");
        let current = FileStamp::at_path(&path).unwrap();
        assert_eq!(old.identity, current.identity);
        assert_ne!(old.change_time, current.change_time);
        assert_ne!(old, current);
        println!("F03_REWRITE legacy_accepts=true same_handle_change_time_refuses=true");
    }
}
