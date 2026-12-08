//! Free-form retained range selection for play and hold on the Recordings desk (DV-02).
//!
//! Pure validation over the loaded `SealMap`. Play ranges require a gap-free contiguous
//! sequence of sealed, non-released segments (never the open tail); hold ranges reuse
//! multi-segment `Store::hold_range` and expose any intersecting gaps before confirmation.

use super::{
    interval::Bounds,
    state::{Key, SealMap},
    timeline::{Timeline, clock_label},
};

pub(super) const STEP_OPTIONS_US: [u64; 4] = [1_000_000, 5_000_000, 10_000_000, 60_000_000];
const DEFAULT_STEP_INDEX: usize = 2; // 10 seconds

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RangeEditor {
    pub recording_id: String,
    pub start_us: u64,
    pub end_us: u64,
    pub editing_end: bool,
    pub step_index: usize,
    pub min_us: u64,
    pub max_us: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RangeAction {
    Continue,
    Cancel,
    Play { start_us: u64, end_us: u64 },
    Hold { start_us: u64, end_us: u64 },
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PlayPlan {
    pub segments: Vec<Bounds>,
    pub start_us: u64,
    pub end_us: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HoldPlan {
    pub start_us: u64,
    pub end_us: u64,
    pub covered_segments: usize,
    pub intersecting_gaps: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RangeRefusal {
    Truncated,
    Empty,
    NoSealedAudio,
    OpenTail,
    Released,
    Gap,
    Discontinuous,
}

impl RangeRefusal {
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Truncated => {
                "This recording map is partial. Free-form range actions are unavailable. Capture keeps running."
            }
            Self::Empty => {
                "Range start must be strictly before range end. Nothing was started. Capture keeps running."
            }
            Self::NoSealedAudio => {
                "No sealed retained audio intersects this range. Nothing was started. Capture keeps running."
            }
            Self::OpenTail => {
                "This range reaches the uncommitted open tail. Narrow end before the sealed edge. Capture keeps running."
            }
            Self::Released => {
                "This range intersects released audio that is no longer retained. Capture keeps running."
            }
            Self::Gap => {
                "This range crosses a recorded gap. Play cannot stitch across a gap; hold can still protect surrounding segments."
            }
            Self::Discontinuous => {
                "This range spans non-contiguous sealed segments. Select one contiguous retained span to play."
            }
        }
    }
}

impl RangeEditor {
    /// Open a free-form range editor over one non-truncated `SealMap`.
    pub fn open(
        recording_id: String,
        chart: &SealMap,
        selected_interval: usize,
    ) -> Result<Self, RangeRefusal> {
        if chart.truncated {
            return Err(RangeRefusal::Truncated);
        }
        let playable: Vec<_> = chart
            .intervals
            .iter()
            .filter(|interval| {
                !interval.released
                    && chart.open_object_key.as_deref() != Some(interval.object_key.as_str())
                    && interval.decoded_end_us > interval.decoded_start_us
            })
            .collect();
        let Some(min_us) = playable.iter().map(|i| i.decoded_start_us).min() else {
            return Err(RangeRefusal::NoSealedAudio);
        };
        let Some(max_us) = playable.iter().map(|i| i.decoded_end_us).max() else {
            return Err(RangeRefusal::NoSealedAudio);
        };
        let (start_us, end_us) = super::interval::select(chart, selected_interval)
            .map_or((min_us, max_us), |bounds| (bounds.start_us, bounds.end_us));
        Ok(Self {
            recording_id,
            start_us,
            end_us,
            editing_end: false,
            step_index: DEFAULT_STEP_INDEX,
            min_us,
            max_us,
        })
    }

    #[must_use]
    pub const fn step_us(&self) -> u64 {
        STEP_OPTIONS_US[self.step_index]
    }

    pub fn handle(&mut self, key: &Key) -> RangeAction {
        match key {
            Key::Escape => RangeAction::Cancel,
            Key::Quit => RangeAction::Quit,
            Key::Tab | Key::BackTab => {
                self.editing_end = !self.editing_end;
                RangeAction::Continue
            }
            Key::Char('s') => {
                self.step_index = (self.step_index + 1) % STEP_OPTIONS_US.len();
                RangeAction::Continue
            }
            Key::Left | Key::Char('[') => {
                self.nudge(false);
                RangeAction::Continue
            }
            Key::Right | Key::Char(']') => {
                self.nudge(true);
                RangeAction::Continue
            }
            Key::Char('P') | Key::Enter => RangeAction::Play {
                start_us: self.start_us,
                end_us: self.end_us,
            },
            Key::Char('K') => RangeAction::Hold {
                start_us: self.start_us,
                end_us: self.end_us,
            },
            _ => RangeAction::Continue,
        }
    }

    fn nudge(&mut self, forward: bool) {
        let step = self.step_us();
        if self.editing_end {
            let candidate = if forward {
                self.end_us.saturating_add(step).min(self.max_us)
            } else {
                self.end_us.saturating_sub(step)
            };
            if candidate > self.start_us {
                self.end_us = candidate;
            } else if self.start_us.saturating_add(1_000_000) <= self.max_us {
                self.end_us = self.start_us.saturating_add(1_000_000);
            }
        } else {
            let candidate = if forward {
                self.start_us.saturating_add(step)
            } else {
                self.start_us.saturating_sub(step).max(self.min_us)
            };
            if candidate < self.end_us {
                self.start_us = candidate;
            } else if self.end_us > self.min_us.saturating_add(1_000_000) {
                self.start_us = self.end_us.saturating_sub(1_000_000);
            }
        }
    }
}

/// Validate one free-form range for continuous retained playback (single or multi-segment).
pub(super) fn plan_play(
    chart: &SealMap,
    start_us: u64,
    end_us: u64,
) -> Result<PlayPlan, RangeRefusal> {
    if chart.truncated {
        return Err(RangeRefusal::Truncated);
    }
    if start_us >= end_us {
        return Err(RangeRefusal::Empty);
    }
    if chart
        .gaps
        .iter()
        .any(|gap| gap.start_us < end_us && gap.end_us > start_us)
    {
        return Err(RangeRefusal::Gap);
    }
    let mut intersecting: Vec<_> = chart
        .intervals
        .iter()
        .filter(|interval| interval.decoded_start_us < end_us && interval.decoded_end_us > start_us)
        .collect();
    if intersecting.is_empty() {
        return Err(RangeRefusal::NoSealedAudio);
    }
    intersecting.sort_by_key(|interval| interval.decoded_start_us);
    let mut cursor = start_us;
    let mut segments = Vec::with_capacity(intersecting.len());
    for interval in intersecting {
        if interval.released {
            return Err(RangeRefusal::Released);
        }
        if chart.open_object_key.as_deref() == Some(interval.object_key.as_str()) {
            return Err(RangeRefusal::OpenTail);
        }
        if interval.decoded_start_us > cursor {
            return Err(RangeRefusal::Discontinuous);
        }
        let seg_start = cursor.max(interval.decoded_start_us);
        let seg_end = end_us.min(interval.decoded_end_us);
        if seg_end > seg_start {
            segments.push(Bounds {
                start_us: seg_start,
                end_us: seg_end,
            });
            cursor = seg_end;
        }
    }
    if cursor < end_us {
        return Err(if chart.open_object_key.is_some() {
            RangeRefusal::OpenTail
        } else {
            RangeRefusal::Discontinuous
        });
    }
    Ok(PlayPlan {
        segments,
        start_us,
        end_us,
    })
}

/// Validate one free-form range for durable hold (`Store::hold_range`).
pub(super) fn plan_hold(
    chart: &SealMap,
    start_us: u64,
    end_us: u64,
) -> Result<HoldPlan, RangeRefusal> {
    if chart.truncated {
        return Err(RangeRefusal::Truncated);
    }
    if start_us >= end_us {
        return Err(RangeRefusal::Empty);
    }
    let covered_segments = chart
        .intervals
        .iter()
        .filter(|interval| {
            !interval.released
                && chart.open_object_key.as_deref() != Some(interval.object_key.as_str())
                && interval.decoded_start_us < end_us
                && interval.decoded_end_us > start_us
        })
        .count();
    if covered_segments == 0 {
        return Err(if chart.open_object_key.is_some() {
            RangeRefusal::OpenTail
        } else {
            RangeRefusal::NoSealedAudio
        });
    }
    let intersecting_gaps = chart
        .gaps
        .iter()
        .filter(|gap| gap.start_us < end_us && gap.end_us > start_us)
        .count();
    Ok(HoldPlan {
        start_us,
        end_us,
        covered_segments,
        intersecting_gaps,
    })
}

/// Text-only aligned range indicator for the timeline pane (works in color, monochrome, and linear).
#[must_use]
pub(super) fn range_caption(editor: &RangeEditor, chart: &SealMap) -> String {
    let focus = if editor.editing_end { "end" } else { "start" };
    let step_secs = editor.step_us() / 1_000_000;
    let play_note = match plan_play(chart, editor.start_us, editor.end_us) {
        Ok(plan) => format!(
            "play ready ({} segment{})",
            plan.segments.len(),
            if plan.segments.len() == 1 { "" } else { "s" }
        ),
        Err(RangeRefusal::Gap) => "gap in range (hold ok, play blocked)".to_owned(),
        Err(_) => "play blocked".to_owned(),
    };
    format!(
        "Range [{} .. {}) | focus: {focus} | step: {step_secs}s | {play_note}",
        clock_label(editor.start_us),
        clock_label(editor.end_us)
    )
}

/// Render an aligned `[===]` marker bar matching the timeline cell width.
#[must_use]
pub(super) fn marker_bar(timeline: &Timeline, start_us: u64, end_us: u64, width: usize) -> String {
    let cells = width.clamp(8, 120);
    let span = timeline.end_us().max(1);
    let start_col =
        usize::try_from(u128::from(start_us) * u128::from(cells as u64) / u128::from(span))
            .unwrap_or(0)
            .min(cells.saturating_sub(1));
    let end_col = usize::try_from(u128::from(end_us) * u128::from(cells as u64) / u128::from(span))
        .unwrap_or(cells)
        .clamp(start_col + 1, cells);
    let mut out = String::with_capacity(cells);
    for col in 0..cells {
        if col == start_col {
            out.push('[');
        } else if col + 1 == end_col {
            out.push(']');
        } else if col > start_col && col < end_col {
            out.push('=');
        } else {
            out.push(' ');
        }
    }
    out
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

    fn map(
        intervals: Vec<RecordingInterval>,
        gaps: Vec<RecordingGap>,
        open_key: Option<String>,
        truncated: bool,
    ) -> SealMap {
        SealMap {
            state: "completed".into(),
            open_ceiling: 0,
            open_object_key: open_key,
            intervals,
            gaps,
            truncated,
        }
    }

    #[test]
    fn play_plans_contiguous_multi_segment_range_and_refuses_gap_open_tail_released_truncated() {
        let chart = map(
            vec![
                seg(0, 0, 10_000_000, "a", false),
                seg(1, 10_000_000, 20_000_000, "b", false),
                seg(2, 20_000_000, 30_000_000, "c", false),
            ],
            Vec::new(),
            Some("c".repeat(32)),
            false,
        );
        let Ok(plan) = plan_play(&chart, 3_000_000, 17_000_000) else {
            panic!("multi-segment range");
        };
        assert_eq!(
            plan.segments,
            vec![
                Bounds {
                    start_us: 3_000_000,
                    end_us: 10_000_000,
                },
                Bounds {
                    start_us: 10_000_000,
                    end_us: 17_000_000,
                }
            ]
        );
        assert_eq!(
            plan_play(&chart, 15_000_000, 25_000_000),
            Err(RangeRefusal::OpenTail)
        );
        assert_eq!(
            plan_play(&chart, 10_000_000, 10_000_000),
            Err(RangeRefusal::Empty)
        );

        let with_gap = map(
            vec![
                seg(0, 0, 10_000_000, "a", false),
                seg(1, 15_000_000, 25_000_000, "b", false),
            ],
            vec![RecordingGap {
                ordinal: 0,
                start_us: 10_000_000,
                end_us: 15_000_000,
                cause: GapCause::Disconnect,
            }],
            None,
            false,
        );
        assert_eq!(
            plan_play(&with_gap, 5_000_000, 20_000_000),
            Err(RangeRefusal::Gap)
        );
        let Ok(hold) = plan_hold(&with_gap, 5_000_000, 20_000_000) else {
            panic!("hold across gap");
        };
        assert_eq!(hold.covered_segments, 2);
        assert_eq!(hold.intersecting_gaps, 1);

        let truncated = map(
            vec![seg(0, 0, 10_000_000, "a", false)],
            Vec::new(),
            None,
            true,
        );
        assert_eq!(
            plan_play(&truncated, 0, 5_000_000),
            Err(RangeRefusal::Truncated)
        );
        assert_eq!(
            plan_hold(&truncated, 0, 5_000_000),
            Err(RangeRefusal::Truncated)
        );
    }

    #[test]
    fn range_editor_steps_start_and_end_within_sealed_bounds() {
        let chart = map(
            vec![
                seg(0, 0, 30_000_000, "a", false),
                seg(1, 30_000_000, 60_000_000, "b", false),
            ],
            Vec::new(),
            None,
            false,
        );
        let Ok(mut editor) = RangeEditor::open("rec-1".into(), &chart, 0) else {
            panic!("open editor");
        };
        assert_eq!((editor.start_us, editor.end_us), (0, 30_000_000));
        editor.handle(&Key::Right); // +10s start
        assert_eq!(editor.start_us, 10_000_000);
        editor.handle(&Key::Tab); // switch to end
        editor.handle(&Key::Right); // +10s end -> crosses into segment 1!
        assert_eq!(editor.end_us, 40_000_000);
        assert_eq!(
            editor.handle(&Key::Char('P')),
            RangeAction::Play {
                start_us: 10_000_000,
                end_us: 40_000_000,
            }
        );
    }
}
