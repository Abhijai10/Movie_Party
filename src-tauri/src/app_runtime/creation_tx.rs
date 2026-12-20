//! M33A: app-issued creation ownership. A stale or cancelled request can
//! release its own unpublished resources, never a replacement room.

use super::*;

const CANCEL_HISTORY: usize = 64;
pub(super) const CREATE_CANCELLED: &str = "MP-ROOM-019 Room creation was superseded or cancelled.";

#[derive(Clone)]
pub(crate) struct OwnedPartyCreation(String);

#[derive(Default)]
pub(super) struct RoomCreationState {
    active: Option<(String, u64)>,
    cancelled: VecDeque<String>,
}

impl RoomCreationState {
    pub(super) fn matches(&self, attempt: &OwnedPartyCreation, generation: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|(id, owner)| id == &attempt.0 && *owner == generation)
    }

    pub(super) fn move_generation(&mut self, attempt: &OwnedPartyCreation, generation: u64) {
        self.active = Some((attempt.0.clone(), generation));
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
        let attempt = OwnedPartyCreation(id.to_owned());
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
        let attempt = OwnedPartyCreation(id.to_string());
        if !state
            .room_creation
            .matches(&attempt, state.session_generation)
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
            let attempt = OwnedPartyCreation(id.to_string());
            if !state
                .room_creation
                .matches(&attempt, state.session_generation)
            {
                return;
            }
            state.room_creation.active = None;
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
