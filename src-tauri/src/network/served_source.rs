//! Match an actual host source to the manifest a guest requested. A stale
//! rendition ID must never relabel bytes from the replacement or original.
use super::{Arc, ConnectionSession, Mutex};
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileStamp {
    pub(super) len: u64,
    changed: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    created: u64,
}
impl FileStamp {
    pub(super) fn of(m: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        use std::os::windows::fs::MetadataExt;
        Self {
            len: m.len(),
            changed: m.modified().ok(),
            #[cfg(unix)]
            identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
            #[cfg(windows)]
            created: m.creation_time(),
        }
    }
}
#[derive(Debug, Clone)]
pub(super) struct ServedManifest {
    pub(super) path: String,
    pub(super) stamp: FileStamp,
    pub(super) manifest: crate::media::manifest::MediaManifest,
}
pub(super) async fn bound_served_manifest(
    session: &Arc<Mutex<ConnectionSession>>,
    path: String,
    requested: Option<&str>,
) -> std::io::Result<ServedManifest> {
    let stamp = FileStamp::of(&std::fs::metadata(&path)?);
    let cached = |path: &str, stamp: &FileStamp| {
        session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .served_manifests
            .iter()
            .find(|item| item.path == path && &item.stamp == stamp)
            .cloned()
    };
    let matching = |entry: ServedManifest| -> std::io::Result<ServedManifest> {
        if requested.is_some_and(|id| id != entry.manifest.media_id) {
            Err(std::io::Error::other(
                "requested movie is no longer served; refresh its source",
            ))
        } else {
            Ok(entry)
        }
    };
    let entry = match cached(&path, &stamp) {
        Some(v) => v,
        None => {
            let gate = session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .manifest_inspection_gate
                .clone();
            let _inspecting = gate.lock().await;
            if let Some(existing) = cached(&path, &stamp) {
                return matching(existing);
            }
            let built = tokio::task::spawn_blocking(move || -> std::io::Result<ServedManifest> {
                let m = crate::media::manifest::build_manifest(std::path::Path::new(&path))
                    .map_err(std::io::Error::other)?;
                if FileStamp::of(&std::fs::metadata(&path)?) != stamp {
                    return Err(std::io::Error::other(
                        "movie changed while preparing its manifest",
                    ));
                }
                Ok(ServedManifest {
                    path,
                    stamp,
                    manifest: m,
                })
            })
            .await
            .map_err(std::io::Error::other)??;
            let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
            state
                .served_manifests
                .retain(|item| item.path != built.path);
            if state.served_manifests.len() >= 2 {
                state.served_manifests.pop_front();
            }
            state.served_manifests.push_back(built.clone());
            built
        }
    };
    matching(entry)
}
