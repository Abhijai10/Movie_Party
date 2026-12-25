//! M41G independent schedule DB/notification lane: only authenticated addressed
//! current invitation versions may apply, and no SQLite wait holds room state.
use super::guest_media_tx::RoomSource;
use super::*;
use crate::storage::sqlite::{MoviePartyDb, StoredSchedule};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct ScheduleInbox {
    running: bool,
    pages: VecDeque<(RoomSource, String, QuicServerEvent)>,
}

pub(super) fn canonical_call_mode(mode: &str) -> Option<&'static str> {
    match mode {
        "VIDEO_VOICE" => Some("VIDEO_VOICE"),
        "VOICE" | "VOICE_ONLY" => Some("VOICE_ONLY"),
        "OFF" | "NONE" => Some("OFF"),
        _ => None,
    }
}

pub(super) fn next_pending_schedule(
    db: &MoviePartyDb,
    room: &str,
    guest: &str,
    preferred: Option<&str>,
) -> Result<Option<PendingGuestScheduleSnapshot>, crate::storage::StorageError> {
    db.next_schedule_invitation(room, guest, preferred, wall_now_ms())
        .map(|row| {
            row.map(
                |(schedule_id, media_id, scheduled_start_utc_ms, revision)| {
                    PendingGuestScheduleSnapshot {
                        schedule_id,
                        media_id,
                        scheduled_start_utc_ms,
                        revision,
                    }
                },
            )
        })
}
fn valid_reference(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 1024
        && !value.contains(['/', '\\', '?', '#', ':'])
        && !value.chars().any(char::is_control)
}

impl AppRuntime {
    pub(super) fn apply_host_schedule_answer(
        &self,
        seat_scope: (u64, &str, u64),
        schedule_id: &str,
        accepted: bool,
        revision: Option<u64>,
        applied: &AtomicBool,
    ) {
        let (generation, device, seat) = seat_scope;
        let _gate = self
            .inner
            .schedule_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let owns = || {
            let state = self.lock();
            room_lifecycle::owns_generation(&state, generation)
                && Self::is_host_role(&state)
                && state
                    .member_control
                    .as_ref()
                    .is_some_and(|control| control.owns_seat(device, seat))
        };
        if !owns() {
            return;
        }
        let (db, room) = {
            let state = self.lock();
            let Some((db, room)) = state
                .db
                .clone()
                .zip(state.credentials.as_ref().map(|r| r.room_id.clone()))
            else {
                return;
            };
            (db, room)
        };
        if !matches!(
            db.record_schedule_answer_before_start(
                (schedule_id, &room, device),
                accepted,
                revision,
                wall_now_ms(),
                owns
            ),
            Ok(true)
        ) {
            return;
        }
        if !owns() {
            return;
        }
        let snapshot = {
            let mut state = self.lock();
            if !room_lifecycle::owns_generation(&state, generation)
                || !state
                    .member_control
                    .as_ref()
                    .is_some_and(|c| c.owns_seat(device, seat))
            {
                return;
            }
            Self::send_schedule_event(
                &mut state,
                &room,
                QuicServerEvent::ScheduleAccept {
                    recipient: Some(device.to_owned()),
                    schedule_id: schedule_id.to_owned(),
                    accepted,
                    revision,
                },
            );
            applied.store(true, Ordering::Release);
            snapshot_from_state(&state)
        };
        if !accepted {
            self.cancel_preload_for_schedule(schedule_id);
        }
        self.inner.emit(snapshot);
    }

    /// A reconnecting authenticated seat receives only its current future invitations.
    /// Durable storage and room ownership are checked independently of room event work.
    pub(super) fn replay_schedules_for_member(&self, generation: u64, device: String, seat: u64) {
        let runtime = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let _gate = runtime
                .inner
                .schedule_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let owns = |state: &AppRuntimeState| {
                room_lifecycle::owns_generation(state, generation)
                    && Self::is_host_role(state)
                    && state
                        .member_control
                        .as_ref()
                        .is_some_and(|c| c.owns_seat(&device, seat))
            };
            let (db, room) = {
                let state = runtime.lock();
                if !owns(&state) {
                    return;
                }
                let Some(pair) = state
                    .db
                    .clone()
                    .zip(state.credentials.as_ref().map(|r| r.room_id.clone()))
                else {
                    return;
                };
                pair
            };
            let Ok(rows) = db.list_schedules() else {
                return;
            };
            if let Ok(cancelled) = db.schedule_replay_cancellations(&room, &device) {
                for (schedule_id, revision) in cancelled.into_iter().take(256) {
                    let mut state = runtime.lock();
                    if !owns(&state) {
                        return;
                    }
                    Self::send_schedule_event(
                        &mut state,
                        &room,
                        QuicServerEvent::ScheduleCancel {
                            recipient: Some(device.clone()),
                            schedule_id,
                            revision: Some(revision),
                        },
                    );
                }
            }
            // The existing schedule protocol has no paging handshake. Reconcile
            // only actual addressed active invitations, never unrelated records.
            for row in rows
                .into_iter()
                .filter(|r| {
                    r.room_id == room
                        && r.guest_device_id == device
                        && r.scheduled_start_utc_ms > wall_now_ms()
                        && matches!(
                            r.status.as_str(),
                            "Planned"
                                | "WaitingForPeer"
                                | "Accepted"
                                | "Declined"
                                | "Claimed"
                                | "Transferring"
                                | "Ready"
                        )
                })
                .take(256)
            {
                let Ok(Some(revision)) = db.schedule_revision(&row.schedule_id) else {
                    continue;
                };
                let Ok(answer) = db.schedule_answer(&row.schedule_id) else {
                    continue;
                };
                // A legacy mode was never saved; do not replay it as a known
                // invitation or activate an unknown call. The host may create a fresh plan.
                let Ok(Some(mode)) = db.schedule_call_mode(&row.schedule_id) else {
                    continue;
                };
                let Some(mode) = canonical_call_mode(&mode) else {
                    continue;
                };
                let mut state = runtime.lock();
                if !owns(&state) {
                    return;
                }
                let media_id = Self::schedule_public_media(&state, &row.media_id);
                if !valid_reference(&media_id) {
                    continue;
                }
                Self::send_schedule_event(
                    &mut state,
                    &room,
                    QuicServerEvent::ScheduleCreate {
                        recipient: Some(device.clone()),
                        schedule_id: row.schedule_id.clone(),
                        media_id,
                        scheduled_start_utc_ms: row.scheduled_start_utc_ms,
                        planned_preload_utc_ms: row.planned_preload_utc_ms,
                        call_mode: mode.into(),
                        revision: Some(revision),
                    },
                );
                if let Some(answer) = answer
                    .as_deref()
                    .filter(|a| matches!(*a, "Accepted" | "Declined"))
                {
                    Self::send_schedule_event(
                        &mut state,
                        &room,
                        QuicServerEvent::ScheduleAccept {
                            recipient: Some(device.clone()),
                            schedule_id: row.schedule_id,
                            accepted: answer == "Accepted",
                            revision: Some(revision),
                        },
                    );
                }
            }
        });
    }

    pub(super) fn queue_schedule_event(
        &self,
        owner: RoomSource,
        room: String,
        event: QuicServerEvent,
    ) {
        let start = {
            let mut slot = self
                .inner
                .schedule_inbox
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if slot.pages.len() >= 64 {
                drop(slot);
                let mut state = self.lock();
                if owner.owns(&state) {
                    state.error=Some("MP-SCHEDULE-005 Schedule updates could not be received. Reconnect to refresh.".into());
                    let snap = snapshot_from_state(&state);
                    drop(state);
                    self.inner.emit(snap);
                }
                return;
            }
            slot.pages.push_back((owner, room, event));
            if slot.running {
                false
            } else {
                slot.running = true;
                true
            }
        };
        if !start {
            return;
        }
        let runtime = self.clone();
        tauri::async_runtime::spawn_blocking(move || loop {
            let next = {
                let mut slot = runtime
                    .inner
                    .schedule_inbox
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match slot.pages.pop_front() {
                    Some(next) => next,
                    None => {
                        slot.running = false;
                        break;
                    }
                }
            };
            runtime.apply_received_schedule(&next.0, &next.1, next.2);
        });
    }

    pub(super) fn apply_received_schedule(
        &self,
        owner: &RoomSource,
        room: &str,
        event: QuicServerEvent,
    ) {
        let _gate = self
            .inner
            .schedule_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (db, guest, preferred) = {
            let mut state = self.lock();
            if !owner.owns(&state) {
                return;
            }
            let Some(db) = state.db.clone() else {
                state.error = Some(
                    "MP-STORE-001 Could not save the schedule: local storage unavailable.".into(),
                );
                let snapshot = snapshot_from_state(&state);
                drop(state);
                self.inner.emit(snapshot);
                return;
            };
            (
                db,
                state.local_participant.id.clone(),
                state
                    .pending_guest_schedule
                    .as_ref()
                    .map(|p| p.schedule_id.clone()),
            )
        };
        let owns = || owner.owns(&self.lock());
        let mut progress = None;
        let create_event = matches!(&event, QuicServerEvent::ScheduleCreate { .. });
        let mode = match &event {
            QuicServerEvent::ScheduleCreate { call_mode, .. } => canonical_call_mode(call_mode),
            _ => None,
        };
        let outcome: Result<(), crate::storage::StorageError> = (|| {
            match event {
                QuicServerEvent::ScheduleCreate {
                    schedule_id,
                    media_id,
                    scheduled_start_utc_ms,
                    planned_preload_utc_ms,
                    revision,
                    ..
                }
                | QuicServerEvent::ScheduleUpdate {
                    schedule_id,
                    media_id,
                    scheduled_start_utc_ms,
                    planned_preload_utc_ms,
                    revision,
                    ..
                } => {
                    // The creation and update paths share the transaction.
                    // A missing local row may be recovered only from Create.
                    // An Update requires the known exact prior route.
                    let create = create_event;
                    if !valid_reference(&media_id)
                        || (create && mode.is_none())
                        || planned_preload_utc_ms > scheduled_start_utc_ms
                    {
                        return Ok(());
                    }
                    let record = StoredSchedule {
                        schedule_id: schedule_id.clone(),
                        room_id: room.to_owned(),
                        media_id,
                        scheduled_start_utc_ms,
                        planned_preload_utc_ms,
                        guest_device_id: guest.clone(),
                        status: "Planned".into(),
                        created_at_ms: wall_now_ms(),
                    };
                    if let Some(changed) =
                        db.receive_schedule_revision(&record, revision, create, mode, owns)?
                    {
                        if record.scheduled_start_utc_ms > wall_now_ms()
                            && (changed || db.schedule_answer(&schedule_id)?.is_none())
                            && db.claim_schedule_reminder(&record, "invitation")?
                            && owns()
                        {
                            let _ = self
                                .inner
                                .notifier
                                .notify("Movie Party", "A friend scheduled a movie.");
                        }
                    } else if revision.is_none()
                        && !create
                        && db.schedule_revision(&schedule_id)? == Some(0)
                        && db.hold_unstamped_schedule_edit(&schedule_id, room, &guest, owns)?
                    {
                        self.cancel_preload_for_schedule(&schedule_id);
                    }
                }
                QuicServerEvent::ScheduleAccept {
                    schedule_id,
                    accepted,
                    revision,
                    ..
                } => {
                    db.record_schedule_answer_revision(
                        &schedule_id,
                        room,
                        &guest,
                        accepted,
                        revision,
                        owns,
                    )?;
                }
                QuicServerEvent::ScheduleCancel {
                    schedule_id,
                    revision,
                    ..
                } => {
                    if db.receive_schedule_cancel(&schedule_id, room, &guest, revision, owns)? {
                        self.cancel_preload_for_schedule(&schedule_id);
                    }
                }
                QuicServerEvent::PreloadState {
                    schedule_id,
                    state,
                    progress: percent,
                    revision,
                    ..
                } if db.schedule_route(&schedule_id)? == Some((room.to_owned(), guest.clone()))
                    && db.schedule_revision(&schedule_id)? == Some(revision.unwrap_or(0))
                    && db.schedule_status(&schedule_id)?.is_some_and(|s| {
                        !matches!(
                            s.as_str(),
                            "Deleted"
                                | "Cancelled"
                                | "Missed"
                                | "Declined"
                                | "Completed"
                                | "Failed"
                                | "NeedsReview"
                        )
                    })
                    && percent.is_finite()
                    && (0.0..=1.0).contains(&percent) =>
                {
                    progress = Some((state, percent));
                }
                _ => {}
            }
            Ok(())
        })();
        let result =
            outcome.and_then(|()| next_pending_schedule(&db, room, &guest, preferred.as_deref()));
        let snapshot = {
            let mut state = self.lock();
            if !owner.owns(&state) {
                return;
            }
            match result {
                Ok(pending) => {
                    if state.pending_guest_schedule != pending {
                        state.pending_preload_state = None;
                    }
                    state.pending_guest_schedule = pending;
                }
                Err(error) => {
                    state.error = Some(storage_failure_message(
                        "could not apply the schedule",
                        &error,
                    ))
                }
            }
            if let Some(progress) = progress {
                state.pending_preload_state = Some(progress);
            }
            snapshot_from_state(&state)
        };
        self.inner.emit(snapshot);
    }

    /// At-most-once reminders for the exact current durable schedule version.
    /// Pick only a still-relevant phase: no burst of expired early reminders.
    pub(super) fn claim_reminder_and_notify(
        &self,
        db: &MoviePartyDb,
        schedule: &StoredSchedule,
        kind: &str,
        body: &str,
    ) {
        let _gate = self
            .inner
            .schedule_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if matches!(db.claim_schedule_reminder(schedule, kind), Ok(true)) {
            let _ = self.inner.notifier.notify("Movie Party — Schedule", body);
        }
    }
}
