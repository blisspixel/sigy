//! Free-form retained range editor overlay for the Recordings desk (DV-02).

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::Line,
    widgets::Paragraph,
};

use crate::explorer::{
    range::{RangeEditor, marker_bar, plan_hold, plan_play, range_caption},
    state::{Explorer, RecordingLine},
    timeline::clock_label,
};

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    model: &Explorer,
    editor: &RangeEditor,
    recording: &RecordingLine,
) {
    let compact = area.width < 60 || area.height < 18;
    let width = usize::from(area.width);
    let marks = model.modes().linear || model.modes().monochrome;
    let panes = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(4),
        Constraint::Length(if compact { 3 } else { 4 }),
    ])
    .split(area);
    let header = vec![
        Line::raw(super::clip(
            &format!(
                "Retained range editor: {} (capture keeps running)",
                crate::explorer::text::sanitize(&editor.recording_id, 48)
            ),
            width,
        )),
        Line::raw(super::clip(&range_caption(editor, &recording.seal), width)),
        Line::raw(super::clip(
            &format!(
                "Start [{}]: {} us | End [{}]: {} us",
                if editor.editing_end { " " } else { "*" },
                editor.start_us,
                if editor.editing_end { "*" } else { " " },
                editor.end_us,
            ),
            width,
        )),
    ];
    frame.render_widget(Paragraph::new(header), panes[0]);

    let bar_width = width.min(120);
    let play_line = match plan_play(&recording.seal, editor.start_us, editor.end_us) {
        Ok(plan) => format!(
            "Play check: ready across {} contiguous sealed segment(s) [{} .. {}).",
            plan.segments.len(),
            clock_label(plan.start_us),
            clock_label(plan.end_us),
        ),
        Err(refusal) => format!("Play check: {}", refusal.message()),
    };
    let hold_line = match plan_hold(&recording.seal, editor.start_us, editor.end_us) {
        Ok(plan) => format!(
            "Hold check: protects {} sealed segment(s), {} intersecting gap(s).",
            plan.covered_segments, plan.intersecting_gaps
        ),
        Err(refusal) => format!("Hold check: {}", refusal.message()),
    };
    let prefetch_line = model.prefetch_status().map_or_else(
        || {
            "Prefetch: idle (at most 1 next sealed segment, cancelled on pause/seek/stop)."
                .to_owned()
        },
        |status| format!("Prefetch: {status}"),
    );
    let body = vec![
        Line::raw(super::clip(&recording.timeline.axis(), width)),
        Line::raw(super::clip(
            &recording.timeline.cells_marked(bar_width, marks),
            width,
        )),
        Line::raw(super::clip(
            &marker_bar(
                &recording.timeline,
                editor.start_us,
                editor.end_us,
                bar_width,
            ),
            width,
        )),
        Line::raw(super::clip(&play_line, width)),
        Line::raw(super::clip(&hold_line, width)),
        Line::raw(super::clip(&prefetch_line, width)),
    ];
    frame.render_widget(Paragraph::new(body), panes[1]);

    let footer = if compact {
        vec![
            Line::raw("Tab edge [/] move s step"),
            Line::raw("P/Enter play K hold"),
            Line::raw("Esc cancel"),
        ]
    } else {
        vec![
            Line::raw(
                "Tab switches start/end; Left/Right or [/] nudges edge; s cycles 1s/5s/10s/60s step.",
            ),
            Line::raw(
                "P or Enter confirms range playback (chained sealed segments); K confirms range hold.",
            ),
            Line::raw(
                "Open tail is never admitted; pause/seek/stop cancels any prefetched next segment.",
            ),
            Line::raw(
                "Esc cancels and returns to Recordings without changing playback or retention.",
            ),
        ]
    };
    frame.render_widget(Paragraph::new(footer), panes[2]);
}
