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
pub(super) struct GuestStageCache(PathBuf);
impl GuestStageCache {
    pub(super) fn create(root: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(root)?;
        let path = root.join(format!(".guest-stage-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for GuestStageCache {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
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
