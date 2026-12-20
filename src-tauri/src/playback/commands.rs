//! The desktop command surface for the M15 advanced playback modes.
//!
//! Each Tauri command is a one-line wrapper over a plain method on
//! [`PlaybackAdvancedState`], so the behaviour is unit-tested without building a
//! Tauri app. Every method returns the whole snapshot: the panel never has to
//! guess what the state became.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::media::player::native_surface::NativeVideoSurfaceState;
use crate::media::quality::{
    AdvancedMode, ModeBudget, ModeGateReport, QualityMode, QualitySample, QualityTier,
};
use crate::media::sharing::{
    Protection, ShareCandidate, ShareConsent, ShareError, ShareOrigin, SharePolicy,
    SharePrivacyState,
};
use crate::playback::advanced::{AdvancedCommand, AdvancedOutcome, AdvancedPlayback};
use crate::playback::contract::AdapterKind;
use crate::playback::measure::{self, Timing};
use crate::playback::pip::{self, PipState, PipSupport};
use crate::playback::subtitles::{SubtitleFormat, SubtitlePresentation, SubtitleStyle};

/// A plain 1080p source, used only for the panel's own preview before a room
/// reports what it is actually playing. Runtime decisions never use this: they
/// read [`crate::app_runtime::AdvancedContext::source_height`].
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
    /// 0 means "not measured yet"; the panel must say so rather than show a
    /// guessed height.
    pub source_height: u32,
    pub ladder: Vec<QualityTier>,
    pub subtitles: SubtitlePresentation,
    /// The subtitle properties the player reported back after a style was
    /// applied. Empty when nothing was applied on this surface.
    #[serde(default)]
    pub effective_subtitle: Vec<(String, String)>,
    pub pip: PipState,
    pub sharing: SharePrivacyState,
    /// The rendition this room is actually playing, when the host switched off
    /// the original file.
    #[serde(default)]
    pub rendition: Option<RenditionView>,
    /// The encode in progress, if there is one.
    #[serde(default)]
    pub transcode: Option<TranscodeView>,
    /// The film the runtime has loaded, as the panel may name it.
    #[serde(default)]
    pub source: Option<SourceView>,
    /// M20B: real pipeline samples recorded for adaptive quality. The panel
    /// shows this so "not enough measurements" is visible, not guessed.
    #[serde(default)]
    pub live_samples: u32,
    /// The room is actually playing, so sampling measures playback and not an
    /// idle window.
    #[serde(default)]
    pub playing: bool,
    /// The viewer is this room's host; host-only controls say why they are off.
    #[serde(default)]
    pub is_host: bool,
    /// Guests are actually pulling bytes right now (M20B).
    #[serde(default)]
    pub transfer_active: bool,
    pub modes: Vec<ModeGateReport>,
    pub budgets: Vec<ModeBudgetView>,
    pub last_refusal: Option<SurfaceRefusal>,
}

/// A validated rendition behind the selected tier (M20B).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenditionView {
    pub tier: QualityTier,
    pub media_id: String,
    pub height: u32,
    pub duration_ms: u64,
    pub encoder: String,
}

/// A supervised rendition encode, for progress and cancellation (M20B).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodeView {
    pub tier: QualityTier,
    pub height: u32,
    pub percent: u8,
}

/// The loaded film, from runtime identity (M20B).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceView {
    pub display_name: String,
    pub height: Option<u32>,
    pub provider_backed: bool,
    /// True when the host has a live consent covering this exact file.
    pub shareable: bool,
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
    effective_subtitle: Vec<(String, String)>,
    rendition: Option<RenditionView>,
    source: Option<SourceView>,
    job: Option<TranscodeJob>,
    /// The media the drop counter belongs to; a new source resets the baseline.
    measured_media_id: Option<String>,
    last_dropped_frames: Option<u64>,
    playing: bool,
    is_host: bool,
    transfer_active: bool,
}

/// A running rendition encode, as far as the panel may see it.
struct TranscodeJob {
    tier: QualityTier,
    height: u32,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    progress: Arc<std::sync::atomic::AtomicU8>,
}

impl Default for Surfaces {
    fn default() -> Self {
        Self {
            playback: AdvancedPlayback::new(DEFAULT_SOURCE_HEIGHT),
            shares: SharePolicy::new(),
            last_refusal: None,
            effective_subtitle: Vec::new(),
            rendition: None,
            source: None,
            job: None,
            measured_media_id: None,
            last_dropped_frames: None,
            playing: false,
            is_host: false,
            transfer_active: false,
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
            effective_subtitle: surfaces.effective_subtitle.clone(),
            pip: surfaces.playback.pip().clone(),
            sharing: surfaces.shares.state().clone(),
            rendition: surfaces.rendition.clone(),
            transcode: surfaces.job.as_ref().map(|job| TranscodeView {
                tier: job.tier,
                height: job.height,
                percent: job.progress.load(std::sync::atomic::Ordering::Relaxed),
            }),
            source: surfaces.source.clone(),
            live_samples: surfaces.playback.live_samples(),
            playing: surfaces.playing,
            is_host: surfaces.is_host,
            transfer_active: surfaces.transfer_active,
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

    /// Does the host's live consent cover exactly the file the runtime holds?
    pub fn share_covers(&self, context: &crate::app_runtime::AdvancedContext) -> bool {
        let surfaces = self.lock();
        match (&context.media_fingerprint, surfaces.shares.active()) {
            (Some(fingerprint), Some(grant)) => !grant.revoked && &grant.fingerprint == fingerprint,
            _ => false,
        }
    }

    /// Register a supervised encode so the panel can watch and cancel it.
    ///
    /// A switch while another encode is running is a superseded request: the
    /// caller cancels and drops the old job rather than silently orphaning
    /// its cancel token (M25A — an orphaned job can never be cancelled).
    pub fn begin_transcode(
        &self,
        tier: QualityTier,
        height: u32,
    ) -> (
        Arc<std::sync::atomic::AtomicBool>,
        Arc<std::sync::atomic::AtomicU8>,
    ) {
        let _stale = self.take_transcode();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let progress = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let mut surfaces = self.lock();
        surfaces.job = Some(TranscodeJob {
            tier,
            height,
            cancel: cancel.clone(),
            progress: progress.clone(),
        });
        (cancel, progress)
    }

    /// Whether this token still owns the panel's encode job.
    pub fn is_current_transcode(&self, token: &Arc<std::sync::atomic::AtomicBool>) -> bool {
        self.lock()
            .job
            .as_ref()
            .is_some_and(|job| Arc::ptr_eq(&job.cancel, token))
    }

    pub fn progress_handle(&self) -> Arc<std::sync::atomic::AtomicU8> {
        self.lock()
            .job
            .as_ref()
            .map(|job| job.progress.clone())
            .unwrap_or_else(|| Arc::new(std::sync::atomic::AtomicU8::new(0)))
    }

    pub fn finish_transcode(&self) {
        self.lock().job = None;
    }

    /// Clear the job only if it is still the one the caller started.
    ///
    /// Two switches can overlap: the earlier one is cancelled by the later
    /// `begin_transcode`, and its fenced task must not erase the newer job's
    /// panel row on the way out.
    pub fn finish_transcode_owned(&self, token: &Arc<std::sync::atomic::AtomicBool>) {
        let mut surfaces = self.lock();
        if surfaces
            .job
            .as_ref()
            .is_some_and(|job| Arc::ptr_eq(&job.cancel, token))
        {
            surfaces.job = None;
        }
    }

    /// Cancel and clear the job only if it is still the caller's own.
    pub fn take_transcode_owned(&self, token: &Arc<std::sync::atomic::AtomicBool>) {
        let mut surfaces = self.lock();
        if surfaces
            .job
            .as_ref()
            .is_some_and(|job| Arc::ptr_eq(&job.cancel, token))
        {
            if let Some(job) = surfaces.job.take() {
                job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    /// Take the running job out, cancelling it. A switch that fails anywhere
    /// after the encode began must not leave a zombie job in the panel: the
    /// caller either finishes it (on success) or takes and drops it (on any
    /// error path), so the panel always shows a live or absent encode.
    pub fn take_transcode(&self) -> bool {
        let job = self.lock().job.take();
        match job {
            Some(job) => {
                job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    /// Stop the running encode. The job itself sees the flag, kills its child
    /// and removes the partial file.
    pub fn cancel_transcode(&self) -> PlaybackAdvancedSnapshot {
        let surfaces = self.lock();
        if let Some(job) = surfaces.job.as_ref() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        Self::snapshot_of(&surfaces)
    }

    /// The room told us what it is about to play — from runtime state, never
    /// from a command parameter (M20B).
    pub fn observe_source(
        &self,
        context: &crate::app_runtime::AdvancedContext,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        if surfaces.measured_media_id != context.media_id {
            surfaces.measured_media_id = context.media_id.clone();
            surfaces.last_dropped_frames = None;
            surfaces.playback.reset_live_samples();
        }
        surfaces.playing = context.playing;
        surfaces.is_host = context.is_host;
        surfaces.transfer_active = context.transfer_active;
        let shareable = surfaces
            .shares
            .active()
            .map(|grant| Some(&grant.fingerprint) == context.media_fingerprint.as_ref())
            .unwrap_or(false);
        surfaces.source = context.media_path.as_deref().map(|path| SourceView {
            display_name: std::path::Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("This film")
                .to_string(),
            height: context.source_height,
            provider_backed: context.provider_backed,
            shareable: !context.provider_backed && context.media_fingerprint.is_some() && shareable,
        });
        if let Some(height) = context.source_height {
            surfaces.playback.on_route_changed(height);
        } else {
            // Height unknown: the ladder must not keep tiers from a previous
            // source, and it must not invent a cap either.
            surfaces.playback.on_route_changed(0);
        }
        if context.lifecycle != crate::playback::PlaybackLifecycle::Playing {
            surfaces.playback.note_playback_state(false);
        }
        Self::snapshot_of(&surfaces)
    }

    /// One measured reading of the live pipeline (M20B). The drop counter is
    /// cumulative on the player, so the sample carries the delta.
    pub fn sample_quality(
        &self,
        reading: crate::app_runtime::LiveQualityReading,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        let dropped_frames = match (
            surfaces.last_dropped_frames,
            reading.cumulative_dropped_frames,
        ) {
            (Some(previous), Some(current)) => current.saturating_sub(previous),
            _ => 0,
        };
        surfaces.last_dropped_frames = reading.cumulative_dropped_frames;
        surfaces.playback.observe_quality(QualitySample {
            at_ms: reading.at_ms,
            delivered_bitrate_bps: reading.delivered_bitrate_bps,
            available_goodput_bps: reading.available_goodput_bps,
            buffered_ahead_ms: reading.buffered_ahead_ms,
            decode_cpu_percent: reading.decode_cpu_percent,
            dropped_frames: dropped_frames.min(u32::MAX as u64) as u32,
            drift_ms: reading.drift_ms,
        });
        Self::snapshot_of(&surfaces)
    }

    /// The subtitle style was applied on the native player; record what the
    /// player reported back, not what was requested.
    pub fn note_subtitle_selection_with_readback(
        &self,
        tracks: &crate::media::player::PlayerTracks,
        effective: Vec<(String, String)>,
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
            .map(SubtitleFormat::from_codec);
        surfaces.playback.note_subtitle_tracks(
            tracks.selected_subtitle.is_some(),
            format,
            selected.as_ref().and_then(|track| track.language.clone()),
        );
        surfaces.effective_subtitle = effective;
        Self::snapshot_of(&surfaces)
    }

    /// A rendition was encoded, validated and switched in by the runtime.
    /// Only now does the selected tier change.
    pub fn note_rendition_applied(
        &self,
        context: &crate::app_runtime::AdvancedContext,
        switched: crate::app_runtime::RenditionSwitch,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.playback.on_route_changed(switched.height);
        surfaces.playback.note_playback_state(context.playing);
        let outcome = surfaces.playback.apply(
            Some(context.adapter),
            AdvancedCommand::SetQuality(switched.tier),
        );
        self.record(&mut surfaces, outcome);
        surfaces.rendition = Some(RenditionView {
            tier: switched.tier,
            media_id: switched.media_id,
            height: switched.height,
            duration_ms: switched.duration_ms,
            encoder: switched.encoder,
        });
        Self::snapshot_of(&surfaces)
    }

    /// The room went back to the original file (tier `original`, or a failed
    /// switch that the runtime rolled back).
    pub fn note_original_source(
        &self,
        context: &crate::app_runtime::AdvancedContext,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        if let Some(height) = context.source_height {
            surfaces.playback.on_route_changed(height);
        }
        surfaces.playback.note_playback_state(context.playing);
        let outcome = surfaces.playback.apply(
            Some(context.adapter),
            AdvancedCommand::SetQuality(QualityTier::Original),
        );
        self.record(&mut surfaces, outcome);
        surfaces.rendition = None;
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
    ///
    /// The host owns the source, so a guest choosing a tier is refused rather
    /// than allowed to change only its own snapshot.
    pub fn set_quality_tier(
        &self,
        context: &crate::app_runtime::AdvancedContext,
        tier: QualityTier,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.playback.note_playback_state(context.playing);
        if !context.is_host {
            surfaces.last_refusal = Some(SurfaceRefusal {
                code: crate::playback::advanced::FAILURE_QUALITY_NOT_HOST.to_string(),
                reason: "Only the host can change the room's media rendition.".to_string(),
            });
            return Self::snapshot_of(&surfaces);
        }
        if let Some(height) = context.source_height {
            surfaces.playback.on_route_changed(height);
        }
        let outcome = surfaces
            .playback
            .apply(Some(context.adapter), AdvancedCommand::SetQuality(tier));
        self.record(&mut surfaces, outcome);
        Self::snapshot_of(&surfaces)
    }

    /// Apply a subtitle style on the surface that owns the picture.
    pub fn set_subtitle_style(
        &self,
        context: &crate::app_runtime::AdvancedContext,
        style: SubtitleStyle,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.playback.note_playback_state(context.playing);
        let outcome = surfaces.playback.apply(
            Some(context.adapter),
            AdvancedCommand::SetSubtitleStyle(style),
        );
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

    /// M26A: the room these surfaces described is over. An encode still running
    /// belongs to a room nobody is in any more, so it is cancelled and taken out
    /// of the panel here — otherwise it finished into a detached runtime and the
    /// quality panel kept advertising a job no room owned.
    pub fn forget_room(&self) -> PlaybackAdvancedSnapshot {
        let _cancelled = self.take_transcode();
        self.forget_media_tracks()
    }

    /// Enter or leave picture-in-picture for the playing surface.
    pub fn set_picture_in_picture(
        &self,
        context: &crate::app_runtime::AdvancedContext,
        enabled: bool,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.playback.note_playback_state(context.playing);
        let command = if enabled {
            AdvancedCommand::EnterPictureInPicture
        } else {
            AdvancedCommand::ExitPictureInPicture
        };
        let outcome = surfaces.playback.apply(Some(context.adapter), command);
        self.record(&mut surfaces, outcome);
        Self::snapshot_of(&surfaces)
    }

    /// The floating window could not open: leave PiP and say why. The panel
    /// must never show an active PiP that has no window behind it.
    pub fn refuse_picture_in_picture(
        &self,
        context: &crate::app_runtime::AdvancedContext,
        error: pip::PipError,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.playback.note_playback_state(context.playing);
        let outcome = surfaces
            .playback
            .apply(Some(context.adapter), AdvancedCommand::ExitPictureInPicture);
        self.record(&mut surfaces, outcome);
        surfaces.last_refusal = Some(SurfaceRefusal {
            code: error.code().to_string(),
            reason: error.to_string(),
        });
        Self::snapshot_of(&surfaces)
    }

    /// The window the OS actually shows is the only truth about PiP (M20B).
    /// When it is gone — closed by the person, by a route change, or by the
    /// player — the snapshot follows without anyone claiming otherwise.
    pub fn sync_pip_window(
        &self,
        context: &crate::app_runtime::AdvancedContext,
        window_open: bool,
    ) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.playback.note_playback_state(context.playing);
        if !window_open && surfaces.playback.pip().active {
            let outcome = surfaces
                .playback
                .apply(Some(context.adapter), AdvancedCommand::ExitPictureInPicture);
            self.record(&mut surfaces, outcome);
        } else if window_open && !surfaces.playback.pip().active {
            let outcome = surfaces.playback.apply(
                Some(context.adapter),
                AdvancedCommand::EnterPictureInPicture,
            );
            self.record(&mut surfaces, outcome);
        }
        Self::snapshot_of(&surfaces)
    }

    /// Share the room's own loaded file with the room, or refuse and say why.
    ///
    /// The candidate is derived from the runtime's media identity (M20B): the
    /// panel cannot type a fingerprint, name a different file, or claim an
    /// unprotected one. Consent is bound to the room generation it was given
    /// in, so a later room or a re-opened source cannot reuse it.
    pub fn grant_share(
        &self,
        context: &crate::app_runtime::AdvancedContext,
    ) -> Result<PlaybackAdvancedSnapshot, String> {
        let mut surfaces = self.lock();
        let candidate = match share_candidate_for(context) {
            Ok(candidate) => candidate,
            Err(error) => {
                surfaces.last_refusal = Some(SurfaceRefusal {
                    code: error.code().to_string(),
                    reason: share_error_copy(&error).to_string(),
                });
                return Err(share_error_copy(&error).to_string());
            }
        };
        let consent = ShareConsent {
            room_id: context.room_id.clone(),
            session_generation: context.session_generation,
        };
        match surfaces
            .shares
            .grant(candidate, crate::media::transcode::now_ms(), consent)
        {
            Ok(_) => {
                surfaces.last_refusal = None;
                Ok(Self::snapshot_of(&surfaces))
            }
            Err(error) => {
                surfaces.last_refusal = Some(SurfaceRefusal {
                    code: error.code().to_string(),
                    reason: share_error_copy(&error).to_string(),
                });
                Err(share_error_copy(&error).to_string())
            }
        }
    }

    pub fn revoke_share(&self) -> PlaybackAdvancedSnapshot {
        let mut surfaces = self.lock();
        surfaces.shares.revoke();
        // M25A: an encode of a film the host just stopped sharing must not
        // keep running. The token stops it; the switch also rechecks consent
        // after the encode in case this revoke raced the final write.
        if let Some(job) = surfaces.job.as_ref() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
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

/// The only sharing candidate there is (M20B): the file the runtime has
/// loaded, named by its content hash. Nothing here comes from the UI.
fn share_candidate_for(
    context: &crate::app_runtime::AdvancedContext,
) -> Result<ShareCandidate, ShareError> {
    if !context.is_host {
        return Err(ShareError::NotHost);
    }
    if context.provider_backed {
        return Err(ShareError::NotLocal);
    }
    let fingerprint = context
        .media_fingerprint
        .clone()
        .filter(|fingerprint| !fingerprint.is_empty())
        .ok_or(ShareError::NoConsent)?;
    let path = context.media_path.as_deref().ok_or(ShareError::NoConsent)?;
    let display_name = std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("This film")
        .to_string();
    Ok(ShareCandidate {
        fingerprint,
        display_name,
        origin: ShareOrigin::LocalFile,
        protection: Protection::Unprotected,
    })
}

fn share_error_copy(error: &ShareError) -> &'static str {
    match error {
        ShareError::NoConsent => "Choose the film again and confirm sharing to continue.",
        ShareError::Protected => "This media is protected, so it cannot be shared with the room.",
        ShareError::NotLocal => "Only a file on this computer can be shared with the room.",
        ShareError::NotHost => "Only the host can share the room's film.",
        ShareError::StaleConsent => "That consent was for an earlier room. Confirm sharing again.",
    }
}

#[tauri::command]
pub fn playback_advanced_snapshot(
    state: tauri::State<'_, PlaybackAdvancedState>,
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
    app: tauri::AppHandle,
) -> PlaybackAdvancedSnapshot {
    drain_runtime_quality(&state, &runtime);
    let context = runtime.advanced_context();
    state.observe_source(&context);
    state.sync_pip_window(&context, crate::app_runtime::pip_window_is_open(&app))
}

/// M20B follow-up: fold the measurements the player loop took into the
/// advanced-quality state.
///
/// The runtime samples while media plays whether or not the panel is open;
/// every command that can consult the adaptive gate drains those readings
/// first, so an enabled adaptive mode sees evidence that was collected with
/// the panel closed.
fn drain_runtime_quality(state: &PlaybackAdvancedState, runtime: &crate::app_runtime::AppRuntime) {
    for reading in runtime.take_quality_samples() {
        state.sample_quality(reading);
    }
}

/// M20B: no command takes a source height or adapter from the frontend. The
/// panel reads the snapshot, which is derived from runtime state.
#[tauri::command]
pub fn note_playback_advanced_source(
    state: tauri::State<'_, PlaybackAdvancedState>,
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
    app: tauri::AppHandle,
) -> PlaybackAdvancedSnapshot {
    playback_advanced_snapshot(state, runtime, app)
}

/// M20B: one measured reading of the live pipeline. The player loop already
/// samples independently of the panel; this folds those in and adds a fresh
/// reading when one is available.
#[tauri::command]
pub fn sample_playback_quality(
    state: tauri::State<'_, PlaybackAdvancedState>,
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
) -> PlaybackAdvancedSnapshot {
    drain_runtime_quality(&state, &runtime);
    match runtime.quality_reading() {
        Some(reading) => {
            state.observe_source(&runtime.advanced_context());
            state.sample_quality(reading)
        }
        None => state.observe_source(&runtime.advanced_context()),
    }
}

#[tauri::command]
pub fn set_playback_quality_mode(
    state: tauri::State<'_, PlaybackAdvancedState>,
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
    mode: String,
) -> Result<PlaybackAdvancedSnapshot, String> {
    drain_runtime_quality(&state, &runtime);
    state.set_quality_mode(&mode)
}

/// M20B: choosing a tier now runs the real encode and source switch. The tier
/// is only reported once a validated rendition is actually playing; a failure
/// leaves the original session untouched.
#[tauri::command]
pub async fn set_playback_quality_tier(
    state: tauri::State<'_, PlaybackAdvancedState>,
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
    tier: QualityTier,
) -> Result<PlaybackAdvancedSnapshot, String> {
    let runtime = runtime.inner().clone();
    drain_runtime_quality(&state, &runtime);
    let context = runtime.advanced_context();
    if tier == QualityTier::Original {
        runtime.note_original_tier_selected();
        return Ok(state.set_quality_tier(&context, tier));
    }
    let justification = match state.lock().playback.quality().mode() {
        crate::media::quality::QualityMode::Adaptive => {
            crate::media::quality::SwitchJustification::BandwidthSaving
        }
        _ => crate::media::quality::SwitchJustification::ManualDecodeCost,
    };
    // The encode runs for as long as a film takes, so it is a supervised job
    // with its own cancel token, not a blocking call on the UI thread. Every
    // failure after this point takes the job back out: the panel must never
    // show an encode that no one can cancel or finish (M25A).
    let consent = state.share_covers(&context);
    let prepared = match runtime.prepare_rendition(tier, consent, justification) {
        Ok(prepared) => prepared,
        Err(error) => return Err(error),
    };
    let (cancel, progress) = state.begin_transcode(tier, prepared.height);
    let request = prepared.request.clone();
    let encode_token = cancel.clone();
    let encoded = match tauri::async_runtime::spawn_blocking(move || {
        let run = crate::media::encode::EncodeRun::start(&request, encode_token)?;
        run.wait(|percent| progress.store(percent, std::sync::atomic::Ordering::Relaxed))
    })
    .await
    {
        Ok(Ok(encoded)) => encoded,
        Ok(Err(error)) => {
            state.take_transcode_owned(&cancel);
            return Err(error.to_string());
        }
        Err(error) => {
            state.take_transcode_owned(&cancel);
            return Err(format!("MP-ENCODE-204 the encoder task failed: {error}"));
        }
    };
    if !state.is_current_transcode(&cancel) {
        // A newer switch request superseded this one while it encoded. The
        // encode is thrown away rather than committed over the newer choice.
        let _ = std::fs::remove_file(&encoded.path);
        return Err(
            "MP-ENCODE-205 this switch was superseded by a newer quality request; \
             the newer request decides the room's rendition"
                .to_string(),
        );
    }
    if !state.share_covers(&runtime.advanced_context()) {
        // Consent was revoked while the encode ran. The rendition of a film
        // the host no longer shares must never be committed: discard it and
        // leave the room on the original.
        let _ = std::fs::remove_file(&encoded.path);
        state.finish_transcode_owned(&cancel);
        return Err(
            "MP-QUALITY-001 sharing was revoked while the rendition was encoding; \
             the rendition was discarded and the original keeps playing"
                .to_string(),
        );
    }
    // MP-118: judge the actual encoded file, not the planning estimate. A
    // rendition that saves no meaningful bandwidth as an adaptive switch is
    // discarded, recorded so the same tier is not encoded again, and the
    // original keeps playing. A manually chosen decode-cost tier is allowed
    // with explicit user-facing semantics.
    let encoded_size = std::fs::metadata(&encoded.path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if let Err(error) =
        runtime.check_rendition_benefit(tier, justification, encoded_size, encoded.duration_ms)
    {
        let _ = std::fs::remove_file(&encoded.path);
        state.finish_transcode_owned(&cancel);
        return Err(error);
    }
    // Keep the same cancel/supersession token live through the room-wide
    // commit, not just while the encoder subprocess is running.
    let committing = runtime.clone();
    let commit_token = cancel.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        committing.apply_rendition_cancellable(
            &prepared,
            &encoded,
            Some(&commit_token),
            crate::playback::rendition::DEFAULT_PREPARE_TIMEOUT_MS,
        )
    })
    .await;
    state.finish_transcode_owned(&cancel);
    let switched = outcome
        .map_err(|_| "MP-QUALITY-005 The room could not settle the rendition.".to_string())??;
    Ok(state.note_rendition_applied(&runtime.advanced_context(), switched))
}

/// M20B: a running encode can be stopped; the original keeps playing and the
/// partial output is removed by the supervisor.
#[tauri::command]
pub fn cancel_playback_transcode(
    state: tauri::State<'_, PlaybackAdvancedState>,
) -> PlaybackAdvancedSnapshot {
    state.cancel_transcode()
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
) -> Result<PlaybackAdvancedSnapshot, String> {
    let context = runtime.advanced_context();
    let snapshot = state.set_subtitle_style(&context, style);
    if context.adapter != AdapterKind::NativeLibmpv {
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
    // Write, then read the same properties back: the snapshot reports what the
    // player actually holds, not what was asked for (M20B).
    let effective = runtime.apply_player_properties_verified(&properties)?;
    Ok(state.note_subtitle_selection_with_readback(&tracks, effective))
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
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
    surface: tauri::State<'_, NativeVideoSurfaceState>,
    app: tauri::AppHandle,
    enabled: bool,
) -> PlaybackAdvancedSnapshot {
    let context = runtime.advanced_context();
    let snapshot = state.set_picture_in_picture(&context, enabled);
    // Refused upstream (not playing, unsupported adapter): nothing to move.
    if snapshot.pip.active != enabled {
        return snapshot;
    }
    if pip::support_for(context.adapter) != PipSupport::NativeWindow {
        // A web player's document PiP is run by the page. Claiming it active
        // without a browser operation would be a lie, so leave it off and say
        // so (M20B).
        return state.refuse_picture_in_picture(&context, pip::PipError::Unsupported);
    }
    let outcome = surface.set_picture_in_picture(&app, enabled);
    if let Err(error) = outcome {
        return state.refuse_picture_in_picture(&context, pip::PipError::Window(error.to_string()));
    }
    // State follows the window the OS is actually showing.
    state.sync_pip_window(&context, crate::app_runtime::pip_window_is_open(&app))
}

/// M20B: the panel asks whether the floating window is really on screen —
/// after the person closed it by hand, or after a route change took it away.
#[tauri::command]
pub fn playback_picture_in_picture_state(
    state: tauri::State<'_, PlaybackAdvancedState>,
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
    app: tauri::AppHandle,
) -> PlaybackAdvancedSnapshot {
    let context = runtime.advanced_context();
    state.sync_pip_window(&context, crate::app_runtime::pip_window_is_open(&app))
}

#[tauri::command]
pub fn grant_playback_share(
    state: tauri::State<'_, PlaybackAdvancedState>,
    runtime: tauri::State<'_, crate::app_runtime::AppRuntime>,
) -> Result<PlaybackAdvancedSnapshot, String> {
    let context = runtime.advanced_context();
    state.grant_share(&context)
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
    use crate::playback::subtitles::SubtitleFormat;

    fn state() -> PlaybackAdvancedState {
        PlaybackAdvancedState::new()
    }

    fn context(
        adapter: AdapterKind,
        source_height: Option<u32>,
        is_host: bool,
        playing: bool,
    ) -> crate::app_runtime::AdvancedContext {
        crate::app_runtime::AdvancedContext {
            is_host,
            adapter,
            lifecycle: if playing {
                crate::playback::PlaybackLifecycle::Playing
            } else {
                crate::playback::PlaybackLifecycle::Ready
            },
            playing,
            room_state: "LOBBY".to_string(),
            room_id: Some("room-1".to_string()),
            session_generation: 1,
            media_id: Some("media-1".to_string()),
            media_fingerprint: Some("blake3-film".to_string()),
            media_size: Some(10),
            media_path: Some("/tmp/Film (2019).mkv".to_string()),
            source_height,
            provider_backed: false,
            transfer_active: false,
            goodput_bps: 0,
            buffer_ahead_ms: None,
            dropped_frames: None,
        }
    }

    fn native(height: Option<u32>) -> crate::app_runtime::AdvancedContext {
        context(AdapterKind::NativeLibmpv, height, true, true)
    }

    fn reading(
        at_ms: u64,
        cumulative_dropped_frames: u64,
    ) -> crate::app_runtime::LiveQualityReading {
        crate::app_runtime::LiveQualityReading {
            delivered_bitrate_bps: 5_000_000,
            available_goodput_bps: 12_000_000,
            decode_cpu_percent: 12.0,
            cumulative_dropped_frames: Some(cumulative_dropped_frames),
            buffered_ahead_ms: 8_000,
            drift_ms: 0,
            at_ms,
        }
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
    fn real_pipeline_samples_accumulate_and_reset_with_the_media() {
        let state = state();
        let first = state.sample_quality(reading(1_000, 4));
        assert_eq!(first.live_samples, 1);
        let second = state.sample_quality(reading(2_000, 9));
        assert_eq!(second.live_samples, 2);

        let mut other = native(Some(1080));
        other.media_id = Some("media-2".to_string());
        let reset = state.observe_source(&other);
        assert_eq!(reset.live_samples, 0);
        assert_eq!(reset.quality_mode, QualityMode::Original);
    }

    #[test]
    fn an_idle_room_reports_no_playing_and_no_transfer() {
        let state = state();
        let paused = context(AdapterKind::NativeLibmpv, Some(1080), true, false);
        let snapshot = state.observe_source(&paused);
        assert!(!snapshot.playing);
        assert!(!snapshot.transfer_active);
        assert!(snapshot.is_host);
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
        let host = native(Some(1080));
        state.observe_source(&host);
        let picked = state.set_quality_tier(&host, QualityTier::P720);
        assert_eq!(picked.quality_tier, QualityTier::P720);

        let back = state.set_quality_tier(&host, QualityTier::Original);
        assert_eq!(back.quality_tier, QualityTier::Original);
    }

    #[test]
    fn a_guest_cannot_choose_the_rooms_rendition() {
        let state = state();
        let guest = context(AdapterKind::NativeLibmpv, Some(1080), false, true);
        let snapshot = state.set_quality_tier(&guest, QualityTier::P480);
        assert_eq!(snapshot.quality_tier, QualityTier::Original);
        assert_eq!(
            snapshot.last_refusal.expect("refusal").code,
            crate::playback::advanced::FAILURE_QUALITY_NOT_HOST
        );
    }

    #[test]
    fn a_web_surface_refuses_subtitle_styling_and_says_which_code() {
        let state = state();
        let web = context(AdapterKind::YoutubeEmbed, Some(1080), true, true);
        let snapshot = state.set_subtitle_style(
            &web,
            SubtitleStyle {
                font_scale: 1.5,
                ..SubtitleStyle::default()
            },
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
        let host = native(Some(1080));
        state.observe_source(&host);
        let snapshot = state.set_subtitle_style(
            &host,
            SubtitleStyle {
                font_scale: 1.4,
                ..SubtitleStyle::default()
            },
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
        let paused = context(AdapterKind::NativeLibmpv, Some(1080), true, false);
        assert_eq!(
            state
                .set_picture_in_picture(&paused, true)
                .last_refusal
                .expect("refusal")
                .code,
            "MP-PIP-002"
        );

        let web = context(AdapterKind::YoutubeEmbed, Some(1080), true, true);
        assert_eq!(
            state
                .set_picture_in_picture(&web, true)
                .last_refusal
                .expect("refusal")
                .code,
            "MP-PIP-001"
        );

        let host = native(Some(1080));
        assert!(state.set_picture_in_picture(&host, true).pip.active);
        assert!(!state.set_picture_in_picture(&host, false).pip.active);
    }

    #[test]
    fn a_pip_window_that_cannot_open_leaves_no_active_claim() {
        let state = state();
        let host = native(Some(1080));
        assert!(state.set_picture_in_picture(&host, true).pip.active);

        let refused = state.refuse_picture_in_picture(
            &host,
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
    fn pip_state_follows_the_window_the_os_shows() {
        let state = state();
        let host = native(Some(1080));
        assert!(state.set_picture_in_picture(&host, true).pip.active);
        // The person closed the floating window by hand: the snapshot follows.
        let closed = state.sync_pip_window(&host, false);
        assert!(!closed.pip.active);
        let reopened = state.sync_pip_window(&host, true);
        assert!(reopened.pip.active);
    }

    #[test]
    fn sharing_a_local_file_shows_the_indicator_and_revoking_clears_it() {
        let state = state();
        let host = native(Some(1080));
        let snapshot = state.grant_share(&host).expect("share");
        assert!(snapshot.sharing.sharing);
        assert_eq!(snapshot.sharing.history.len(), 1);
        assert_eq!(
            snapshot.sharing.active.expect("active").fingerprint,
            "blake3-film",
            "the grant is the runtime's media identity, not a typed string"
        );

        let revoked = state.revoke_share();
        assert!(!revoked.sharing.sharing);
        assert_eq!(revoked.sharing.history.len(), 1);
        assert!(!state.share_covers(&host), "a revoked grant covers nothing");
    }

    #[test]
    fn a_guest_cannot_share_the_hosts_file() {
        let state = state();
        let guest = context(AdapterKind::NativeLibmpv, Some(1080), false, true);
        let error = state.grant_share(&guest).unwrap_err();
        assert!(error.contains("host"));
        assert_eq!(
            state.snapshot().last_refusal.expect("refusal").code,
            "MP-SHARE-004"
        );
    }

    #[test]
    fn a_provider_page_is_never_shared_as_a_local_file() {
        let state = state();
        let mut host = native(Some(1080));
        host.provider_backed = true;
        let error = state.grant_share(&host).unwrap_err();
        assert!(error.contains("Only a file"));
        assert_eq!(
            state.snapshot().last_refusal.expect("refusal").code,
            "MP-SHARE-003"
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
        let host = native(Some(1080));
        state.set_picture_in_picture(&host, true);
        let snapshot =
            state.observe_source(&context(AdapterKind::GenericWeb, Some(720), true, true));
        assert!(!snapshot.pip.active);
        assert_eq!(snapshot.source_height, 720);
        assert_eq!(snapshot.ladder, vec![QualityTier::P480, QualityTier::P360]);
    }

    #[test]
    fn an_unmeasured_source_reports_zero_and_offers_no_tiers() {
        let state = state();
        let snapshot = state.observe_source(&native(None));
        assert_eq!(snapshot.source_height, 0);
        assert!(snapshot.ladder.is_empty());
    }

    #[test]
    fn the_subtitle_presentation_matches_the_style_the_panel_set() {
        let state = state();
        let host = native(Some(1080));
        let snapshot = state.set_subtitle_style(&host, SubtitleStyle::default());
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

    // M25A: a switch while another encode is running is a superseded
    // request, not two encoders racing for one panel row. The older token is
    // cancelled and fenced: it can neither clear the newer job's row nor
    // commit its own rendition.
    #[test]
    fn a_superseded_switch_cancels_the_older_job_and_leaves_the_newer_row_alone() {
        let state = state();
        let (older, _) = state.begin_transcode(QualityTier::P480, 480);
        let (newer, _) = state.begin_transcode(QualityTier::P720, 720);
        assert!(
            older.load(std::sync::atomic::Ordering::Relaxed),
            "the superseded encode must receive its cancel token"
        );
        assert!(
            !state.is_current_transcode(&older),
            "the older switch must see itself fenced out"
        );
        assert!(state.is_current_transcode(&newer));

        state.finish_transcode_owned(&older);
        assert_eq!(
            state.snapshot().transcode.as_ref().map(|view| view.tier),
            Some(QualityTier::P720),
            "the older switch finishing must not erase the newer job"
        );

        state.finish_transcode_owned(&newer);
        assert!(state.snapshot().transcode.is_none());
    }

    #[test]
    fn a_cancelled_switch_takes_its_own_row_out_of_the_panel() {
        let state = state();
        let (token, _) = state.begin_transcode(QualityTier::P480, 480);
        assert!(state.snapshot().transcode.is_some());
        state.take_transcode_owned(&token);
        assert!(state.snapshot().transcode.is_none());
        assert!(token.load(std::sync::atomic::Ordering::Relaxed));
    }

    // M25A: consent revoked while the encode runs stops the encoder at once;
    // the switch also refuses to commit if the write raced the revoke.
    #[test]
    fn revoking_share_cancels_the_running_encode() {
        let state = state();
        let (token, _) = state.begin_transcode(QualityTier::P480, 480);
        state.revoke_share();
        assert!(
            token.load(std::sync::atomic::Ordering::Relaxed),
            "the encoder must see the revocation as a cancel"
        );
    }

    // M26A: ending the room is an abort, not a finish. An encode still running
    // when the party ends used to be left in the panel and to complete into a
    // detached runtime; it must be cancelled and taken out instead.
    #[test]
    fn leaving_the_room_cancels_a_running_encode_and_takes_its_row_out() {
        let state = state();
        let (token, _) = state.begin_transcode(QualityTier::P480, 480);
        assert!(
            state.snapshot().transcode.is_some(),
            "the panel shows the encode while the room owns it"
        );
        state.forget_room();
        assert!(
            token.load(std::sync::atomic::Ordering::Relaxed),
            "the encoder must see room teardown as a cancel"
        );
        assert!(
            state.snapshot().transcode.is_none(),
            "a job from a room that ended must not stay in the panel"
        );
    }
}
