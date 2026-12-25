//! Selected-browser host registration. A manifest and (Windows only) its
//! default-value registration form one checked operation. Never touches the
//! other browser or removes its extension/profile.
use super::host::HOST_NAME;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

static CHANGE: Mutex<()> = Mutex::new(());
const MAX_MANIFEST: u64 = 16 * 1024;

pub(crate) trait Registry {
    fn current(&self) -> Result<Option<PathBuf>, String>;
    fn set(&self, path: Option<&Path>) -> Result<(), String>;
    fn applicable(&self) -> bool {
        true
    }
}

#[cfg(any(not(windows), test))]
pub(crate) struct FileOnly;
#[cfg(any(not(windows), test))]
impl Registry for FileOnly {
    fn current(&self) -> Result<Option<PathBuf>, String> {
        Ok(None)
    }
    fn set(&self, _: Option<&Path>) -> Result<(), String> {
        Ok(())
    }
    fn applicable(&self) -> bool {
        false
    }
}

fn read_manifest(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(meta)
            if meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= MAX_MANIFEST =>
        {
            let file =
                fs::File::open(path).map_err(|_| "Could not inspect the existing browser host.")?;
            use std::io::Read;
            let mut bytes = Vec::new();
            file.take(MAX_MANIFEST + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "Could not inspect the existing browser host.")?;
            if bytes.len() as u64 > MAX_MANIFEST {
                return Err("The browser host manifest is unexpectedly large.".into());
            }
            let value: serde_json::Value = serde_json::from_slice(&bytes)
                .map_err(|_| "The existing browser host is not a Movie Party manifest.")?;
            let origins = value["allowed_origins"].as_array();
            let owned = value["name"] == HOST_NAME
                && value["type"] == "stdio"
                && value["description"]
                    == "Movie Party companion bridge for a provider tab you already have open"
                && value["path"]
                    .as_str()
                    .is_some_and(|p| Path::new(p).is_absolute())
                && origins.is_some_and(|items| {
                    items.len() == 1
                        && items[0]
                            .as_str()
                            .and_then(|s| s.strip_prefix("chrome-extension://"))
                            .and_then(|s| s.strip_suffix('/'))
                            .is_some_and(super::is_valid_extension_id)
                });
            if !owned {
                return Err("A different or unrecognized host manifest is already here; it was not changed.".into());
            }
            Ok(Some(bytes))
        }
        _ => Err(
            "The selected browser host is not an ordinary supported file; it was not changed."
                .into(),
        ),
    }
}

fn replace_manifest(
    path: &Path,
    expected: Option<&[u8]>,
    next: Option<&[u8]>,
) -> Result<(), String> {
    if read_manifest(path)?.as_deref() != expected {
        return Err(
            "The browser host changed during registration; nothing else was overwritten.".into(),
        );
    }
    if let Some(bytes) = next {
        let dir = path
            .parent()
            .ok_or("The browser host directory is unavailable.")?;
        fs::create_dir_all(dir)
            .map_err(|_| "Could not create the selected browser host directory.")?;
        let temporary = dir.join(format!(".movieparty-{}.tmp", uuid::Uuid::now_v7()));
        let result = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temporary)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            // Same directory atomic replacement; no other browser is changed.
            fs::rename(&temporary, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
            return Err("Could not write the selected browser host manifest.".into());
        }
    } else if expected.is_some() {
        fs::remove_file(path)
            .map_err(|_| "Could not remove the selected browser host manifest.")?;
    }
    if read_manifest(path)?.as_deref() != next {
        return Err("The selected browser manifest could not be verified.".into());
    }
    Ok(())
}

pub(crate) fn change(
    path: &Path,
    next: Option<&str>,
    registry: &impl Registry,
) -> Result<(), String> {
    let _guard = CHANGE
        .lock()
        .map_err(|_| "Browser host registration is busy.")?;
    let previous = read_manifest(path)?;
    let old_key = registry.current()?;
    if old_key.as_deref().is_some_and(|p| p != path) {
        return Err(
            "The selected browser points at a different existing host; it was not changed.".into(),
        );
    }
    let next = next.map(str::as_bytes);
    let wanted = if registry.applicable() && next.is_some() {
        Some(path)
    } else {
        None
    };
    if previous.as_deref() == next && old_key.as_deref() == wanted {
        return Ok(());
    }
    replace_manifest(path, previous.as_deref(), next)?;
    let result = registry.set(wanted).and_then(|_| {
        if registry.current()?.as_deref() == wanted && read_manifest(path)?.as_deref() == next {
            Ok(())
        } else {
            Err("The browser registration could not be verified.".into())
        }
    });
    if result.is_err() {
        // Read-back distinguishes access refusal from an already-absent key.
        // Restore only effects of this transaction, never a concurrent change.
        let registry_restored = match registry.current() {
            Ok(current) if current == old_key => true,
            Ok(current) if current.as_deref() == wanted => {
                registry.set(old_key.as_deref()).is_ok()
                    && registry.current().is_ok_and(|v| v == old_key)
            }
            _ => false,
        };
        let file_restored = replace_manifest(path, next, previous.as_deref()).is_ok();
        return Err(if registry_restored && file_restored {
            "The selected browser refused registration; the prior state was restored."
        } else {
            "Registration failed and rollback could not be fully verified. Check only the selected browser before retrying."
        }.into());
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) struct WindowsRegistry {
    key: Vec<u16>,
}
#[cfg(windows)]
impl WindowsRegistry {
    pub(crate) fn new(vendor: &str) -> Self {
        Self {
            key: format!("Software\\{vendor}\\NativeMessagingHosts\\{HOST_NAME}")
                .encode_utf16()
                .chain(Some(0))
                .collect(),
        }
    }
}
#[cfg(windows)]
impl Registry for WindowsRegistry {
    fn current(&self) -> Result<Option<PathBuf>, String> {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
            System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ},
        };
        let mut data = [0u16; 8192];
        let mut bytes = (data.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                self.key.as_ptr(),
                std::ptr::null(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        match status {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            ERROR_SUCCESS if bytes >= 2 && bytes % 2 == 0 && bytes as usize <= data.len() * 2 => {
                let raw = &data[..bytes as usize / 2];
                if raw.last() != Some(&0) || raw[..raw.len() - 1].contains(&0) {
                    return Err("The selected browser registration is malformed.".into());
                }
                Ok(Some(PathBuf::from(std::ffi::OsString::from_wide(
                    &raw[..raw.len() - 1],
                ))))
            }
            _ => Err("Could not read the selected Windows browser registration.".into()),
        }
    }
    fn set(&self, path: Option<&Path>) -> Result<(), String> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
            System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ},
        };
        let status = match path {
            Some(path) => {
                let raw: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
                unsafe {
                    RegSetKeyValueW(
                        HKEY_CURRENT_USER,
                        self.key.as_ptr(),
                        std::ptr::null(),
                        REG_SZ,
                        raw.as_ptr().cast(),
                        (raw.len() * 2) as u32,
                    )
                }
            }
            // Remove exactly the default value, not arbitrary subkeys or values.
            None => unsafe {
                RegDeleteKeyValueW(HKEY_CURRENT_USER, self.key.as_ptr(), std::ptr::null())
            },
        };
        if status == ERROR_SUCCESS
            || (path.is_none() && matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND))
        {
            Ok(())
        } else {
            Err("Windows refused the selected browser registration.".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct SyntheticRegistry {
        path: RefCell<Option<PathBuf>>,
        deny: Cell<bool>,
    }
    impl Registry for SyntheticRegistry {
        fn current(&self) -> Result<Option<PathBuf>, String> {
            Ok(self.path.borrow().clone())
        }
        fn set(&self, path: Option<&Path>) -> Result<(), String> {
            if self.deny.get() {
                return Err("Synthetic registry refused".into());
            }
            *self.path.borrow_mut() = path.map(Path::to_path_buf);
            Ok(())
        }
    }
    #[test]
    fn selected_host_rolls_back_refused_install_upgrade_and_removal() {
        let root = std::env::temp_dir().join(format!("mp-registration-{}", uuid::Uuid::now_v7()));
        let chrome = root.join("Chrome").join(format!("{HOST_NAME}.json"));
        let edge = root.join("Edge").join(format!("{HOST_NAME}.json"));
        let old = super::super::host::host_manifest(
            root.join("old-app").to_str().unwrap(),
            &"a".repeat(32),
        )
        .unwrap();
        let new = super::super::host::host_manifest(
            root.join("new-app").to_str().unwrap(),
            &"b".repeat(32),
        )
        .unwrap();
        let registry = SyntheticRegistry::default();
        change(&edge, Some(&old), &FileOnly).unwrap();
        registry.deny.set(true);
        assert!(change(&chrome, Some(&old), &registry)
            .unwrap_err()
            .contains("prior state was restored"));
        assert!(!chrome.exists());
        assert_eq!(registry.current().unwrap(), None);
        registry.deny.set(false);
        change(&chrome, Some(&old), &registry).unwrap();
        assert_eq!(read_manifest(&chrome).unwrap().unwrap(), old.as_bytes());
        assert_eq!(registry.current().unwrap().as_ref(), Some(&chrome));
        // Upgrade rollback on a refused registry step; a same registered path
        // still must verify the actual registry write/readback.
        registry.deny.set(true);
        assert!(change(&chrome, Some(&new), &registry).is_err());
        assert_eq!(read_manifest(&chrome).unwrap().unwrap(), old.as_bytes());
        assert!(change(&chrome, None, &registry).is_err());
        assert_eq!(read_manifest(&chrome).unwrap().unwrap(), old.as_bytes());
        registry.deny.set(false);
        change(&chrome, Some(&new), &registry).unwrap();
        assert_eq!(read_manifest(&chrome).unwrap().unwrap(), new.as_bytes());
        change(&chrome, None, &registry).unwrap();
        change(&chrome, None, &registry).unwrap();
        assert!(!chrome.exists());
        assert_eq!(registry.current().unwrap(), None);
        assert_eq!(read_manifest(&edge).unwrap().unwrap(), old.as_bytes());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unrecognized_or_other_registration_is_never_overwritten() {
        let root = std::env::temp_dir().join(format!("mp-registration-{}", uuid::Uuid::now_v7()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join(format!("{HOST_NAME}.json"));
        fs::write(&path, b"other owned data").unwrap();
        let manifest =
            super::super::host::host_manifest(root.join("app").to_str().unwrap(), &"a".repeat(32))
                .unwrap();
        assert!(change(&path, Some(&manifest), &FileOnly).is_err());
        assert!(change(&path, None, &FileOnly).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"other owned data");
        fs::remove_file(&path).unwrap();
        let reg = SyntheticRegistry::default();
        reg.set(Some(&root.join("other-manifest"))).unwrap();
        assert!(change(&path, Some(&manifest), &reg).is_err());
        assert!(!path.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
