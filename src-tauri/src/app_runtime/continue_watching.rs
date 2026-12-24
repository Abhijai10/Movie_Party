//! Continue watching together (M9B).
//!
//! Records an interrupted party locally so the same movie and position can be
//! offered again. Nothing here talks to a server: the record lives in the
//! local SQLite database and never leaves the device unless the UI records a
//! session the user explicitly chose to keep.

use std::sync::Arc;

use super::*;
use crate::continue_watching::{
    self, ContinueCandidate, RecordInput, ResumeView, MAX_RECORDED_SESSIONS,
};
use crate::storage::sqlite::MoviePartyDb;

/// A stable key per movie, so watching the same film twice updates one row
/// instead of piling up entries. Media ids are per-device; titles are not.
fn continue_session_id(input: &RecordInput) -> String {
    if matches!(
        input.source_kind.as_str(),
        "provider" | "companion" | "youtube"
    ) {
        if let Some(identity) = input
            .source_url
            .as_deref()
            .and_then(continue_watching::provider_source)
        {
            return format!("provider:{}", identity.allowed_url);
        }
    }
    if matches!(input.source_kind.as_str(), "website" | "link") {
        if let Some(source) = input
            .source_url
            .as_deref()
            .and_then(continue_watching::website_source)
        {
            return format!("website:{source}");
        }
    }
    match input.media_id.as_deref().map(str::trim) {
        Some(media_id) if !media_id.is_empty() => format!("media:{media_id}"),
        _ => {
            let title: String = input
                .media_title
                .trim()
                .to_lowercase()
                .chars()
                .take(120)
                .collect();
            format!("title:{title}")
        }
    }
}

fn media_file_present(media_id: &str) -> bool {
    !media_id.trim().is_empty() && std::path::Path::new(media_id).is_file()
}

/// Reduce the raw state of an interrupted party to the record we keep.
fn interrupted_candidate(state: &AppRuntimeState, now_ms: i64) -> Option<ContinueCandidate> {
    let position_ms = state
        .sync
        .position_ms
        .max(state.player_snapshot.position_ms);
    if position_ms == 0 {
        return None;
    }
    let duration_ms = state
        .player_snapshot
        .duration_ms
        .filter(|duration| *duration > 0);
    let participants: Vec<String> = {
        let mut names = vec![state.local_participant.display_name.clone()];
        names.extend(state.peers.iter().map(|peer| peer.display_name.clone()));
        names
    };
    let (media_id, media_title, source_kind, source_url) = match &state.media {
        Some(manifest) => (
            Some(manifest.media_id.clone()),
            manifest.filename.clone(),
            "localFile".to_string(),
            state.local_media_path.clone(),
        ),
        None if state.direct_video.is_some() => {
            let media = state.direct_video.as_ref()?.view(false);
            (
                Some(media.media_id),
                media.title.chars().take(120).collect(),
                "directVideo".into(),
                None,
            )
        }
        None if state.provider.mode == "PROVIDER_SYNC" => {
            let selection = AppRuntime::selected_provider(state)?;
            (
                None,
                selection.title,
                if selection.provider == "youtube" {
                    "youtube"
                } else {
                    "provider"
                }
                .to_string(),
                Some(selection.canonical_url),
            )
        }
        None => {
            let url = state.provider.url.clone()?;
            let title = continue_watching::website_source(&url)
                .and_then(|safe| url::Url::parse(&safe).ok())
                .and_then(|safe| safe.host_str().map(|host| format!("Website · {host}")))
                .unwrap_or_else(|| "Website playback".into());
            (None, title, "website".to_string(), Some(url))
        }
    };
    let input = RecordInput {
        media_id,
        media_title,
        source_kind,
        source_url,
        position_ms,
        duration_ms,
        participants,
        room_id: state
            .credentials
            .as_ref()
            .map(|credentials| credentials.room_id.clone()),
    };
    let candidate = continue_watching::new_candidate(
        ContinueCandidate {
            session_id: continue_session_id(&input),
            media_id: input.media_id,
            media_title: input.media_title,
            source_kind: input.source_kind,
            source_label: input.source_url,
            position_ms: input.position_ms,
            duration_ms: input.duration_ms,
            participants: input.participants,
            updated_at_ms: now_ms,
            room_id: input.room_id,
        },
        now_ms,
    )
    .ok()?;
    Some(candidate)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderResume {
    pub session_id: String,
    pub provider_id: String,
    pub url: String,
    pub title: String,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
}

impl AppRuntime {
    pub(super) fn direct_resume_candidate(&self, id: &str) -> Result<(String, u64, u64), String> {
        let entry = self
            .continue_watching_db()?
            .list_continue_watching()
            .map_err(|_| "Could not read the saved video.")?
            .into_iter()
            .find(|entry| entry.session_id == id && entry.source_kind == "directVideo")
            .ok_or("This video is no longer saved.")?;
        if !continue_watching::resume_decision(&entry, |_| false).can_resume {
            return Err("The saved video or its position could not be verified.".into());
        }
        entry
            .media_id
            .zip(entry.duration_ms)
            .map(|(media, duration)| (media, duration, entry.position_ms))
            .ok_or_else(|| "The saved video has no matching timeline.".into())
    }

    pub(super) fn local_resume_candidate(
        &self,
        id: &str,
    ) -> Result<(String, Option<String>, u64), String> {
        let entry = self
            .continue_watching_db()?
            .list_continue_watching()
            .map_err(|_| "Could not read the saved local video.")?
            .into_iter()
            .find(|entry| entry.session_id == id && entry.source_kind == "localFile")
            .ok_or("This local video is no longer saved.")?;
        if !continue_watching::resume_decision(&entry, media_file_present).can_resume {
            return Err("The saved movie file is no longer available on this device.".into());
        }
        let path = continue_watching::local_resume_path(&entry)
            .ok_or("Choose the original video file again.")?
            .to_owned();
        let identity = entry
            .media_id
            .filter(|id| !std::path::Path::new(id).is_absolute());
        Ok((path, identity, entry.position_ms))
    }

    pub fn provider_resume_candidate(&self, session_id: &str) -> Result<ProviderResume, String> {
        let db = self.continue_watching_db()?;
        let entries = db
            .list_continue_watching()
            .map_err(|_| "Could not read the saved session.")?;
        let candidate = entries
            .into_iter()
            .find(|entry| {
                entry.session_id == session_id
                    && matches!(
                        entry.source_kind.as_str(),
                        "provider" | "companion" | "youtube"
                    )
            })
            .ok_or("This streaming session is no longer saved.")?;
        if !continue_watching::resume_decision(&candidate, |_| false).can_resume {
            return Err("The saved streaming title or episode could not be verified.".into());
        }
        let identity = continue_watching::saved_provider_identity(&candidate)
            .ok_or("This session has no recognized provider title.")?;
        Ok(ProviderResume {
            session_id: candidate.session_id,
            provider_id: identity.provider_id,
            url: identity.allowed_url,
            title: candidate.media_title,
            position_ms: candidate.position_ms,
            duration_ms: candidate.duration_ms,
        })
    }

    pub(super) fn require_resume_identity(
        &self,
        tab: &crate::providers::content::ContentTab,
        resume: Option<&ProviderResume>,
    ) -> Result<(), String> {
        let Some(saved) = resume else {
            return Ok(());
        };
        let exactly = tab.identity.as_ref().is_some_and(|actual| {
            continue_watching::provider_source(&saved.url).is_some_and(|expected| {
                actual.provider_id == expected.provider_id
                    && actual.content_id == expected.content_id
                    && actual.episode_id == expected.episode_id
            })
        });
        let seekable = tab.player.as_ref().is_some_and(|player| {
            player.duration_ms > saved.position_ms
                && !player.ended
                && saved.duration_ms.is_none_or(|duration| {
                    duration > 0 && player.duration_ms.abs_diff(duration) <= 1500
                })
        });
        if !exactly {
            return Err(
                "That is not the saved title or episode. Open the exact saved video.".into(),
            );
        }
        if !seekable {
            return Err("The saved position is not available in this version of the video.".into());
        }
        Ok(())
    }

    fn continue_watching_db(&self) -> Result<Arc<MoviePartyDb>, String> {
        let state = self.lock();
        state
            .db
            .clone()
            .ok_or_else(|| "local storage is not available".to_string())
    }

    /// Persist an interrupted party and return the refreshed list.
    ///
    /// The source URL is sanitized by the module: credential-bearing URLs are
    /// stored without a label so they are never offered for automatic reopen.
    pub fn record_continue_watching(&self, input: RecordInput) -> Result<Vec<ResumeView>, String> {
        let db = self.continue_watching_db()?;
        let now_ms = wall_now_ms();
        let candidate = continue_watching::new_candidate(
            ContinueCandidate {
                session_id: continue_session_id(&input),
                media_id: input.media_id,
                media_title: input.media_title,
                source_kind: input.source_kind,
                source_label: input.source_url,
                position_ms: input.position_ms,
                duration_ms: input.duration_ms,
                participants: input.participants,
                updated_at_ms: now_ms,
                room_id: input.room_id,
            },
            now_ms,
        )
        .map_err(|error| error.to_string())?;
        db.upsert_continue_watching(&candidate)
            .map_err(|error| format!("continue watching could not be saved: {error}"))?;
        db.prune_continue_watching(MAX_RECORDED_SESSIONS)
            .map_err(|error| format!("continue watching could not be pruned: {error}"))?;
        self.refresh_continue_watching_in(&db)
    }

    /// Recompute the list, rechecking that each local file still exists.
    pub fn refresh_continue_watching(&self) -> Result<Vec<ResumeView>, String> {
        let db = self.continue_watching_db()?;
        self.refresh_continue_watching_in(&db)
    }

    fn refresh_continue_watching_in(&self, db: &MoviePartyDb) -> Result<Vec<ResumeView>, String> {
        let entries = db
            .list_continue_watching()
            .map_err(|error| format!("continue watching could not be read: {error}"))?;
        let views: Vec<ResumeView> = entries
            .into_iter()
            .map(|mut candidate| {
                let decision = continue_watching::resume_decision(&candidate, media_file_present);
                if candidate.source_kind == "localFile" {
                    // Native resume resolves this private path through its
                    // record id. No filesystem path is needed in the shelf.
                    candidate.source_label = None;
                    if candidate
                        .media_id
                        .as_ref()
                        .is_some_and(|id| std::path::Path::new(id).is_absolute())
                    {
                        candidate.media_id = None;
                    }
                } else if matches!(candidate.source_kind.as_str(), "provider" | "companion")
                    && continue_watching::saved_provider_identity(&candidate)
                        .is_some_and(|value| value.provider_id == "youtube")
                {
                    candidate.source_kind = "youtube".into();
                } else if candidate.source_kind == "link" {
                    candidate.source_kind = "website".into();
                }
                ResumeView {
                    candidate,
                    can_resume: decision.can_resume,
                    blocked: decision.blocked,
                }
            })
            .collect();
        self.lock().continue_watching = views.clone();
        Ok(views)
    }

    /// Forget one recorded session (the user removed it from the list).
    pub fn dismiss_continue_watching(&self, session_id: &str) -> Result<Vec<ResumeView>, String> {
        let db = self.continue_watching_db()?;
        db.delete_continue_watching(session_id)
            .map_err(|error| format!("continue watching could not be removed: {error}"))?;
        self.refresh_continue_watching_in(&db)
    }

    /// Delete every recorded session (the history-deletion control).
    pub fn clear_continue_watching(&self) -> Result<Vec<ResumeView>, String> {
        let db = self.continue_watching_db()?;
        db.clear_continue_watching()
            .map_err(|error| format!("continue watching could not be cleared: {error}"))?;
        self.lock().continue_watching.clear();
        Ok(Vec::new())
    }

    /// Record the room being torn down, if a movie was actually underway.
    ///
    /// Called from `leave_party` before playback state is reset. Failures are
    /// swallowed on purpose: leaving a party must never fail because the
    /// resume record could not be written.
    pub(super) fn interrupted_session_record(&self, state: &AppRuntimeState)
        -> Option<(Arc<MoviePartyDb>, ContinueCandidate)> {
        if state.sync.room_state != "PLAYING" && state.sync.room_state != "PAUSED" {
            return None;
        }
        Some((state.db.clone()?, interrupted_candidate(state, wall_now_ms())?))
    }

    #[cfg(test)]
    pub(super) fn capture_interrupted_session(&self, state: &mut AppRuntimeState) {
        if let Some((db,candidate)) = self.interrupted_session_record(state) {
            let _ = db.upsert_continue_watching(&candidate);
            let _ = db.prune_continue_watching(MAX_RECORDED_SESSIONS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::continue_watching::BlockReason;
    use crate::media::manifest::QuickFingerprint;

    fn runtime_with_db() -> AppRuntime {
        let runtime = AppRuntime::new();
        runtime.lock().db = Some(Arc::new(MoviePartyDb::open_in_memory().expect("db")));
        runtime
    }

    fn record(media_id: Option<&str>, title: &str, position_ms: u64) -> RecordInput {
        RecordInput {
            media_id: media_id.map(str::to_string),
            media_title: title.to_string(),
            source_kind: if media_id.is_some() {
                "localFile".to_string()
            } else {
                "link".to_string()
            },
            source_url: if media_id.is_some() {
                None
            } else {
                Some(format!(
                    "https://example.com/watch/{}",
                    title.to_lowercase().replace(' ', "-")
                ))
            },
            position_ms,
            duration_ms: Some(7_200_000),
            participants: vec!["Host".to_string(), "Guest".to_string()],
            room_id: Some("room-1".to_string()),
        }
    }

    #[test]
    fn a_recorded_movie_persists_and_resumes_at_its_position() {
        let dir = std::env::temp_dir().join(format!("mp_resume_{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("dune.mkv");
        std::fs::write(&file, b"movie").expect("write");
        let path = file.to_string_lossy().to_string();

        let runtime = runtime_with_db();
        let views = runtime
            .record_continue_watching(record(Some(&path), "dune.mkv", 640_000))
            .expect("record");
        assert_eq!(views.len(), 1);
        assert!(views[0].can_resume);
        assert_eq!(views[0].candidate.position_ms, 640_000);
        assert_eq!(views[0].candidate.participants.len(), 2);
        assert_eq!(runtime.snapshot().continue_watching.len(), 1);

        let db = runtime.lock().db.clone().expect("db");
        let stored = db.list_continue_watching().expect("rows");
        assert_eq!(stored.len(), 1);

        std::fs::remove_file(&file).expect("remove");
        let views = runtime.refresh_continue_watching().expect("refresh");
        assert!(!views[0].can_resume);
        assert_eq!(views[0].blocked, Some(BlockReason::MediaMissing));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_movie_updates_one_row_instead_of_piling_up() {
        let runtime = runtime_with_db();
        runtime
            .record_continue_watching(record(None, "Big Buck Bunny", 100_000))
            .expect("first");
        let views = runtime
            .record_continue_watching(record(None, "Big Buck Bunny", 400_000))
            .expect("second");
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].candidate.position_ms, 400_000);
        let db = runtime.lock().db.clone().expect("db");
        assert_eq!(db.list_continue_watching().expect("rows").len(), 1);
    }

    #[test]
    fn provider_history_keeps_public_episode_identity_and_refuses_unverified_links() {
        let runtime = runtime_with_db();
        let mut input = record(None, "Show", 70_000);
        input.source_kind = "provider".into();
        input.source_url =
            Some("https://www.netflix.com/title/12345678?v=89012345&tracking=example".into());
        let items = runtime.record_continue_watching(input.clone()).unwrap();
        assert!(items[0].can_resume);
        let saved = runtime
            .provider_resume_candidate(&items[0].candidate.session_id)
            .unwrap();
        assert_eq!(saved.provider_id, "netflix");
        assert_eq!(
            saved.url,
            "https://www.netflix.com/watch/12345678?ep=89012345"
        );
        assert_eq!(saved.position_ms, 70_000);

        input.source_url =
            Some("https://www.netflix.com/watch/12345678?token=synthetic-fixture".into());
        let items = runtime.record_continue_watching(input).unwrap();
        let blocked = items.iter().find(|view| !view.can_resume).unwrap();
        assert!(blocked.candidate.source_label.is_none());
        assert!(runtime
            .provider_resume_candidate(&blocked.candidate.session_id)
            .is_err());
    }

    #[test]
    fn a_private_link_is_stored_without_the_credential_and_never_auto_reopened() {
        let runtime = runtime_with_db();
        let mut input = record(None, "Private Stream", 60_000);
        input.source_url = Some("https://cdn.example.com/stream.m3u8?token=secret123".to_string());
        let views = runtime.record_continue_watching(input).expect("record");
        assert!(!views[0].can_resume);
        assert_eq!(views[0].blocked, Some(BlockReason::PrivateLink));
        // The credential-bearing URL is dropped entirely, not just stripped.
        assert_eq!(views[0].candidate.source_label, None);
    }

    #[test]
    fn dismissing_one_row_leaves_the_others_and_clearing_empties_history() {
        let runtime = runtime_with_db();
        runtime
            .record_continue_watching(record(None, "First Film", 60_000))
            .expect("first");
        runtime
            .record_continue_watching(record(None, "Second Film", 90_000))
            .expect("second");
        let db = runtime.lock().db.clone().expect("db");

        let after = runtime
            .dismiss_continue_watching("website:https://example.com/watch/first-film")
            .expect("dismiss");
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].candidate.media_title, "Second Film");
        assert_eq!(db.list_continue_watching().expect("rows").len(), 1);

        let after = runtime.clear_continue_watching().expect("clear");
        assert!(after.is_empty());
        assert!(db.list_continue_watching().expect("rows").is_empty());
        assert!(runtime.snapshot().continue_watching.is_empty());
    }

    #[test]
    fn leaving_a_playing_party_records_the_movie_and_position() {
        let runtime = runtime_with_db();
        {
            let mut state = runtime.lock();
            state.sync.room_state = "PLAYING".to_string();
            state.player_snapshot.position_ms = 900_000;
            state.player_snapshot.duration_ms = Some(7_200_000);
            state.media = Some(MediaManifest {
                media_id: "media-abc".to_string(),
                filename: "the-film.mkv".to_string(),
                file_size: 12,
                container: Some("matroska".to_string()),
                full_hash: "hash".to_string(),
                quick_fingerprint: QuickFingerprint {
                    file_size: 12,
                    first_hash: "first".to_string(),
                    last_hash: "last".to_string(),
                },
                chunk_size: 4,
                chunk_count: 3,
            });
            runtime.capture_interrupted_session(&mut state);
        }
        let db = runtime.lock().db.clone().expect("db");
        let stored = db.list_continue_watching().expect("rows");
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].media_title, "the-film.mkv");
        assert_eq!(stored[0].position_ms, 900_000);
        assert_eq!(stored[0].source_kind, "localFile");
    }

    #[tokio::test]
    async fn m32b_local_resume_reopens_only_its_exact_file_identity() {
        let runtime = runtime_with_db();
        let dir = std::env::temp_dir().join(format!("mp-m32b-resume-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("owned-media.mp4");
        std::fs::write(&path, b"short synthetic file for stable local identity").unwrap();
        let manifest = build_manifest(&path).unwrap();
        {
            let mut state = runtime.lock();
            state.sync.room_state = "PLAYING".into();
            state.player_snapshot.position_ms = 40_000;
            state.player_snapshot.duration_ms = Some(90_000);
            state.local_media_path = Some(path.to_string_lossy().into());
            state.media = Some(manifest.clone());
            runtime.capture_interrupted_session(&mut state);
        }
        let views = runtime.refresh_continue_watching().unwrap();
        let row = views.first().unwrap();
        assert!(row.can_resume);
        assert!(
            row.candidate.source_label.is_none(),
            "not sent to the frontend"
        );
        assert_ne!(row.candidate.session_id, path.to_string_lossy());
        assert_eq!(
            runtime
                .local_resume_candidate(&row.candidate.session_id)
                .unwrap(),
            (
                path.to_string_lossy().to_string(),
                Some(manifest.media_id),
                40_000
            )
        );

        std::fs::write(&path, b"replacement with its own content identity").unwrap();
        let attempt = runtime
            .begin_owned_creation("ab123456ab123456ab123456ab123456")
            .unwrap();
        let error = runtime
            .create_owned_local_resume(&attempt, &row.candidate.session_id)
            .await
            .unwrap_err();
        assert!(error.contains("no longer matches"), "{error}");
        assert!(
            runtime.snapshot().room.room_id.is_none(),
            "must not start another film or publish an invite"
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!runtime.refresh_continue_watching().unwrap()[0].can_resume);
    }

    #[test]
    fn m32b_preserves_exact_youtube_provider_episode_and_website_identities() {
        let runtime = runtime_with_db();
        let mut input = record(None, "Same display title", 42_000);
        input.duration_ms = Some(90_000);
        input.source_kind = "provider".into();
        input.source_url = Some("https://youtu.be/abcdefghijk".into());
        let youtube = runtime
            .record_continue_watching(input.clone())
            .unwrap()
            .remove(0);
        assert_eq!(youtube.candidate.source_kind, "youtube");
        assert!(
            youtube.can_resume,
            "short videos can still have useful history"
        );
        assert_eq!(
            runtime
                .provider_resume_candidate(&youtube.candidate.session_id)
                .unwrap()
                .url,
            "https://www.youtube.com/watch?v=abcdefghijk"
        );

        for id in ["89012345", "89012346"] {
            input.source_url = Some(format!("https://www.netflix.com/title/12345678?v={id}"));
            let views = runtime.record_continue_watching(input.clone()).unwrap();
            let entry = views
                .iter()
                .find(|view| view.candidate.session_id.ends_with(id))
                .unwrap();
            assert_eq!(entry.candidate.source_kind, "provider");
            assert_eq!(
                runtime
                    .provider_resume_candidate(&entry.candidate.session_id)
                    .unwrap()
                    .url,
                format!("https://www.netflix.com/watch/12345678?ep={id}")
            );
        }

        input.source_kind = "website".into();
        input.source_url = Some("https://cinema.example.com/films/open-film".into());
        let rows = runtime.record_continue_watching(input).unwrap();
        let website = rows
            .iter()
            .find(|row| row.candidate.source_kind == "website")
            .unwrap();
        assert_eq!(
            rows.len(),
            4,
            "same display title must not deduplicate a different source"
        );
        assert!(website.can_resume);
        assert!(runtime
            .provider_resume_candidate(&website.candidate.session_id)
            .is_err());
        assert!(runtime
            .direct_resume_candidate(&website.candidate.session_id)
            .is_err());
    }

    #[test]
    fn a_party_that_never_started_is_not_recorded() {
        let runtime = runtime_with_db();
        {
            let mut state = runtime.lock();
            state.sync.room_state = "PLAYING".to_string();
            state.player_snapshot.position_ms = 0;
            runtime.capture_interrupted_session(&mut state);
        }
        let db = runtime.lock().db.clone().expect("db");
        assert!(db.list_continue_watching().expect("rows").is_empty());
    }
}
