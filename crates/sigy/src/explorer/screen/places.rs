//! Offline major-city and capital picker view.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::Line,
    widgets::Paragraph,
};

use crate::explorer::{place::PlacePicker, text::sanitize};

pub(super) fn render(frame: &mut Frame<'_>, area: Rect, picker: &PlacePicker) {
    let compact = area.width < 60 || area.height < 18;
    let panes = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(if compact { 3 } else { 4 }),
    ])
    .split(area);
    let scope = if picker.country.is_empty() {
        "worldwide".to_owned()
    } else {
        format!("country {}", sanitize(&picker.country, 4))
    };
    let header = if compact {
        format!("Places ({} km)", picker.radius_km())
    } else {
        format!(
            "Places: offline major-city and capital reference ({scope} | radius {} km)",
            picker.radius_km()
        )
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::raw(super::clip(&header, usize::from(area.width))),
            Line::raw(format!(
                "Find: {}",
                super::filters::tail(
                    &sanitize(&picker.query, 128),
                    usize::from(area.width).saturating_sub(6)
                )
            )),
        ]),
        panes[0],
    );
    let mut lines = Vec::new();
    if let Some(page) = &picker.page {
        let visible = usize::from(panes[1].height);
        let start = picker.selected.saturating_sub(visible.saturating_sub(1));
        for (index, entry) in page.entries.iter().enumerate().skip(start).take(visible) {
            let marker = if index == picker.selected { "> " } else { "  " };
            let admin = if entry.admin1.is_empty() {
                String::new()
            } else {
                format!(", {}", entry.admin1)
            };
            let label = if compact {
                format!("{marker}{} ({})", entry.name, entry.country_code)
            } else {
                format!(
                    "{marker}{} ({}{}) | {} | {:.2}, {:.2}",
                    entry.name,
                    entry.country_code,
                    admin,
                    entry.id,
                    entry.latitude,
                    entry.longitude
                )
            };
            lines.push(Line::raw(super::clip(
                &sanitize(&label, 512),
                usize::from(area.width),
            )));
        }
        if page.entries.is_empty() {
            lines.push(Line::raw("No place reference matches"));
        }
    } else {
        lines.push(Line::raw(super::clip(
            picker
                .issue
                .as_deref()
                .unwrap_or("Place reference unavailable"),
            usize::from(area.width),
        )));
    }
    frame.render_widget(Paragraph::new(lines), panes[1]);
    let mut footer = vec![Line::raw(super::clip(
        &page_status(picker, compact),
        usize::from(area.width),
    ))];
    if compact {
        footer.push(Line::raw("Enter pick [/] km Esc back"));
        footer.push(Line::raw("<> page Tab locale"));
    } else {
        footer.push(Line::raw(
            "Up/Down select; Left/Right page; [/] adjust radius km; Tab locale; Ctrl-U clear.",
        ));
        footer.push(Line::raw(
            "Enter applies place radius to local cache search and centers Globe; Esc cancels.",
        ));
        footer.push(Line::raw(
            "Directory coordinates (approximate). 0 cached matches never implies no broadcasters.",
        ));
    }
    frame.render_widget(Paragraph::new(footer), panes[2]);
}

fn page_status(picker: &PlacePicker, compact: bool) -> String {
    picker.page.as_ref().map_or_else(
        || "Place reference unavailable".to_owned(),
        |page| {
            let count = u64::try_from(page.total_candidates).unwrap_or(u64::MAX);
            if compact {
                format!(
                    "{} {} {}",
                    crate::copy::count_label(count, "place", "places"),
                    page.display_locale,
                    if page.next_after.is_some() {
                        "more"
                    } else {
                        "end"
                    }
                )
            } else {
                format!(
                    "{} | {} | {} | radius {} km",
                    crate::copy::count_label(count, "candidate", "candidates"),
                    page.display_locale,
                    if page.next_after.is_some() {
                        "more >"
                    } else {
                        "last page"
                    },
                    picker.radius_km()
                )
            }
        },
    )
}
