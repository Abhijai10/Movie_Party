//! M41G independent schedule DB/notification lane: only authenticated addressed
//! current invitation versions may apply, and no SQLite wait holds room state.
use super::guest_media_tx::RoomSource;
use super::*;
use crate::notifications::{NotificationFailure, Notifier};
use crate::storage::sqlite::{MoviePartyDb, StoredSchedule};
use crate::storage::StorageError;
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

#[derive(Debug, PartialEq, Eq)]
enum ReminderDisposition {
    NotAttempted,
    Submitted,
    NotStarted,
    OutcomeUnknown,
}

#[derive(Clone, Copy)]
pub(super) struct ReminderNotice<'a> {
    pub(super) kind: &'a str,
    pub(super) title: &'a str,
    pub(super) body: &'a str,
}

fn retry_phase_is_current(schedule: &StoredSchedule, kind: &str, timestamp: i64) -> bool {
    let start = schedule.scheduled_start_utc_ms;
    let preload = schedule.planned_preload_utc_ms;
    match kind {
        "invitation" | "preload-wait" => timestamp < start,
        "preload-start" => (preload..start).contains(&timestamp),
        "party-imminent" => (start.saturating_sub(120_000)..start).contains(&timestamp),
        "party-soon" => {
            (start.saturating_sub(900_000)..start.saturating_sub(120_000)).contains(&timestamp)
        }
        "preload-soon" => (preload.saturating_sub(1_800_000)
            ..preload.min(start.saturating_sub(900_000)))
            .contains(&timestamp),
        "missed" => timestamp >= start && schedule.status == "Missed",
        _ => false,
    }
}

fn submit_schedule_reminder(
    db: &MoviePartyDb,
    notifier: &dyn Notifier,
    schedule: &StoredSchedule,
    notice: ReminderNotice<'_>,
    owns: impl Fn() -> bool,
    now: impl Fn() -> i64,
) -> Result<ReminderDisposition, StorageError> {
    let kind = notice.kind;
    if !owns() {
        return Ok(ReminderDisposition::NotAttempted);
    }
    let Some(revision) = db.claim_schedule_reminder_revision(schedule, kind)? else {
        return Ok(ReminderDisposition::NotAttempted);
    };
    if !owns() {
        return Ok(ReminderDisposition::NotAttempted);
    }
    let mut result = notifier.notify_with_outcome(notice.title, notice.body);
    if matches!(result, Err(NotificationFailure::NotStarted(_)))
        && owns()
        && retry_phase_is_current(schedule, kind, now())
        && matches!(
            db.claim_schedule_reminder_not_started_retry(schedule, kind, revision),
            Ok(true)
        )
        && owns()
        && retry_phase_is_current(schedule, kind, now())
    {
        result = notifier.notify_with_outcome(notice.title, notice.body);
    }
    match result {
        Ok(()) => Ok(ReminderDisposition::Submitted),
        Err(NotificationFailure::NotStarted(_)) => Ok(ReminderDisposition::NotStarted),
        Err(NotificationFailure::OutcomeUnknown(_)) => {
            // An ambiguous exit or already-claimed revision must never become
            // a second OS send on reconnect/restart. No display is claimed.
            if let Err(error) = db.mark_schedule_reminder_outcome_unknown(schedule, kind, revision)
            {
                eprintln!("MovieParty: local reminder receipt unavailable: {error}");
            }
            Ok(ReminderDisposition::OutcomeUnknown)
        }
    }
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
                        {
                            self.dispatch_schedule_reminder(
                                &db,
                                &record,
                                ReminderNotice {
                                    kind: "invitation",
                                    title: "Movie Party",
                                    body: "A friend scheduled a movie.",
                                },
                                &owns,
                            )?;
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
        if let Err(error) = self.dispatch_schedule_reminder(
            db,
            schedule,
            ReminderNotice {
                kind,
                title: "Movie Party — Schedule",
                body,
            },
            || true,
        ) {
            eprintln!("MovieParty: local reminder claim unavailable: {error}");
        }
    }

    pub(super) fn dispatch_schedule_reminder(
        &self,
        db: &MoviePartyDb,
        schedule: &StoredSchedule,
        notice: ReminderNotice<'_>,
        owns: impl Fn() -> bool,
    ) -> Result<(), StorageError> {
        let result = submit_schedule_reminder(
            db,
            self.inner.notifier.as_ref(),
            schedule,
            notice,
            owns,
            wall_now_ms,
        )?;
        match result {
            ReminderDisposition::OutcomeUnknown => {
                eprintln!("MovieParty: schedule reminder display unknown; not repeating");
            }
            ReminderDisposition::NotStarted => {
                eprintln!("MovieParty: schedule reminder did not start");
            }
            ReminderDisposition::NotAttempted | ReminderDisposition::Submitted => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod reminder_dispatch_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    const NOTICE: ReminderNotice<'static> = ReminderNotice {
        kind: "invitation",
        title: "Synthetic schedule",
        body: "Synthetic, not a native notification.",
    };

    #[derive(Debug)]
    struct ScriptedNotifier {
        results: Mutex<VecDeque<Result<(), NotificationFailure>>>,
        attempts: AtomicUsize,
    }

    impl ScriptedNotifier {
        fn new(results: impl IntoIterator<Item = Result<(), NotificationFailure>>) -> Self {
            Self {
                results: Mutex::new(results.into_iter().collect()),
                attempts: AtomicUsize::new(0),
            }
        }
        fn attempts(&self) -> usize {
            self.attempts.load(Ordering::Relaxed)
        }
    }

    impl Notifier for ScriptedNotifier {
        fn notify(&self, _title: &str, _body: &str) -> Result<(), String> {
            panic!("legacy notifier called during owned test")
        }

        fn notify_with_outcome(
            &self,
            _title: &str,
            _body: &str,
        ) -> Result<(), NotificationFailure> {
            self.attempts.fetch_add(1, Ordering::Relaxed);
            self.results
                .lock()
                .unwrap()
                .pop_front()
                .expect("no extra attempt")
        }
    }

    struct OwnedScratch(std::path::PathBuf);

    impl OwnedScratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(1);
            let path = std::env::temp_dir().join(format!(
                "mp-owned-reminder-dispatch-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).expect("fresh owned reminder scratch");
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for OwnedScratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample() -> StoredSchedule {
        StoredSchedule {
            schedule_id: "owned-reminder".into(),
            room_id: "owned-room".into(),
            media_id: "owned-media".into(),
            scheduled_start_utc_ms: 200_000,
            planned_preload_utc_ms: 80_000,
            guest_device_id: "owned-guest".into(),
            status: "Planned".into(),
            created_at_ms: 1,
        }
    }

    #[test]
    fn reminder_dispatch_retries_only_not_started_once_even_after_reopen() {
        let root = OwnedScratch::new();
        let path = root.path().join("owned-reminder.db");
        let db = MoviePartyDb::open(&path).unwrap();
        let schedule = sample();
        db.insert_schedule(&schedule).unwrap();
        let n = ScriptedNotifier::new([
            Err(NotificationFailure::NotStarted("no launch".into())),
            Ok(()),
        ]);
        assert_eq!(
            submit_schedule_reminder(&db, &n, &schedule, NOTICE, || true, || 10_000).unwrap(),
            ReminderDisposition::Submitted
        );
        assert_eq!(n.attempts(), 2);
        drop(db);
        let db = MoviePartyDb::open(path).unwrap();
        assert_eq!(
            submit_schedule_reminder(&db, &n, &schedule, NOTICE, || true, || 10_000).unwrap(),
            ReminderDisposition::NotAttempted
        );
        assert!(!db
            .claim_schedule_reminder_not_started_retry(&schedule, NOTICE.kind, 0)
            .unwrap());
        assert_eq!(n.attempts(), 2);
    }

    #[test]
    fn reminder_dispatch_outcome_unknown_is_locally_durable_and_never_retried() {
        let root = OwnedScratch::new();
        let path = root.path().join("owned-reminder.db");
        let db = MoviePartyDb::open(&path).unwrap();
        let schedule = sample();
        db.insert_schedule(&schedule).unwrap();
        let n = ScriptedNotifier::new([Err(NotificationFailure::OutcomeUnknown(
            "possibly displayed".into(),
        ))]);
        assert_eq!(
            submit_schedule_reminder(&db, &n, &schedule, NOTICE, || true, || 10_000).unwrap(),
            ReminderDisposition::OutcomeUnknown
        );
        drop(db);
        let db = MoviePartyDb::open(path).unwrap();
        assert!(!db
            .mark_schedule_reminder_outcome_unknown(&schedule, NOTICE.kind, 0)
            .unwrap());
        assert!(!db
            .claim_schedule_reminder_not_started_retry(&schedule, NOTICE.kind, 0)
            .unwrap());
        assert_eq!(
            submit_schedule_reminder(&db, &n, &schedule, NOTICE, || true, || 10_000).unwrap(),
            ReminderDisposition::NotAttempted
        );
        assert_eq!(n.attempts(), 1);
    }

    #[test]
    fn reminder_dispatch_refuses_expired_or_no_longer_owned_second_attempt() {
        for expired in [false, true] {
            let db = MoviePartyDb::open_in_memory().unwrap();
            let schedule = sample();
            db.insert_schedule(&schedule).unwrap();
            let n =
                ScriptedNotifier::new([Err(NotificationFailure::NotStarted("no launch".into()))]);
            let owns = || expired || n.attempts() == 0;
            let clock = || {
                if expired {
                    schedule.scheduled_start_utc_ms
                } else {
                    10_000
                }
            };
            assert_eq!(
                submit_schedule_reminder(&db, &n, &schedule, NOTICE, owns, clock).unwrap(),
                ReminderDisposition::NotStarted
            );
            assert_eq!(n.attempts(), 1);
            assert_eq!(
                submit_schedule_reminder(&db, &n, &schedule, NOTICE, || true, || 10_000).unwrap(),
                ReminderDisposition::NotAttempted
            );
        }
    }

    #[test]
    fn reminder_dispatch_retime_and_delete_refuse_old_retry_and_keep_new_initial() {
        let db = MoviePartyDb::open_in_memory().unwrap();
        let mut schedule = sample();
        db.insert_schedule(&schedule).unwrap();
        assert_eq!(
            db.claim_schedule_reminder_revision(&schedule, NOTICE.kind)
                .unwrap(),
            Some(0)
        );
        db.edit_schedule(
            &schedule.schedule_id,
            "owned-new",
            schedule.planned_preload_utc_ms,
            schedule.scheduled_start_utc_ms,
        )
        .unwrap();
        assert!(!db
            .claim_schedule_reminder_not_started_retry(&schedule, NOTICE.kind, 0)
            .unwrap());
        assert!(!db
            .mark_schedule_reminder_outcome_unknown(&schedule, NOTICE.kind, 0)
            .unwrap());
        assert_eq!(
            db.claim_schedule_reminder_revision(&schedule, NOTICE.kind)
                .unwrap(),
            None
        );
        schedule.media_id = "owned-new".into();
        assert_eq!(
            db.claim_schedule_reminder_revision(&schedule, NOTICE.kind)
                .unwrap(),
            Some(1)
        );
        db.delete_schedule(&schedule.schedule_id).unwrap();
        assert!(!db
            .claim_schedule_reminder_not_started_retry(&schedule, NOTICE.kind, 1)
            .unwrap());
    }

    #[test]
    fn reminder_dispatch_second_not_started_is_not_retried_a_third_time() {
        let db = MoviePartyDb::open_in_memory().unwrap();
        let schedule = sample();
        db.insert_schedule(&schedule).unwrap();
        let n = ScriptedNotifier::new([
            Err(NotificationFailure::NotStarted("no launch".into())),
            Err(NotificationFailure::NotStarted("still no launch".into())),
        ]);
        assert_eq!(
            submit_schedule_reminder(&db, &n, &schedule, NOTICE, || true, || 10_000).unwrap(),
            ReminderDisposition::NotStarted
        );
        assert_eq!(
            submit_schedule_reminder(&db, &n, &schedule, NOTICE, || true, || 10_000).unwrap(),
            ReminderDisposition::NotAttempted
        );
        assert_eq!(n.attempts(), 2);
    }

    #[test]
    fn reminder_dispatch_new_still_current_kind_checks_phase() {
        let s = sample();
        assert!(retry_phase_is_current(&s, "preload-start", 80_000));
        assert!(!retry_phase_is_current(&s, "preload-start", 79_999));
        assert!(!retry_phase_is_current(&s, "preload-start", 200_000));
        assert!(retry_phase_is_current(&s, "party-imminent", 80_000));
        assert!(!retry_phase_is_current(&s, "party-soon", 80_000));
        assert!(!retry_phase_is_current(&s, "unexpected", 80_000));
    }
}
