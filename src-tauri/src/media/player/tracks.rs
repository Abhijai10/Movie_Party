//! Track enumeration and selection (M16).
//!
//! libmpv picks a default audio and subtitle track on load, and until M16
//! neither choice was reachable from the app: `CinemaView` passed
//! `subtitlesActive={false}` because nothing on the snapshot knew whether a
//! subtitle was showing. This module owns the *shape* of the answer and the
//! translation from libmpv's `track-list` scalar properties, so both the
//! selection decision and the parse are assertable without a live handle.
//!
//! Track choice is per participant and never synchronised: each device drives
//! its own libmpv instance, so nothing here travels in a playback commit.

use serde::{Deserialize, Serialize};

use std::fs;
use std::path::Path;

use super::PlayerError;

/// The two track kinds a room participant can choose between. Video tracks are
/// deliberately absent: libmpv picks the only video stream a movie carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackKind {
    Audio,
    Subtitle,
}

impl TrackKind {
    /// The libmpv property that selects this kind (`aid` / `sid`).
    pub fn property(self) -> &'static str {
        match self {
            TrackKind::Audio => "aid",
            TrackKind::Subtitle => "sid",
        }
    }

    fn from_mpv_type(value: &str) -> Option<Self> {
        match value {
            "audio" => Some(TrackKind::Audio),
            "sub" => Some(TrackKind::Subtitle),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerTrack {
    pub id: i64,
    pub kind: TrackKind,
    /// ISO 639-1/2 code libmpv reports, e.g. `eng`.
    pub language: Option<String>,
    pub title: Option<String>,
    pub codec: Option<String>,
}

impl PlayerTrack {
    /// What the picker shows. Language first (that is what a person chooses by),
    /// then codec so two English tracks stay distinguishable.
    pub fn label(&self) -> String {
        let language = self
            .language
            .as_deref()
            .map(|code| code.to_ascii_uppercase())
            .or_else(|| self.title.clone())
            .unwrap_or_else(|| format!("Track {}", self.id));
        match self.codec.as_deref() {
            Some(codec) if !codec.is_empty() => {
                format!("{language} · {}", codec.to_ascii_uppercase())
            }
            _ => language,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerTracks {
    pub audio: Vec<PlayerTrack>,
    pub subtitles: Vec<PlayerTrack>,
    /// `None` means no audio/ subtitle is selected (libmpv reports `no`).
    pub selected_audio: Option<i64>,
    pub selected_subtitle: Option<i64>,
}

impl PlayerTracks {
    /// The authoritative "is a subtitle on screen" answer, replacing the
    /// hardcoded `false` CinemaView used to pass to the chat bubble zone.
    pub fn subtitles_active(&self) -> bool {
        self.selected_subtitle.is_some()
    }

    /// Whether `id` names a track of this kind. A selection is only sent to
    /// libmpv when it is in the list that libmpv just reported, so a stale UI
    /// cannot set a track that does not exist.
    pub fn allows(&self, kind: TrackKind, id: Option<i64>) -> bool {
        match (kind, id) {
            // "no" is always a legal instruction: turning subtitles off.
            (_, None) => true,
            (TrackKind::Audio, Some(id)) => self.audio.iter().any(|track| track.id == id),
            (TrackKind::Subtitle, Some(id)) => self.subtitles.iter().any(|track| track.id == id),
        }
    }

    fn list(&self, kind: TrackKind) -> &[PlayerTrack] {
        match kind {
            TrackKind::Audio => &self.audio,
            TrackKind::Subtitle => &self.subtitles,
        }
    }

    pub fn selected(&self, kind: TrackKind) -> Option<i64> {
        match kind {
            TrackKind::Audio => self.selected_audio,
            TrackKind::Subtitle => self.selected_subtitle,
        }
    }

    /// Track ids of one kind, in libmpv's order.
    pub fn ids(&self, kind: TrackKind) -> Vec<i64> {
        self.list(kind).iter().map(|track| track.id).collect()
    }
}

/// libmpv takes `sid`/`aid` as either a track id or the literal `no`.
pub fn selection_properties(kind: TrackKind, id: Option<i64>) -> Vec<(String, String)> {
    let value = match id {
        Some(id) => id.to_string(),
        None => "no".to_string(),
    };
    vec![(kind.property().to_string(), value)]
}

/// One row of libmpv's `track-list`, read through scalar properties
/// (`track-list/N/type`, `/id`, `/lang`, `/title`, `/codec`, `/selected`).
///
/// Every field is optional because libmpv omits the property for tracks that
/// do not carry it, and a read error is indistinguishable from "absent".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawTrack {
    pub id: Option<i64>,
    pub kind: Option<String>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub codec: Option<String>,
    pub selected: bool,
}

/// Turn libmpv's rows into the snapshot the app consumes.
///
/// Rows without an id or with a kind we do not expose (video, attachments) are
/// skipped rather than guessed at, and the order libmpv reported is preserved.
pub fn assemble_tracks(raw: &[RawTrack]) -> PlayerTracks {
    let mut tracks = PlayerTracks::default();
    for row in raw {
        let Some(id) = row.id else { continue };
        let Some(kind) = row.kind.as_deref().and_then(TrackKind::from_mpv_type) else {
            continue;
        };
        let track = PlayerTrack {
            id,
            kind,
            language: non_empty(row.language.as_deref()),
            title: non_empty(row.title.as_deref()),
            codec: non_empty(row.codec.as_deref()),
        };
        match kind {
            TrackKind::Audio => {
                if row.selected && tracks.selected_audio.is_none() {
                    tracks.selected_audio = Some(id);
                }
                tracks.audio.push(track);
            }
            TrackKind::Subtitle => {
                if row.selected && tracks.selected_subtitle.is_none() {
                    tracks.selected_subtitle = Some(id);
                }
                tracks.subtitles.push(track);
            }
        }
    }
    tracks
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value.filter(|text| !text.is_empty()).map(str::to_string)
}

/// Subtitle containers the external-subtitle picker accepts, kept in step with
/// the `--enable-demuxer=...` list in `scripts/build-libmpv-macos.sh`.
///
/// Measured against the bundled runtime in
/// `real_native_surface_e2e::bundled_libmpv_accepts_every_documented_subtitle_container`:
/// `.srt`, `.ass`, `.ssa` and `.vtt` load, select and render. Two limits are
/// real and not papered over:
///
/// - `.sub` covers several formats. SubViewer text loads; MicroDVD content is
///   refused by the bundled libmpv even with its frame-rate header and an
///   explicit `sub-fps`, and surfaces as an external-subtitle error.
/// - `.sup` (PGS bitmaps) has its demuxer and decoder compiled in, but a
///   synthetic minimal PGS stream was refused, so real PGS files are
///   unproven rather than known-good.
pub const EXTERNAL_SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "sup"];

/// A subtitle file has no business being larger than this; refusing early
/// keeps a mistaken 4 GiB movie pick from blocking the player.
pub const MAX_EXTERNAL_SUBTITLE_BYTES: u64 = 16 * 1024 * 1024;

/// `sub-add` flags. `select` makes the new file current; `cached` asks libmpv
/// to demux the file without touching the current selection.
///
/// The flags are only a hint: the bundled runtime selects the track it just
/// added whatever they say, so `MpvPlayer::add_subtitle_file` writes the
/// previous `sid` back by id on the `select = false` path.
pub fn external_subtitle_flags(select: bool) -> &'static str {
    if select {
        "select"
    } else {
        "cached"
    }
}

/// Validate a subtitle path before it is handed to the player.
///
/// Only a local, regular, non-empty file in a container libass understands is
/// accepted. The reason strings are what the participant sees, so each names
/// the actual problem instead of a generic failure.
pub fn validate_external_subtitle(path: &Path) -> Result<(), PlayerError> {
    let refuse = |reason: String| Err(PlayerError::ExternalSubtitle { reason });

    let text = path.to_string_lossy();
    if text.contains("://") {
        return refuse("network locations cannot be loaded as subtitles".to_string());
    }
    if !path.is_absolute() {
        return refuse("choose the file again; the path is not absolute".to_string());
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    let Some(extension) = extension else {
        return refuse("the file has no extension".to_string());
    };
    if !EXTERNAL_SUBTITLE_EXTENSIONS.contains(&extension.as_str()) {
        return refuse(format!(
            ".{extension} is not a subtitle format Movie Party can read ({} are)",
            EXTERNAL_SUBTITLE_EXTENSIONS.join(", ")
        ));
    }
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => return refuse(format!("the file cannot be read: {error}")),
    };
    if !metadata.is_file() {
        return refuse("that path is not a file".to_string());
    }
    if metadata.len() == 0 {
        return refuse("the file is empty".to_string());
    }
    if metadata.len() > MAX_EXTERNAL_SUBTITLE_BYTES {
        return refuse(format!(
            "the file is larger than {} MiB",
            MAX_EXTERNAL_SUBTITLE_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(
        id: i64,
        kind: &str,
        language: Option<&str>,
        codec: Option<&str>,
        selected: bool,
    ) -> RawTrack {
        RawTrack {
            id: Some(id),
            kind: Some(kind.to_string()),
            language: language.map(str::to_string),
            title: None,
            codec: codec.map(str::to_string),
            selected,
        }
    }

    #[test]
    fn a_selected_subtitle_makes_the_subtitle_zone_active() {
        let tracks = assemble_tracks(&[
            raw(1, "video", None, Some("h264"), true),
            raw(2, "audio", Some("eng"), Some("aac"), true),
            raw(3, "sub", Some("eng"), Some("subrip"), true),
        ]);

        assert_eq!(tracks.selected_audio, Some(2));
        assert_eq!(tracks.selected_subtitle, Some(3));
        assert!(tracks.subtitles_active());
        assert_eq!(tracks.ids(TrackKind::Audio), vec![2]);
        assert_eq!(tracks.ids(TrackKind::Subtitle), vec![3]);
    }

    #[test]
    fn a_file_with_no_subtitle_track_reports_inactive() {
        let tracks = assemble_tracks(&[
            raw(1, "video", None, Some("h264"), true),
            raw(2, "audio", Some("eng"), Some("aac"), true),
        ]);

        assert!(!tracks.subtitles_active());
        assert!(tracks.subtitles.is_empty());
    }

    #[test]
    fn video_and_attachment_rows_are_skipped_not_guessed() {
        let tracks = assemble_tracks(&[
            raw(1, "video", None, Some("h264"), true),
            raw(2, "audio", Some("eng"), Some("aac"), true),
            raw(9, "attachment", None, Some("ttf"), false),
        ]);

        assert_eq!(tracks.audio.len(), 1);
        assert!(tracks.subtitles.is_empty());
    }

    #[test]
    fn rows_without_an_id_are_ignored() {
        let mut missing = raw(0, "audio", Some("eng"), Some("aac"), true);
        missing.id = None;
        let tracks = assemble_tracks(&[missing]);

        assert!(tracks.audio.is_empty());
        assert_eq!(tracks.selected_audio, None);
    }

    #[test]
    fn empty_language_and_title_strings_become_absent() {
        let tracks = assemble_tracks(&[raw(2, "audio", Some(""), Some(""), true)]);

        assert_eq!(tracks.audio[0].language, None);
        assert_eq!(tracks.audio[0].codec, None);
        assert_eq!(tracks.audio[0].label(), "Track 2");
    }

    #[test]
    fn a_selection_outside_the_reported_list_is_refused() {
        let tracks = assemble_tracks(&[
            raw(2, "audio", Some("eng"), Some("aac"), true),
            raw(3, "sub", Some("eng"), Some("subrip"), true),
        ]);

        assert!(tracks.allows(TrackKind::Audio, Some(2)));
        assert!(!tracks.allows(TrackKind::Audio, Some(7)));
        // Turning a kind off never needs a track to exist.
        assert!(tracks.allows(TrackKind::Subtitle, None));
    }

    #[test]
    fn selection_properties_use_the_libmpv_names_and_the_no_literal() {
        assert_eq!(
            selection_properties(TrackKind::Subtitle, Some(3)),
            vec![("sid".to_string(), "3".to_string())]
        );
        assert_eq!(
            selection_properties(TrackKind::Audio, None),
            vec![("aid".to_string(), "no".to_string())]
        );
    }

    #[test]
    fn duplicate_selected_rows_keep_the_first_as_authoritative() {
        let tracks = assemble_tracks(&[
            raw(2, "audio", Some("eng"), Some("aac"), true),
            raw(4, "audio", Some("fra"), Some("aac"), true),
        ]);

        assert_eq!(tracks.selected_audio, Some(2));
        assert_eq!(tracks.audio.len(), 2);
    }

    #[test]
    fn labels_prefer_language_then_title_then_id() {
        let mut titled = raw(4, "sub", None, None, false);
        titled.title = Some("Director commentary".to_string());
        let tracks = assemble_tracks(&[titled]);

        assert_eq!(tracks.subtitles[0].label(), "Director commentary");
    }

    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mp-subtitle-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).expect("scratch directory");
        dir
    }

    #[test]
    fn an_existing_subtitle_file_is_accepted() {
        let dir = scratch_dir("accept");
        let file = dir.join("movie.eng.srt");
        fs::write(&file, "1\n00:00:01,000 --> 00:00:02,000\nHello\n").expect("write");

        assert!(
            validate_external_subtitle(&file).is_ok(),
            "an existing .srt must be accepted"
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_network_location_is_refused_before_libmpv_sees_it() {
        let error = validate_external_subtitle(Path::new("https://example.com/movie.srt"))
            .expect_err("URLs are not subtitle files on disk");
        assert!(error.to_string().contains("MP-MEDIA-011"), "{error}");
        assert!(error.to_string().contains("network"), "{error}");
    }

    #[test]
    fn unsupported_extension_empty_file_and_directory_are_refused() {
        let dir = scratch_dir("refuse");

        let wrong_kind = dir.join("notes.txt");
        fs::write(&wrong_kind, "not a subtitle").expect("write");
        let error = validate_external_subtitle(&wrong_kind).expect_err("txt is not a container");
        assert!(error.to_string().contains(".txt"), "{error}");

        let empty = dir.join("empty.srt");
        fs::write(&empty, "").expect("write");
        let error = validate_external_subtitle(&empty).expect_err("empty file");
        assert!(error.to_string().contains("empty"), "{error}");

        let error = validate_external_subtitle(&dir).expect_err("directory");
        assert!(error.to_string().contains("no extension"), "{error}");

        let nested = dir.join("folder.srt");
        fs::create_dir_all(&nested).expect("nested dir");
        let error = validate_external_subtitle(&nested).expect_err("directory named like a file");
        assert!(error.to_string().contains("not a file"), "{error}");

        let missing = dir.join("gone.srt");
        let error = validate_external_subtitle(&missing).expect_err("missing file");
        assert!(error.to_string().contains("cannot be read"), "{error}");

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sub_add_flags_select_only_when_asked() {
        assert_eq!(external_subtitle_flags(true), "select");
        assert_eq!(external_subtitle_flags(false), "cached");
    }
}
