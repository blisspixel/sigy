//! Interactive multi-segment Radio DVR timeline and Operation 37 metered PCM activity view.
//!
//! Preserves exact Sigy truth semantics: sealed intervals, explicit disconnect/pause gaps,
//! protected holds, and unreadable open tails remain visually and interactively distinct.
//! Click-to-seek refuses gaps and open tails. PCM activity bars render strictly from measured
//! [`MeterFrame`] values and display honest silence when inactive or disconnected.

use eframe::egui::{self, Pos2, Rect, Sense, Stroke, Vec2, pos2};
use sigy_client::{FULL_SCALE_MILLI, MeterFrame, PlaybackView};
use sigy_service::storage::dvr::{GapCause, Recording};

use crate::theme::{DesktopPalette, f64_to_f32};

/// Semantic span classification along a recording timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineSpanKind {
    Sealed,
    Held,
    Gap(GapCause),
    OpenTail,
}

/// One proportional horizontal span `[start_frac, end_frac]` inside `[0.0, 1.0]`.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineSpan {
    pub kind: TimelineSpanKind,
    pub start_us: u64,
    pub end_us: u64,
    pub start_frac: f32,
    pub end_frac: f32,
    pub label: String,
}

/// Pure, testable geometric projection of one recording's DVR timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineScene {
    pub total_us: u64,
    pub spans: Vec<TimelineSpan>,
    pub playhead_frac: Option<f32>,
    pub range_frac: Option<(f32, f32)>,
}

impl TimelineScene {
    /// Build a truthful timeline layout from one catalog [`Recording`] and optional playhead.
    #[must_use]
    pub fn from_recording(
        recording: &Recording,
        playback: Option<&PlaybackView>,
        range_us: Option<(u64, u64)>,
    ) -> Self {
        let max_interval = recording
            .intervals
            .iter()
            .map(|iv| iv.decoded_end_us)
            .max()
            .unwrap_or(0);
        let max_gap = recording
            .gaps
            .iter()
            .map(|gap| gap.end_us)
            .max()
            .unwrap_or(0);
        let has_open_tail = recording.state == "running"
            && recording.open_ceiling > 0
            && recording.open_object_key.is_some();
        let base_end = max_interval.max(max_gap).max(1);
        let tail_extra = if has_open_tail {
            (base_end / 10).max(5_000_000)
        } else {
            0
        };
        let total_us = base_end.saturating_add(tail_extra).max(1);

        let mut spans = Vec::new();
        for interval in &recording.intervals {
            let held = recording.holds.iter().any(|hold| {
                hold.start_us < interval.decoded_end_us && hold.end_us > interval.decoded_start_us
            });
            spans.push(TimelineSpan {
                kind: if held {
                    TimelineSpanKind::Held
                } else {
                    TimelineSpanKind::Sealed
                },
                start_us: interval.decoded_start_us,
                end_us: interval.decoded_end_us,
                start_frac: ratio_f32(interval.decoded_start_us, total_us),
                end_frac: ratio_f32(interval.decoded_end_us, total_us),
                label: format!(
                    "Segment #{} ({:.1}s - {:.1}s){}",
                    interval.ordinal,
                    micros_to_secs(interval.decoded_start_us),
                    micros_to_secs(interval.decoded_end_us),
                    if held { " [held]" } else { "" }
                ),
            });
        }
        for gap in &recording.gaps {
            spans.push(TimelineSpan {
                kind: TimelineSpanKind::Gap(gap.cause),
                start_us: gap.start_us,
                end_us: gap.end_us,
                start_frac: ratio_f32(gap.start_us, total_us),
                end_frac: ratio_f32(gap.end_us, total_us),
                label: format!(
                    "Gap ({:?}, {:.1}s - {:.1}s)",
                    gap.cause,
                    micros_to_secs(gap.start_us),
                    micros_to_secs(gap.end_us),
                ),
            });
        }
        if has_open_tail {
            spans.push(TimelineSpan {
                kind: TimelineSpanKind::OpenTail,
                start_us: base_end,
                end_us: total_us,
                start_frac: ratio_f32(base_end, total_us),
                end_frac: 1.0,
                label: "Open live tail (visible, not readable until sealed)".into(),
            });
        }

        let playhead_frac = playback
            .filter(|view| view.recording_id == recording.id)
            .map(|view| ratio_f32(view.playhead_us, total_us));
        let range_frac = range_us.map(|(start, end)| {
            let lo = start.min(end);
            let hi = start.max(end);
            (ratio_f32(lo, total_us), ratio_f32(hi, total_us))
        });

        Self {
            total_us,
            spans,
            playhead_frac,
            range_frac,
        }
    }

    /// Resolve a click fraction `[0.0, 1.0]` to a seekable microsecond timestamp inside a sealed
    /// or held interval. Returns `None` if the click lands inside a gap or open tail.
    #[must_use]
    pub fn seek_target_at(&self, fraction: f32) -> Option<u64> {
        if !fraction.is_finite() {
            return None;
        }
        let clamped = fraction.clamp(0.0, 1.0);
        let scaled = u64::from(quantize_millionths(clamped));
        let target_us = u64::try_from(u128::from(self.total_us) * u128::from(scaled) / 1_000_000)
            .unwrap_or(self.total_us);
        for span in &self.spans {
            match span.kind {
                TimelineSpanKind::Sealed | TimelineSpanKind::Held => {
                    if target_us >= span.start_us && target_us < span.end_us {
                        return Some(target_us);
                    }
                }
                TimelineSpanKind::Gap(_) | TimelineSpanKind::OpenTail => {}
            }
        }
        None
    }
}

/// Short non-color text badge distinguishing every DVR timeline span kind (#83).
#[must_use]
pub const fn span_badge(kind: TimelineSpanKind) -> &'static str {
    match kind {
        TimelineSpanKind::Sealed => "[S]",
        TimelineSpanKind::Held => "[H]",
        TimelineSpanKind::Gap(_) => "[GAP]",
        TimelineSpanKind::OpenTail => "[OPEN]",
    }
}

/// Non-color zone status badge derived strictly from measured [`MeterFrame`] values (#83).
#[must_use]
pub const fn meter_zone_label(frame: MeterFrame) -> &'static str {
    if !frame.active || (frame.rms_milli == 0 && frame.peak_milli == 0) {
        "SILENT"
    } else if frame.left_peak_milli >= 950
        || frame.right_peak_milli >= 950
        || frame.clipped_samples > 0
    {
        "CLIP"
    } else if frame.left_rms_milli >= 650 || frame.right_rms_milli >= 650 {
        "MID"
    } else {
        "OK"
    }
}

/// Paint the interactive multi-segment DVR timeline and return `Some(seek_us)` if the user
/// clicked inside a valid sealed audio segment.
pub fn show_timeline(
    ui: &mut egui::Ui,
    scene: &TimelineScene,
    palette: &DesktopPalette,
) -> Option<u64> {
    let desired = Vec2::new(ui.available_width().max(240.0), 76.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, palette.canvas_bg);
    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );

    let track = Rect::from_min_max(
        pos2(rect.min.x + 8.0, rect.min.y + 12.0),
        pos2(rect.max.x - 8.0, rect.max.y - 20.0),
    );
    painter.rect_filled(track, 3.0, palette.meter_track);

    for span in &scene.spans {
        let x0 = track.min.x + span.start_frac * track.width();
        let x1 = (track.min.x + span.end_frac * track.width()).max(x0 + 2.0);
        let seg_rect = Rect::from_min_max(pos2(x0, track.min.y), pos2(x1, track.max.y));
        paint_segment(&painter, seg_rect, span.kind, palette);
    }

    for step in 0..=4_u8 {
        let fraction = f32::from(step) / 4.0;
        let x = track.left() + track.width() * fraction;
        let time = scene.total_us / 4 * u64::from(step);
        if scene
            .spans
            .iter()
            .any(|span| matches!(span.kind, TimelineSpanKind::OpenTail) && time >= span.start_us)
        {
            continue;
        }
        let align = match step {
            0 => egui::Align2::LEFT_CENTER,
            4 => egui::Align2::RIGHT_CENTER,
            _ => egui::Align2::CENTER_CENTER,
        };
        painter.text(
            pos2(x, rect.bottom() - 11.0),
            align,
            format!("{:.1}s", micros_to_secs(time)),
            egui::FontId::monospace(11.0),
            palette.text_muted,
        );
    }
    if let Some(pointer) = response.hover_pos() {
        let fraction = (pointer.x - track.left()) / track.width();
        if let Some(span) = scene
            .spans
            .iter()
            .find(|s| fraction >= s.start_frac && fraction < s.end_frac)
        {
            response.clone().on_hover_text(&span.label);
        }
    }
    if let Some((start_f, end_f)) = scene.range_frac {
        let rx0 = track.min.x + start_f * track.width();
        let rx1 = (track.min.x + end_f * track.width()).max(rx0 + 2.0);
        let range_rect =
            Rect::from_min_max(pos2(rx0, track.min.y - 4.0), pos2(rx1, track.max.y + 4.0));
        painter.rect_stroke(
            range_rect,
            2.0,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }

    if let Some(head_f) = scene.playhead_frac {
        let x = track.min.x + head_f * track.width();
        painter.line_segment(
            [pos2(x, rect.min.y + 4.0), pos2(x, track.bottom() + 2.0)],
            Stroke::new(2.5, palette.dvr_playhead),
        );
    }

    if response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
        && track.width() > 0.0
    {
        let frac = ((pointer.x - track.min.x) / track.width()).clamp(0.0, 1.0);
        return scene.seek_target_at(frac);
    }
    None
}

/// Paint Operation 37 metered PCM activity bars (honest zero bars when inactive or silent).
pub fn show_pcm_meter(ui: &mut egui::Ui, frame: MeterFrame, palette: &DesktopPalette) {
    let desired = Vec2::new(ui.available_width().max(220.0), 62.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, palette.canvas_bg);
    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );

    let badge = meter_zone_label(frame);
    let badge_color = match badge {
        "CLIP" => palette.meter_clip,
        "MID" => palette.meter_mid,
        "OK" => palette.meter_low,
        _ => palette.text_muted,
    };
    painter.text(
        Pos2::new(rect.max.x - 8.0, rect.min.y + 8.0),
        egui::Align2::RIGHT_CENTER,
        badge,
        egui::FontId::monospace(10.0),
        badge_color,
    );

    let bar_left = rect.min.x + 24.0;
    let bar_right = rect.max.x - 10.0;
    let bar_width = (bar_right - bar_left).max(10.0);

    let rows = [
        (
            "L",
            frame.left_rms_milli,
            frame.left_peak_milli,
            rect.min.y + 18.0,
        ),
        (
            "R",
            frame.right_rms_milli,
            frame.right_peak_milli,
            rect.min.y + 38.0,
        ),
    ];

    for (label, rms_milli, peak_milli, y) in rows {
        painter.text(
            Pos2::new(rect.min.x + 8.0, y + 6.0),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::monospace(11.0),
            palette.text_muted,
        );
        let track = Rect::from_min_size(pos2(bar_left, y), Vec2::new(bar_width, 12.0));
        painter.rect_filled(track, 3.0, palette.meter_track);
        for tick in [0.25_f32, 0.5, 0.65, 0.75, 0.95] {
            let tx = track.min.x + bar_width * tick;
            painter.line_segment(
                [pos2(tx, track.min.y), pos2(tx, track.max.y)],
                Stroke::new(1.0, palette.border),
            );
        }

        if frame.active {
            let rms_frac = f32::from(rms_milli.min(FULL_SCALE_MILLI)) / f32::from(FULL_SCALE_MILLI);
            let peak_frac =
                f32::from(peak_milli.min(FULL_SCALE_MILLI)) / f32::from(FULL_SCALE_MILLI);
            let fill_color = if peak_milli >= 950 || frame.clipped_samples > 0 {
                palette.meter_clip
            } else if rms_milli >= 650 {
                palette.meter_mid
            } else {
                palette.meter_low
            };
            if rms_frac > 0.0 {
                let fill = Rect::from_min_size(
                    track.min,
                    Vec2::new((bar_width * rms_frac).max(2.0), track.height()),
                );
                painter.rect_filled(fill, 3.0, fill_color);
            }
            for step in 1..40_u8 {
                let x = track.left() + track.width() * f32::from(step) / 40.0;
                painter.line_segment(
                    [pos2(x, track.top()), pos2(x, track.bottom())],
                    Stroke::new(1.0, palette.canvas_bg),
                );
            }
            if peak_frac > 0.0 {
                let px = track.min.x + bar_width * peak_frac;
                painter.line_segment(
                    [pos2(px, track.min.y), pos2(px, track.max.y)],
                    Stroke::new(2.0, palette.text_primary),
                );
            }
        }
    }
}

fn paint_segment(
    painter: &egui::Painter,
    seg_rect: Rect,
    kind: TimelineSpanKind,
    palette: &DesktopPalette,
) {
    let fill = match kind {
        TimelineSpanKind::Sealed => palette.dvr_sealed,
        TimelineSpanKind::Held => palette.dvr_hold,
        TimelineSpanKind::Gap(_) => palette.dvr_gap,
        TimelineSpanKind::OpenTail => palette.dvr_open_tail,
    };
    painter.rect_filled(seg_rect, 2.0, fill);
    let step = 8.0_f32;
    let mut x = seg_rect.min.x;
    match kind {
        TimelineSpanKind::Sealed => {}
        TimelineSpanKind::Held => {
            let stripe = Stroke::new(1.2, palette.canvas_bg);
            while x < seg_rect.max.x {
                let end_x = (x + 6.0).min(seg_rect.max.x);
                painter.line_segment(
                    [
                        pos2(x, seg_rect.max.y - 1.0),
                        pos2(end_x, seg_rect.min.y + 1.0),
                    ],
                    stripe,
                );
                x += step;
            }
        }
        TimelineSpanKind::Gap(_) => {
            let cross = Stroke::new(1.2, palette.canvas_bg);
            while x < seg_rect.max.x {
                let end_x = (x + 6.0).min(seg_rect.max.x);
                painter.line_segment(
                    [
                        pos2(x, seg_rect.min.y + 1.0),
                        pos2(end_x, seg_rect.max.y - 1.0),
                    ],
                    cross,
                );
                painter.line_segment(
                    [
                        pos2(x, seg_rect.max.y - 1.0),
                        pos2(end_x, seg_rect.min.y + 1.0),
                    ],
                    cross,
                );
                x += step;
            }
        }
        TimelineSpanKind::OpenTail => {
            let dash = Stroke::new(1.5, palette.canvas_bg);
            while x < seg_rect.max.x {
                let end_x = (x + 4.0).min(seg_rect.max.x);
                painter.line_segment(
                    [
                        pos2(x, seg_rect.min.y + 1.0),
                        pos2(end_x, seg_rect.min.y + 1.0),
                    ],
                    dash,
                );
                painter.line_segment(
                    [
                        pos2(x, seg_rect.max.y - 1.0),
                        pos2(end_x, seg_rect.max.y - 1.0),
                    ],
                    dash,
                );
                x += step;
            }
        }
    }
    if seg_rect.width() >= 28.0 {
        let label_color = match kind {
            TimelineSpanKind::OpenTail | TimelineSpanKind::Gap(_) => palette.canvas_bg,
            TimelineSpanKind::Sealed | TimelineSpanKind::Held => palette.text_primary,
        };
        painter.text(
            seg_rect.center(),
            egui::Align2::CENTER_CENTER,
            span_badge(kind),
            egui::FontId::monospace(10.0),
            label_color,
        );
    }
}

fn ratio_f32(num: u64, den: u64) -> f32 {
    if den == 0 {
        return 0.0;
    }
    let scaled = u32::try_from((u128::from(num) * 1_000_000 / u128::from(den)).min(1_000_000))
        .unwrap_or(1_000_000);
    f64_to_f32(f64::from(scaled) / 1_000_000.0)
}

fn quantize_millionths(fraction: f32) -> u32 {
    let clamped = f64::from(fraction.clamp(0.0, 1.0)) * 1_000_000.0;
    let mut lo = 0_u32;
    let mut hi = 1_000_000_u32;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if f64::from(mid) - 0.5 <= clamped {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// Format microseconds as seconds using lossless integer-scaled conversion.
#[must_use]
pub fn micros_to_secs(micros: u64) -> f64 {
    let whole = micros / 1_000_000;
    let rem = u32::try_from(micros % 1_000_000).unwrap_or(0);
    let whole_u32 = u32::try_from(whole).unwrap_or(u32::MAX);
    f64::from(whole_u32) + f64::from(rem) / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigy_service::storage::dvr::{
        RecordingGap, RecordingHold, RecordingInterval, RecordingProfile, Retention,
    };

    fn sample_recording() -> Recording {
        Recording {
            id: "rec-1".into(),
            source_revision: "src:v1".into(),
            state: "running".into(),
            object_key: "a".repeat(32),
            duration_seconds: 120,
            maximum_bytes: 1024 * 1024,
            retention: Retention::Temporary,
            storage_state: "retained".into(),
            charged_bytes: 4096,
            media_bytes: Some(2048),
            sha256: Some("b".repeat(64)),
            format: Some("wav".into()),
            decoded_microseconds: Some(20_000_000),
            end_reason: None,
            processing_receipt: None,
            failure_detail: None,
            profile: RecordingProfile::Radio,
            escrow_bytes: 0,
            open_ceiling: 1024 * 1024,
            open_object_key: Some("c".repeat(32)),
            lease_renewals: 1,
            intervals: vec![
                RecordingInterval {
                    ordinal: 0,
                    decoded_start_us: 0,
                    decoded_end_us: 10_000_000,
                    byte_start: 0,
                    byte_end: 1000,
                    object_key: "d".repeat(32),
                    sha256: "e".repeat(64),
                    format: "wav".into(),
                    released: false,
                    ceiling_bytes: 1024 * 1024,
                },
                RecordingInterval {
                    ordinal: 1,
                    decoded_start_us: 15_000_000,
                    decoded_end_us: 25_000_000,
                    byte_start: 1000,
                    byte_end: 2000,
                    object_key: "f".repeat(32),
                    sha256: "1".repeat(64),
                    format: "wav".into(),
                    released: false,
                    ceiling_bytes: 1024 * 1024,
                },
            ],
            gaps: vec![RecordingGap {
                ordinal: 0,
                cause: GapCause::Disconnect,
                start_us: 10_000_000,
                end_us: 15_000_000,
            }],
            holds: vec![RecordingHold {
                ordinal: 0,
                start_us: 15_000_000,
                end_us: 25_000_000,
                segments: vec![1],
                gaps: Vec::new(),
            }],
        }
    }

    #[test]
    fn timeline_seeks_inside_sealed_and_held_segments_and_refuses_gaps_and_open_tail() {
        let recording = sample_recording();
        let play = PlaybackView {
            id: "desk-1".into(),
            recording_id: "rec-1".into(),
            client_id: Some("desktop-1".into()),
            state: "attached".into(),
            playhead_us: 5_000_000,
            live_us: Some(25_000_000),
            earliest_us: Some(0),
            open_tail: true,
        };
        let scene =
            TimelineScene::from_recording(&recording, Some(&play), Some((2_000_000, 8_000_000)));
        // Total = 25s + 5s open tail = 30s.
        assert_eq!(scene.total_us, 30_000_000);
        assert_eq!(scene.spans.len(), 4);
        assert_eq!(scene.spans[0].kind, TimelineSpanKind::Sealed);
        assert_eq!(scene.spans[1].kind, TimelineSpanKind::Held);
        assert_eq!(
            scene.spans[2].kind,
            TimelineSpanKind::Gap(GapCause::Disconnect)
        );
        assert_eq!(scene.spans[3].kind, TimelineSpanKind::OpenTail);
        assert!(scene.playhead_frac.is_some());
        assert!(scene.range_frac.is_some());

        // Fraction 0.15 => 4.5s (inside sealed 0..10s) => accepted.
        let hit_sealed = scene.seek_target_at(0.15);
        assert!(hit_sealed.is_some_and(|us| (4_000_000..=5_000_000).contains(&us)));
        // Fraction 0.40 => 12s (inside gap 10..15s) => refused.
        assert_eq!(scene.seek_target_at(0.40), None);
        // Fraction 0.65 => 19.5s (inside held 15..25s) => accepted.
        let hit_held = scene.seek_target_at(0.65);
        assert!(hit_held.is_some_and(|us| (19_000_000..=20_000_000).contains(&us)));
        // Fraction 0.92 => 27.6s (inside open tail 25..30s) => refused.
        assert_eq!(scene.seek_target_at(0.92), None);
        // NaN => refused.
        assert_eq!(scene.seek_target_at(f32::NAN), None);
    }

    #[test]
    fn non_color_span_badges_and_meter_zone_labels_cover_all_states() {
        assert_eq!(span_badge(TimelineSpanKind::Sealed), "[S]");
        assert_eq!(span_badge(TimelineSpanKind::Held), "[H]");
        assert_eq!(
            span_badge(TimelineSpanKind::Gap(GapCause::Disconnect)),
            "[GAP]"
        );
        assert_eq!(span_badge(TimelineSpanKind::OpenTail), "[OPEN]");

        assert_eq!(meter_zone_label(MeterFrame::silent(0)), "SILENT");
        let ok = MeterFrame {
            sequence: 1,
            active: true,
            sample_rate_hz: 48_000,
            channels: 2,
            frames_measured: 1024,
            rms_milli: 300,
            peak_milli: 500,
            left_rms_milli: 300,
            right_rms_milli: 300,
            left_peak_milli: 500,
            right_peak_milli: 500,
            clipped_samples: 0,
        };
        assert_eq!(meter_zone_label(ok), "OK");
        let mid = MeterFrame {
            left_rms_milli: 700,
            ..ok
        };
        assert_eq!(meter_zone_label(mid), "MID");
        let clip = MeterFrame {
            right_peak_milli: 980,
            ..ok
        };
        assert_eq!(meter_zone_label(clip), "CLIP");
    }
}
