//! Match an actual host source to the manifest a guest requested. A stale
//! rendition ID must never relabel bytes from the replacement or original.
use super::file_stamp::FileStamp;
use super::{Arc, ConnectionSession, Mutex};
#[derive(Debug, Clone)]
pub(super) struct ServedManifest {
    pub(super) path: String,
    pub(super) stamp: FileStamp,
    pub(super) manifest: crate::media::manifest::MediaManifest,
    // Private manifest snapshot; never serialized or sent to a peer.
    pub(super) chunk_hashes: Arc<Vec<blake3::Hash>>,
}
pub(super) async fn bound_served_manifest(
    session: &Arc<Mutex<ConnectionSession>>,
    path: String,
    requested: Option<&str>,
) -> std::io::Result<ServedManifest> {
    let stamp = FileStamp::at_path(std::path::Path::new(&path))?;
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
            // Reopen after waiting for the gate; a path may have changed
            // during another inspection. All manifest bytes use this handle.
            let mut file = std::fs::File::open(&path)?;
            let stamp = FileStamp::of(&file)?;
            if let Some(existing) = cached(&path, &stamp) {
                return matching(existing);
            }
            let built = tokio::task::spawn_blocking(move || -> std::io::Result<ServedManifest> {
                let source_path = std::path::Path::new(&path);
                let (manifest, chunk_hashes) =
                    crate::media::manifest::build_bound_manifest(source_path, &mut file, stamp.len)
                        .map_err(std::io::Error::other)?;
                if FileStamp::of(&file)? != stamp || FileStamp::at_path(source_path)? != stamp {
                    return Err(std::io::Error::other(
                        "movie changed while preparing its manifest",
                    ));
                }
                Ok(ServedManifest {
                    path,
                    stamp,
                    manifest,
                    chunk_hashes: Arc::new(chunk_hashes),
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
