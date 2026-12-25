//! M33A transaction ownership for guest source opening and recovery.
//! A staged cache/player belongs to one room, one transport and one request;
//! callers may only publish it while that claim is still current.

use super::*;

#[derive(Clone)]
pub(super) struct RoomSource {
    generation: u64,
    room_id: Option<String>,
    pub(super) client: Option<QuicClient>,
}

impl RoomSource {
    pub(super) fn capture(state: &AppRuntimeState) -> Self {
        Self {
            generation: state.session_generation,
            room_id: state.credentials.as_ref().map(|room| room.room_id.clone()),
            client: state.client.clone(),
        }
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn same_room(&self, state: &AppRuntimeState) -> bool {
        self.generation == state.session_generation
            && self.room_id.as_deref()
                == state.credentials.as_ref().map(|room| room.room_id.as_str())
    }

    pub(super) fn owns(&self, state: &AppRuntimeState) -> bool {
        self.same_room(state)
            && match (&self.client, &state.client) {
                (Some(left), Some(right)) => left.is_same_connection(right),
                (None, None) => true,
                _ => false,
            }
    }
}

#[derive(Clone)]
pub(super) struct GuestMediaClaim {
    pub(super) origin: RoomSource,
    pub(super) epoch: u64,
    pub(super) source_id: Option<String>,
    rendition_epoch: Option<u64>,
}

impl GuestMediaClaim {
    pub(super) fn begin(state: &mut AppRuntimeState, track_offer: bool) -> Self {
        state.guest_media_epoch = state.guest_media_epoch.wrapping_add(1);
        Self {
            origin: RoomSource::capture(state),
            epoch: state.guest_media_epoch,
            source_id: state
                .media
                .as_ref()
                .map(|manifest| manifest.media_id.clone()),
            rendition_epoch: track_offer.then_some(state.rendition_prepare_epoch),
        }
    }

    pub(super) fn owns(&self, state: &AppRuntimeState) -> bool {
        self.origin.owns(state)
            && state.guest_media_epoch == self.epoch
            && self
                .rendition_epoch
                .is_none_or(|epoch| epoch == state.rendition_prepare_epoch)
    }

    pub(super) fn still_preparing(&self, state: &AppRuntimeState) -> bool {
        self.owns(state)
            && state.provider.mode == "LOCAL_PERFECT"
            && state.guest_provider.selection().is_none()
            && self.source_id.as_deref()
                == state.media.as_ref().map(|media| media.media_id.as_str())
    }
}

/// Dropping an uncommitted stage aborts only its own task. An installed
/// worker is taken out and thereafter owned by AppRuntime teardown.
pub(super) struct StagedWorker(pub(super) Option<tokio::task::JoinHandle<()>>);
impl Drop for StagedWorker {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}

#[derive(Default)]
pub(super) struct GuestTransferPhase {
    pub(super) published: AtomicBool,
    pub(super) activation: tokio::sync::Notify,
}

/// Isolated scratch parent for a source without an existing cached file.
/// It is never a permanent cache key and is removed on refusal/cancellation.
pub(super) struct GuestStageCache(PathBuf, std::fs::File);
impl GuestStageCache {
    const MARKER: &'static str = ".movie-party-owned-stage-v2";
    pub(super) fn reap(root: &Path) -> std::io::Result<()> {
        let entries = match std::fs::read_dir(root) {
            Ok(dir) => dir,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(suffix) = name.to_str().and_then(|n| n.strip_prefix(".guest-stage-")) else {
                continue;
            };
            if uuid::Uuid::parse_str(suffix).is_err() || !entry.file_type()?.is_dir() {
                continue;
            }
            let path = entry.path();
            let marker = path.join(Self::MARKER);
            if !std::fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file()) {
                continue;
            }
            let Ok(lease) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&marker)
            else {
                continue;
            };
            // Never touch a live stage (including a different app process), a
            // user directory, unmarked legacy scratch, or a permanent media slot.
            if lease.try_lock().is_ok()
                && crate::media::cache::assert_same_file(&marker, &lease).is_ok()
            {
                let _ = std::fs::remove_dir_all(&path);
            }
        }
        Ok(())
    }
    pub(super) fn create(root: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(root)?;
        let unique = uuid::Uuid::now_v7();
        // Do not expose a scavengeable name until its marker is already locked.
        let init = root.join(format!(".new-guest-stage-{unique}"));
        std::fs::create_dir(&init)?;
        let f = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(init.join(Self::MARKER))?;
        f.try_lock().map_err(std::io::Error::other)?;
        // An unmarked initialization directory is inert. Never recursively
        // delete a pathname that could have been replaced by another volume.
        let path = root.join(format!(".guest-stage-{unique}"));
        if let Err(error) = std::fs::rename(&init, &path) {
            if crate::media::cache::assert_same_file(&init.join(Self::MARKER), &f).is_ok() {
                let _ = std::fs::remove_dir_all(&init);
            }
            return Err(error);
        }
        crate::media::cache::assert_same_file(&path.join(Self::MARKER), &f)?;
        Ok(Self(path, f))
    }
    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for GuestStageCache {
    fn drop(&mut self) {
        // Keep the marker locked through removal so a concurrent startup cannot
        // mistake our live stage for a crashed worker.
        if crate::media::cache::assert_same_file(&self.0.join(Self::MARKER), &self.1).is_ok() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
pub(super) struct RuntimeCheckpoint {
    reached: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
}

#[cfg(test)]
impl RuntimeCheckpoint {
    pub(super) fn pair() -> (
        Self,
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (reached, arrived) = tokio::sync::oneshot::channel();
        let (resume, release) = tokio::sync::oneshot::channel();
        (Self { reached, release }, arrived, resume)
    }

    pub(super) async fn hold(self) {
        let _ = self.reached.send(());
        let _ = self.release.await;
    }
}

#[cfg(test)]
mod crash_recovery_tests {
    use super::GuestStageCache;
    use std::{fs, path::PathBuf};
    #[test]
    fn m41e_displaced_stage_cannot_delete_a_replacement() {
        let root = std::env::temp_dir().join(format!("m41e-stage-{}", uuid::Uuid::now_v7()));
        let active = GuestStageCache::create(&root).unwrap();
        let path = active.path().to_owned();
        let displaced = root.join("displaced");
        fs::rename(&path, &displaced).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("unrelated"), b"new storage").unwrap();
        drop(active);
        let preserved = fs::read(path.join("unrelated"));
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(preserved.unwrap(), b"new storage");
    }
    #[test]
    fn m36b_stage_writer_child() {
        let Some(dir) = std::env::var_os("MOVIE_PARTY_OWNED_STAGE_FIXTURE") else {
            return;
        };
        let root = PathBuf::from(dir);
        assert!(
            root.parent() == Some(std::env::temp_dir().as_path())
                && root
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("m36b-stages-")
        );
        let stage = GuestStageCache::create(&root).unwrap();
        fs::write(stage.path().join("owned-fixture"), b"partial transfer").unwrap();
        std::process::exit(87);
    }
    #[test]
    fn m36b_abrupt_staging_exit_reaps_only_marked_abandoned_generations() {
        let root = std::env::temp_dir().join(format!("m36b-stages-{}", uuid::Uuid::now_v7()));
        let active = GuestStageCache::create(&root).unwrap();
        let unknown = root.join(format!(".guest-stage-{}", uuid::Uuid::now_v7()));
        fs::create_dir(&unknown).unwrap();
        let permanent = root.join("real-media");
        fs::create_dir(&permanent).unwrap();
        for _ in 0..4 {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app_runtime::guest_media_tx::crash_recovery_tests::m36b_stage_writer_child",
                ])
                .env("MOVIE_PARTY_OWNED_STAGE_FIXTURE", &root)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(87));
            assert_eq!(fs::read_dir(&root).unwrap().count(), 4);
            GuestStageCache::reap(&root).unwrap();
            assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
            assert!(active.path().is_dir() && unknown.is_dir() && permanent.is_dir());
        }
        drop(active);
        fs::remove_dir_all(root).unwrap();
    }
}
