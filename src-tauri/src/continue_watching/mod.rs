//! Continue watching together (M9B).
//!
//! An interrupted party is recorded locally — authorized movie identity,
//! position, participants and the applicable source — so it can be offered
//! again later. Nothing is sent anywhere: the record lives in this device's
//! SQLite database, like the watchlist.
//!
//! ## What is deliberately not stored
//!
//! A browser URL can carry a login (`?token=…`, a signed `sig=…`, HTTP basic
//! auth in the authority). Reopening such a URL later either fails (expired
//! token) or leaks a credential onto disk, so it is never persisted:
//!
//!  - the query string and fragment are always stripped from the stored
//!    label, and
//!  - a URL that looked credentialed is marked `private_link`, which blocks
//!    automatic resume while still letting the user find the movie again by
//!    name.
//!
//! Local files are identified by their path on THIS device. Paths are local
//! data (they are never synced), and the resume check simply asks whether the
//! file is still there.

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const MAX_RECORDED_SESSIONS: usize = 12;
pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_PARTICIPANTS: usize = 8;
pub const MAX_SOURCE_LABEL_CHARS: usize = 512;
/// Below this a pause is not worth resuming (the movie barely started).
pub const MIN_RESUME_POSITION_MS: u64 = 30_000;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ContinueWatchingError {
    #[error("MP-RESUME-001 empty title")]
    EmptyTitle,
    #[error("MP-RESUME-002 title too long")]
    TitleTooLong,
    #[error("MP-RESUME-003 invalid source kind")]
    InvalidSourceKind,
    #[error("MP-RESUME-004 invalid position")]
    InvalidPosition,
    #[error("MP-RESUME-005 too many participants")]
    TooManyParticipants,
    #[error("MP-RESUME-006 unknown session")]
    UnknownSession,
}

/// A recorded, interrupted party.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueCandidate {
    pub session_id: String,
    pub media_id: Option<String>,
    pub media_title: String,
    /// Local file, direct progressive video, public YouTube, website, or provider.
    pub source_kind: String,
    /// Human label with any query string stripped; `None` when the source had
    /// credentials and must not be reopened automatically.
    pub source_label: Option<String>,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub participants: Vec<String>,
    pub updated_at_ms: i64,
    pub room_id: Option<String>,
    /// True only for a saved observed checkpoint whose ordinary retirement or
    /// confirmed completion has not yet been committed. Old history is ordinary.
    #[serde(default, skip_serializing_if = "history_marker_is_clear")]
    pub interrupted_playback: bool,
}

fn history_marker_is_clear(value: &bool) -> bool {
    !*value
}

/// Why a recorded session cannot be resumed automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlockReason {
    /// The local file moved or was deleted.
    MediaMissing,
    /// The source URL carried credentials (login, token, signature).
    PrivateLink,
    /// Nothing identifies the source any more (provider session only).
    UnknownSource,
    /// The movie was effectively finished when the party ended.
    Finished,
}

/// What the UI should offer for one candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeDecision {
    pub can_resume: bool,
    pub blocked: Option<BlockReason>,
    pub position_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedUrl {
    /// Scheme, host and path only — safe to store and show.
    pub display: String,
    /// The URL carried (or appeared to carry) a credential.
    pub had_credentials: bool,
}

/// Parameter names that carry a login on otherwise public-looking URLs.
const CREDENTIAL_KEYS: &[&str] = &[
    "token",
    "access_token",
    "auth",
    "authorization",
    "sig",
    "signature",
    "key",
    "api_key",
    "password",
    "pass",
    "pwd",
    "session",
    "sessionid",
    "session_id",
    "code",
    "jwt",
    "bearer",
    "cookie",
    "ticket",
];

fn looks_like_credential_pair(pair: &str) -> bool {
    let key = pair
        .split('=')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    CREDENTIAL_KEYS.iter().any(|candidate| key == *candidate)
}

/// Reduce a source URL to something safe to keep: scheme + host + path, with
/// the query string and fragment dropped, and a flag saying whether anything
/// in the original looked like a credential.
pub fn sanitize_source_url(raw: &str) -> SanitizedUrl {
    let parsed = url::Url::parse(raw.trim()).ok();
    match parsed {
        Some(url) => {
            let had_credentials = !url.username().is_empty()
                || url.password().is_some()
                || url
                    .query_pairs()
                    .any(|(key, _)| CREDENTIAL_KEYS.contains(&key.to_ascii_lowercase().as_str()))
                || url
                    .query()
                    .map(|query| query.split('&').any(looks_like_credential_pair))
                    .unwrap_or(false);
            let mut display = String::new();
            display.push_str(url.scheme());
            display.push_str("://");
            if let Some(host) = url.host_str() {
                display.push_str(host);
            }
            display.push_str(url.path());
            SanitizedUrl {
                display,
                had_credentials,
            }
        }
        None => SanitizedUrl {
            // Not a URL at all: keep the text but treat a non-empty string
            // carrying '=' or '@' as credential-bearing, not a clean label.
            display: raw.trim().chars().take(MAX_SOURCE_LABEL_CHARS).collect(),
            had_credentials: raw.contains('=') || raw.contains('@'),
        },
    }
}

/// Only validated official content identities may be automatically offered
/// again. The existing provider parser keeps public title selectors only.
pub fn provider_source(raw: &str) -> Option<crate::providers::content::ContentIdentity> {
    if sanitize_source_url(raw).had_credentials {
        return None;
    }
    ["netflix", "prime", "jiohotstar", "youtube"]
        .into_iter()
        .find_map(|provider| crate::providers::content::parse_content(provider, raw).ok())
}

/// A filesystem path is never a content ID. Legacy history may have kept
/// only a path in the media-id slot; new records keep their separate identity.
pub fn local_resume_path(candidate: &ContinueCandidate) -> Option<&str> {
    if candidate.source_kind != "localFile" {
        return None;
    }
    candidate
        .source_label
        .as_deref()
        .and_then(local_path)
        .or_else(|| candidate.media_id.as_deref().and_then(local_path))
}

fn local_path(path: &str) -> Option<&str> {
    (!path.is_empty()
        && !path.chars().any(char::is_control)
        && std::path::Path::new(path).is_absolute())
    .then_some(path)
}

/// No automatic playback is inferred from a stored website. At most keep
/// its previously sanitized, shareable public address as local history.
pub fn website_source(raw: &str) -> Option<String> {
    let safe = crate::providers::generic_source::SafeDestination::parse(raw.trim()).ok()?;
    safe.shareable_address()
        .filter(|address| address.starts_with("https://"))
        .map(str::to_owned)
}

pub fn saved_provider_identity(
    candidate: &ContinueCandidate,
) -> Option<crate::providers::content::ContentIdentity> {
    let identity = provider_source(candidate.source_label.as_deref()?)?;
    if (candidate.source_kind == "youtube" && identity.provider_id != "youtube")
        || candidate.session_id != format!("provider:{}", identity.allowed_url)
    {
        return None;
    }
    Some(identity)
}

fn is_valid_source_kind(kind: &str) -> bool {
    matches!(
        kind,
        "localFile" | "provider" | "link" | "website" | "companion" | "directVideo" | "youtube"
    )
}

/// Validate and normalize a session the UI (or the runtime itself) records.
pub fn new_candidate(
    input: ContinueCandidate,
    now_ms: i64,
) -> Result<ContinueCandidate, ContinueWatchingError> {
    if input.media_title.trim().is_empty() {
        return Err(ContinueWatchingError::EmptyTitle);
    }
    if input.media_title.chars().count() > MAX_TITLE_CHARS {
        return Err(ContinueWatchingError::TitleTooLong);
    }
    if !is_valid_source_kind(&input.source_kind) {
        return Err(ContinueWatchingError::InvalidSourceKind);
    }
    if input.position_ms == 0 {
        return Err(ContinueWatchingError::InvalidPosition);
    }
    if input.participants.len() > MAX_PARTICIPANTS {
        return Err(ContinueWatchingError::TooManyParticipants);
    }
    if let Some(duration) = input.duration_ms {
        if duration > 0 && input.position_ms > duration {
            return Err(ContinueWatchingError::InvalidPosition);
        }
    }
    let (source_kind, source_label) = match input.source_kind.as_str() {
        "directVideo" => ("directVideo", None),
        "localFile" => (
            "localFile",
            input
                .source_label
                .as_deref()
                .and_then(local_path)
                .map(str::to_owned),
        ),
        "provider" | "companion" | "youtube" => {
            let identity = input.source_label.as_deref().and_then(provider_source);
            if input.source_kind == "youtube"
                && identity
                    .as_ref()
                    .is_some_and(|value| value.provider_id != "youtube")
            {
                return Err(ContinueWatchingError::InvalidSourceKind);
            }
            let kind = if identity
                .as_ref()
                .is_some_and(|value| value.provider_id == "youtube")
            {
                "youtube"
            } else {
                input.source_kind.as_str()
            };
            (kind, identity.map(|value| value.allowed_url))
        }
        "link" | "website" => (
            "website",
            input.source_label.as_deref().and_then(website_source),
        ),
        _ => return Err(ContinueWatchingError::InvalidSourceKind),
    };
    let source_kind = source_kind.to_owned();
    Ok(ContinueCandidate {
        media_title: input.media_title.trim().to_string(),
        source_kind,
        source_label,
        participants: input
            .participants
            .into_iter()
            .map(|name| name.trim().chars().take(80).collect::<String>())
            .filter(|name| !name.is_empty())
            .take(MAX_PARTICIPANTS)
            .collect(),
        updated_at_ms: if input.updated_at_ms > 0 {
            input.updated_at_ms
        } else {
            now_ms
        },
        ..input
    })
}

/// Decide what the UI may offer for a recorded session.
///
/// `media_exists` is injected so the local-file check is testable and so the
/// storage layer stays free of filesystem calls.
pub fn resume_decision(
    candidate: &ContinueCandidate,
    media_exists: impl Fn(&str) -> bool,
) -> ResumeDecision {
    let position_ms = candidate.position_ms;
    if let Some(duration) = candidate.duration_ms {
        let margin = (duration / 20).clamp(1_000, 2 * 60 * 1_000);
        if duration > 0 && position_ms.saturating_add(margin) >= duration {
            return ResumeDecision {
                can_resume: false,
                blocked: Some(BlockReason::Finished),
                position_ms,
            };
        }
    }
    let resume_floor = candidate
        .duration_ms
        .filter(|duration| *duration > 0)
        .map_or(MIN_RESUME_POSITION_MS, |duration| {
            (duration / 10).clamp(1_000, MIN_RESUME_POSITION_MS)
        });
    if position_ms < resume_floor {
        return ResumeDecision {
            can_resume: false,
            blocked: Some(BlockReason::Finished),
            position_ms,
        };
    }
    match candidate.source_kind.as_str() {
        "directVideo" => {
            let known = candidate.media_id.as_deref().is_some_and(|id| {
                crate::media::direct::DirectIdentity::recognizes_media_id(id)
                    && candidate.session_id == format!("media:{id}")
            }) && candidate
                .duration_ms
                .is_some_and(|duration| duration > position_ms);
            ResumeDecision {
                can_resume: known,
                blocked: (!known).then_some(BlockReason::UnknownSource),
                position_ms,
            }
        }
        "localFile" => {
            let exists = local_resume_path(candidate).is_some_and(media_exists);
            ResumeDecision {
                can_resume: exists,
                blocked: if exists {
                    None
                } else {
                    Some(BlockReason::MediaMissing)
                },
                position_ms,
            }
        }
        "provider" | "companion" | "youtube" => {
            // Legacy title-only rows lost public episode parameters. A known
            // public destination is only an offer to recheck/reopen by choice.
            let known = saved_provider_identity(candidate).is_some();
            ResumeDecision {
                can_resume: known,
                blocked: if known {
                    None
                } else {
                    Some(BlockReason::UnknownSource)
                },
                position_ms,
            }
        }
        "website" | "link" => {
            let known = candidate
                .source_label
                .as_deref()
                .and_then(website_source)
                .is_some();
            ResumeDecision {
                can_resume: known,
                blocked: (!known).then_some(if candidate.source_label.is_none() {
                    BlockReason::PrivateLink
                } else {
                    BlockReason::UnknownSource
                }),
                position_ms,
            }
        }
        _ => ResumeDecision {
            can_resume: false,
            blocked: Some(BlockReason::UnknownSource),
            position_ms,
        },
    }
}

/// What the UI sends when a party is interrupted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordInput {
    pub media_id: Option<String>,
    pub media_title: String,
    pub source_kind: String,
    /// Raw URL from the room; the backend sanitizes it before storing.
    pub source_url: Option<String>,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub participants: Vec<String>,
    pub room_id: Option<String>,
}

/// One row of the Continue watching list, with the decision already made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeView {
    #[serde(flatten)]
    pub candidate: ContinueCandidate,
    pub can_resume: bool,
    pub blocked: Option<BlockReason>,
}

/// Keep the newest `MAX_RECORDED_SESSIONS` records; older ones are dropped.
pub fn bound_candidates(mut candidates: Vec<ContinueCandidate>) -> Vec<ContinueCandidate> {
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.updated_at_ms));
    candidates.truncate(MAX_RECORDED_SESSIONS);
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(kind: &str, label: Option<&str>) -> ContinueCandidate {
        #[cfg(windows)]
        let path = r"C:\Movies\dune.mkv";
        #[cfg(not(windows))]
        let path = "/Movies/dune.mkv";
        ContinueCandidate {
            session_id: "session-1".to_string(),
            media_id: Some(path.to_string()),
            media_title: "Dune".to_string(),
            source_kind: kind.to_string(),
            source_label: label.map(|value| value.to_string()),
            position_ms: 600_000,
            duration_ms: Some(7_200_000),
            participants: vec!["Ada".to_string(), "Grace".to_string()],
            updated_at_ms: 1_000,
            room_id: Some("room-1".to_string()),
            interrupted_playback: false,
        }
    }

    #[test]
    fn a_local_file_resumes_only_while_the_file_is_there() {
        let entry = candidate("localFile", None);
        let present = resume_decision(&entry, |path| path.ends_with("dune.mkv"));
        assert!(present.can_resume);
        assert_eq!(present.blocked, None);

        let missing = resume_decision(&entry, |_| false);
        assert!(!missing.can_resume);
        assert_eq!(missing.blocked, Some(BlockReason::MediaMissing));
    }

    #[test]
    fn tokens_and_signatures_are_stripped_and_flagged() {
        let sanitized = sanitize_source_url("https://tube.example/watch?v=abc&token=secret-value");
        assert!(sanitized.had_credentials);
        assert_eq!(sanitized.display, "https://tube.example/watch");

        let signed = sanitize_source_url("https://cdn.example/movie.m3u8?sig=deadbeef&exp=99");
        assert!(signed.had_credentials);
        assert_eq!(signed.display, "https://cdn.example/movie.m3u8");

        let basic = sanitize_source_url("https://user:pass@example.com/player/42");
        assert!(basic.had_credentials);
        assert_eq!(basic.display, "https://example.com/player/42");

        let clean = sanitize_source_url("https://example.com/player/42?episode=3");
        assert!(!clean.had_credentials);
        assert_eq!(clean.display, "https://example.com/player/42");
    }

    #[test]
    fn a_credentialed_link_is_kept_by_name_but_never_auto_reopened() {
        let recorded = new_candidate(
            candidate("link", Some("https://tube.example/watch?v=1&token=secret")),
            5_000,
        )
        .expect("valid");
        assert_eq!(
            recorded.source_label, None,
            "the credential must not be stored"
        );

        let decision = resume_decision(&recorded, |_| true);
        assert!(!decision.can_resume);
        assert_eq!(decision.blocked, Some(BlockReason::PrivateLink));
        // The movie is still identified, so the user can find it again.
        assert_eq!(recorded.media_title, "Dune");
    }

    #[test]
    fn a_clean_website_can_offer_a_manual_room_without_guessing_a_query_episode() {
        let recorded = new_candidate(
            candidate("link", Some("https://example.com/player/42")),
            5_000,
        )
        .expect("valid");
        assert_eq!(
            recorded.source_label.as_deref(),
            Some("https://example.com/player/42")
        );
        let decision = resume_decision(&recorded, |_| false);
        assert!(decision.can_resume);
        assert_eq!(decision.blocked, None);
        assert_eq!(recorded.source_kind, "website");
        assert!(website_source("https://example.com/player/42?ep=3").is_none());
    }

    #[test]
    fn p1_resume_identifies_the_video_without_retaining_any_url() {
        let mut input = candidate(
            "directVideo",
            Some("https://example.com/path?private=ignored"),
        );
        input.duration_ms = Some(600_000);
        input.position_ms = 180_000;
        for (version, supported) in [
            ("1", true),
            ("2", true),
            ("02", false),
            ("3", true),
            ("4", true),
            ("5", true),
            // W2 introduces the separately negotiated sampled full-length
            // HLS identity; syntactic history eligibility is not a claim of
            // local platform playback. Native CheckDirect revalidates both.
            ("6", true),
            ("06", false),
            // Canonical v7 selected-master history is an opaque offer only.
            // Re-supply still needs the same supported native identity,
            // edition, timeline, current frame and independent audio proof.
            ("7", true),
            ("07", false),
            ("8", false),
        ] {
            let media_id = format!("direct-v{version}:{}", "a".repeat(64));
            input.session_id = format!("media:{media_id}");
            input.media_id = Some(media_id);
            let mut stored = new_candidate(input.clone(), 1).unwrap();
            assert!(stored.source_label.is_none());
            assert_eq!(resume_decision(&stored, |_| false).can_resume, supported);
            stored.session_id = "different source".into();
            assert!(!resume_decision(&stored, |_| false).can_resume);
            stored.media_id = Some("title or file path is not identity".into());
            assert!(!resume_decision(&stored, |_| false).can_resume);
        }
    }

    #[test]
    fn provider_sessions_are_never_reopened_automatically() {
        let recorded = new_candidate(
            candidate("provider", Some("https://www.youtube.com/watch?v=abc")),
            5_000,
        )
        .expect("valid");
        let decision = resume_decision(&recorded, |_| true);
        assert!(!decision.can_resume);
        assert_eq!(decision.blocked, Some(BlockReason::UnknownSource));
    }

    #[test]
    fn a_finished_or_barely_started_movie_is_not_offered() {
        let mut entry = candidate("localFile", None);
        entry.position_ms = 7_120_000; // within two minutes of the end
        assert_eq!(
            resume_decision(&entry, |_| true).blocked,
            Some(BlockReason::Finished)
        );

        entry.position_ms = 5_000; // five seconds in
        assert_eq!(
            resume_decision(&entry, |_| true).blocked,
            Some(BlockReason::Finished)
        );

        entry.position_ms = 40_000;
        assert!(resume_decision(&entry, |_| true).can_resume);
    }

    #[test]
    fn invalid_records_are_refused_with_mp_codes() {
        let mut blank = candidate("localFile", None);
        blank.media_title = "   ".to_string();
        assert_eq!(
            new_candidate(blank, 1).unwrap_err(),
            ContinueWatchingError::EmptyTitle
        );

        let mut bad_kind = candidate("ftp", None);
        bad_kind.source_kind = "ftp".to_string();
        assert_eq!(
            new_candidate(bad_kind, 1).unwrap_err(),
            ContinueWatchingError::InvalidSourceKind
        );

        let mut zero = candidate("localFile", None);
        zero.position_ms = 0;
        assert_eq!(
            new_candidate(zero, 1).unwrap_err(),
            ContinueWatchingError::InvalidPosition
        );

        let mut past_end = candidate("localFile", None);
        past_end.position_ms = 9_000_000;
        assert_eq!(
            new_candidate(past_end, 1).unwrap_err(),
            ContinueWatchingError::InvalidPosition
        );
    }

    #[test]
    fn only_the_newest_sessions_are_kept() {
        let many: Vec<ContinueCandidate> = (0..(MAX_RECORDED_SESSIONS as i64 + 5))
            .map(|index| ContinueCandidate {
                session_id: format!("session-{index}"),
                updated_at_ms: index,
                ..candidate("localFile", None)
            })
            .collect();
        let bounded = bound_candidates(many);
        assert_eq!(bounded.len(), MAX_RECORDED_SESSIONS);
        assert_eq!(bounded[0].updated_at_ms, MAX_RECORDED_SESSIONS as i64 + 4);
    }

    #[test]
    fn records_serialize_with_camel_case_for_the_ui() {
        let value = serde_json::to_value(candidate("localFile", None)).expect("json");
        assert!(value.get("sessionId").is_some());
        assert!(value.get("positionMs").is_some());
        assert!(value.get("sourceKind").is_some());
    }

    #[test]
    fn interrupted_playback_marker_roundtrips_and_legacy_rows_stay_ordinary() {
        let mut entry = candidate("localFile", None);
        let old = serde_json::to_value(&entry).unwrap();
        assert!(old.get("interruptedPlayback").is_none());
        let parsed: ContinueCandidate = serde_json::from_value(old).unwrap();
        assert!(!parsed.interrupted_playback);
        entry.interrupted_playback = true;
        let active = serde_json::to_value(&entry).unwrap();
        assert_eq!(active["interruptedPlayback"], serde_json::Value::Bool(true));
        let parsed: ContinueCandidate = serde_json::from_value(active).unwrap();
        assert_eq!(parsed, entry);
    }
}
