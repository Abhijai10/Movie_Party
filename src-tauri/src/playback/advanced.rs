//! Advanced playback surfaces, dispatched through the one coordinator (M15).
//!
//! Quality, subtitles and picture-in-picture are not a second playback path:
//! each command arrives here with the room's current adapter, is checked
//! against what that adapter can honestly do, and is applied to the same
//! `RoomPlayback` the play/pause/seek commands use.
//!
//! Two rules hold everywhere in this module:
//! * Original quality is the default, and a mode may only default on when the
//!   measurement gate has evidence that fits its budget.
//! * Nothing is ever "applied" optimistically: an adapter that cannot do the
//!   thing gets a typed refusal carrying a stable code.

use serde::{Deserialize, Serialize};

use crate::media::quality::{
    AdaptiveQuality, AdvancedMode, ModeGate, QualityDecision, QualityMode, QualitySample,
    QualityTier,
};
use crate::playback::contract::AdapterKind;
use crate::playback::pip::{PipError, PipState, PipSupport};
use crate::playback::subtitles::{SubtitlePresentation, SubtitleStyle};

pub const FAILURE_SUBTITLES_UNSUPPORTED: &str = "MP-SUB-001";
pub const FAILURE_QUALITY_GATE_CLOSED: &str = "MP-QUALITY-001";
/// M20B: the room's source belongs to the host, so a guest cannot pick a tier.
pub const FAILURE_QUALITY_NOT_HOST: &str = "MP-QUALITY-002";
/// M20B: the requested tier has no validated rendition behind it.
pub const FAILURE_QUALITY_NO_RENDITION: &str = "MP-QUALITY-003";
/// M20B: adaptive has microbenchmark evidence but no live pipeline samples.
pub const FAILURE_QUALITY_UNMEASURED: &str = "MP-QUALITY-004";

/// A presentation-level command, never a timeline command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum AdvancedCommand {
    SetQuality(QualityTier),
    SubscribeQualityMode(QualityMode),
    SetSubtitleStyle(SubtitleStyle),
    EnterPictureInPicture,
    ExitPictureInPicture,
}

/// What actually happened, in the form the UI can show.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "result")]
pub enum AdvancedOutcome {
    QualityApplied { decision: QualityDecision },
    SubtitleApplied { properties: Vec<(String, String)> },
    PictureInPicture { support: PipSupport, active: bool },
    Refused { code: String, reason: String },
}

impl AdvancedOutcome {
    fn refused(code: &str, reason: impl Into<String>) -> Self {
        AdvancedOutcome::Refused {
            code: code.to_string(),
            reason: reason.into(),
        }
    }

    pub fn is_refusal(&self) -> bool {
        matches!(self, AdvancedOutcome::Refused { .. })
    }
}

/// The advanced surfaces of one room.
#[derive(Debug, Clone)]
pub struct AdvancedPlayback {
    quality: AdaptiveQuality,
    subtitles: SubtitlePresentation,
    pip: PipState,
    gate: ModeGate,
    /// The coordinator's last lifecycle report. PiP needs a playing source.
    playing: bool,
    /// M20B: real samples the runtime has fed in from the live pipeline.
    live_samples: u32,
}

impl AdvancedPlayback {
    /// A room with no measurement evidence and no style overrides: original
    /// quality, no subtitles, no PiP.
    pub fn new(source_height: u32) -> Self {
        Self {
            quality: AdaptiveQuality::new(QualityMode::Original, source_height),
            subtitles: SubtitlePresentation::none(SubtitleStyle::default()),
            pip: PipState::default(),
            gate: ModeGate::new(),
            playing: false,
            live_samples: 0,
        }
    }

    pub fn with_gate(gate: ModeGate, source_height: u32) -> Self {
        let mut playback = Self::new(source_height);
        playback.gate = gate;
        playback
    }

    pub fn quality(&self) -> &AdaptiveQuality {
        &self.quality
    }

    pub fn subtitles(&self) -> &SubtitlePresentation {
        &self.subtitles
    }

    /// M16: the live track list is the authority on whether a subtitle is on
    /// screen. The app no longer assumes `false`; it reports what libmpv has
    /// selected, with the format that decides how much of the style applies.
    pub fn note_subtitle_tracks(
        &mut self,
        active: bool,
        format: Option<crate::playback::subtitles::SubtitleFormat>,
        language: Option<String>,
    ) {
        self.subtitles.active = active;
        self.subtitles.format = format;
        self.subtitles.language = language;
    }

    pub fn pip(&self) -> &PipState {
        &self.pip
    }

    pub fn gate(&self) -> &ModeGate {
        &self.gate
    }

    /// The coordinator reports lifecycle changes here. PiP requires a playing
    /// source; nothing else in this module depends on it.
    pub fn note_playback_state(&mut self, playing: bool) {
        self.playing = playing;
        if !playing {
            self.pip.exit();
        }
    }

    /// Record measurement evidence the modes must earn their default from.
    pub fn record_evidence(&mut self, evidence: crate::media::quality::ModeEvidence) {
        self.gate.record(evidence);
    }

    /// Ask for a quality mode. Adaptive is honoured only with evidence that
    /// clears the gate; otherwise the room stays at original quality and the
    /// refusal says which mode and why.
    pub fn subscribe_quality(&mut self, mode: QualityMode) -> AdvancedOutcome {
        if matches!(mode, QualityMode::Adaptive) {
            if !self
                .gate
                .may_enable_by_default(AdvancedMode::AdaptiveQuality)
            {
                self.quality =
                    AdaptiveQuality::new(QualityMode::Original, self.quality.source_height());
                return AdvancedOutcome::refused(
                    FAILURE_QUALITY_GATE_CLOSED,
                    "adaptive quality has no measured evidence inside its budget, so original quality stays",
                );
            }
            // A decision-function budget is not a measurement of the room.
            if self.live_samples < crate::media::quality::MIN_LIVE_SAMPLES {
                self.quality =
                    AdaptiveQuality::new(QualityMode::Original, self.quality.source_height());
                return AdvancedOutcome::refused(
                    FAILURE_QUALITY_UNMEASURED,
                    format!(
                        "adaptive quality needs at least {} measured pipeline samples; {} recorded, so original quality stays",
                        crate::media::quality::MIN_LIVE_SAMPLES,
                        self.live_samples
                    ),
                );
            }
        }
        self.quality = AdaptiveQuality::new(mode, self.quality.source_height());
        AdvancedOutcome::QualityApplied {
            decision: QualityDecision {
                tier: self.quality.current(),
                changed: true,
                reason: crate::media::quality::QualityReason::FixedRequested,
            },
        }
    }

    /// One measured sample from the live pipeline.
    pub fn observe_quality(&mut self, sample: QualitySample) -> AdvancedOutcome {
        self.live_samples = self.live_samples.saturating_add(1);
        AdvancedOutcome::QualityApplied {
            decision: self.quality.observe(sample),
        }
    }

    /// M20B: how many real pipeline samples this room has recorded.
    pub fn live_samples(&self) -> u32 {
        self.live_samples
    }

    /// A different film is a different pipeline: nothing measured about the
    /// previous one may keep adaptive quality open.
    pub fn reset_live_samples(&mut self) {
        self.live_samples = 0;
        self.quality = AdaptiveQuality::new(QualityMode::Original, self.quality.source_height());
    }

    /// Apply the room's advanced command against the adapter that owns it.
    pub fn apply(
        &mut self,
        adapter: Option<AdapterKind>,
        command: AdvancedCommand,
    ) -> AdvancedOutcome {
        match command {
            AdvancedCommand::SetQuality(tier) => {
                let mode = if tier == QualityTier::Original {
                    QualityMode::Original
                } else {
                    QualityMode::Fixed(tier)
                };
                self.quality = AdaptiveQuality::new(mode, self.quality.source_height());
                AdvancedOutcome::QualityApplied {
                    decision: QualityDecision {
                        tier: self.quality.current(),
                        changed: true,
                        reason: crate::media::quality::QualityReason::FixedRequested,
                    },
                }
            }
            AdvancedCommand::SubscribeQualityMode(mode) => self.subscribe_quality(mode),
            AdvancedCommand::SetSubtitleStyle(style) => match adapter {
                // libmpv property calls are the only real subtitle control we have.
                Some(AdapterKind::NativeLibmpv) => {
                    self.subtitles.style = style.clamped();
                    let format = self
                        .subtitles
                        .format
                        .unwrap_or(crate::playback::subtitles::SubtitleFormat::Plain);
                    AdvancedOutcome::SubtitleApplied {
                        properties: self.subtitles.style.mpv_properties(format),
                    }
                }
                _ => AdvancedOutcome::refused(
                    FAILURE_SUBTITLES_UNSUPPORTED,
                    "this adapter does not expose subtitle styling to the host",
                ),
            },
            AdvancedCommand::EnterPictureInPicture => match self.pip.enter(adapter, self.playing) {
                Ok(support) => AdvancedOutcome::PictureInPicture {
                    support,
                    active: true,
                },
                Err(PipError::Unsupported) => AdvancedOutcome::refused(
                    PipError::Unsupported.code(),
                    support_for_reason(adapter),
                ),
                Err(error) => AdvancedOutcome::refused(error.code(), error.to_string()),
            },
            AdvancedCommand::ExitPictureInPicture => {
                self.pip.exit();
                AdvancedOutcome::PictureInPicture {
                    support: PipSupport::NativeWindow,
                    active: false,
                }
            }
        }
    }

    /// A rendition or episode on the same native surface changes source
    /// dimensions, not the window's actual placement.
    pub fn note_source_height(&mut self, source_height: u32) {
        self.quality = AdaptiveQuality::new(self.quality.mode(), source_height);
    }
    /// Observe an already existing native window (including while paused).
    /// It is not a new request to enter PiP or a second decoder.
    pub fn observe_native_pip_window(&mut self, open: bool) {
        if open {
            self.pip.active = true;
            self.pip.adapter = Some(AdapterKind::NativeLibmpv);
        } else {
            self.pip.exit();
        }
    }

    /// The room changed which adapter presents the picture. PiP closes and the
    /// quality ladder restarts at original; returns true when PiP was closed.
    pub fn on_route_changed(&mut self, source_height: u32) -> bool {
        let closed = self.pip.on_route_changed();
        self.quality = AdaptiveQuality::new(self.quality.mode(), source_height);
        closed
    }
}

fn support_for_reason(adapter: Option<AdapterKind>) -> String {
    match adapter {
        Some(kind) => format!(
            "{kind:?} cannot be moved into picture-in-picture: {}",
            crate::playback::pip::support_for(kind)
                .reason()
                .unwrap_or("unsupported")
        ),
        None => "the room has no playback route yet".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::quality::ModeEvidence;
    use crate::playback::pip::PipSupport;
    use crate::playback::subtitles::SubtitleFormat;

    fn evidence_fitting_adaptive() -> ModeEvidence {
        ModeEvidence {
            mode: AdvancedMode::AdaptiveQuality,
            latency_p95_ms: 0.3,
            cpu_delta_percent: 0.1,
            bandwidth_bps: 0,
            drift_ms: 1,
            samples: 4,
        }
    }

    fn starved(at_ms: u64) -> QualitySample {
        QualitySample {
            delivered_bitrate_bps: 6_000_000,
            available_goodput_bps: 1_000_000,
            decode_cpu_percent: 30.0,
            dropped_frames: 0,
            buffered_ahead_ms: 500,
            drift_ms: 3,
            at_ms,
        }
    }

    #[test]
    fn a_fresh_room_is_original_quality_no_subtitles_no_pip() {
        let playback = AdvancedPlayback::new(1080);
        assert_eq!(playback.quality().current(), QualityTier::Original);
        assert!(!playback.subtitles().active);
        assert!(!playback.pip().active);
    }

    #[test]
    fn adaptive_is_refused_until_evidence_clears_the_gate() {
        let mut playback = AdvancedPlayback::new(1080);
        let outcome = playback.subscribe_quality(QualityMode::Adaptive);
        match outcome {
            AdvancedOutcome::Refused { code, reason } => {
                assert_eq!(code, FAILURE_QUALITY_GATE_CLOSED);
                assert!(reason.contains("original quality"));
            }
            other => panic!("expected refusal, got {other:?}"),
        }
        assert_eq!(playback.quality().mode(), QualityMode::Original);
    }

    #[test]
    fn adaptive_is_refused_on_microbenchmark_evidence_alone() {
        let mut playback = AdvancedPlayback::new(1080);
        playback.record_evidence(evidence_fitting_adaptive());
        let outcome = playback.subscribe_quality(QualityMode::Adaptive);
        match outcome {
            AdvancedOutcome::Refused { code, reason } => {
                assert_eq!(code, FAILURE_QUALITY_UNMEASURED);
                assert!(reason.contains("measured pipeline samples"));
            }
            other => panic!("expected refusal, got {other:?}"),
        }
        assert_eq!(playback.quality().mode(), QualityMode::Original);
    }

    #[test]
    fn adaptive_engages_once_real_samples_exist_and_then_reacts_to_them() {
        let mut playback = AdvancedPlayback::new(1080);
        playback.record_evidence(evidence_fitting_adaptive());
        for at_ms in [0, 600, 1_200] {
            playback.observe_quality(starved(at_ms));
        }
        assert_eq!(playback.live_samples(), 3);
        assert!(!playback
            .subscribe_quality(QualityMode::Adaptive)
            .is_refusal());
        assert_eq!(playback.quality().mode(), QualityMode::Adaptive);

        playback.observe_quality(starved(2_000));
        playback.observe_quality(starved(3_000));
        let sixth = playback.observe_quality(starved(4_000));
        match sixth {
            AdvancedOutcome::QualityApplied { decision } => {
                assert_eq!(decision.tier, QualityTier::P720);
            }
            other => panic!("expected applied decision, got {other:?}"),
        }
    }

    #[test]
    fn choosing_a_tier_never_exceeds_the_source() {
        let mut playback = AdvancedPlayback::new(720);
        let outcome = playback.apply(
            Some(AdapterKind::NativeLibmpv),
            AdvancedCommand::SetQuality(QualityTier::P2160),
        );
        match outcome {
            AdvancedOutcome::QualityApplied { decision } => {
                assert_eq!(decision.tier, QualityTier::Original);
            }
            other => panic!("expected applied decision, got {other:?}"),
        }
    }

    #[test]
    fn subtitle_style_applies_only_on_the_native_surface() {
        let mut playback = AdvancedPlayback::new(1080);
        let style = SubtitleStyle {
            font_scale: 1.4,
            ..SubtitleStyle::default()
        };

        let refused = playback.apply(
            Some(AdapterKind::YoutubeEmbed),
            AdvancedCommand::SetSubtitleStyle(style),
        );
        match refused {
            AdvancedOutcome::Refused { code, .. } => {
                assert_eq!(code, FAILURE_SUBTITLES_UNSUPPORTED)
            }
            other => panic!("expected refusal, got {other:?}"),
        }

        let applied = playback.apply(
            Some(AdapterKind::NativeLibmpv),
            AdvancedCommand::SetSubtitleStyle(style),
        );
        match applied {
            AdvancedOutcome::SubtitleApplied { properties } => {
                assert_eq!(properties[0], ("sub-scale".to_string(), "1.40".to_string()));
            }
            other => panic!("expected applied style, got {other:?}"),
        }
        assert_eq!(playback.subtitles().style.font_scale, 1.4);
    }

    #[test]
    fn an_authored_ass_track_keeps_its_own_colour_when_the_style_changes() {
        let mut playback = AdvancedPlayback::new(1080);
        let mut presentation = playback.subtitles().clone();
        presentation.format = Some(SubtitleFormat::Ass);
        playback.subtitles = presentation;

        let outcome = playback.apply(
            Some(AdapterKind::NativeLibmpv),
            AdvancedCommand::SetSubtitleStyle(SubtitleStyle {
                bold: true,
                outline: 6.0,
                ..SubtitleStyle::default()
            }),
        );
        match outcome {
            AdvancedOutcome::SubtitleApplied { properties } => {
                assert!(!properties.iter().any(|(key, _)| key == "sub-bold"));
                assert!(!properties.iter().any(|(key, _)| key == "sub-border-size"));
            }
            other => panic!("expected applied style, got {other:?}"),
        }
    }

    #[test]
    fn pip_follows_the_adapter_support_matrix() {
        let mut playback = AdvancedPlayback::new(1080);
        playback.note_playback_state(true);
        match playback.apply(
            Some(AdapterKind::NativeLibmpv),
            AdvancedCommand::EnterPictureInPicture,
        ) {
            AdvancedOutcome::PictureInPicture { support, active } => {
                assert_eq!(support, PipSupport::NativeWindow);
                assert!(active);
            }
            other => panic!("expected pip, got {other:?}"),
        }
        assert!(playback.pip().active);

        let mut companion = AdvancedPlayback::new(1080);
        companion.note_playback_state(true);
        match companion.apply(
            Some(AdapterKind::CompanionBrowser),
            AdvancedCommand::EnterPictureInPicture,
        ) {
            AdvancedOutcome::Refused { code, .. } => assert_eq!(code, "MP-PIP-001"),
            other => panic!("expected refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_paused_room_refuses_pip_and_a_pause_closes_it() {
        let mut playback = AdvancedPlayback::new(1080);
        match playback.apply(
            Some(AdapterKind::NativeLibmpv),
            AdvancedCommand::EnterPictureInPicture,
        ) {
            AdvancedOutcome::Refused { code, .. } => assert_eq!(code, "MP-PIP-002"),
            other => panic!("expected not-playing refusal, got {other:?}"),
        }

        playback.note_playback_state(true);
        playback.apply(
            Some(AdapterKind::NativeLibmpv),
            AdvancedCommand::EnterPictureInPicture,
        );
        assert!(playback.pip().active);
        playback.note_playback_state(false);
        assert!(
            !playback.pip().active,
            "a paused room has no floating picture"
        );
    }

    #[test]
    fn exiting_pip_is_always_allowed() {
        let mut playback = AdvancedPlayback::new(1080);
        playback.note_playback_state(true);
        playback.apply(
            Some(AdapterKind::GenericWeb),
            AdvancedCommand::EnterPictureInPicture,
        );
        let outcome = playback.apply(
            Some(AdapterKind::GenericWeb),
            AdvancedCommand::ExitPictureInPicture,
        );
        assert!(matches!(
            outcome,
            AdvancedOutcome::PictureInPicture { active: false, .. }
        ));
        assert!(!playback.pip().active);
    }

    #[test]
    fn a_route_change_closes_pip_and_re_anchors_the_ladder() {
        let mut playback = AdvancedPlayback::new(1080);
        playback.note_playback_state(true);
        playback.apply(
            Some(AdapterKind::NativeLibmpv),
            AdvancedCommand::EnterPictureInPicture,
        );
        assert!(playback.on_route_changed(720));
        assert!(!playback.pip().active);
        assert_eq!(playback.quality().current(), QualityTier::Original);
        assert_eq!(playback.quality().source_height(), 720);
        assert!(!playback.on_route_changed(720));
    }
}
