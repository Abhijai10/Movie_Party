//! Measurement of the advanced presentation paths (M15).
//!
//! Every advanced mode has a latency budget in [`crate::media::quality::ModeBudget`].
//! This module measures the decision path the coordinator actually runs, with
//! real wall-clock timings, so a budget is a number a test can hold the code to
//! rather than a claim in a document.
//!
//! What it measures: the per-decision cost of the adaptive quality policy, the
//! subtitle property mapping and the PiP capability check.
//!
//! What it does not measure: encode cost or stream bandwidth, which need a
//! real player and encoder on the machine. Those stay unmeasured, and an
//! unmeasured mode therefore stays off by default (`ModeGate`).

use std::time::Instant;

use crate::media::quality::{
    AdaptiveQuality, AdvancedMode, ModeBudget, QualityMode, QualitySample,
};
use crate::playback::contract::AdapterKind;
use crate::playback::pip::PipState;
use crate::playback::subtitles::{SubtitleFormat, SubtitleStyle};

/// The result of one measurement run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    pub samples: u32,
    pub mean_us: f64,
    pub p95_us: u64,
    pub max_us: u64,
}

impl Timing {
    pub fn within_budget(&self, mode: AdvancedMode) -> bool {
        (self.p95_us as f64) / 1_000.0 <= ModeBudget::for_mode(mode).max_latency_p95_ms
    }
}

/// Time `samples` runs of `operation`, reporting the distribution.
pub fn measure(samples: u32, mut operation: impl FnMut()) -> Timing {
    let samples = samples.max(1);
    let mut durations = Vec::with_capacity(samples as usize);
    for _ in 0..samples {
        let start = Instant::now();
        operation();
        durations.push(start.elapsed().as_micros() as u64);
    }
    durations.sort_unstable();
    let total: u64 = durations.iter().sum();
    let p95_index = ((samples as f64) * 0.95).ceil() as usize;
    let p95_index = p95_index.clamp(1, durations.len()) - 1;
    Timing {
        samples,
        mean_us: total as f64 / samples as f64,
        p95_us: durations[p95_index],
        max_us: *durations.last().expect("at least one sample"),
    }
}

/// The adaptive quality decision path: one measured sample in, one decision out.
pub fn adaptive_decision_timing(samples: u32) -> Timing {
    let mut policy = AdaptiveQuality::new(QualityMode::Adaptive, 2160);
    let mut tick = 0u64;
    measure(samples, || {
        tick += 1_000;
        policy.observe(QualitySample {
            delivered_bitrate_bps: 15_000_000,
            available_goodput_bps: 60_000_000,
            decode_cpu_percent: 30.0,
            dropped_frames: 0,
            buffered_ahead_ms: 9_000,
            drift_ms: 3,
            at_ms: tick,
        });
    })
}

/// The subtitle style path: clamp a style and map it to libmpv properties.
pub fn subtitle_mapping_timing(samples: u32) -> Timing {
    let style = SubtitleStyle {
        font_scale: 1.25,
        position_percent: 94.0,
        background_opacity: 0.5,
        outline: 3.0,
        bold: false,
    };
    measure(samples, || {
        let properties = style.mpv_properties(SubtitleFormat::Plain);
        std::hint::black_box(properties);
    })
}

/// The picture-in-picture capability check.
pub fn pip_authorize_timing(samples: u32) -> Timing {
    let state = PipState::default();
    measure(samples, || {
        let support = state.authorize(Some(AdapterKind::NativeLibmpv), true);
        std::hint::black_box(support.is_ok());
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timing_run_reports_its_sample_count_and_an_ordered_distribution() {
        let timing = measure(50, || {
            std::hint::black_box(1 + 1);
        });
        assert_eq!(timing.samples, 50);
        assert!(timing.p95_us <= timing.max_us);
        assert!(timing.mean_us.is_finite());
    }

    #[test]
    fn a_zero_sample_run_still_produces_one_sample() {
        let timing = measure(0, || {});
        assert_eq!(timing.samples, 1);
    }

    #[test]
    fn the_quality_decision_path_fits_its_latency_budget() {
        let timing = adaptive_decision_timing(2_000);
        assert!(
            timing.within_budget(AdvancedMode::AdaptiveQuality),
            "adaptive decision p95 was {}us, budget is {}ms",
            timing.p95_us,
            ModeBudget::for_mode(AdvancedMode::AdaptiveQuality).max_latency_p95_ms
        );
    }

    #[test]
    fn the_subtitle_mapping_fits_its_latency_budget() {
        let timing = subtitle_mapping_timing(20_000);
        eprintln!(
            "MP-PERF subtitles p95={}us mean={:.2}us max={}us",
            timing.p95_us, timing.mean_us, timing.max_us
        );
        assert!(
            timing.within_budget(AdvancedMode::AdaptiveQuality),
            "subtitle mapping p95 was {}us",
            timing.p95_us
        );
    }

    #[test]
    fn the_pip_capability_check_fits_its_latency_budget() {
        let timing = pip_authorize_timing(20_000);
        eprintln!(
            "MP-PERF pip p95={}us mean={:.2}us max={}us",
            timing.p95_us, timing.mean_us, timing.max_us
        );
        assert!(
            timing.within_budget(AdvancedMode::PictureInPicture),
            "pip check p95 was {}us",
            timing.p95_us
        );
    }
}
