//! M33A: app-issued creation ownership. A stale or cancelled request can
//! release its own unpublished resources, never a replacement room.

use super::*;

const CANCEL_HISTORY: usize = 64;
pub(super) const CREATE_CANCELLED: &str = "MP-ROOM-019 Room creation was superseded or cancelled.";

#[derive(Clone)]
pub(crate) struct OwnedPartyCreation(String, Arc<std::sync::atomic::AtomicBool>);

impl OwnedPartyCreation {
    fn new(id: String) -> Self {
        Self(id, Arc::new(std::sync::atomic::AtomicBool::new(false)))
    }
    pub(super) fn cancellation(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.1.clone()
    }
}

#[derive(Default)]
pub(super) struct RoomCreationState {
    active: Option<(OwnedPartyCreation, u64)>,
    cancelled: VecDeque<String>,
    direct_progress: Option<crate::media::direct::ExactProgress>,
}

impl RoomCreationState {
    pub(super) fn matches(&self, attempt: &OwnedPartyCreation, generation: u64) -> bool {
        self.active.as_ref().is_some_and(|(current, owner)| {
            current.0 == attempt.0 && Arc::ptr_eq(&current.1, &attempt.1) && *owner == generation
        })
    }

    fn matches_id(&self, id: &str, generation: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|(current, owner)| current.0 == id && *owner == generation)
    }

    pub(super) fn direct_progress(&self) -> Option<crate::media::direct::ExactProgress> {
        self.direct_progress.clone()
    }
    pub(super) fn record_direct_progress(
        &mut self,
        attempt: &OwnedPartyCreation,
        generation: u64,
        progress: Option<crate::media::direct::ExactProgress>,
    ) -> bool {
        if !self.matches(attempt, generation) {
            return false;
        }
        self.direct_progress = progress;
        true
    }
    pub(super) fn move_generation(&mut self, attempt: &OwnedPartyCreation, generation: u64) {
        self.direct_progress = None;
        if let Some((previous, _)) = &self.active {
            if !Arc::ptr_eq(&previous.1, &attempt.1) {
                previous.1.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        self.active = Some((attempt.clone(), generation));
    }
}

impl Drop for RoomCreationState {
    fn drop(&mut self) {
        if let Some((active, _)) = self.active.take() {
            active.1.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(
    tag = "source",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum PartyCreationRequest {
    Local {
        media_path: String,
        start_position_ms: Option<u64>,
    },
    LocalResume {
        session_id: String,
    },
    Provider {
        provider_id: String,
        url: String,
        selection_key: String,
        resume_id: Option<String>,
    },
    Link {
        url: String,
        resume_id: Option<String>,
    },
    Youtube {
        url: String,
    },
    ManualWebsite,
}

fn valid_request_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())
}

impl AppRuntime {
    pub(crate) fn begin_owned_creation(&self, id: &str) -> Result<OwnedPartyCreation, String> {
        if !valid_request_id(id) {
            return Err("MP-ROOM-019 Invalid room creation request.".into());
        }
        let mut state = self.lock();
        if state
            .room_creation
            .cancelled
            .iter()
            .any(|cancelled| cancelled == id)
        {
            return Err(CREATE_CANCELLED.into());
        }
        // An accepted room is never silently replaced by a UI request.
        // Explicit navigation/confirmed room end uses its existing flow.
        if Self::has_live_room(&state) {
            return Err("MP-ROOM-019 Finish the active room before creating another.".into());
        }
        let attempt = OwnedPartyCreation::new(id.to_owned());
        let generation = state.session_generation;
        state.room_creation.move_generation(&attempt, generation);
        Ok(attempt)
    }

    pub(crate) async fn create_owned_local(
        &self,
        attempt: &OwnedPartyCreation,
        path: String,
        position_ms: Option<u64>,
    ) -> Result<AppSnapshot, String> {
        if path.trim().is_empty() {
            return Err("Choose a movie file before creating a room.".into());
        }
        self.create_local_party_checked(
            Some(path),
            false,
            position_ms,
            None,
            Some(attempt),
            None,
            SupplementalRoomSource::None,
        )
        .await
    }

    pub(crate) async fn create_owned_local_resume(
        &self,
        attempt: &OwnedPartyCreation,
        session_id: &str,
    ) -> Result<AppSnapshot, String> {
        let (path, expected, position) = self.local_resume_candidate(session_id)?;
        self.create_local_party_checked(
            Some(path),
            false,
            Some(position),
            None,
            Some(attempt),
            None,
            expected.map_or(
                SupplementalRoomSource::None,
                SupplementalRoomSource::LocalResume,
            ),
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn create_owned_generic(
        &self,
        attempt: &OwnedPartyCreation,
        url: String,
        launch: impl FnOnce() -> Result<crate::providers::chrome::ManagedChromeSession, String>
            + Send
            + 'static,
    ) -> Result<AppSnapshot, String> {
        {
            let state = self.lock();
            if !state
                .room_creation
                .matches(attempt, state.session_generation)
            {
                return Err(CREATE_CANCELLED.into());
            }
        }
        if !crate::providers::sync::generic_link_accepts_url(&url) {
            return Err("MP-PROVIDER-002 invalid third-party link".into());
        }
        // The browser belongs to this stage, not AppRuntime. If launch fails
        // or cancellation wins, no room was bound and its Drop owns cleanup.
        let session = tokio::task::spawn_blocking(launch)
            .await
            .map_err(|_| "The selected browser could not be initialized.".to_string())??;
        self.create_local_party_checked(
            None,
            false,
            None,
            None,
            Some(attempt),
            Some((url, session)),
            SupplementalRoomSource::None,
        )
        .await
    }

    pub(crate) fn complete_owned_creation(&self, id: &str) -> Result<AppSnapshot, String> {
        let state = self.lock();
        if !state.room_creation.matches_id(id, state.session_generation)
            || !Self::has_live_room(&state)
        {
            return Err(CREATE_CANCELLED.into());
        }
        // Keep the scoped receipt until this room generation changes: a
        // cancellation racing the IPC response can still close this room.
        Ok(snapshot_from_state(&state))
    }

    pub(crate) fn cancel_owned_creation(&self, id: &str) {
        if !valid_request_id(id) {
            return;
        }
        let expected_room = {
            let mut state = self.lock();
            if !state
                .room_creation
                .cancelled
                .iter()
                .any(|value| value == id)
            {
                state.room_creation.cancelled.push_back(id.to_string());
                if state.room_creation.cancelled.len() > CANCEL_HISTORY {
                    state.room_creation.cancelled.pop_front();
                }
            }
            if !state.room_creation.matches_id(id, state.session_generation) {
                return;
            }
            state.room_creation.direct_progress = None;
            if let Some((active, _)) = state.room_creation.active.take() {
                active.1.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            state
                .credentials
                .as_ref()
                .map(|room| (room.room_id.clone(), state.session_generation))
        };
        if let Some((room, generation)) = expected_room {
            // This guarded leave is also used by native invitation switches.
            // Looking up the room again only through this exact identity avoids
            // tearing down anything that became live while cancelling.
            if let Ok(snapshot) = self.leave_party_if_current(Some((&room, generation))) {
                self.inner.emit(snapshot);
            }
        }
    }
}

#[cfg(test)]
mod m37a_tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn m37a_replacing_creation_owner_cancels_only_old_probe_even_if_id_repeated() {
        let mut state = RoomCreationState::default();
        let first = OwnedPartyCreation::new("same".into());
        let second = OwnedPartyCreation::new("same".into());
        state.move_generation(&first, 1);
        assert!(state.matches(&first, 1));
        state.move_generation(&second, 1);
        assert!(first.cancellation().load(Ordering::Relaxed));
        assert!(!state.matches(&first, 1));
        assert!(state.matches(&second, 1));
        assert!(!second.cancellation().load(Ordering::Relaxed));
        state.move_generation(&second, 2);
        assert!(!second.cancellation().load(Ordering::Relaxed));
        assert!(state.matches(&second, 2));
        drop(state);
        assert!(second.cancellation().load(Ordering::Relaxed));
    }
}
