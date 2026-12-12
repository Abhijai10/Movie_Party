//! The desktop command surface for the M15 advanced playback modes.
//!
//! Each Tauri command is a one-line wrapper over a plain method on
//! [`PlaybackAdvancedState`], so the behaviour is unit-tested without building a
//! Tauri app. Every method returns the whole snapshot: the panel never has to
//! guess what the state became.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::media::player::native_surface::NativeVideoSurfaceState;
use crate::media::quality::{AdvancedMode, ModeBudget, ModeGateReport, QualityMode, QualityTier};
use crate::media::sharing::{ShareCandidate, ShareError, SharePolicy, SharePrivacyState};
use crate::playback::advanced::{AdvancedCommand, AdvancedOutcome, AdvancedPlayback};
use crate::playback::contract::AdapterKind;
use crate::playback::measure::{self, Timing};
use crate::playback::pip::{self, PipState, PipSupport};
use crate::playback::subtitles::{SubtitleFormat, SubtitlePresentation, SubtitleStyle};

/// The height the UI reports for the media it is about to play. Until a room
/// says otherwise the panel assumes a plain 1080p source.
pub const DEFAULT_SOURCE_HEIGHT: u32 = 1080;

/// A mode's budget, so the panel can tell the host what "measured" means.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModeBudgetView {
    pub mode: AdvancedMode,
    pub max_latency_p95_ms: f64,
    pub max_cpu_delta_percent: f32,
    pub max_drift_ms: i64,
    pub min_samples: u32,
}

impl From<AdvancedMode> for ModeBudgetView {
    fn from(mode: AdvancedMode) -> Self {
        let budget = ModeBudget::for_mode(mode);
        Self {
            mode,
            max_latency_p95_ms: budget.max_latency_p95_ms,
            max_cpu_delta_percent: budget.max_cpu_delta_percent,
            max_drift_ms: budget.max_drift_ms,
            min_samples: budget.min_samples,
        }
    }
}

/// A refusal the panel shows verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SurfaceRefusal {
    pub code: String,
    pub reason: String,
}

/// Everything the Playback panel renders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackAdvancedSnapshot {
    pub quality_mode: QualityMode,
    pub quality_tier: QualityTier,
    pub source_height: u32,
    pub ladder: Vec<QualityTier>,
    pub subtitles: SubtitlePresentation,
    pub pip: PipState,
    pub sharing: SharePrivacyState,
    pub modes: Vec<ModeGateReport>,
    pub budgets: Vec<ModeBudgetView>,
    pub last_refusal: Option<SurfaceRefusal>,
}

/// The measured cost of each decision path, as the panel's "Run measurement".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeasurementReport {
    pub quality: TimingView,
    pub subtitles: TimingView,
    pub picture_in_picture: TimingView,
    /// Modes whose decision path stayed inside its latency budget.
    pub within_budget: Vec<AdvancedMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingView {
    pub samples: u32,
    pub p95_us: u64,
    pub max_us: u64,
}

impl From<Timing> for TimingView {
    fn from(timing: Timing) -> Self {
        Self {
            samples: timing.samples,
            p95_us: timing.p95_us,
            max_us: timing.max_us,
        }
    }
}

struct Surfaces {
    playback: AdvancedPlayback,
    shares: SharePolicy,
    last_refusal: Option<SurfaceRefusal>,
}

impl Default for Surfaces {
    fn default() -> Self {
        Self {
            playback: AdvancedPlayback::new(DEFAULT_SOURCE_HEIGHT),
            shares: SharePolicy::new(),
            last_refusal: None,
        }
    }
}

/// Managed state for the advanced surfaces.
#[derive(Default)]
pub struct PlaybackAdvancedState {
    inner: Mutex<Surfaces>,
}

impl PlaybackAdvancedState {
    pub fn new() -> Self {
        Self::default()
    }

    fn snapshot_of(surfaces: &Surfaces) -> PlaybackAdvancedSnapshot {
        PlaybackAdvancedSnapshot {
            quality_mode: surfaces.playback.quality().mode(),
            quality_tier: surfaces.playback.quality().current(),
            source_height: surfaces.playback.quality().source_height(),
            ladder: surfaces.playback.quality().ladder().to_vec(),
            subtitles: surfaces.playback.subtitles().clone(),
            pip: surfaces.playback.pip().clone(),
            sharing: surfaces.shares.state().clone(),
            modes: surfaces.playback.gate().report(),
            budgets: AdvancedMode::ALL
                .iter()
                .copied()
                .map(ModeBudgetView::from)
                .collect(),
            last_refusal: surfaces.last_refusal.clone(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Surfaces> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn record(&self, surfaces: &mut Surfaces, outcome: AdvancedOutcome) {
        surfaces.last_refusal = match outcome {
            AdvancedOutcome::Refused { code, reason } => Some(SurfaceRefusal { code, reason }),
            _ => None,
        };
    }

    pub fn snapshot(&self) -> PlaybackAdvancedSnapshot {
        Self::snapshot_of(&self.lock())
    }

    /// The room told us what it is about to play.
    pub fn note_source(
        &self,
        source_height: u32,
        adapter: AdapterKind,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        let height = source_height.max(1);
        surfaces.playback.on_route_changed(height);
        let _ = adapter;
        Self::snapshot_of(&surfaces)
    }

    /// "original" (the default) or "adaptive" (honoured only with evidence).
    pub fn set_quality_mode(&self, mode: &str) -> Result<PlaybackAdvancedSnapshot, String> {
        let mode = match mode {
            "original" => QualityMode::Original,
            "adaptive" => QualityMode::Adaptive,
            other => return Err(format!("unknown quality mode: {other}")),
        };
        let mut surfaces = self.lock();
        let outcome = surfaces.playback.subscribe_quality(mode);
        self.record(&mut surfaces, outcome);
        Ok(Self::snapshot_of(&surfaces))
    }

    /// Pick one tier explicitly; `original` returns to the file as it is.
    pub fn set_quality_tier(
        &self,
        tier: QualityTier,
        adapter: AdapterKind,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        let outcome = surfaces
            .playback
            .apply(Some(adapter), AdvancedCommand::SetQuality(tier));
        self.record(&mut surfaces, outcome);
        Self::snapshot_of(&surfaces)
    }

    /// Apply a subtitle style on the surface that owns the picture.
    pub fn set_subtitle_style(
        &self,
        style: SubtitleStyle,
        adapter: AdapterKind,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        let outcome = surfaces
            .playback
            .apply(Some(adapter), AdvancedCommand::SetSubtitleStyle(style));
        self.record(&mut surfaces, outcome);
        Self::snapshot_of(&surfaces)
    }

    /// M16: record what libmpv actually has selected, so the snapshot's
    /// `subtitles.active` is a fact rather than an assumption.
    pub fn note_subtitle_selection(
        &self,
        tracks: &crate::media::player::PlayerTracks,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        let selected = tracks.selected_subtitle.and_then(|id| {
            tracks
                .subtitles
                .iter()
                .find(|track| track.id == id)
                .cloned()
        });
        let format = selected
            .as_ref()
            .and_then(|track| track.codec.as_deref())
            .map(crate::playback::subtitles::SubtitleFormat::from_codec);
        surfaces.playback.note_subtitle_tracks(
            selected.is_some(),
            format,
            selected.as_ref().and_then(|track| track.language.clone()),
        );
        Self::snapshot_of(&surfaces)
    }

    /// M17A: the media this snapshot described is gone (the party was left or
    /// a different one opened), so no track of it may stay claimed as showing.
    pub fn forget_media_tracks(&self) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.playback.note_subtitle_tracks(false, None, None);
        Self::snapshot_of(&surfaces)
    }

    /// Enter or leave picture-in-picture for the playing surface.
    pub fn set_picture_in_picture(
        &self,
        enabled: bool,
        adapter: AdapterKind,
        playing: bool,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.playback.note_playback_state(playing);
        let command = if enabled {
            AdvancedCommand::EnterPictureInPicture
        } else {
            AdvancedCommand::ExitPictureInPicture
        };
        let outcome = surfaces.playback.apply(Some(adapter), command);
        self.record(&mut surfaces, outcome);
        Self::snapshot_of(&surfaces)
    }

    /// The floating window could not open: leave PiP and say why. The panel
    /// must never show an active PiP that has no window behind it.
    pub fn refuse_picture_in_picture(
        &self,
        adapter: AdapterKind,
        playing: bool,
        error: pip::PipError,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.playback.note_playback_state(playing);
        let outcome = surfaces
            .playback
            .apply(Some(adapter), AdvancedCommand::ExitPictureInPicture);
        self.record(&mut surfaces, outcome);
        surfaces.last_refusal = Some(SurfaceRefusal {
            code: error.code().to_string(),
            reason: error.to_string(),
        });
        Self::snapshot_of(&surfaces)
    }

    /// Share one local, unprotected file with the room, or refuse and say why.
    pub fn grant_share(
        &self,
        candidate: ShareCandidate,
    ) -> Result<PlaybackAdvancedSnapshot, String> {
        let mut surfaces = self.lock();
        match surfaces
            .shares
            .grant(candidate, crate::media::transcode::now_ms())
        {
            Ok(_) => {
                surfaces.last_refusal = None;
                Ok(Self::snapshot_of(&surfaces))
            }
            Err(error) => {
                surfaces.last_refusal = Some(SurfaceRefusal {
                    code: error.code().to_string(),
                    reason: error.to_string(),
                });
                Err(share_error_copy(error).to_string())
            }
        }
    }

    pub fn revoke_share(&self) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.shares.revoke();
        Self::snapshot_of(&surfaces)
    }

    /// Measure the decision paths that can be measured on this machine.
    pub fn run_measurement(&self) -> MeasurementReport {
        let quality = measure::adaptive_decision_timing(2_000);
        let subtitles = measure::subtitle_mapping_timing(2_000);
        let picture_in_picture = measure::pip_authorize_timing(2_000);
        let within_budget = AdvancedMode::ALL
            .iter()
            .copied()
            .filter(|mode| match mode {
                AdvancedMode::AdaptiveQuality => {
                    quality.within_budget(*mode) && subtitles.within_budget(*mode)
                }
                AdvancedMode::PictureInPicture => picture_in_picture.within_budget(*mode),
                // Encode and stream cost is not measurable without a real
                // player and encoder, so these never claim a passing budget.
                AdvancedMode::AuthorizedTranscode | AdvancedMode::UnprotectedSharing => false,
            })
            .collect();
        MeasurementReport {
            quality: quality.into(),
            subtitles: subtitles.into(),
            picture_in_picture: picture_in_picture.into(),
            within_budget,
        }
    }
}

fn share_error_copy(error: ShareError) -> &'static str {
    match error {
        ShareError::NoConsent => "Choose the film again and confirm sharing to continue.",
        ShareError::Protected => "This media is protected, so it cannot be shared with the room.",
        ShareError::NotLocal => "Only a file on this computer can be shared with the room.",
    }
}

#[tauri::command]
pub fn playback_advanced_snapshot(
    state: tauri::State<'_, PlaybackAdvancedState>,
) -> PlaybackAdvancedSnapshot {
    state.snapshot()
}

#[tauri::command]
pub fn note_playback_advanced_source(
    state: tauri::State<'_, PlaybackAdvancedState>,
    source_height: u32,
    adapter: AdapterKind,
) -> PlaybackAdvancedSnapshot {
    state.note_source(source_height, adapter)
}

#[tauri::command]
pub fn set_playback_quality_mode(
    state: tauri::State<'_, PlaybackAdvancedState>,
    mode: String,
) -> Result<PlaybackAdvancedSnapshot, String> {
    state.set_quality_mode(&mode)
}

#[tauri::command]
pub fn set_playback_quality_tier(
    state: tauri::State<'_, PlaybackAdvancedState>,
    tier: QualityTier,
    adapter: AdapterKind,
) -> PlaybackAdvancedSnapshot {
    state.set_quality_tier(tier, adapter)
}

/// M16: store the subtitle style *and* apply it to the live player.
///
/// Until M16 the style was written into a snapshot while libmpv kept rendering
/// with its own defaults, so the settings form appeared to work and the picture
/// never changed. The properties now go through the player handle that owns the
/// surface, and a refusal is reported to the caller instead of being swallowed.
#[tauri::command]
pub fn set_playback_subtitle_style(
    state: tauri::State<'_, PlaybackAdvancedState>,
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
    style: SubtitleStyle,
    adapter: AdapterKind,
) -> Result<PlaybackAdvancedSnapshot, String> {
    let snapshot = state.set_subtitle_style(style, adapter);
    if adapter != AdapterKind::NativeLibmpv {
        // Web players own their subtitle rendering; there is no host property.
        return Ok(snapshot);
    }
    if !runtime.has_live_player() {
        // Nothing is loaded yet. The caller keeps the preference and applies it
        // when the picture starts (CinemaView does this on entry).
        return Ok(snapshot);
    }
    let tracks = runtime.playback_tracks().unwrap_or_default();
    let properties = snapshot
        .subtitles
        .style
        .mpv_properties(subtitle_format(&tracks));
    runtime.apply_player_properties(&properties)?;
    Ok(state.note_subtitle_selection(&tracks))
}

/// The format of the subtitle libmpv currently has selected, which decides how
/// much of the style may be overridden.
fn subtitle_format(tracks: &crate::media::player::PlayerTracks) -> SubtitleFormat {
    tracks
        .selected_subtitle
        .and_then(|id| tracks.subtitles.iter().find(|track| track.id == id))
        .and_then(|track| track.codec.as_deref())
        .map(SubtitleFormat::from_codec)
        .unwrap_or(SubtitleFormat::Plain)
}

/// M16: the audio and subtitle tracks the loaded movie carries, as libmpv
/// reports them.
#[tauri::command]
pub fn playback_tracks(
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
) -> Result<crate::media::player::PlayerTracks, String> {
    runtime.playback_tracks()
}

/// M16: choose a track on this device. Pass no id to turn the kind off.
#[tauri::command]
pub fn select_playback_track(
    state: tauri::State<'_, PlaybackAdvancedState>,
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
    kind: crate::media::player::TrackKind,
    id: Option<i64>,
) -> Result<crate::media::player::PlayerTracks, String> {
    let tracks = runtime.select_playback_track(kind, id)?;
    // The chat bubble zone follows the real selection, not a guess.
    state.note_subtitle_selection(&tracks);
    Ok(tracks)
}

/// M17A: load a subtitle file the participant picked on this device.
///
/// The file is `sub-add`ed to the live player and the returned list is read
/// back from libmpv, so a file it refused or could not parse never appears as
/// a selectable track. `select` defaults to selecting the new file.
#[tauri::command]
pub fn add_external_subtitle(
    state: tauri::State<'_, PlaybackAdvancedState>,
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
    path: String,
    select: Option<bool>,
) -> Result<crate::media::player::PlayerTracks, String> {
    let tracks =
        runtime.add_external_subtitle(std::path::Path::new(&path), select.unwrap_or(true))?;
    state.note_subtitle_selection(&tracks);
    Ok(tracks)
}

#[tauri::command]
pub fn set_playback_picture_in_picture(
    state: tauri::State<'_, PlaybackAdvancedState>,
    surface: tauri::State<'_, NativeVideoSurfaceState>,
    app: tauri::AppHandle,
    enabled: bool,
    adapter: AdapterKind,
    playing: bool,
) -> PlaybackAdvancedSnapshot {
    let snapshot = state.set_picture_in_picture(enabled, adapter, playing);
    // Refused upstream (not playing, unsupported adapter): nothing to move.
    if snapshot.pip.active != enabled {
        return snapshot;
    }
    // Web players run the page's own document PiP; only the native surface
    // needs a floating window from us.
    if pip::support_for(adapter) != PipSupport::NativeWindow {
        return snapshot;
    }
    match surface.set_picture_in_picture(&app, enabled) {
        Ok(()) => snapshot,
        Err(error) => state.refuse_picture_in_picture(
            adapter,
            playing,
            pip::PipError::Window(error.to_string()),
        ),
    }
}

#[tauri::command]
pub fn grant_playback_share(
    state: tauri::State<'_, PlaybackAdvancedState>,
    candidate: ShareCandidate,
) -> Result<PlaybackAdvancedSnapshot, String> {
    state.grant_share(candidate)
}

#[tauri::command]
pub fn revoke_playback_share(
    state: tauri::State<'_, PlaybackAdvancedState>,
) -> PlaybackAdvancedSnapshot {
    state.revoke_share()
}

#[tauri::command]
pub fn run_playback_measurement(
    state: tauri::State<'_, PlaybackAdvancedState>,
) -> MeasurementReport {
    state.run_measurement()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::sharing::{Protection, ShareOrigin};
    use crate::playback::subtitles::SubtitleFormat;

    fn state() -> PlaybackAdvancedState {
        PlaybackAdvancedState::new()
    }

    #[test]
    fn the_panel_opens_on_original_quality_with_every_mode_gated() {
        let snapshot = state().snapshot();
        assert_eq!(snapshot.quality_mode, QualityMode::Original);
        assert_eq!(snapshot.quality_tier, QualityTier::Original);
        assert!(!snapshot.subtitles.active);
        assert!(!snapshot.pip.active);
        assert!(!snapshot.sharing.sharing);
        assert!(snapshot.modes.iter().all(|mode| !mode.enabled_by_default));
        assert_eq!(snapshot.budgets.len(), AdvancedMode::ALL.len());
    }

    #[test]
    fn asking_for_adaptive_quality_without_evidence_reports_the_refusal() {
        let snapshot = state().set_quality_mode("adaptive").expect("known mode");
        assert_eq!(snapshot.quality_mode, QualityMode::Original);
        let refusal = snapshot.last_refusal.expect("refusal");
        assert_eq!(refusal.code, "MP-QUALITY-001");
    }

    #[test]
    fn an_unknown_quality_mode_is_an_error_not_a_silent_default() {
        let error = state().set_quality_mode("ultra").unwrap_err();
        assert!(error.contains("ultra"));
    }

    #[test]
    fn choosing_a_tier_sets_it_and_original_returns_the_file_as_it_is() {
        let state = state();
        state.note_source(1080, AdapterKind::NativeLibmpv);
        let picked = state.set_quality_tier(QualityTier::P720, AdapterKind::NativeLibmpv);
        assert_eq!(picked.quality_tier, QualityTier::P720);

        let back = state.set_quality_tier(QualityTier::Original, AdapterKind::NativeLibmpv);
        assert_eq!(back.quality_tier, QualityTier::Original);
    }

    #[test]
    fn a_web_surface_refuses_subtitle_styling_and_says_which_code() {
        let state = state();
        let snapshot = state.set_subtitle_style(
            SubtitleStyle {
                font_scale: 1.5,
                ..SubtitleStyle::default()
            },
            AdapterKind::YoutubeEmbed,
        );
        assert_eq!(
            snapshot.last_refusal.expect("refusal").code,
            crate::playback::advanced::FAILURE_SUBTITLES_UNSUPPORTED
        );
        assert_eq!(snapshot.subtitles.style.font_scale, 1.0);
    }

    #[test]
    fn a_native_surface_applies_the_style_and_publishes_the_zone() {
        let state = state();
        state.note_source(1080, AdapterKind::NativeLibmpv);
        let snapshot = state.set_subtitle_style(
            SubtitleStyle {
                font_scale: 1.4,
                ..SubtitleStyle::default()
            },
            AdapterKind::NativeLibmpv,
        );
        assert!(snapshot.last_refusal.is_none());
        assert_eq!(snapshot.subtitles.style.font_scale, 1.4);
        // No track is active yet, so the live zone is zero; the style's own
        // zone is what a showing track will reserve.
        assert_eq!(snapshot.subtitles.zone_fraction(), 0.0);
        assert!(snapshot.subtitles.style.zone_fraction() > 0.15);
    }

    #[test]
    fn pip_needs_a_playing_surface_and_a_supported_adapter() {
        let state = state();
        let paused = state.set_picture_in_picture(true, AdapterKind::NativeLibmpv, false);
        assert_eq!(paused.last_refusal.expect("refusal").code, "MP-PIP-002");

        let unsupported = state.set_picture_in_picture(true, AdapterKind::YoutubeEmbed, true);
        assert_eq!(
            unsupported.last_refusal.expect("refusal").code,
            "MP-PIP-001"
        );

        let entered = state.set_picture_in_picture(true, AdapterKind::NativeLibmpv, true);
        assert!(entered.pip.active);
        let exited = state.set_picture_in_picture(false, AdapterKind::NativeLibmpv, true);
        assert!(!exited.pip.active);
    }

    #[test]
    fn a_pip_window_that_cannot_open_leaves_no_active_claim() {
        let state = state();
        let entered = state.set_picture_in_picture(true, AdapterKind::NativeLibmpv, true);
        assert!(entered.pip.active);

        let refused = state.refuse_picture_in_picture(
            AdapterKind::NativeLibmpv,
            true,
            pip::PipError::Window("no native video surface is attached".to_string()),
        );
        assert!(
            !refused.pip.active,
            "a panel must not claim PiP without a window"
        );
        let refusal = refused.last_refusal.expect("refusal");
        assert_eq!(refusal.code, pip::FAILURE_PIP_WINDOW);
        assert!(refusal.reason.contains("no native video surface"));
    }

    #[test]
    fn sharing_a_local_file_shows_the_indicator_and_revoking_clears_it() {
        let state = state();
        let snapshot = state
            .grant_share(ShareCandidate {
                fingerprint: "blake3-film".to_string(),
                display_name: "Film (2019).mkv".to_string(),
                origin: ShareOrigin::LocalFile,
                protection: Protection::Unprotected,
            })
            .expect("share");
        assert!(snapshot.sharing.sharing);
        assert_eq!(snapshot.sharing.history.len(), 1);

        let revoked = state.revoke_share();
        assert!(!revoked.sharing.sharing);
        assert_eq!(revoked.sharing.history.len(), 1);
    }

    #[test]
    fn a_protected_file_is_refused_with_copy_the_panel_can_show() {
        let state = state();
        let error = state
            .grant_share(ShareCandidate {
                fingerprint: "drm-film".to_string(),
                display_name: "Protected.mkv".to_string(),
                origin: ShareOrigin::LocalFile,
                protection: Protection::Protected,
            })
            .unwrap_err();
        assert!(error.contains("protected"));
        assert_eq!(
            state.snapshot().last_refusal.expect("refusal").code,
            "MP-SHARE-002"
        );
    }

    #[test]
    fn the_measurement_reports_only_what_it_measured() {
        let report = state().run_measurement();
        assert_eq!(report.quality.samples, 2_000);
        assert!(
            report.quality.p95_us <= 2_000,
            "adaptive p95 {}us is outside the 2ms budget",
            report.quality.p95_us
        );
        assert!(report
            .within_budget
            .contains(&AdvancedMode::AdaptiveQuality));
        assert!(
            !report
                .within_budget
                .contains(&AdvancedMode::AuthorizedTranscode),
            "encode cost is not measurable here, so it must never claim a pass"
        );
        assert!(!report
            .within_budget
            .contains(&AdvancedMode::UnprotectedSharing));
    }

    #[test]
    fn a_route_change_resets_the_source_height_and_closes_pip() {
        let state = state();
        state.set_picture_in_picture(true, AdapterKind::NativeLibmpv, true);
        let snapshot = state.note_source(720, AdapterKind::GenericWeb);
        assert!(!snapshot.pip.active);
        assert_eq!(snapshot.source_height, 720);
        assert_eq!(snapshot.ladder, vec![QualityTier::P480, QualityTier::P360]);
    }

    #[test]
    fn the_subtitle_presentation_matches_the_style_the_panel_set() {
        let state = state();
        let snapshot =
            state.set_subtitle_style(SubtitleStyle::default(), AdapterKind::NativeLibmpv);
        assert_eq!(snapshot.subtitles.format, None);
        let showing = SubtitlePresentation::showing(
            SubtitleFormat::Plain,
            Some("en".to_string()),
            snapshot.subtitles.style,
        );
        assert!(showing.zone_fraction() >= 0.08);
    }

    #[test]
    fn leaving_a_room_forgets_the_previous_medias_subtitle_claim() {
        let state = state();
        let tracks = crate::media::player::PlayerTracks {
            audio: Vec::new(),
            subtitles: vec![crate::media::player::PlayerTrack {
                id: 2,
                kind: crate::media::player::TrackKind::Subtitle,
                language: Some("en".to_string()),
                title: None,
                codec: Some("subrip".to_string()),
            }],
            selected_audio: None,
            selected_subtitle: Some(2),
        };
        assert!(state.note_subtitle_selection(&tracks).subtitles.active);

        let gone = state.forget_media_tracks();
        assert!(!gone.subtitles.active);
        assert_eq!(gone.subtitles.format, None);
        assert_eq!(gone.subtitles.language, None);
    }
}
