//! Local-media quality modes (M15).
//!
//! Original quality is the product default and stays the default until a mode
//! has recorded measurements that clear its gate. Nothing here decodes or
//! encodes: it decides *which* rendition the coordinator asks the player to
//! load, and refuses to decide on anything it has not measured.
//!
//! ## Why the decision is measured, not guessed
//!
//! The ladder's bitrates are planning estimates. A downshift is never triggered
//! by an estimate: it needs the pipeline's own goodput, decode CPU, dropped
//! frames and buffer depth, sampled repeatedly, to show a sustained shortfall.
//! That keeps a guessed number from degrading a healthy session.
//!
//! ## The ladder is per source
//!
//! `Original` is always the head: the file as it is on disk. Below it sit only
//! the tiers *strictly* shorter than the source, so a 1080p film can drop to
//! 720p but a 2160p film never "drops" to a same-size 2160p transcode.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A rendition the local pipeline can present.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QualityTier {
    /// The file as it is on disk — no transcode, no scaling.
    Original,
    P2160,
    P1080,
    P720,
    P480,
    P360,
}

impl QualityTier {
    /// Highest first; `Original` is the head of the ladder by definition.
    pub const LADDER: [QualityTier; 6] = [
        QualityTier::Original,
        QualityTier::P2160,
        QualityTier::P1080,
        QualityTier::P720,
        QualityTier::P480,
        QualityTier::P360,
    ];

    /// The planning estimate for the tier, used to size a transcode — never to
    /// trigger a downshift (see the module note).
    pub fn planning_bitrate_bps(self) -> u64 {
        match self {
            QualityTier::Original => 0,
            QualityTier::P2160 => 15_000_000,
            QualityTier::P1080 => 6_000_000,
            QualityTier::P720 => 3_000_000,
            QualityTier::P480 => 1_500_000,
            QualityTier::P360 => 800_000,
        }
    }

    pub fn max_height(self) -> Option<u32> {
        match self {
            QualityTier::Original => None,
            QualityTier::P2160 => Some(2160),
            QualityTier::P1080 => Some(1080),
            QualityTier::P720 => Some(720),
            QualityTier::P480 => Some(480),
            QualityTier::P360 => Some(360),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            QualityTier::Original => "original",
            QualityTier::P2160 => "2160p",
            QualityTier::P1080 => "1080p",
            QualityTier::P720 => "720p",
            QualityTier::P480 => "480p",
            QualityTier::P360 => "360p",
        }
    }
}

/// The transcode rungs available for a source of this height: strictly shorter
/// than the source, highest first. A 360p source has none.
pub fn transcode_ladder(source_height: u32) -> Vec<QualityTier> {
    QualityTier::LADDER
        .iter()
        .copied()
        .filter(|tier| matches!(tier.max_height(), Some(height) if height < source_height))
        .collect()
}

/// One rung down from `current`, or `None` at the floor.
pub fn next_lower(current: QualityTier, ladder: &[QualityTier]) -> Option<QualityTier> {
    if current == QualityTier::Original {
        return ladder.first().copied();
    }
    let position = ladder.iter().position(|tier| *tier == current)?;
    ladder.get(position + 1).copied()
}

/// One rung up from `current`, back towards `Original`, or `None` at the top.
pub fn next_higher(current: QualityTier, ladder: &[QualityTier]) -> Option<QualityTier> {
    if current == QualityTier::Original {
        return None;
    }
    let position = ladder.iter().position(|tier| *tier == current)?;
    Some(if position == 0 {
        QualityTier::Original
    } else {
        ladder[position - 1]
    })
}

/// What the host asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum QualityMode {
    /// Play the file exactly as it is. The product default.
    #[default]
    Original,
    /// Drop a rung only while measurements show a sustained shortfall.
    Adaptive,
    /// Hold one tier the host picked; never above the source.
    Fixed(QualityTier),
}

/// How many consecutive bad samples are needed before a downshift.
pub const DOWNSHIFT_SAMPLES: u32 = 3;
/// How many consecutive healthy samples are needed before an upshift.
pub const UPSHIFT_SAMPLES: u32 = 8;
/// Goodput must exceed the delivered bitrate by this factor to count as healthy.
pub const GOODPUT_HEADROOM: f64 = 1.35;
/// Decode CPU at or above this percentage counts as a shortfall.
pub const CPU_CEILING_PERCENT: f32 = 85.0;
/// Buffer below this is a shortfall even if bitrate looks fine.
pub const BUFFER_FLOOR_MS: u64 = 2_000;
/// Samples closer together than this are not independent evidence.
pub const MIN_SAMPLE_GAP_MS: u64 = 500;
/// M20B: real pipeline samples needed before adaptive quality may be enabled.
///
/// The mode gate is opened by decision-function microbenchmarks; those time a
/// function, they do not observe the room. Adaptive stays closed until the
/// runtime has actually measured goodput, buffer, decode load and drops.
pub const MIN_LIVE_SAMPLES: u32 = 3;

/// M20B: CPU time this process has used, as a percentage of one core, since
/// the previous call. Decode load is measured, not assumed: the value covers
/// the whole process, which is the honest upper bound available without a
/// per-thread libmpv counter.
#[cfg(unix)]
pub fn process_cpu_percent() -> f32 {
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};
    static PREVIOUS: Mutex<Option<(u64, u64)>> = Mutex::new(None);
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return 0.0;
    }
    let cpu_ns = (usage.ru_utime.tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add((usage.ru_utime.tv_usec as u64).saturating_mul(1_000))
        .saturating_add((usage.ru_stime.tv_sec as u64).saturating_mul(1_000_000_000))
        .saturating_add((usage.ru_stime.tv_usec as u64).saturating_mul(1_000));
    let wall_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let mut previous = PREVIOUS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let percent = match *previous {
        Some((last_cpu_ns, last_wall_ms)) if wall_ms > last_wall_ms => {
            let cpu_delta = cpu_ns.saturating_sub(last_cpu_ns) as f64;
            let wall_delta_ns = (wall_ms - last_wall_ms) as f64 * 1_000_000.0;
            (cpu_delta / wall_delta_ns * 100.0) as f32
        }
        _ => 0.0,
    };
    *previous = Some((cpu_ns, wall_ms));
    percent
}

#[cfg(not(unix))]
pub fn process_cpu_percent() -> f32 {
    0.0
}

/// One measured reading from the live pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QualitySample {
    /// Bits per second the pipeline actually delivered for this media.
    pub delivered_bitrate_bps: u64,
    /// Bits per second the transport measured as available.
    pub available_goodput_bps: u64,
    /// Decode CPU as a percentage of one core budget.
    pub decode_cpu_percent: f32,
    /// Frames the renderer dropped since the previous sample.
    pub dropped_frames: u32,
    /// Media buffered ahead of the playhead.
    pub buffered_ahead_ms: u64,
    /// Synchronisation drift against the host, in milliseconds.
    pub drift_ms: i64,
    /// Monotonic sample time, milliseconds.
    pub at_ms: u64,
}

impl QualitySample {
    fn shortfall(&self) -> bool {
        let goodput_short = (self.available_goodput_bps as f64)
            < self.delivered_bitrate_bps as f64 * GOODPUT_HEADROOM;
        goodput_short
            || self.decode_cpu_percent >= CPU_CEILING_PERCENT
            || self.dropped_frames > 0
            || self.buffered_ahead_ms < BUFFER_FLOOR_MS
    }
}

/// A decision, with the reason kept so the UI can explain itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QualityDecision {
    pub tier: QualityTier,
    pub changed: bool,
    pub reason: QualityReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QualityReason {
    /// Original mode: the file plays as it is.
    OriginalRequested,
    /// Fixed mode: the host's tier, capped to the source.
    FixedRequested,
    /// Not enough consecutive measurements yet.
    InsufficientEvidence,
    /// Sustained shortfall — one rung down.
    SustainedShortfall,
    /// Sustained health — one rung back up.
    SustainedHealth,
    /// Healthy, holding the current tier.
    Holding,
    /// Cooling down after a change.
    Cooldown,
}

/// The adaptive policy's state. One per room.
#[derive(Debug, Clone)]
pub struct AdaptiveQuality {
    mode: QualityMode,
    source_height: u32,
    ladder: Vec<QualityTier>,
    current: QualityTier,
    shortfall_samples: u32,
    healthy_samples: u32,
    cooldown: u32,
    last_sample_at_ms: Option<u64>,
}

impl AdaptiveQuality {
    pub fn new(mode: QualityMode, source_height: u32) -> Self {
        let ladder = transcode_ladder(source_height);
        let current = match mode {
            QualityMode::Original | QualityMode::Adaptive => QualityTier::Original,
            QualityMode::Fixed(tier) => cap_to_source(tier, source_height),
        };
        Self {
            mode,
            source_height,
            ladder,
            current,
            shortfall_samples: 0,
            healthy_samples: 0,
            cooldown: 0,
            last_sample_at_ms: None,
        }
    }

    pub fn mode(&self) -> QualityMode {
        self.mode
    }

    pub fn current(&self) -> QualityTier {
        self.current
    }

    pub fn source_height(&self) -> u32 {
        self.source_height
    }

    pub fn ladder(&self) -> &[QualityTier] {
        &self.ladder
    }

    /// A quality change never moves the playhead or reorders commands, so the
    /// sync coordinator must not see one as a timeline event.
    pub fn affects_timeline(&self) -> bool {
        false
    }

    /// Feed one measured sample. Returns the tier the player should hold.
    pub fn observe(&mut self, sample: QualitySample) -> QualityDecision {
        if let Some(previous) = self.last_sample_at_ms {
            if sample.at_ms.saturating_sub(previous) < MIN_SAMPLE_GAP_MS {
                return self.decision(false, QualityReason::InsufficientEvidence);
            }
        }
        self.last_sample_at_ms = Some(sample.at_ms);

        match self.mode {
            QualityMode::Original => self.decision(false, QualityReason::OriginalRequested),
            QualityMode::Fixed(tier) => {
                let target = cap_to_source(tier, self.source_height);
                let changed = target != self.current;
                self.current = target;
                self.decision(changed, QualityReason::FixedRequested)
            }
            QualityMode::Adaptive => self.observe_adaptive(sample),
        }
    }

    fn observe_adaptive(&mut self, sample: QualitySample) -> QualityDecision {
        if self.cooldown > 0 {
            self.cooldown -= 1;
            self.shortfall_samples = 0;
            self.healthy_samples = 0;
            return self.decision(false, QualityReason::Cooldown);
        }

        if sample.shortfall() {
            self.healthy_samples = 0;
            self.shortfall_samples += 1;
            if self.shortfall_samples >= DOWNSHIFT_SAMPLES {
                self.shortfall_samples = 0;
                if let Some(lower) = next_lower(self.current, &self.ladder) {
                    self.current = lower;
                    self.cooldown = DOWNSHIFT_SAMPLES;
                    return self.decision(true, QualityReason::SustainedShortfall);
                }
            }
            return self.decision(false, QualityReason::Holding);
        }

        self.shortfall_samples = 0;
        self.healthy_samples += 1;
        if self.healthy_samples >= UPSHIFT_SAMPLES {
            self.healthy_samples = 0;
            if let Some(higher) = next_higher(self.current, &self.ladder) {
                self.current = higher;
                self.cooldown = UPSHIFT_SAMPLES;
                return self.decision(true, QualityReason::SustainedHealth);
            }
        }
        self.decision(false, QualityReason::Holding)
    }

    fn decision(&self, changed: bool, reason: QualityReason) -> QualityDecision {
        QualityDecision {
            tier: self.current,
            changed,
            reason,
        }
    }
}

/// A fixed tier taller than the source means "the file as it is", because there
/// is no rendition better than the source to switch to.
fn cap_to_source(tier: QualityTier, source_height: u32) -> QualityTier {
    match tier.max_height() {
        Some(height) if height > source_height => QualityTier::Original,
        _ => tier,
    }
}

/// An advanced mode whose default-on state must be earned by measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdvancedMode {
    AdaptiveQuality,
    AuthorizedTranscode,
    PictureInPicture,
    UnprotectedSharing,
}

impl AdvancedMode {
    pub const ALL: [AdvancedMode; 4] = [
        AdvancedMode::AdaptiveQuality,
        AdvancedMode::AuthorizedTranscode,
        AdvancedMode::PictureInPicture,
        AdvancedMode::UnprotectedSharing,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AdvancedMode::AdaptiveQuality => "adaptive_quality",
            AdvancedMode::AuthorizedTranscode => "authorized_transcode",
            AdvancedMode::PictureInPicture => "picture_in_picture",
            AdvancedMode::UnprotectedSharing => "unprotected_sharing",
        }
    }
}

/// What a measurement run recorded for one mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModeEvidence {
    pub mode: AdvancedMode,
    /// 95th percentile decision latency added by the mode, milliseconds.
    pub latency_p95_ms: f64,
    /// Peak CPU added by the mode, percentage points.
    pub cpu_delta_percent: f32,
    /// Measured bandwidth the mode needs, bits per second.
    pub bandwidth_bps: u64,
    /// Worst sync drift the mode caused, milliseconds.
    pub drift_ms: i64,
    /// How many independent samples back the numbers above.
    pub samples: u32,
}

/// Budgets a mode must fit inside before it may be on by default.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModeBudget {
    pub max_latency_p95_ms: f64,
    pub max_cpu_delta_percent: f32,
    pub max_bandwidth_bps: u64,
    pub max_drift_ms: i64,
    pub min_samples: u32,
}

impl ModeBudget {
    pub fn for_mode(mode: AdvancedMode) -> Self {
        match mode {
            AdvancedMode::AdaptiveQuality => Self {
                max_latency_p95_ms: 2.0,
                max_cpu_delta_percent: 3.0,
                max_bandwidth_bps: 0,
                max_drift_ms: 10,
                min_samples: 3,
            },
            AdvancedMode::AuthorizedTranscode => Self {
                max_latency_p95_ms: 250.0,
                max_cpu_delta_percent: 25.0,
                max_bandwidth_bps: 6_000_000,
                max_drift_ms: 10,
                min_samples: 3,
            },
            AdvancedMode::PictureInPicture => Self {
                max_latency_p95_ms: 16.0,
                max_cpu_delta_percent: 4.0,
                max_bandwidth_bps: 0,
                max_drift_ms: 10,
                min_samples: 3,
            },
            AdvancedMode::UnprotectedSharing => Self {
                max_latency_p95_ms: 100.0,
                max_cpu_delta_percent: 15.0,
                max_bandwidth_bps: 8_000_000,
                max_drift_ms: 20,
                min_samples: 3,
            },
        }
    }

    pub fn met_by(&self, evidence: &ModeEvidence) -> bool {
        evidence.samples >= self.min_samples
            && evidence.latency_p95_ms <= self.max_latency_p95_ms
            && evidence.cpu_delta_percent <= self.max_cpu_delta_percent
            && evidence.bandwidth_bps <= self.max_bandwidth_bps
            && evidence.drift_ms.unsigned_abs() <= self.max_drift_ms.unsigned_abs()
    }
}

/// Records measurement evidence and answers whether a mode may default on.
///
/// Absence of evidence is a "no": the gate starts closed for every mode.
#[derive(Debug, Clone, Default)]
pub struct ModeGate {
    evidence: BTreeMap<AdvancedMode, ModeEvidence>,
}

impl ModeGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, evidence: ModeEvidence) {
        self.evidence.insert(evidence.mode, evidence);
    }

    pub fn evidence(&self, mode: AdvancedMode) -> Option<&ModeEvidence> {
        self.evidence.get(&mode)
    }

    /// A mode may only be enabled by default once measured evidence fits its
    /// budget. This is the single place that answers that question.
    pub fn may_enable_by_default(&self, mode: AdvancedMode) -> bool {
        match self.evidence.get(&mode) {
            None => false,
            Some(evidence) => ModeBudget::for_mode(mode).met_by(evidence),
        }
    }

    /// Every mode, with the gate's current answer, for the Settings panel.
    pub fn report(&self) -> Vec<ModeGateReport> {
        AdvancedMode::ALL
            .iter()
            .map(|mode| ModeGateReport {
                mode: *mode,
                enabled_by_default: self.may_enable_by_default(*mode),
                evidence: self.evidence.get(mode).cloned(),
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModeGateReport {
    pub mode: AdvancedMode,
    pub enabled_by_default: bool,
    pub evidence: Option<ModeEvidence>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(
        delivered_bps: u64,
        goodput_bps: u64,
        cpu: f32,
        dropped: u32,
        buffered_ms: u64,
        at_ms: u64,
    ) -> QualitySample {
        QualitySample {
            delivered_bitrate_bps: delivered_bps,
            available_goodput_bps: goodput_bps,
            decode_cpu_percent: cpu,
            dropped_frames: dropped,
            buffered_ahead_ms: buffered_ms,
            drift_ms: 4,
            at_ms,
        }
    }

    fn healthy(at_ms: u64) -> QualitySample {
        sample(6_000_000, 40_000_000, 22.0, 0, 12_000, at_ms)
    }

    fn starved(at_ms: u64) -> QualitySample {
        sample(6_000_000, 4_000_000, 30.0, 0, 900, at_ms)
    }

    #[test]
    fn the_product_default_is_original_quality() {
        assert_eq!(QualityMode::default(), QualityMode::Original);
        let mut policy = AdaptiveQuality::new(QualityMode::default(), 1080);
        for step in 0..50u64 {
            let decision = policy.observe(starved(step * 1_000));
            assert_eq!(decision.tier, QualityTier::Original);
            assert!(!decision.changed);
            assert_eq!(decision.reason, QualityReason::OriginalRequested);
        }
        assert_eq!(policy.current(), QualityTier::Original);
    }

    #[test]
    fn adaptive_needs_three_consecutive_bad_samples_before_one_step_down() {
        let mut policy = AdaptiveQuality::new(QualityMode::Adaptive, 1080);
        assert_eq!(policy.current(), QualityTier::Original);
        assert_eq!(
            policy.ladder(),
            &[QualityTier::P720, QualityTier::P480, QualityTier::P360]
        );

        let first = policy.observe(starved(0));
        let second = policy.observe(starved(1_000));
        assert_eq!(first.tier, QualityTier::Original);
        assert_eq!(second.tier, QualityTier::Original);
        assert_eq!(second.reason, QualityReason::Holding);

        let third = policy.observe(starved(2_000));
        assert!(third.changed);
        assert_eq!(third.tier, QualityTier::P720);
        assert_eq!(third.reason, QualityReason::SustainedShortfall);
    }

    #[test]
    fn a_healthy_session_never_downshifts() {
        let mut policy = AdaptiveQuality::new(QualityMode::Adaptive, 2160);
        for step in 0..40u64 {
            let decision = policy.observe(healthy(step * 1_000));
            assert_eq!(decision.tier, QualityTier::Original);
            assert!(!decision.changed);
        }
    }

    #[test]
    fn one_goodput_dip_inside_a_healthy_run_does_not_change_quality() {
        let mut policy = AdaptiveQuality::new(QualityMode::Adaptive, 1080);
        for step in 0..5u64 {
            policy.observe(healthy(step * 1_000));
        }
        assert_eq!(policy.observe(starved(5_000)).tier, QualityTier::Original);
        assert_eq!(policy.observe(healthy(6_000)).tier, QualityTier::Original);
    }

    #[test]
    fn downshifts_are_one_rung_and_coold_down() {
        let mut policy = AdaptiveQuality::new(QualityMode::Adaptive, 2160);
        let mut changes = Vec::new();
        for step in 0..12u64 {
            let decision = policy.observe(starved(step * 1_000));
            if decision.changed {
                changes.push(decision.tier);
            }
        }
        assert_eq!(changes, vec![QualityTier::P1080, QualityTier::P720]);
    }

    #[test]
    fn a_recovered_session_climbs_back_to_the_source_quality() {
        let mut policy = AdaptiveQuality::new(QualityMode::Adaptive, 720);
        for step in 0..6u64 {
            policy.observe(starved(step * 1_000));
        }
        assert_eq!(policy.current(), QualityTier::P480);

        for step in 10..200u64 {
            policy.observe(healthy(step * 1_000));
        }
        assert_eq!(policy.current(), QualityTier::Original);
    }

    #[test]
    fn the_ladder_floor_is_360p_and_a_360p_source_has_no_rungs() {
        assert!(transcode_ladder(360).is_empty());
        let mut policy = AdaptiveQuality::new(QualityMode::Adaptive, 360);
        for step in 0..40u64 {
            let decision = policy.observe(starved(step * 1_000));
            assert_eq!(decision.tier, QualityTier::Original);
            assert!(!decision.changed);
        }
    }

    #[test]
    fn a_source_shorter_than_a_tier_never_gets_that_tier() {
        assert_eq!(
            transcode_ladder(1080),
            vec![QualityTier::P720, QualityTier::P480, QualityTier::P360]
        );
        assert_eq!(
            transcode_ladder(576),
            vec![QualityTier::P480, QualityTier::P360]
        );
        assert!(transcode_ladder(240).is_empty());
    }

    #[test]
    fn a_fixed_tier_above_the_source_means_the_file_as_it_is() {
        let policy = AdaptiveQuality::new(QualityMode::Fixed(QualityTier::P2160), 720);
        assert_eq!(policy.current(), QualityTier::Original);

        let lower = AdaptiveQuality::new(QualityMode::Fixed(QualityTier::P480), 720);
        assert_eq!(lower.current(), QualityTier::P480);
    }

    #[test]
    fn samples_arriving_faster_than_the_minimum_gap_are_not_evidence() {
        let mut policy = AdaptiveQuality::new(QualityMode::Adaptive, 1080);
        policy.observe(starved(0));
        // Rejected samples do not advance the clock, so every one of these sits
        // inside the minimum gap measured from the last accepted sample.
        for step in 1..10u64 {
            let decision = policy.observe(starved(step * 50));
            assert_eq!(decision.reason, QualityReason::InsufficientEvidence);
        }
        assert_eq!(policy.current(), QualityTier::Original);
    }

    #[test]
    fn a_quality_change_never_affects_the_timeline() {
        let policy = AdaptiveQuality::new(QualityMode::Adaptive, 1080);
        assert!(!policy.affects_timeline());
    }

    #[test]
    fn dropped_frames_alone_count_as_a_shortfall() {
        let mut policy = AdaptiveQuality::new(QualityMode::Adaptive, 1080);
        let dropped = sample(6_000_000, 40_000_000, 20.0, 7, 12_000, 0);
        policy.observe(dropped);
        policy.observe(QualitySample {
            at_ms: 1_000,
            ..dropped
        });
        let decision = policy.observe(QualitySample {
            at_ms: 2_000,
            ..dropped
        });
        assert_eq!(decision.tier, QualityTier::P720);
    }

    #[test]
    fn the_gate_starts_closed_for_every_advanced_mode() {
        let gate = ModeGate::new();
        for mode in AdvancedMode::ALL {
            assert!(
                !gate.may_enable_by_default(mode),
                "{} defaulted on",
                mode.as_str()
            );
        }
        let report = gate.report();
        assert_eq!(report.len(), AdvancedMode::ALL.len());
        assert!(report.iter().all(|entry| !entry.enabled_by_default));
        assert!(report.iter().all(|entry| entry.evidence.is_none()));
    }

    #[test]
    fn measured_evidence_within_budget_opens_the_gate_for_that_mode_only() {
        let mut gate = ModeGate::new();
        gate.record(ModeEvidence {
            mode: AdvancedMode::AdaptiveQuality,
            latency_p95_ms: 0.4,
            cpu_delta_percent: 0.2,
            bandwidth_bps: 0,
            drift_ms: 2,
            samples: 5,
        });
        assert!(gate.may_enable_by_default(AdvancedMode::AdaptiveQuality));
        assert!(!gate.may_enable_by_default(AdvancedMode::AuthorizedTranscode));
    }

    #[test]
    fn evidence_outside_budget_keeps_the_gate_closed() {
        let mut gate = ModeGate::new();
        gate.record(ModeEvidence {
            mode: AdvancedMode::AdaptiveQuality,
            latency_p95_ms: 9.0,
            cpu_delta_percent: 0.2,
            bandwidth_bps: 0,
            drift_ms: 2,
            samples: 9,
        });
        assert!(!gate.may_enable_by_default(AdvancedMode::AdaptiveQuality));

        gate.record(ModeEvidence {
            mode: AdvancedMode::PictureInPicture,
            latency_p95_ms: 1.0,
            cpu_delta_percent: 1.0,
            bandwidth_bps: 0,
            drift_ms: -40,
            samples: 9,
        });
        assert!(!gate.may_enable_by_default(AdvancedMode::PictureInPicture));
    }

    #[test]
    fn a_single_sample_is_not_enough_evidence_to_change_a_default() {
        let mut gate = ModeGate::new();
        gate.record(ModeEvidence {
            mode: AdvancedMode::UnprotectedSharing,
            latency_p95_ms: 1.0,
            cpu_delta_percent: 1.0,
            bandwidth_bps: 1_000,
            drift_ms: 0,
            samples: 1,
        });
        assert!(!gate.may_enable_by_default(AdvancedMode::UnprotectedSharing));
    }

    #[test]
    fn gate_report_carries_the_evidence_that_opened_it() {
        let mut gate = ModeGate::new();
        let evidence = ModeEvidence {
            mode: AdvancedMode::AuthorizedTranscode,
            latency_p95_ms: 120.0,
            cpu_delta_percent: 18.0,
            bandwidth_bps: 4_000_000,
            drift_ms: 6,
            samples: 4,
        };
        gate.record(evidence.clone());
        let report = gate.report();
        let entry = report
            .iter()
            .find(|entry| entry.mode == AdvancedMode::AuthorizedTranscode)
            .expect("transcode entry");
        assert!(entry.enabled_by_default);
        assert_eq!(entry.evidence.as_ref(), Some(&evidence));
    }
}
