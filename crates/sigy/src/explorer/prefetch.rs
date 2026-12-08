//! Bounded one-segment next-sealed prefetch policy (DV-02).
//!
//! Prefetch admits at most one next sealed segment when the active decoder approaches its
//! segment end, never touches the open tail or a gap, never weakens read-lease guards, and
//! cancels immediately on pause, seek, stop, replacement, or client quit.

use super::state::SealMap;

/// Arm at most one next-segment prefetch when <= 3 seconds remain in the active segment.
pub(super) const PREFETCH_LEAD_US: u64 = 3_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PrefetchTarget {
    pub recording: String,
    pub start_us: u64,
    pub end_us: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PrefetchEligibility {
    Ready,
    Cited,
    LiveOccupied,
    HoldActive,
    Stopping,
    AlreadyPrefetched,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PrefetchInput<'a> {
    pub recording: &'a str,
    pub origin_us: u64,
    pub segment_end_us: Option<u64>,
    pub range_end_us: Option<u64>,
    pub decoder_us: Option<u64>,
    pub eligibility: PrefetchEligibility,
    pub chart: &'a SealMap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PrefetchDecision {
    None,
    Arm(PrefetchTarget),
}

/// Decide whether to pre-admit the single next contiguous sealed segment.
#[must_use]
pub(super) fn decide(input: &PrefetchInput<'_>) -> PrefetchDecision {
    if input.eligibility != PrefetchEligibility::Ready || input.chart.truncated {
        return PrefetchDecision::None;
    }
    let Some(segment_end_us) = input.segment_end_us else {
        return PrefetchDecision::None;
    };
    let Some(decoder_us) = input.decoder_us else {
        return PrefetchDecision::None;
    };
    let played_us = input.origin_us.saturating_add(decoder_us);
    if segment_end_us.saturating_sub(played_us) > PREFETCH_LEAD_US {
        return PrefetchDecision::None;
    }
    if let Some(range_end) = input.range_end_us
        && segment_end_us >= range_end
    {
        return PrefetchDecision::None;
    }
    let Some(next) = input.chart.intervals.iter().find(|interval| {
        !interval.released
            && input.chart.open_object_key.as_deref() != Some(interval.object_key.as_str())
            && interval.decoded_start_us == segment_end_us
            && interval.decoded_end_us > interval.decoded_start_us
    }) else {
        return PrefetchDecision::None;
    };
    let end_us = input
        .range_end_us
        .map(|limit| limit.min(next.decoded_end_us))
        .filter(|limit| *limit < next.decoded_end_us);
    let check_end = end_us.unwrap_or(next.decoded_end_us);
    if input
        .chart
        .gaps
        .iter()
        .any(|gap| gap.start_us < check_end && gap.end_us > next.decoded_start_us)
    {
        return PrefetchDecision::None;
    }
    PrefetchDecision::Arm(PrefetchTarget {
        recording: input.recording.to_owned(),
        start_us: next.decoded_start_us,
        end_us,
    })
}

#[cfg(test)]
mod tests {
    use sigy_service::storage::dvr::{GapCause, RecordingGap, RecordingInterval};

    use super::*;

    fn seg(
        ordinal: u32,
        start_us: u64,
        end_us: u64,
        key: &str,
        released: bool,
    ) -> RecordingInterval {
        RecordingInterval {
            ordinal,
            decoded_start_us: start_us,
            decoded_end_us: end_us,
            byte_start: 0,
            byte_end: 1000,
            object_key: key.repeat(32),
            sha256: "a".repeat(64),
            format: "wav".into(),
            ceiling_bytes: 1000,
            released,
        }
    }

    #[test]
    fn prefetch_arms_only_near_end_of_sealed_segment_and_refuses_open_tail_pause_gaps_and_cited() {
        let chart = SealMap {
            state: "running".into(),
            open_ceiling: 0,
            open_object_key: Some("c".repeat(32)),
            intervals: vec![
                seg(0, 0, 10_000_000, "a", false),
                seg(1, 10_000_000, 20_000_000, "b", false),
                seg(2, 20_000_000, 30_000_000, "c", false),
            ],
            gaps: Vec::new(),
            truncated: false,
        };
        {
            let mut input = PrefetchInput {
                recording: "rec-1",
                origin_us: 0,
                segment_end_us: Some(10_000_000),
                range_end_us: None,
                decoder_us: Some(5_000_000),
                eligibility: PrefetchEligibility::Ready,
                chart: &chart,
            };
            // Too early (> 3s remaining).
            assert_eq!(decide(&input), PrefetchDecision::None);
            // Within 3s lead -> arms next sealed segment (10s..20s).
            input.decoder_us = Some(8_000_000);
            assert_eq!(
                decide(&input),
                PrefetchDecision::Arm(PrefetchTarget {
                    recording: "rec-1".into(),
                    start_us: 10_000_000,
                    end_us: None,
                })
            );
            // Bounded multi-segment range caps prefetched end at range_end_us.
            input.range_end_us = Some(15_000_000);
            assert_eq!(
                decide(&input),
                PrefetchDecision::Arm(PrefetchTarget {
                    recording: "rec-1".into(),
                    start_us: 10_000_000,
                    end_us: Some(15_000_000),
                })
            );
            // Pause, cited finding, or already-prefetched all refuse.
            input.eligibility = PrefetchEligibility::HoldActive;
            assert_eq!(decide(&input), PrefetchDecision::None);
            input.eligibility = PrefetchEligibility::Cited;
            assert_eq!(decide(&input), PrefetchDecision::None);
            input.eligibility = PrefetchEligibility::AlreadyPrefetched;
            assert_eq!(decide(&input), PrefetchDecision::None);

            // Open tail segment ("c") is ALWAYS refused even near the end of segment 1.
            input.eligibility = PrefetchEligibility::Ready;
            input.origin_us = 10_000_000;
            input.segment_end_us = Some(20_000_000);
            input.range_end_us = None;
            input.decoder_us = Some(9_000_000);
            assert_eq!(decide(&input), PrefetchDecision::None);
        }

        // Gap in next segment refuses.
        let mut gap_chart = chart;
        gap_chart.gaps.push(RecordingGap {
            ordinal: 0,
            start_us: 12_000_000,
            end_us: 13_000_000,
            cause: GapCause::Disconnect,
        });
        let gap_input = PrefetchInput {
            recording: "rec-1",
            origin_us: 0,
            segment_end_us: Some(10_000_000),
            range_end_us: None,
            decoder_us: Some(9_000_000),
            eligibility: PrefetchEligibility::Ready,
            chart: &gap_chart,
        };
        assert_eq!(decide(&gap_input), PrefetchDecision::None);
    }
}
