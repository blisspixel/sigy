//! List layout. Reduced motion, linear order, and monochrome draw no animation.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
mod context;
mod countries;
mod filters;
mod palette;
mod places;
mod popup;
mod range;

use crate::style::{Tone, tone_for_state};

use crate::explorer::state::{Explorer, Focus, RecordingLine, Workspace};
use crate::explorer::text::{age_label, bytes_label, known, sanitize};

#[cfg(test)]
pub const HELP_PRIMARY: &str = "Help: / search  F filters  C country  e explore  R fetch  f favorite  n/p page  q quit  ? more";
/// The boundary sentence belongs to a confirm prompt, not to every explorer frame.
#[cfg(test)]
pub const HELP_SELECTION: &str =
    "Enter inspects; P then y plays; S stops. Selection starts no work.";
pub const RECOVERY: &str = "Too small\n^C quits\nService\nstays up";
const FOCUS_PREFIX: &str = "Focus ";
/// Station list columns other than the name: marker, favorite, health and languages.
const LIST_FIXED: usize = 2 + 9 + 3 + 16 + 3 + 19;
/// The station ID column, shown only when it fits whole.
const LIST_ID: usize = 3 + 36;
/// Narrow lists keep the marker, favorite and health columns and drop languages.
const LIST_NARROW: usize = 2 + 9 + 3 + 16;

pub fn render(frame: &mut Frame<'_>, model: &Explorer) {
    let area = frame.area();
    if area.width < 20 || area.height < 8 {
        frame.render_widget(Paragraph::new(RECOVERY), area);
        return;
    }
    if model.keys_open() && (area.width < 80 || area.height < 24) {
        palette::render(frame, area, model, false);
        return;
    }
    if model.context.is_some() {
        context::render(frame, area, model);
    } else if let Some(picker) = &model.place_picker {
        places::render(frame, area, picker);
    } else if let Some(editor) = &model.range_editor
        && let Some(recording) = model.selected_recording()
    {
        range::render(frame, area, model, editor, recording);
    } else if let Some(picker) = &model.search.picker {
        countries::render(frame, area, picker);
    } else if model.search.editing_filters() {
        filters::render(frame, area, model);
    } else if area.height < 16 || area.width < 60 {
        let sections = compact_sections(model, area);
        render_sections(frame, area, &sections, model);
    } else {
        let sections = full_sections(model, area);
        render_sections(frame, area, &sections, model);
    }
    popup::render(frame, area, model);
    if model.keys_open() {
        palette::render(frame, area, model, true);
    }
}

fn section_rects(area: Rect, sections: &[Section]) -> std::rc::Rc<[Rect]> {
    let constraints: Vec<Constraint> = sections
        .iter()
        .map(|section| match section.height {
            Height::Fixed(lines) => Constraint::Length(lines),
            Height::Fill => Constraint::Min(1),
        })
        .collect();
    Layout::vertical(constraints).split(area)
}

/// Use the same layout as rendering; a workspace can have no drawable canvas.
pub(super) fn globe_visible(model: &Explorer, area: Rect) -> bool {
    if area.width < 60
        || area.height < 16
        || model.at_home()
        || model.workspace() != Workspace::Globe
        || model.keys_open()
        || model.menu_open()
        || model.confirming()
        || model.context.is_some()
        || model.place_picker.is_some()
        || model.range_editor.is_some()
        || model.search.picker.is_some()
        || model.search.editing_filters()
    {
        return false;
    }
    let sections = full_sections(model, area);
    sections
        .iter()
        .zip(section_rects(area, &sections).iter())
        .any(|(section, rect)| {
            let canvas = globe_rects(*rect)[1];
            section.globe && canvas.width >= 4 && canvas.height >= 2
        })
}

/// Canvas size for the one-session flourish. `None` waits: an overlay or another workspace
/// is up, or the terminal is still the recovery screen. A small canvas is still `Some`.
pub(super) fn globe_flourish_canvas(model: &Explorer, area: Rect) -> Option<(u16, u16)> {
    if model.at_home()
        || model.workspace() != Workspace::Globe
        || model.keys_open()
        || model.menu_open()
        || model.confirming()
        || model.context.is_some()
        || model.place_picker.is_some()
        || model.range_editor.is_some()
        || model.search.picker.is_some()
        || model.search.editing_filters()
        || area.width < 20
        || area.height < 8
    {
        return None;
    }
    let sections = if area.height < 16 || area.width < 60 {
        compact_sections(model, area)
    } else {
        full_sections(model, area)
    };
    sections
        .iter()
        .zip(section_rects(area, &sections).iter())
        .find_map(|(section, rect)| {
            if !section.globe {
                return None;
            }
            let canvas = globe_rects(*rect)[1];
            Some((canvas.width, canvas.height))
        })
}

fn render_sections(frame: &mut Frame<'_>, area: Rect, sections: &[Section], model: &Explorer) {
    let rects = section_rects(area, sections);
    for (section, rect) in sections.iter().zip(rects.iter()) {
        if section.globe {
            render_globe(frame, *rect, section, model);
            continue;
        }
        if section.beside {
            render_beside(frame, *rect, section, model);
            continue;
        }
        let mut lines = if model.at_home() && matches!(section.height, Height::Fill) {
            home_lines(model, usize::from(rect.height))
        } else if model.workspace() == Workspace::Explore && matches!(section.height, Height::Fill)
        {
            let prefix = if section.linear_focus {
                FOCUS_PREFIX.len()
            } else {
                0
            };
            explore_lines(
                model,
                usize::from(rect.width).saturating_sub(prefix),
                usize::from(rect.height),
            )
        } else if model.workspace() == Workspace::Monitors && matches!(section.height, Height::Fill)
        {
            model
                .monitors
                .lines_at_width(
                    usize::from(rect.height),
                    usize::from(rect.width).saturating_sub(if section.linear_focus {
                        FOCUS_PREFIX.len()
                    } else {
                        0
                    }),
                )
                .into_iter()
                .map(Line::from)
                .collect()
        } else if model.workspace() == Workspace::Recordings
            && matches!(section.height, Height::Fill)
        {
            recording_lines(model, usize::from(rect.width), usize::from(rect.height))
        } else if model.workspace() == Workspace::Findings && matches!(section.height, Height::Fill)
        {
            let prefix = if section.linear_focus {
                FOCUS_PREFIX.len()
            } else {
                0
            };
            finding_lines(
                model,
                usize::from(rect.height),
                usize::from(rect.width),
                prefix,
            )
        } else if model.workspace() == Workspace::Jobs && matches!(section.height, Height::Fill) {
            model
                .jobs
                .lines(usize::from(rect.height), usize::from(rect.width))
                .into_iter()
                .map(Line::from)
                .collect()
        } else {
            section.lines.clone()
        };
        if section.linear_focus
            && let Some(first) = lines.first_mut()
        {
            first.spans.insert(0, Span::raw(FOCUS_PREFIX));
        }
        // A focused body marks its first line, not every row, so the selection stays visible.
        let mut style = section.style;
        if matches!(section.height, Height::Fill) {
            if let Some(first) = lines.first_mut() {
                first.style = first.style.patch(style);
            }
            style = Style::default();
        }
        frame.render_widget(Paragraph::new(lines).style(style), *rect);
    }
}

fn globe_rects(area: Rect) -> std::rc::Rc<[Rect]> {
    let header_height = 1;
    Layout::vertical([Constraint::Length(header_height), Constraint::Min(1)]).split(area)
}

fn render_globe(frame: &mut Frame<'_>, area: Rect, section: &Section, model: &Explorer) {
    let rows = globe_rects(area);
    let prefix = if section.linear_focus {
        FOCUS_PREFIX
    } else {
        ""
    };
    let mut header = super::globe::header_lines(model, usize::from(rows[0].width), prefix);
    if section.linear_focus
        && let Some(first) = header.first_mut()
    {
        first.spans.insert(0, Span::raw(FOCUS_PREFIX));
    }
    if let Some(first) = header.first_mut() {
        let style = focus_style(
            model,
            model.focus() == Focus::Results && !model.modes().linear,
        );
        first.style = first.style.patch(style);
    }
    frame.render_widget(Paragraph::new(header), rows[0]);
    let canvas_area = rows[1];
    if model.globe_zoomed() {
        frame.render_widget(
            super::globe::GlobeWidget::new(model, color_on(model)),
            canvas_area,
        );
    } else if canvas_area.width >= 100 {
        let cols =
            Layout::horizontal([Constraint::Min(60), Constraint::Length(38)]).split(canvas_area);
        frame.render_widget(
            super::globe::GlobeWidget::new(model, color_on(model)),
            cols[0],
        );
        let station_lines = explore_lines(
            model,
            usize::from(cols[1].width),
            usize::from(cols[1].height),
        );
        frame.render_widget(Paragraph::new(station_lines), cols[1]);
    } else if canvas_area.height >= 18 {
        let splits =
            Layout::vertical([Constraint::Min(15), Constraint::Length(3)]).split(canvas_area);
        frame.render_widget(
            super::globe::GlobeWidget::new(model, color_on(model)),
            splits[0],
        );
        let drawer_lines = explore_lines(
            model,
            usize::from(splits[1].width),
            usize::from(splits[1].height),
        );
        frame.render_widget(Paragraph::new(drawer_lines), splits[1]);
    } else {
        frame.render_widget(
            super::globe::GlobeWidget::new(model, color_on(model)),
            canvas_area,
        );
    }
}

fn render_beside(frame: &mut Frame<'_>, area: Rect, section: &Section, model: &Explorer) {
    let columns =
        Layout::horizontal([Constraint::Percentage(64), Constraint::Percentage(36)]).split(area);
    let mut lines = pane_lines(
        model,
        usize::from(columns[0].width),
        usize::from(columns[0].height),
    );
    if section.linear_focus
        && let Some(first) = lines.first_mut()
    {
        first.spans.insert(0, Span::raw(FOCUS_PREFIX));
    }
    if let Some(first) = lines.first_mut() {
        let style = focus_style(
            model,
            model.focus() == Focus::Results && !model.modes().linear,
        );
        first.style = first.style.patch(style);
    }
    frame.render_widget(Paragraph::new(lines), columns[0]);
    let mut identity = identity_lines(model);
    if model.focus() == Focus::Detail && !model.modes().linear {
        let style = focus_style(model, true);
        if let Some(first) = identity.first_mut() {
            first.style = first.style.patch(style);
        }
    }
    frame.render_widget(Paragraph::new(identity), columns[1]);
}

fn pane_lines(model: &Explorer, width: usize, height: usize) -> Vec<Line<'static>> {
    if !model.workspace().available() {
        return unavailable_lines(model);
    }
    match model.workspace() {
        Workspace::Explore => explore_lines(model, width, height),
        Workspace::Live => listen_rows(model, height),
        Workspace::Recordings => recording_lines(model, width, height),
        Workspace::System => system_lines(model),
        Workspace::Globe => Vec::new(),
        Workspace::Monitors => model
            .monitors
            .lines_at_width(height, width)
            .into_iter()
            .map(Line::from)
            .collect(),
        Workspace::Findings => finding_lines(model, height, width, 0),
        Workspace::Jobs => model
            .jobs
            .lines(height, width)
            .into_iter()
            .map(Line::from)
            .collect(),
    }
}

fn finding_lines(
    model: &Explorer,
    limit: usize,
    width: usize,
    first_prefix: usize,
) -> Vec<Line<'static>> {
    if model.claims.open() {
        model
            .claims
            .lines(limit)
            .into_iter()
            .map(Line::from)
            .collect()
    } else if model.findings.has_page() {
        model
            .findings
            .lines(limit, width, first_prefix)
            .into_iter()
            .map(Line::from)
            .collect()
    } else {
        let mut lines = Vec::new();
        lines.push(Line::from(
            model
                .findings
                .query_line(width.saturating_sub(first_prefix)),
        ));
        let claim_room = limit.saturating_sub(1);
        for line in model.claims.lines(claim_room) {
            lines.push(Line::from(line));
        }
        lines.truncate(limit);
        lines
    }
}

struct Section {
    height: Height,
    lines: Vec<Line<'static>>,
    style: Style,
    linear_focus: bool,
    globe: bool,
    beside: bool,
}

enum Height {
    Fixed(u16),
    Fill,
}

fn full_sections(model: &Explorer, area: Rect) -> Vec<Section> {
    let width = usize::from(area.width);
    let mut sections = chrome(model, width);
    if model.at_home() {
        sections.push(fill(
            home_lines(model, 12),
            model.focus() == Focus::Results,
            model,
        ));
        push_status(&mut sections, model, width, 2);
        sections.push(one(
            plain(&hint_text(model, width)),
            model.focus() == Focus::Help,
            model,
        ));
        return sections;
    }
    if shows_directory(model) {
        sections.push(one(cache_line(model), false, model));
        sections.push(many(
            search_lines(model),
            model.focus() == Focus::Search,
            model,
        ));
    }
    let mut body_section = fill(body(model, 12), model.focus() == Focus::Results, model);
    let identity = identity_lines(model);
    if area.width >= 120
        && area.height >= 40
        && model.workspace() != Workspace::Globe
        && !identity.is_empty()
    {
        body_section.beside = true;
        sections.push(body_section);
    } else {
        sections.push(body_section);
        if !identity.is_empty() {
            sections.push(many(identity, model.focus() == Focus::Detail, model));
        }
    }
    push_status(&mut sections, model, width, 2);
    sections.push(one(
        plain(&hint_text(model, width)),
        model.focus() == Focus::Help,
        model,
    ));
    sections
}

fn compact_sections(model: &Explorer, area: Rect) -> Vec<Section> {
    let columns = usize::from(area.width);
    let mut sections = vec![one(connection_line(model, true), false, model)];
    if let Some(live) = live_strip(model, columns) {
        sections.push(one(live, model.focus() == Focus::Playback, model));
    }
    if let Some(retained) = retained_strip(model, columns) {
        sections.push(one(retained, false, model));
    }
    if shows_directory(model) {
        sections.push(many(
            search_lines(model),
            model.focus() == Focus::Search,
            model,
        ));
    }
    if shows_identity(model) {
        sections.push(one(
            identity_primary(model),
            model.focus() == Focus::Detail,
            model,
        ));
    }
    sections.push(one(
        plain(&hint_text(model, columns)),
        model.focus() == Focus::Help,
        model,
    ));
    // Two status rows are allowed only when four body rows remain. The narrow
    // recording timeline, shown after Enter, needs those four rows.
    let chrome = fixed_rows(&sections);
    let remaining = area.height.saturating_sub(chrome);
    let status_rows = if remaining >= 6 {
        2
    } else {
        usize::from(remaining > 1)
    };
    push_status(&mut sections, model, columns, status_rows);
    sections.push(fill(body(model, 4), model.focus() == Focus::Results, model));
    sections
}

fn fixed_rows(sections: &[Section]) -> u16 {
    sections
        .iter()
        .map(|section| match section.height {
            Height::Fixed(lines) => lines,
            Height::Fill => 0,
        })
        .sum()
}

fn chrome(model: &Explorer, width: usize) -> Vec<Section> {
    let mut sections = if width >= 80 {
        vec![one(
            top_bar_line(model, width),
            model.focus() == Focus::Workspaces,
            model,
        )]
    } else {
        vec![
            one(connection_line(model, false), false, model),
            one(
                breadcrumb_line(model),
                model.focus() == Focus::Workspaces,
                model,
            ),
        ]
    };
    if let Some(live) = live_strip(model, width) {
        sections.push(one(live, model.focus() == Focus::Playback, model));
    }
    if let Some(retained) = retained_strip(model, width) {
        sections.push(one(retained, false, model));
    }
    sections
}

fn push_status(sections: &mut Vec<Section>, model: &Explorer, width: usize, max_rows: usize) {
    if max_rows == 0 || model.status().split_whitespace().next().is_none() {
        return;
    }
    sections.push(many(
        status_lines(model.status(), width, max_rows),
        false,
        model,
    ));
}

fn one(line: Line<'static>, focused: bool, model: &Explorer) -> Section {
    section(Height::Fixed(1), vec![line], focused, model)
}

#[cfg(test)]
fn compact_help(model: &Explorer, width: u16) -> String {
    hint_text(model, usize::from(width))
}

fn hint_text(model: &Explorer, width: usize) -> String {
    fit_pairs(&hint_pairs(model), width)
}

fn hint_pairs(model: &Explorer) -> Vec<&'static str> {
    let restart = model.restart_required()
        && matches!(model.workspace(), Workspace::Explore | Workspace::Globe);
    if editing(model) {
        return if restart {
            vec!["g first page", "Esc ends edit", "Enter applies"]
        } else {
            vec!["Esc ends edit", "Enter applies"]
        };
    }
    crate::explorer::actions::footer_pairs(model)
}

/// Keep the first pair whole. End with `? more` when that tail fits.
fn fit_pairs(pairs: &[&str], width: usize) -> String {
    if width == 0 || pairs.is_empty() {
        return String::new();
    }
    let mut kept = Vec::new();
    for pair in pairs {
        let mut trial = kept.clone();
        trial.push(*pair);
        if line_width(&help_line(&trial)) <= width {
            kept.push(*pair);
        } else {
            break;
        }
    }
    if !kept.is_empty() {
        return help_line(&kept);
    }
    let first = pairs[0];
    let bare = format!("{first}  ? more");
    if line_width(&bare) <= width {
        return bare;
    }
    let help_first = format!("Help: {first}");
    if line_width(&help_first) <= width {
        return help_first;
    }
    if line_width(first) <= width {
        return first.to_owned();
    }
    if line_width("? more") <= width {
        "? more".to_owned()
    } else {
        String::new()
    }
}

fn help_line(pairs: &[&str]) -> String {
    format!("Help: {}  ? more", pairs.join("  "))
}

fn editing(model: &Explorer) -> bool {
    model.focus() == Focus::Search
        || (model.workspace() == Workspace::Findings
            && model.findings.editing()
            && !model.claims.open())
}

fn many(lines: Vec<Line<'static>>, focused: bool, model: &Explorer) -> Section {
    let height = u16::try_from(lines.len().max(1)).unwrap_or(1);
    section(Height::Fixed(height), lines, focused, model)
}

fn fill(lines: Vec<Line<'static>>, focused: bool, model: &Explorer) -> Section {
    let mut section = section(Height::Fill, lines, focused, model);
    section.globe = !model.at_home() && model.workspace() == Workspace::Globe;
    section
}

fn section(height: Height, lines: Vec<Line<'static>>, focused: bool, model: &Explorer) -> Section {
    let linear_focus = focused && model.modes().linear;
    Section {
        height,
        lines,
        style: focus_style(model, focused && !linear_focus),
        linear_focus,
        globe: false,
        beside: false,
    }
}

fn focus_style(model: &Explorer, focused: bool) -> Style {
    if !focused || model.modes().linear {
        return Style::default();
    }
    // High contrast uses reverse video for focus, the same signal as monochrome.
    // Color modes use bold so a reversed yellow or green cell does not become a block.
    if model.modes().monochrome || model.modes().emphasis.high() {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    }
}

fn color_on(model: &Explorer) -> bool {
    !model.modes().monochrome
}

/// Unicode markers stay off in linear and monochrome modes.
/// `NO_COLOR` and `TERM=dumb` select monochrome through `Modes::resolve_with`.
fn marker_glyphs(model: &Explorer) -> bool {
    !model.modes().linear && !model.modes().monochrome
}

fn plain(text: &str) -> Line<'static> {
    Line::from(text.to_owned())
}

fn paint(model: &Explorer, tone: Tone, text: impl Into<String>) -> Span<'static> {
    let text = text.into();
    let color = color_on(model);
    let high = model.modes().emphasis.high();
    if (tone == Tone::Plain || !color) && !high {
        return Span::raw(text);
    }
    if high && !color {
        return if matches!(tone, Tone::Plain | Tone::Muted) {
            Span::raw(text)
        } else {
            Span::styled(text, Style::default().add_modifier(Modifier::BOLD))
        };
    }
    if high {
        return match tone {
            Tone::Plain | Tone::Muted => Span::raw(text),
            Tone::Fail | Tone::Live | Tone::Record => Span::styled(
                text,
                Style::default()
                    .fg(crate::style::role_color(tone))
                    .add_modifier(Modifier::BOLD),
            ),
            Tone::Accent | Tone::Attention | Tone::Ok | Tone::Favorite => {
                Span::styled(text, Style::default().add_modifier(Modifier::BOLD))
            }
        };
    }
    let mut style = Style::default().fg(crate::style::role_color(tone));
    if matches!(tone, Tone::Accent | Tone::Attention) {
        style = style.add_modifier(Modifier::BOLD);
    }
    Span::styled(text, style)
}

fn favorite_mark(model: &Explorer, favorite: bool) -> Span<'static> {
    if !favorite {
        return Span::raw(" ".repeat(9));
    }
    let glyph = if marker_glyphs(model) { " ★" } else { " *" };
    let width = Line::raw(glyph).width();
    paint(
        model,
        Tone::Favorite,
        format!("{glyph}{}", " ".repeat(9usize.saturating_sub(width))),
    )
}

fn live_prefix(model: &Explorer, state: &str) -> Option<Span<'static>> {
    if !is_live_state(state) {
        return None;
    }
    let glyph = if marker_glyphs(model) {
        "● "
    } else {
        "(live) "
    };
    Some(paint(model, Tone::Live, glyph))
}

fn record_suffix(model: &Explorer, state: &str) -> Option<Span<'static>> {
    if !is_live_state(state) {
        return None;
    }
    let glyph = if marker_glyphs(model) {
        " ● REC"
    } else {
        " REC"
    };
    Some(paint(model, Tone::Record, glyph))
}

fn is_live_state(state: &str) -> bool {
    matches!(
        state.trim().to_ascii_lowercase().as_str(),
        "running" | "playing" | "recording"
    )
}

fn connection_line(model: &Explorer, compact: bool) -> Line<'static> {
    let (link, tone) = match model.link() {
        crate::explorer::state::Link::LocalCatalog => {
            ("no service, local catalog".to_owned(), Tone::Attention)
        }
        crate::explorer::state::Link::Service {
            process_id,
            stopping: false,
        } => (format!("service {process_id}"), Tone::Ok),
        crate::explorer::state::Link::Service {
            process_id,
            stopping: true,
        } => (format!("service {process_id} stopping"), Tone::Attention),
        crate::explorer::state::Link::Disconnected => (
            format!("disconnected, snapshot {}", model.snapshot_age()),
            Tone::Fail,
        ),
    };
    let mut spans = vec![paint(model, Tone::Accent, "Sigy")];
    if compact {
        // The compact layout has no breadcrumb row, so the title names the task.
        let title = if model.at_home() {
            "Home"
        } else {
            model.workspace().task()
        };
        spans.push(paint(model, Tone::Accent, format!(" {title}")));
    }
    spans.extend([paint(model, Tone::Plain, " | "), paint(model, tone, link)]);
    let suffix = mode_suffix(model);
    if !suffix.is_empty() {
        spans.push(paint(model, Tone::Muted, suffix));
    }
    if let Some(quota) = model.quota()
        && quota_needs_attention(quota.quota, quota.available)
    {
        spans.push(paint(
            model,
            Tone::Attention,
            format!(" | {} free", bytes_label(quota.available)),
        ));
    }
    Line::from(spans)
}

fn mode_suffix(model: &Explorer) -> String {
    let mut parts = Vec::new();
    if model.modes().reduced_motion {
        parts.push("reduced motion on");
    }
    if model.modes().linear {
        parts.push("linear on");
    }
    if model.modes().monochrome {
        parts.push("mono on");
    }
    if model.modes().emphasis.high() {
        parts.push("high contrast on");
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" | {}", parts.join(" | "))
    }
}

fn quota_needs_attention(quota: u64, available: u64) -> bool {
    quota == 0 || available.saturating_mul(5) <= quota
}

fn on_off(enabled: bool) -> &'static str {
    if enabled { "on" } else { "off" }
}

fn top_bar_line(model: &Explorer, _width: usize) -> Line<'static> {
    let mut line = connection_line(model, false);
    line.spans.push(paint(model, Tone::Plain, " | "));
    line.spans.extend(breadcrumb_line(model).spans);
    line
}

fn breadcrumb_line(model: &Explorer) -> Line<'static> {
    if model.at_home() {
        return Line::from(paint(model, Tone::Accent, "Home"));
    }
    let mut spans = vec![
        paint(model, Tone::Plain, "Home / "),
        paint(model, Tone::Accent, model.workspace().task()),
    ];
    match model.workspace() {
        Workspace::Explore | Workspace::Globe => {
            if let Some(row) = model.selected() {
                spans.push(paint(model, Tone::Plain, " / "));
                spans.push(paint(model, Tone::Muted, sanitize(&row.name, 28)));
            }
        }
        Workspace::Recordings => {
            if let Some(rec) = model.selected_recording() {
                spans.push(paint(model, Tone::Plain, " / "));
                spans.push(paint(model, Tone::Muted, sanitize(&rec.id, 28)));
            }
        }
        _ => {}
    }
    Line::from(spans)
}

fn shows_directory(model: &Explorer) -> bool {
    !model.at_home() && matches!(model.workspace(), Workspace::Explore | Workspace::Globe)
}

fn shows_identity(model: &Explorer) -> bool {
    !model.at_home()
        && matches!(
            model.workspace(),
            Workspace::Explore
                | Workspace::Globe
                | Workspace::Recordings
                | Workspace::Monitors
                | Workspace::Findings
        )
}

fn cache_line(model: &Explorer) -> Line<'static> {
    let Some(directory) = model.directory() else {
        return plain("Cache: not read yet | Last fetch: none | Favorites: unknown");
    };
    if directory.maximum_stations == 0 {
        return plain("Cache statistics unobserved | r reload");
    }
    let mut spans = vec![paint(
        model,
        Tone::Plain,
        format!(
            "Cache: {} | ",
            crate::copy::cache_span(
                u64::from(directory.cached_stations),
                u64::from(directory.maximum_stations),
            )
        ),
    )];
    match directory.refresh.as_ref() {
        Some(refresh) => {
            let state = sanitize(&refresh.state, 16);
            spans.push(paint(model, Tone::Plain, "Last fetch: "));
            spans.push(paint(model, tone_for_state(&state), state));
            spans.push(paint(
                model,
                Tone::Muted,
                format!(" {}", clip(&refresh.id, 24)),
            ));
        }
        None => spans.push(paint(model, Tone::Plain, "Last fetch: none")),
    }
    let favorites = directory.favorite_stations;
    spans.push(paint(model, Tone::Plain, " | "));
    spans.push(paint(model, Tone::Plain, format!("Favorites: {favorites}")));
    Line::from(spans)
}

fn search_lines(model: &Explorer) -> Vec<Line<'static>> {
    if model.workspace() == Workspace::Findings {
        return vec![plain(
            "Findings: inspect one stored citation by name. Listing is not available yet.",
        )];
    }
    let mut spans = vec![
        paint(model, Tone::Plain, "Search: ["),
        paint(
            model,
            Tone::Plain,
            if model.focus() == Focus::Search {
                model.query()
            } else {
                &model.search.applied.filter.name
            }
            .to_owned(),
        ),
        paint(model, Tone::Plain, "]"),
    ];
    if model.favorites_only() {
        spans.push(paint(model, Tone::Favorite, " favorites"));
    }
    if matches!(model.workspace(), Workspace::Explore | Workspace::Globe) {
        spans.push(paint(
            model,
            Tone::Muted,
            format!(
                " | {} | {} | snapshot {}",
                model.catalog_label(),
                model.result_label(),
                model.snapshot_age()
            ),
        ));
    }
    let mut lines = vec![Line::from(spans)];
    if model.search.applied.filter != sigy_service::discovery::StationFilter::default()
        || model.search.draft != model.search.applied
    {
        lines.push(plain(&filters::summary(&model.search.applied)));
    }
    lines
}

fn identity_lines(model: &Explorer) -> Vec<Line<'static>> {
    if !shows_identity(model) {
        return Vec::new();
    }
    if model.workspace() == Workspace::Findings {
        return vec![
            plain("Stored citations: named lookup, / edits MONITOR FINDING."),
            plain("o inspects original recording metadata. Arrows scroll."),
            plain("Classification off. Original script and uncertain English preserved."),
        ];
    }
    if model.workspace() == Workspace::Recordings {
        return vec![
            plain(&format!(
                "Selected recording: {}",
                model
                    .selected_recording()
                    .map_or_else(|| "none".into(), |recording| sanitize(&recording.id, 64))
            )),
            plain("Published media, gaps and unpublished time remain separate."),
        ];
    }
    if model.workspace() == Workspace::Monitors {
        return vec![
            plain(&format!(
                "Selected monitor: {}",
                model
                    .monitors
                    .selected()
                    .map_or_else(|| "none".into(), |id| sanitize(id, 64))
            )),
            plain(&format!(
                "Snapshot: {}. Arrows scroll; Escape returns.",
                model.monitors.snapshot_label()
            )),
            plain("Classification off. Capture schedules and processing are unchanged."),
        ];
    }
    let Some(row) = model.selected() else {
        return vec![
            Line::from(vec![paint(model, Tone::Plain, "Selected station: none")]),
            Line::from(vec![paint(
                model,
                Tone::Plain,
                "Directory health: unknown | Directory languages: unknown",
            )]),
        ];
    };
    let age = match age_label(row.observed_ms, model.now_ms()).as_str() {
        "unknown" => "observed at an unknown time".to_owned(),
        age => format!("observed {age} ago"),
    };
    let hls = if row.hls {
        " | directory marks HLS"
    } else {
        ""
    };
    let lang_raw = sanitize(&row.directory_languages, 60);
    let lang = known(&lang_raw);
    vec![
        Line::from(vec![
            paint(model, Tone::Plain, "Selected station: "),
            paint(model, Tone::Plain, sanitize(&row.name, 40)),
            paint(model, Tone::Plain, format!(" | {age}{hls}")),
        ]),
        Line::from(vec![
            paint(model, Tone::Plain, "Directory health: "),
            paint(
                model,
                tone_for_state(row.directory_health.label()),
                row.directory_health.label(),
            ),
            paint(
                model,
                Tone::Plain,
                format!(" | Directory languages: {lang}"),
            ),
        ]),
    ]
}

fn identity_primary(model: &Explorer) -> Line<'static> {
    identity_lines(model)
        .into_iter()
        .next()
        .unwrap_or_else(|| plain("Selected station: none"))
}

fn retained_strip(model: &Explorer, width: usize) -> Option<Line<'static>> {
    let (phase, request) = model.retained_label()?;
    let text = if phase == "paused" {
        match model.paused_at_us() {
            Some(time) => format!("Retained: paused at {time} us {}", sanitize(request, 64)),
            None => format!("Retained: paused {}", sanitize(request, 64)),
        }
    } else {
        match model.decoder_output_us() {
            Some(time) => format!(
                "Retained: {phase} decoder {time} us {}",
                sanitize(request, 64)
            ),
            None => format!("Retained: {phase} {}", sanitize(request, 64)),
        }
    };
    Some(plain(&clip(&text, width)))
}

fn live_strip(model: &Explorer, width: usize) -> Option<Line<'static>> {
    let full = live_spans(model, true);
    if full.is_empty() {
        return None;
    }
    let line = Line::from(full);
    if width == 0 || line.width() <= width {
        return Some(line);
    }
    let short = live_spans(model, false);
    if short.is_empty() {
        None
    } else {
        Some(Line::from(short))
    }
}

fn live_spans(model: &Explorer, named: bool) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if let Some(session) = model.playback() {
        let state = sanitize(&session.state, 16);
        spans.push(paint(model, Tone::Plain, "Listen: "));
        if let Some(marker) = live_prefix(model, &state) {
            spans.push(marker);
        }
        spans.push(paint(model, tone_for_state(&state), state));
        if named && let Some(subject) = model.listen_subject() {
            spans.push(paint(model, Tone::Plain, format!(" {subject}")));
        }
    }
    if let Some(recording) = model
        .recordings()
        .iter()
        .find(|recording| recording.active())
    {
        if !spans.is_empty() {
            spans.push(paint(model, Tone::Plain, " | "));
        }
        let state = sanitize(&recording.state, 16);
        spans.push(paint(model, Tone::Plain, "Recording: "));
        spans.push(paint(model, Tone::Muted, sanitize(&recording.id, 24)));
        spans.push(paint(model, Tone::Plain, " "));
        spans.push(paint(model, tone_for_state(&state), state.clone()));
        if let Some(marker) = record_suffix(model, &state) {
            spans.push(marker);
        }
    }
    spans
}

fn playback_line(model: &Explorer) -> Line<'static> {
    let Some(session) = model.playback() else {
        return Line::from(vec![
            paint(model, Tone::Plain, "Listen session: "),
            paint(model, Tone::Plain, "none"),
        ]);
    };
    let format = session.format.as_deref().unwrap_or("unknown");
    let state = sanitize(&session.state, 16);
    let mut spans = vec![paint(model, Tone::Plain, "Listen session: ")];
    if let Some(marker) = live_prefix(model, &state) {
        spans.push(marker);
    }
    spans.extend([
        paint(model, tone_for_state(&state), state),
        paint(model, Tone::Plain, format!(" format {format} ")),
        paint(model, Tone::Muted, sanitize(&session.id, 24)),
        paint(model, Tone::Plain, " revision "),
        paint(model, Tone::Muted, sanitize(&session.source_revision, 24)),
    ]);
    if let Some(detail) = session.failure.as_deref() {
        spans.push(paint(
            model,
            Tone::Fail,
            format!(" failure {}", sanitize(detail, 40)),
        ));
    }
    Line::from(spans)
}

fn recording_line(model: &Explorer) -> Line<'static> {
    let Some(recording) = model
        .recordings()
        .iter()
        .find(|recording| recording.active())
    else {
        return Line::from(vec![
            paint(model, Tone::Plain, "Recording: "),
            paint(model, Tone::Plain, "none"),
        ]);
    };
    let state = sanitize(&recording.state, 16);
    let mut spans = vec![
        paint(model, Tone::Plain, "Recording: "),
        paint(model, Tone::Muted, sanitize(&recording.id, 24)),
        paint(model, Tone::Plain, " "),
        paint(model, tone_for_state(&state), state.clone()),
    ];
    if let Some(marker) = record_suffix(model, &state) {
        spans.push(marker);
    }
    spans.push(paint(model, Tone::Plain, " continues in the service"));
    Line::from(spans)
}

fn quota_line(model: &Explorer) -> Line<'static> {
    let Some(quota) = model.quota() else {
        return Line::from(vec![
            paint(model, Tone::Plain, "Quota: "),
            paint(model, Tone::Plain, "unknown"),
        ]);
    };
    Line::from(vec![
        paint(model, Tone::Plain, "Quota: "),
        paint(
            model,
            Tone::Plain,
            format!(
                "{} charged, {} reserved, {} available of {}",
                bytes_label(quota.charged),
                bytes_label(quota.reserved),
                bytes_label(quota.available),
                bytes_label(quota.quota)
            ),
        ),
    ])
}

fn body(model: &Explorer, limit: usize) -> Vec<Line<'static>> {
    if model.at_home() {
        return home_lines(model, limit);
    }
    let lines = if model.workspace().available() {
        match model.workspace() {
            Workspace::Explore => explore_lines(model, 80, limit),
            Workspace::Live => listen_rows(model, limit),
            Workspace::Recordings => recording_lines(model, 60, limit),
            Workspace::System => system_lines(model),
            // Drawn as a canvas by `render_sections`; see `explorer::globe`.
            Workspace::Globe => Vec::new(),
            Workspace::Monitors => model
                .monitors
                .lines(limit)
                .into_iter()
                .map(Line::from)
                .collect(),
            Workspace::Findings => finding_lines(model, limit, 60, 0),
            Workspace::Jobs => model
                .jobs
                .lines(limit, 80)
                .into_iter()
                .map(Line::from)
                .collect(),
        }
    } else {
        unavailable_lines(model)
    };
    lines.into_iter().take(limit).collect()
}

fn unavailable_lines(model: &Explorer) -> Vec<Line<'static>> {
    let text = match model.workspace() {
        Workspace::Findings => {
            "Stored findings: use sigy monitor finding MONITOR FINDING show. Listing is pending."
        }
        Workspace::Monitors => "Watch topics: Enter opens coverage and passages.",
        Workspace::Explore
        | Workspace::Live
        | Workspace::Recordings
        | Workspace::Globe
        | Workspace::System
        | Workspace::Jobs => "This workspace has no operation yet.",
    };
    vec![Line::from(paint(model, Tone::Muted, text))]
}

/// The station list fills its area. Columns align by terminal cell width, and the
/// selected row is reversed while the list has focus, so selection never relies on color.
fn explore_lines(model: &Explorer, width: usize, height: usize) -> Vec<Line<'static>> {
    if model.rows().is_empty() {
        return empty_explore(model);
    }
    let columns = Columns::for_width(width);
    let mut title = format!("Stations, {}", model.result_label());
    match (model.has_next_page(), model.page_number() > 1) {
        (true, true) => title.push_str(" (n, p)"),
        (true, false) => title.push_str(" (n more)"),
        (false, true) => title.push_str(" (p back)"),
        (false, false) => {}
    }
    if model.modes().linear {
        return linear_station_lines(model, &title, columns.name, height);
    }
    let mut header = format!(
        "  {} Favorite | {}",
        fit(&title, columns.name),
        fit("Directory health", 16)
    );
    if columns.languages {
        header.push_str(" | ");
        header.push_str(&fit("Directory languages", 19));
    }
    if columns.id {
        header.push_str(" | station ID");
    }
    let mut lines = vec![Line::from(paint(model, Tone::Muted, header))];
    let window = height.saturating_sub(1).max(1);
    let start = visible_start(model.selection(), model.rows().len(), window);
    let focused = (model.focus() == Focus::Results
        || (model.workspace() == Workspace::Globe && model.focus() == Focus::Detail))
        && !model.modes().linear;
    for (offset, row) in model.rows().iter().enumerate().skip(start).take(window) {
        let selected = offset == model.selection();
        let mut spans = vec![
            paint(model, Tone::Plain, if selected { "> " } else { "  " }),
            paint(model, Tone::Plain, fit(&row.name, columns.name)),
            favorite_mark(model, row.favorite),
            paint(model, Tone::Plain, " | "),
            paint(
                model,
                tone_for_state(row.directory_health.label()),
                fit(row.directory_health.label(), 16),
            ),
        ];
        if columns.languages {
            spans.push(paint(model, Tone::Plain, " | "));
            spans.push(paint(
                model,
                Tone::Plain,
                fit(known(&row.directory_languages), 19),
            ));
        }
        if columns.id {
            spans.push(paint(model, Tone::Plain, " | "));
            spans.push(paint(model, Tone::Muted, sanitize(&row.id, 36)));
        }
        if selected && focused {
            // One uniform bar: reversing colored cells would turn tones into blocks.
            for span in &mut spans {
                span.style = Style::default().add_modifier(Modifier::REVERSED);
            }
        }
        lines.push(Line::from(spans));
    }
    if lines.len() < height && model.rows().len() <= window {
        let footer = if model.has_next_page() {
            "n shows the next page of cached stations."
        } else if model.page_number() > 1 {
            "Last cached page for this search. p goes back."
        } else {
            ""
        };
        if !footer.is_empty() {
            lines.push(Line::from(paint(model, Tone::Muted, footer)));
        }
    }
    lines
}

/// Linear order reads each row on its own, so every value keeps its label.
fn linear_station_lines(
    model: &Explorer,
    title: &str,
    name_cells: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let mut lines = vec![plain(title)];
    // Two lines per station keep every label whole at 80 columns.
    let window = (height.saturating_sub(1) / 2).max(1);
    let start = visible_start(model.selection(), model.rows().len(), window);
    for (offset, row) in model.rows().iter().enumerate().skip(start).take(window) {
        let mut name = vec![paint(
            model,
            Tone::Plain,
            format!(
                "{} {}",
                if offset == model.selection() {
                    ">"
                } else {
                    " "
                },
                clip(&row.name, name_cells.saturating_add(36))
            ),
        )];
        if row.favorite {
            name.push(paint(model, Tone::Favorite, " *"));
        }
        lines.push(Line::from(name));
        let health = row.directory_health.label();
        lines.push(Line::from(vec![
            paint(model, Tone::Plain, "    Directory health: "),
            paint(model, tone_for_state(health), health),
            paint(
                model,
                Tone::Plain,
                format!(
                    " | Directory languages: {}",
                    clip(known(&row.directory_languages), 30)
                ),
            ),
        ]));
    }
    lines
}

/// Station list columns for one terminal width. The name absorbs spare cells.
struct Columns {
    name: usize,
    languages: bool,
    id: bool,
}

impl Columns {
    fn for_width(width: usize) -> Self {
        if width >= LIST_FIXED + 24 + LIST_ID {
            Self {
                name: (width - LIST_FIXED - LIST_ID).min(48),
                languages: true,
                id: true,
            }
        } else if width >= LIST_FIXED + 20 {
            Self {
                name: (width - LIST_FIXED).min(40),
                languages: true,
                id: false,
            }
        } else {
            Self {
                name: width.saturating_sub(LIST_NARROW).clamp(8, 40),
                languages: false,
                id: false,
            }
        }
    }
}

fn empty_explore(model: &Explorer) -> Vec<Line<'static>> {
    if model
        .directory()
        .is_none_or(|directory| directory.maximum_stations == 0)
    {
        return vec![
            plain("Cached station coverage has not been observed."),
            plain("r reloads the local metadata read. No directory fetch is started."),
        ];
    }
    let cached = model
        .directory()
        .map_or(0, |directory| directory.cached_stations);
    if cached == 0 {
        if model.welcome_visible() {
            return welcome_lines();
        }
        return vec![
            plain(if model.favorites_only() {
                "No stations are cached. v shows all matches, then R and y fetch explicitly."
            } else {
                "No stations are cached yet. R then y explicitly fetches the applied filters."
            }),
            plain(&model.discovery_command()),
        ];
    }
    vec![
        plain("No cached station matches this search."),
        plain(&model.discovery_command()),
        plain(if model.favorites_only() {
            "F edits filters; x clears all; v toggles favorites. Cache matches only."
        } else {
            "R then y fetches these filters; F edits; C chooses a country; x clears."
        }),
    ]
}

fn line_width(text: &str) -> usize {
    Line::raw(text).width()
}

fn status_lines(text: &str, width: usize, max_rows: usize) -> Vec<Line<'static>> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() || width == 0 || max_rows == 0 {
        return vec![plain("")];
    }
    if line_width(text) <= width {
        return vec![plain(text)];
    }
    if max_rows == 1 || words.iter().any(|word| line_width(word) > width) {
        return vec![plain(&middle_ellipsis(text, width))];
    }
    let mut first = Vec::new();
    let mut second = Vec::new();
    let mut on_second = false;
    for word in &words {
        let row = if on_second { &second } else { &first };
        if line_width(&join_words(row, word)) <= width {
            if on_second {
                second.push(*word);
            } else {
                first.push(*word);
            }
        } else if on_second {
            return vec![plain(&middle_ellipsis(text, width))];
        } else {
            on_second = true;
            second.push(*word);
        }
    }
    let mut rows = Vec::new();
    if !first.is_empty() {
        rows.push(plain(&first.join(" ")));
    }
    if !second.is_empty() {
        rows.push(plain(&second.join(" ")));
    }
    if rows.is_empty() {
        vec![plain("")]
    } else {
        rows
    }
}

fn join_words(words: &[&str], next: &str) -> String {
    if words.is_empty() {
        next.to_owned()
    } else {
        format!("{} {next}", words.join(" "))
    }
}

/// Keep the first and last whole words and mark the omitted middle.
fn middle_ellipsis(text: &str, width: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mark = "...";
    if width < mark.len() {
        return ".".repeat(width);
    }
    let Some(last) = words.last().copied() else {
        return String::new();
    };
    if line_width(last) + mark.len() >= width {
        return tail_words(last, width);
    }
    let mut tail = vec![last];
    let mut tail_used = line_width(last);
    for word in words.iter().rev().skip(1) {
        let extra = line_width(word) + 1;
        if tail_used + extra + mark.len() + 1 >= width {
            break;
        }
        tail_used += extra;
        tail.push(*word);
    }
    tail.reverse();
    let mut head = Vec::new();
    let mut head_used = 0usize;
    let room = width.saturating_sub(tail_used + mark.len() + 1);
    for word in &words {
        if tail.contains(word) && head.is_empty() && words.len() == tail.len() {
            break;
        }
        let extra = line_width(word) + usize::from(!head.is_empty());
        if head_used + extra > room {
            break;
        }
        if tail.contains(word) {
            break;
        }
        head.push(*word);
        head_used += extra;
    }
    if head.is_empty() {
        return tail.join(" ");
    }
    format!("{} {mark} {}", head.join(" "), tail.join(" "))
}

fn tail_words(word: &str, width: usize) -> String {
    let mut kept = String::new();
    for grapheme in word.chars().rev() {
        let next = format!("{grapheme}{kept}");
        if line_width(&next) > width {
            break;
        }
        kept = next;
    }
    kept
}

/// Truncates by terminal cells, then pads to exactly `cells` so columns align.
fn fit(text: &str, cells: usize) -> String {
    let clipped = clip(text, cells);
    let used = Line::raw(clipped.clone()).width();
    format!("{clipped}{}", " ".repeat(cells.saturating_sub(used)))
}

/// Truncates by terminal cells without splitting a grapheme. `~` marks a cut.
fn clip(text: &str, cells: usize) -> String {
    let clean = sanitize(text, 256);
    let line = Line::raw(clean.clone());
    if line.width() <= cells {
        return clean;
    }
    let mut out = String::new();
    let mut used = 0;
    for grapheme in line.styled_graphemes(Style::default()) {
        let next = Span::raw(grapheme.symbol).width();
        if used + next + 1 > cells {
            break;
        }
        out.push_str(grapheme.symbol);
        used += next;
    }
    if cells > 0 {
        out.push('~');
    }
    out
}

fn visible_start(selection: usize, len: usize, window: usize) -> usize {
    if len <= window {
        return 0;
    }
    selection.saturating_sub(window.saturating_sub(1))
}

fn home_lines(model: &Explorer, height: usize) -> Vec<Line<'static>> {
    let mut rows: Vec<Line<'static>> = Workspace::ALL
        .into_iter()
        .enumerate()
        .map(|(index, workspace)| {
            let selected = index == model.home_index();
            let mut spans = vec![
                paint(model, Tone::Plain, if selected { "> " } else { "  " }),
                paint(
                    model,
                    Tone::Plain,
                    format!(
                        "{} {}  {}",
                        workspace.digit(),
                        workspace.task(),
                        home_summary(model, workspace)
                    ),
                ),
            ];
            if selected && model.focus() == Focus::Results && !model.modes().linear {
                for span in &mut spans {
                    span.style = Style::default().add_modifier(Modifier::REVERSED);
                }
            }
            Line::from(spans)
        })
        .collect();
    if model.welcome_visible() {
        rows.push(plain(""));
        rows.extend(welcome_lines());
    }
    if let Some(summary_line) = recent_publications_line(model) {
        rows.push(plain(""));
        rows.push(summary_line);
    }
    let window = height.max(1);
    let start = visible_start(model.home_index(), rows.len(), window);
    rows.into_iter().skip(start).take(window).collect()
}

fn recent_publications_line(model: &Explorer) -> Option<Line<'static>> {
    let summary = model.recent_publications()?;
    if summary.total == 0 {
        return None;
    }
    let kinds = summary
        .counts_by_kind
        .iter()
        .map(|(kind, count)| format!("{}={count}", sanitize(kind, 48)))
        .collect::<Vec<_>>()
        .join(", ");
    let suffix = if summary.truncated {
        " (truncated window)"
    } else {
        ""
    };
    let text = if kinds.is_empty() {
        format!(
            "Since last visit: {} recent publication(s){suffix}; run `sigy changes`.",
            summary.total
        )
    } else {
        format!(
            "Since last visit: {} recent publication(s) [{kinds}]{suffix}; run `sigy changes`.",
            summary.total
        )
    };
    Some(Line::from(paint(model, Tone::Ok, text)))
}

fn welcome_lines() -> Vec<Line<'static>> {
    vec![
        plain("Start with Find stations. Your station cache is empty."),
        plain("C  Pick a country"),
        plain("R  Fetch a page of stations (contacts the radio directory); y confirms"),
        plain("e  Surprise me: unavailable until stations are cached"),
        plain("Scripts and agents: sigy mcp (--data-dir required), or commands with --json"),
        plain("Esc dismisses this guidance."),
    ]
}

fn home_summary(model: &Explorer, workspace: Workspace) -> String {
    match workspace {
        Workspace::Explore => {
            if model
                .directory()
                .is_none_or(|directory| directory.maximum_stations == 0)
            {
                "Cache not observed".to_owned()
            } else if model
                .directory()
                .is_some_and(|directory| directory.cached_stations == 0)
            {
                "Empty cache; open here first".to_owned()
            } else if model.rows().is_empty() {
                "No matches in this page".to_owned()
            } else {
                model.selected().map_or_else(
                    || "No station selected".to_owned(),
                    |row| sanitize(&row.name, 32),
                )
            }
        }
        Workspace::Live => match model.playback() {
            Some(session) => {
                let state = sanitize(&session.state, 16);
                model
                    .listen_subject()
                    .map_or_else(|| state.clone(), |subject| format!("{state} {subject}"))
            }
            None => "No listen".to_owned(),
        },
        Workspace::Recordings => {
            let count = model.recordings().len();
            let noun = if count == 1 {
                "recording"
            } else {
                "recordings"
            };
            format!("{count} {noun}, {} active", model.captures_active())
        }
        Workspace::Monitors => {
            if model.monitors.list_read() {
                let count = model.monitors.listed();
                let noun = if count == 1 { "topic" } else { "topics" };
                format!("{count} {noun}")
            } else {
                "Not loaded".to_owned()
            }
        }
        Workspace::Findings => {
            if model.findings.query().is_empty() {
                "Named lookup".to_owned()
            } else {
                sanitize(model.findings.query(), 32)
            }
        }
        Workspace::System => "Service, storage, and budgets".to_owned(),
        Workspace::Globe => "Directory map".to_owned(),
        Workspace::Jobs => model.jobs.home_summary(),
    }
}

fn listen_rows(model: &Explorer, limit: usize) -> Vec<Line<'static>> {
    model
        .listen_body(limit)
        .into_iter()
        .map(|line| plain(&line))
        .collect()
}

const RECORDING_LIST_HEADER: &str =
    "Recordings: arrows select; Enter opens the timeline. P then y plays.";
const RECORDING_DETAIL_HEADER: &str =
    "Timeline: Metadata snapshot. Esc returns to the list. P then y plays.";
const RECORDING_WAVEFORM: &str =
    "No waveform or live samples. The open tail is not yet published; r reloads.";

fn recording_lines(model: &Explorer, width: usize, height: usize) -> Vec<Line<'static>> {
    if model.recordings().is_empty() {
        return recording_empty();
    }
    if model.recording_detail() {
        recording_detail_lines(model, width, height)
    } else {
        recording_list_lines(model, width, height)
    }
}

fn recording_empty() -> Vec<Line<'static>> {
    vec![
        plain("No recordings yet. This view never starts one."),
        plain("Record from the command line: sigy record start ID --source REVISION."),
        plain("radio add registers a station as a source revision first."),
    ]
}

fn recording_list_lines(model: &Explorer, width: usize, height: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if height > 1 {
        lines.push(plain(RECORDING_LIST_HEADER));
    }
    let room = height.saturating_sub(lines.len()).max(1);
    let start = model
        .recording_selection()
        .saturating_sub(room.saturating_sub(1));
    lines.extend(
        model
            .recordings()
            .iter()
            .enumerate()
            .skip(start)
            .take(room)
            .map(|(index, recording)| recording_row(model, recording, index, width)),
    );
    lines
}

fn recording_row(
    model: &Explorer,
    recording: &RecordingLine,
    index: usize,
    width: usize,
) -> Line<'static> {
    let marker = if index == model.recording_selection() {
        "> "
    } else {
        "  "
    };
    // A cut clock or a cut state word would name a different fact. The revision id can shorten.
    let (identity, state, length) = fit_recording_row(
        marker,
        &recording_row_identity(recording),
        &recording_row_state(recording),
        &recording.timeline.length_label(),
        width,
    );
    if width > 0 && recording_row_width(marker, &identity, &state, &length) > width {
        return Line::from(paint(
            model,
            Tone::Plain,
            marker.chars().take(width).collect::<String>(),
        ));
    }
    let mut spans = vec![paint(model, Tone::Plain, marker)];
    if !identity.is_empty() {
        spans.push(paint(model, Tone::Muted, identity));
    }
    if !state.is_empty() {
        spans.push(paint(model, Tone::Plain, "  "));
        spans.push(paint(model, tone_for_state(&recording.state), state));
    }
    if !length.is_empty() {
        spans.push(paint(model, Tone::Plain, "  "));
        spans.push(paint(model, Tone::Plain, length));
    }
    Line::from(spans)
}

/// Shortens the revision id so the state word and the human length stay whole.
fn fit_recording_row(
    marker: &str,
    identity: &str,
    state: &str,
    length: &str,
    width: usize,
) -> (String, String, String) {
    if width == 0 || recording_row_width(marker, identity, state, length) <= width {
        return (identity.to_owned(), state.to_owned(), length.to_owned());
    }
    if let Some(fitted) = fit_identity(marker, identity, state, length, width) {
        return fitted;
    }
    if let Some(fitted) = fit_identity(marker, identity, state, "", width) {
        return fitted;
    }
    if let Some(fitted) = fit_identity(marker, identity, "", "", width) {
        return fitted;
    }
    let budget = width.saturating_sub(marker.chars().count());
    (
        identity.chars().take(budget).collect(),
        String::new(),
        String::new(),
    )
}

fn fit_identity(
    marker: &str,
    identity: &str,
    state: &str,
    length: &str,
    width: usize,
) -> Option<(String, String, String)> {
    let tail = recording_row_width(marker, "", state, length);
    if tail > width {
        return None;
    }
    let budget = width.saturating_sub(tail);
    if budget == 0 && !identity.is_empty() {
        return None;
    }
    Some((
        identity.chars().take(budget).collect(),
        state.to_owned(),
        length.to_owned(),
    ))
}

fn recording_row_width(marker: &str, identity: &str, state: &str, length: &str) -> usize {
    let mut width = marker.chars().count() + identity.chars().count();
    if !state.is_empty() {
        width = width.saturating_add(2 + state.chars().count());
    }
    if !length.is_empty() {
        width = width.saturating_add(2 + length.chars().count());
    }
    width
}

fn recording_row_identity(recording: &RecordingLine) -> String {
    let revision = sanitize(&recording.source_revision, 32);
    if revision.is_empty() {
        sanitize(&recording.id, 32)
    } else {
        revision
    }
}

fn recording_row_state(recording: &RecordingLine) -> String {
    if recording.active() {
        "REC".to_owned()
    } else {
        sanitize(&recording.state, 16)
    }
}

fn recording_detail_lines(model: &Explorer, width: usize, height: usize) -> Vec<Line<'static>> {
    let Some(recording) = model.selected_recording() else {
        return recording_empty();
    };
    if height <= 5 {
        return recording_compact(model, recording, width);
    }
    let marks = timeline_marks(model);
    let mut lines = vec![
        plain(RECORDING_DETAIL_HEADER),
        plain(&recording.timeline.summary()),
        plain(&recording.timeline.axis()),
    ];
    if recording.timeline.is_truncated() {
        return lines;
    }
    lines.push(plain(&recording.timeline.detail()));
    lines.push(plain(&timeline_cells(&recording.timeline, width, marks)));
    lines.push(plain(crate::explorer::timeline::Timeline::legend_for(
        marks, width,
    )));
    lines.push(plain(&super::interval::caption(
        &recording.seal,
        model.interval_index(),
    )));
    if let Some(caption) = recording.hold_caption() {
        lines.push(plain(&caption));
    }
    lines.push(plain(RECORDING_WAVEFORM));
    lines
}

fn recording_compact(
    model: &Explorer,
    recording: &RecordingLine,
    width: usize,
) -> Vec<Line<'static>> {
    if recording.timeline.is_truncated() {
        return vec![
            plain(&recording.timeline.compact_axis()),
            plain(&recording.timeline.summary()),
        ];
    }
    let marks = timeline_marks(model);
    vec![
        plain(&format!(
            "Recording {}: metadata",
            sanitize(&recording.id, 16)
        )),
        plain(&recording.timeline.compact_axis()),
        plain(&timeline_cells(&recording.timeline, width, marks)),
        plain(crate::explorer::timeline::Timeline::legend_for(
            marks, width,
        )),
    ]
}

fn timeline_marks(model: &Explorer) -> bool {
    !model.modes().linear && !model.modes().monochrome
}

fn timeline_cells(
    timeline: &crate::explorer::timeline::Timeline,
    width: usize,
    marks: bool,
) -> String {
    if marks {
        timeline.cells_marked(width, true)
    } else {
        timeline.cells(width)
    }
}

fn dispatch_detail(model: &Explorer) -> &'static str {
    use sigy_service::control::CaptureDispatchReason;
    if model.dispatch_available() {
        return "";
    }
    match model.dispatch_unavailable_reason() {
        Some(CaptureDispatchReason::ContainmentBlocked) => {
            " (native containment blocked; see sigy doctor)"
        }
        Some(CaptureDispatchReason::DecoderNotFile) => {
            " (configured decoder is not a file; see sigy doctor)"
        }
        None => " (needs the service and a configured decoder)",
    }
}

fn system_lines(model: &Explorer) -> Vec<Line<'static>> {
    let paid = crate::copy::paid_processing(model.provider_dispatch_available());
    let paid_tone = tone_for_state(if model.provider_dispatch_available() {
        "available"
    } else {
        "unavailable"
    });
    let dispatch = if model.dispatch_available() {
        "available"
    } else {
        "unavailable"
    };
    let mut lines = vec![
        Line::from(vec![
            paint(
                model,
                Tone::Plain,
                format!(
                    "Schema {} | SQLite {} | ",
                    model.schema_version(),
                    model.sqlite_version()
                ),
            ),
            paint(model, paid_tone, paid),
        ]),
        plain(&format!(
            "Modes: reduced motion {} | linear {} | mono {} | high contrast {}",
            on_off(model.modes().reduced_motion),
            on_off(model.modes().linear),
            on_off(model.modes().monochrome),
            on_off(model.modes().emphasis.high())
        )),
        quota_line(model),
        Line::from(paint(
            model,
            Tone::Plain,
            format!(
                "Captures: {} scheduled, {} active, {} interrupted, {} finished",
                model.captures_scheduled(),
                model.captures_active(),
                model.captures_interrupted(),
                model.captures_terminal()
            ),
        )),
        Line::from(vec![
            paint(model, Tone::Plain, "Recording dispatch: "),
            paint(model, tone_for_state(dispatch), dispatch),
            paint(model, Tone::Plain, dispatch_detail(model)),
        ]),
    ];
    lines.extend(budget_lines(model));
    if let Some(refresh) = model
        .directory()
        .and_then(|directory| directory.refresh.as_ref())
    {
        let state = sanitize(&refresh.state, 16);
        let mut spans = vec![
            paint(
                model,
                Tone::Plain,
                format!("Fetch: {} ", sanitize(&refresh.id, 32)),
            ),
            paint(model, tone_for_state(&state), state),
            paint(
                model,
                Tone::Plain,
                format!(" accepted {} skipped {}", refresh.accepted, refresh.skipped),
            ),
        ];
        if let Some(detail) = refresh.failure.as_deref() {
            spans.push(paint(
                model,
                Tone::Fail,
                format!(" reason {}", sanitize(detail, 80)),
            ));
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn budget_lines(model: &Explorer) -> Vec<Line<'static>> {
    if model.budgets().is_empty() {
        return vec![plain("Budgets: none loaded")];
    }
    let mut lines = Vec::new();
    for budget in model.budgets().iter().take(4) {
        let mut spans = vec![paint(
            model,
            Tone::Plain,
            format!(
                "Budget {}: limit {}, available {}",
                sanitize(&budget.scope, 24),
                crate::copy::compact_usd(&budget.limit_usd),
                crate::copy::compact_usd(&budget.available_usd)
            ),
        )];
        if budget.frozen {
            spans.push(paint(model, Tone::Attention, " frozen"));
        }
        lines.push(Line::from(spans));
        lines.push(plain(&format!(
            "  settled {}, reserved {}",
            crate::copy::compact_usd(&budget.settled_usd),
            crate::copy::compact_usd(&budget.reserved_usd)
        )));
    }
    lines
}

#[cfg(test)]
mod tests {
    mod identity_study;
    mod linked;
    mod listen;
    mod palette;
    mod popup;
    mod raster;
    mod recordings;
    mod visual_qa;
    use super::{HELP_PRIMARY, HELP_SELECTION, editing, hint_pairs, hint_text, render};
    use crate::explorer::state::{
        BudgetLine, Coordinates, Desk, DirectoryView, Effect, Explorer, Focus, Health, Key, Link,
        Modes, PlaybackView, QuotaView, RecordingLine, RefreshView, SealMap, StationRow, Workspace,
    };
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    fn sample() -> Explorer {
        let mut model = Explorer::new(
            Modes {
                reduced_motion: true,
                linear: false,
                monochrome: true,
                emphasis: crate::explorer::state::Emphasis::Standard,
            },
            10_000,
        );
        model.apply_desk(Desk {
            link: Link::Service {
                process_id: 42,
                stopping: false,
            },
            observed_ms: 10_000,
            schema_version: 11,
            sqlite_version: "3.53.4".into(),
            provider_dispatch_available: false,
            budgets: vec![BudgetLine {
                scope: "global".into(),
                limit_usd: "0.000000".into(),
                settled_usd: "0.000000".into(),
                reserved_usd: "0.000000".into(),
                available_usd: "0.000000".into(),
                frozen: false,
            }],
            captures_active: 1,
            captures_scheduled: 0,
            captures_interrupted: 0,
            captures_terminal: 0,
            dispatch_available: true,
            dispatch_unavailable_reason: None,
            directory: Some(DirectoryView {
                cached_stations: 1,
                maximum_stations: 10_000,
                favorite_stations: 1,
                refresh: Some(RefreshView {
                    id: "refresh-demo".into(),
                    state: "completed".into(),
                    accepted: 1,
                    skipped: 0,
                    failure: None,
                }),
            }),
            stations: vec![StationRow {
                id: "00000000-0000-4000-8000-000000000001".into(),
                name: "KTNN \u{6771}\u{4eac}".into(),
                favorite: true,
                directory_health: Health::Succeeded,
                directory_languages: "navajo".into(),
                observed_ms: 4_000,
                hls: false,
                coordinates: None,
                metadata: None,
            }],
            next_after: None,
            catalog: None,
            quota: Some(QuotaView {
                quota: 50,
                charged: 5,
                reserved: 5,
                available: 45,
            }),
            recordings: vec![RecordingLine {
                id: "rec-1".into(),
                source_revision: String::new(),
                state: "running".into(),
                storage_state: "reserved".into(),
                format: None,
                timeline: crate::explorer::timeline::fixture(),
                seal: SealMap::default(),
                hold_total: 0,
                shown_holds: Vec::new(),
            }],
            playback: Some(PlaybackView {
                id: "listen-1".into(),
                state: "running".into(),
                format: Some("wav".into()),
                source_revision: "rev-1".into(),
                failure: None,
                started_ms: 4_000,
                completed_ms: None,
            }),
            recent_publications: None,
        });
        model
    }

    fn frame(model: &Explorer, width: u16, height: u16) -> (String, bool) {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap_or_else(|error| match error {});
        let mut colored = false;
        let drawn = terminal.draw(|ui| {
            render(ui, model);
            let buffer = ui.buffer_mut();
            colored = buffer
                .content()
                .iter()
                .any(|cell| cell.fg != Color::Reset || cell.bg != Color::Reset);
        });
        if drawn.is_err() {
            return (String::new(), colored);
        }
        let mut lines = Vec::new();
        let view = terminal.backend().buffer().clone();
        for y in 0..height {
            let mut line = String::new();
            let mut covered_until = 0;
            for x in 0..width {
                if x >= covered_until {
                    let symbol = view[(x, y)].symbol();
                    line.push_str(symbol);
                    let cells = ratatui::text::Span::raw(symbol).width();
                    covered_until = x.saturating_add(u16::try_from(cells).unwrap_or(1));
                }
            }
            lines.push(line.trim_end().to_owned());
        }
        (lines.join("\n"), colored)
    }

    fn globe_model(monochrome: bool) -> Explorer {
        let mut model = sample();
        let mut desk = sample_desk();
        desk.stations[0].coordinates = Some(Coordinates {
            latitude: 35.68,
            longitude: 139.69,
        });
        model.apply_desk(desk);
        if !monochrome {
            model = Explorer::new(
                Modes {
                    reduced_motion: true,
                    linear: false,
                    monochrome: false,
                    emphasis: crate::explorer::state::Emphasis::Standard,
                },
                10_000,
            );
            let mut desk = sample_desk();
            desk.stations[0].coordinates = Some(Coordinates {
                latitude: 35.68,
                longitude: 139.69,
            });
            model.apply_desk(desk);
        }
        model.handle(Key::Char('7'));
        model
    }

    fn braille(text: &str) -> usize {
        text.chars()
            .filter(|c| ('\u{2801}'..='\u{28ff}').contains(c))
            .count()
    }

    #[test]
    fn globe_draws_coastline_station_and_an_explicit_instant() {
        let mut model = globe_model(true);
        assert_eq!(model.workspace(), Workspace::Globe);
        model.handle(Key::Char('c'));
        let (text, colored) = frame(&model, 160, 48);
        assert!(text.contains("Globe centered 140E 36N"), "{text}");
        assert!(
            text.contains("geometric night at 1970-01-01 00:00 UTC"),
            "{text}"
        );
        assert!(text.contains("1 of 1 stations on this page have directory coordinates"));
        assert!(braille(&text) > 200, "coastline and night were not drawn");
        assert!(text.contains('@'), "the selected station is not marked");
        assert!(text.contains("turn"), "{text}");
        assert!(!text.contains("rotate"), "{text}");
        assert!(!colored, "monochrome drew color");
    }

    #[test]
    fn rotating_away_hides_the_station_and_the_flat_map_shows_it() {
        let mut model = globe_model(true);
        model.handle(Key::Char('c'));
        for _ in 0..12 {
            model.handle(Key::Char('l'));
        }
        let (far, _) = frame(&model, 160, 48);
        assert!(far.contains("Globe centered 40W 36N"), "{far}");
        assert!(!far.contains('@'), "a far-side station was drawn");
        model.handle(Key::Char('m'));
        let (flat, _) = frame(&model, 160, 48);
        assert!(flat.contains("Flat map"), "{flat}");
        assert!(flat.contains('@'));
        assert!(braille(&flat) > 200);
    }

    #[test]
    fn globe_uses_color_only_when_monochrome_is_off_and_fits_small_terminals() {
        let model = globe_model(false);
        let (wide, colored) = frame(&model, 120, 36);
        assert!(colored);
        let wide_header = wide
            .lines()
            .find(|line| line.contains("Globe centered"))
            .unwrap_or_default();
        assert!(
            wide_header.trim_end().ends_with("(approximate)")
                || wide_header.trim_end().ends_with('~'),
            "120-column Globe header cut mid-word: {wide_header:?}"
        );
        let (mid, _) = frame(&model, 100, 32);
        let mid_header = mid
            .lines()
            .find(|line| line.contains("Globe centered"))
            .unwrap_or_default();
        assert!(
            mid_header.trim_end().ends_with("(approximate)")
                || mid_header.trim_end().ends_with('~'),
            "100-column Globe header cut mid-word: {mid_header:?}"
        );
        let (small, _) = frame(&globe_model(true), 80, 24);
        assert!(small.contains("Globe centered"), "{small}");
        let (tiny, _) = frame(&globe_model(true), 40, 10);
        assert_ne!(tiny, "");
    }

    #[test]
    fn system_screen_reports_containment_block_and_preserves_decoder_reason() {
        use sigy_service::control::CaptureDispatchReason;
        let mut blocked = sample();
        let mut desk = sample_desk();
        desk.dispatch_available = false;
        desk.dispatch_unavailable_reason = Some(CaptureDispatchReason::ContainmentBlocked);
        blocked.apply_desk(desk);
        blocked.handle(Key::Char('6'));
        let (blocked_text, _) = frame(&blocked, 96, 24);
        assert!(
            blocked_text.contains(
                "Recording dispatch: unavailable (native containment blocked; see sigy doctor)"
            ),
            "{blocked_text}"
        );

        let mut no_decoder = sample();
        let mut desk = sample_desk();
        desk.dispatch_available = false;
        desk.dispatch_unavailable_reason = None;
        no_decoder.apply_desk(desk);
        no_decoder.handle(Key::Char('6'));
        let (no_decoder_text, _) = frame(&no_decoder, 96, 24);
        assert!(
            no_decoder_text.contains(
                "Recording dispatch: unavailable (needs the service and a configured decoder)"
            ),
            "{no_decoder_text}"
        );
    }

    #[test]
    fn unmapped_stations_are_counted_not_placed() {
        let mut model = sample();
        model.handle(Key::Char('7'));
        let (text, _) = frame(&model, 160, 48);
        assert!(text.contains("0 of 1 stations on this page have directory coordinates"));
        assert!(!text.contains('@'));
    }

    #[test]
    fn eighty_by_twenty_four_keeps_search_identity_playback_and_help() {
        let model = sample();
        let (text, colored) = frame(&model, 80, 24);
        assert!(text.contains("Search:"), "{text}");
        assert!(text.contains("Selected station:"), "{text}");
        assert!(text.contains("Directory health: succeeded"), "{text}");
        assert!(text.contains("Directory languages: navajo"), "{text}");
        assert!(text.contains("Listen: (live) running"), "{text}");
        assert!(!text.contains("listen-1"), "{text}");
        assert!(text.contains("? more"), "{text}");
        assert!(!text.contains(HELP_SELECTION), "{text}");
        assert!(!text.contains("Quota:"), "{text}");
        assert!(text.contains("Cache: 1 of 10,000 stations"), "{text}");
        assert!(text.contains("Last fetch: completed"), "{text}");
        assert!(text.contains("refresh-demo"), "{text}");
        assert!(text.contains("observed 6s ago"), "{text}");
        assert!(text.contains("Favorites: 1"), "{text}");
        assert!(text.contains("Recording: rec-1 running"), "{text}");
        assert!(text.contains("service 42"), "{text}");
        assert!(text.contains("reduced motion on"), "{text}");
        assert!(text.contains("Home / Find stations"), "{text}");
        assert!(
            text.contains("Stations, page 1") && text.contains("| Directory health"),
            "{text}"
        );
        assert!(text.contains("> KTNN"), "{text}");
        assert!(!text.contains('\u{1b}'), "{text}");
        assert!(!colored);
        let playback = text
            .lines()
            .find(|line| line.contains("Listen:"))
            .unwrap_or("");
        assert!(!playback.contains("directory health"));
        assert!(!text.contains("Retained:"), "{text}");
        let row = text
            .lines()
            .find(|line| line.starts_with("> KTNN"))
            .unwrap_or("");
        assert!(
            row.contains(" *") && row.contains("| succeeded") && row.ends_with("| navajo"),
            "{row}"
        );
    }

    #[test]
    fn linear_order_prefixes_focus_and_still_has_no_color() {
        let mut linear = Explorer::new(
            Modes {
                reduced_motion: true,
                linear: true,
                monochrome: true,
                emphasis: crate::explorer::state::Emphasis::Standard,
            },
            10_000,
        );
        linear.apply_desk(sample_desk());
        linear.handle(crate::explorer::state::Key::Char('/'));
        let (text, colored) = frame(&linear, 80, 24);
        assert!(text.contains("Focus Search:"), "{text}");
        let search = text.find("Search:").unwrap_or(usize::MAX);
        let identity = text.find("Selected station:").unwrap_or(0);
        let playback = text.find("Listen:").unwrap_or(usize::MAX);
        let help = text.find("Help:").unwrap_or(usize::MAX);
        assert!(search < help, "{text}");
        assert!(playback < search, "{text}");
        assert!(search < identity, "{text}");
        assert!(!colored);
        assert_eq!(linear.animation_frames(), 0);
        assert!(text.contains("> KTNN 東京 *\n"), "{text}");
        assert!(
            text.contains("    Directory health: succeeded | Directory languages: navajo"),
            "{text}"
        );
        assert!(text.contains("Stations, page 1"), "{text}");
    }

    fn sample_desk() -> Desk {
        sample_desk_from(&sample())
    }

    #[test]
    fn welcome_is_passive_dismissible_and_stays_gone_after_a_populated_cache() {
        let mut model = Explorer::new(sample().modes(), 10_000);
        let mut desk = sample_desk();
        desk.stations.clear();
        if let Some(directory) = &mut desk.directory {
            directory.cached_stations = 0;
        }
        model.apply_desk(desk.clone());
        model.show_home();
        for (width, height) in [(80, 24), (132, 40)] {
            let text = frame(&model, width, height).0;
            assert!(text.contains("Pick a country"), "{text}");
            assert!(text.contains("Scripts and agents:"), "{text}");
            assert!(
                text.contains("unavailable until stations are cached"),
                "{text}"
            );
        }
        let mut linear = model.clone();
        linear.modes_for_context_fixture(true);
        let plain = frame(&linear, 80, 24).0;
        assert!(
            plain.contains("Pick a country") && plain.contains("Scripts and agents:"),
            "{plain}"
        );
        assert!(!plain.contains('┌'), "{plain}");
        assert_eq!(model.handle(Key::Char('e')), Effect::None);
        assert!(model.at_home());
        let mut fetch = model.clone();
        assert_eq!(fetch.handle(Key::Char('R')), Effect::None);
        assert!(fetch.confirming());
        assert_eq!(fetch.handle(Key::Escape), Effect::None);
        assert!(!fetch.confirming());
        let mut picker = model.clone();
        assert_eq!(picker.handle(Key::Char('C')), Effect::None);
        assert!(picker.search.picker.is_some());
        assert_eq!(model.handle(Key::Escape), Effect::None);
        assert!(!model.welcome_visible());
        model.apply_desk(desk.clone());
        assert!(!model.welcome_visible());
        let mut loaded = Explorer::new(sample().modes(), 10_000);
        loaded.apply_desk(sample_desk());
        loaded.apply_desk(desk);
        assert!(!loaded.welcome_visible());
    }

    #[test]
    fn home_renders_read_only_since_last_visit_summary_when_present() {
        let mut model = sample();
        model.show_home();
        let mut desk = sample_desk();
        desk.recent_publications = Some(crate::explorer::state::RecentPublications {
            total: 2,
            counts_by_kind: std::collections::BTreeMap::from([(
                "transcript_correction".to_owned(),
                2,
            )]),
            latest_cursor: "0123456789abcdef:2".to_owned(),
            truncated: false,
        });
        model.apply_desk(desk);
        let (rendered, _) = frame(&model, 96, 24);
        assert!(
            rendered
                .contains("Since last visit: 2 recent publication(s) [transcript_correction=2]"),
            "{rendered}"
        );
        assert!(rendered.contains("sigy changes"), "{rendered}");
    }

    fn sample_desk_from(model: &Explorer) -> Desk {
        Desk {
            link: model.link().clone(),
            observed_ms: model.now_ms(),
            schema_version: model.schema_version(),
            sqlite_version: model.sqlite_version().to_owned(),
            provider_dispatch_available: model.provider_dispatch_available(),
            budgets: model.budgets().to_vec(),
            captures_active: model.captures_active(),
            captures_scheduled: model.captures_scheduled(),
            captures_interrupted: model.captures_interrupted(),
            captures_terminal: model.captures_terminal(),
            dispatch_available: model.dispatch_available(),
            dispatch_unavailable_reason: model.dispatch_unavailable_reason(),
            directory: model.directory().cloned(),
            stations: model.rows().to_vec(),
            next_after: None,
            catalog: None,
            quota: model.quota(),
            recordings: model.recordings().to_vec(),
            playback: model.playback().cloned(),
            recent_publications: model.recent_publications().cloned(),
        }
    }

    fn many_stations(monochrome: bool, count: usize) -> Explorer {
        let mut model = Explorer::new(
            Modes {
                reduced_motion: true,
                linear: false,
                monochrome,
                emphasis: crate::explorer::state::Emphasis::Standard,
            },
            10_000,
        );
        let mut desk = sample_desk();
        desk.stations = (0..count)
            .map(|index| StationRow {
                id: format!("00000000-0000-4000-8000-{index:012}"),
                name: if index == 1 {
                    "東京ラジオ放送局 long station name for alignment".into()
                } else {
                    format!("Station {index}")
                },
                favorite: index % 3 == 0,
                directory_health: Health::Succeeded,
                directory_languages: "navajo, english".into(),
                observed_ms: 4_000,
                hls: false,
                coordinates: None,
                metadata: None,
            })
            .collect();
        desk.next_after = Some("next".into());
        model.apply_desk(desk);
        model
    }

    fn row_cells(
        model: &Explorer,
        width: u16,
        height: u16,
        marker: &str,
    ) -> Vec<ratatui::buffer::Cell> {
        let mut terminal =
            Terminal::new(TestBackend::new(width, height)).unwrap_or_else(|error| match error {});
        if terminal.draw(|ui| render(ui, model)).is_err() {
            return Vec::new();
        }
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .find(|&y| buffer[(0, y)].symbol() == marker)
            .map_or_default(|y| (0..width).map(|x| buffer[(x, y)].clone()).collect())
    }

    #[test]
    fn the_station_list_fills_its_area_and_aligns_columns() {
        let model = many_stations(true, 16);
        let (small, _) = frame(&model, 80, 24);
        let (large, _) = frame(&model, 120, 36);
        let (huge, _) = frame(&model, 200, 60);
        let rows = |text: &str| {
            text.lines()
                .filter(|line| line.contains(" | succeeded"))
                .count()
        };
        assert_eq!(rows(&small), 15, "{small}");
        assert_eq!(rows(&large), 16, "{large}");
        assert_eq!(rows(&huge), 16, "{huge}");
        assert!(small.contains("Stations, page 1 (n more)"), "{small}");
        assert!(!small.contains("station ID"), "{small}");
        assert!(large.contains("| station ID"), "{large}");
        assert!(
            large.contains("00000000-0000-4000-8000-000000000015"),
            "{large}"
        );
        // Wide names are cut by cell width, so every health column starts in the same cell.
        let columns: Vec<usize> = large
            .lines()
            .filter(|line| line.contains(" | succeeded"))
            .map(|line| {
                let prefix = line.split(" | succeeded").next().unwrap_or("");
                ratatui::text::Line::raw(prefix.to_owned()).width()
            })
            .collect();
        assert!(
            columns.windows(2).all(|pair| pair[0] == pair[1]),
            "{columns:?}"
        );
        assert!(large.contains("東京ラジオ放送局"), "{large}");
        assert!(large.contains('~'), "{large}");
        let (compact, _) = frame(&model, 59, 20);
        assert!(
            compact.starts_with("Sigy Find stations | service 42"),
            "{compact}"
        );
        assert!(rows(&compact) >= 9, "{compact}");
    }

    #[test]
    fn the_selected_row_is_reversed_only_while_the_list_has_focus() {
        for monochrome in [true, false] {
            let mut model = many_stations(monochrome, 4);
            model.handle(Key::Down);
            model.handle(Key::Down);
            let selected = row_cells(&model, 80, 24, ">");
            assert_ne!(selected, []);
            assert!(
                selected
                    .iter()
                    .take(40)
                    .all(|cell| cell.modifier.contains(ratatui::style::Modifier::REVERSED)),
                "{monochrome}"
            );
            // The bar is uniform in both modes, so reversed tones never read as blocks.
            assert!(
                selected
                    .iter()
                    .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset),
                "{monochrome}"
            );
            // Other rows are never reversed, so the selection does not depend on color.
            let (text, _) = frame(&model, 80, 24);
            assert!(text.contains("  Station 0"), "{text}");
            model.handle(Key::Char('/'));
            let unfocused = row_cells(&model, 80, 24, ">");
            assert!(
                unfocused
                    .iter()
                    .all(|cell| !cell.modifier.contains(ratatui::style::Modifier::REVERSED))
            );
        }
    }

    #[test]
    fn empty_views_say_what_to_run_next() {
        let mut model = sample();
        let mut desk = sample_desk();
        desk.stations.clear();
        desk.directory = Some(DirectoryView {
            cached_stations: 0,
            maximum_stations: 10_000,
            favorite_stations: 0,
            refresh: None,
        });
        desk.recordings.clear();
        if let Some(directory) = desk.directory.as_mut() {
            directory.cached_stations = 0;
        }
        model.apply_desk(desk.clone());
        let (text, _) = frame(&model, 80, 24);
        assert!(text.contains("No stations are cached yet"), "{text}");
        assert!(text.contains("R then y"), "{text}");
        assert!(text.contains("sigy radio search --fetch"), "{text}");
        model.handle(Key::Char('3'));
        let (text, _) = frame(&model, 80, 24);
        assert!(
            text.contains("sigy record start ID --source REVISION"),
            "{text}"
        );
        model.handle(Key::Char('1'));
        if let Some(directory) = desk.directory.as_mut() {
            directory.cached_stations = 12;
        }
        model.apply_desk(desk);
        let (text, _) = frame(&model, 80, 24);
        assert!(
            text.contains("No cached station matches this search"),
            "{text}"
        );
        model.handle(Key::Char('2'));
        let mut desk = sample_desk();
        desk.playback = None;
        model.apply_desk(desk);
        let (text, _) = frame(&model, 80, 24);
        assert!(
            text.contains(crate::explorer::state::EMPTY_LISTEN),
            "{text}"
        );
    }

    #[test]
    fn retained_row_appears_only_after_an_explicit_listen() {
        let model = sample();
        let (absent, _) = frame(&model, 80, 24);
        assert!(!absent.contains("Retained:"), "{absent}");
        assert!(absent.contains("Listen: (live) running"), "{absent}");
        let mut playing = sample();
        playing.begin_retained("reader-0123456789abcdef0123456789abcdef");
        let (text, _) = frame(&playing, 80, 24);
        assert!(text.contains("Retained: pending reader-"), "{text}");
        assert!(!text.contains("decoder "), "{text}");
        assert!(text.contains("Listen: (live) running"), "{text}");
        assert!(playing.set_decoder_output("reader-0123456789abcdef0123456789abcdef", 1_500_000));
        let (timed, _) = frame(&playing, 100, 24);
        assert!(
            timed.contains("Retained: pending decoder 1500000 us reader-"),
            "{timed}"
        );
        assert!(!timed.contains("heard"), "{timed}");
        assert!(playing.show_paused("reader-0123456789abcdef0123456789abcdef", 1_500_000));
        let (paused, _) = frame(&playing, 100, 24);
        assert!(
            paused.contains("Retained: paused at 1500000 us reader-"),
            "{paused}"
        );
        assert!(!paused.contains("decoder "), "{paused}");
    }

    #[test]
    fn question_mark_lists_workspace_keys_and_escape_closes() {
        let mut model = sample();
        model.handle(Key::Char('?'));
        model.handle(Key::Paste("fetch".into()));
        let (text, _) = frame(&model, 80, 24);
        assert!(text.contains("Keys: Find stations"), "{text}");
        assert!(text.contains("R then y fetch"), "{text}");
        model.handle(Key::Escape);
        let (closed, _) = frame(&model, 80, 24);
        assert!(!closed.contains("Keys: Find stations"), "{closed}");
        model.handle(Key::Char('7'));
        model.handle(Key::Char('?'));
        model.handle(Key::Paste("turn".into()));
        let (globe, _) = frame(&model, 80, 24);
        assert!(globe.contains("Keys: Globe"), "{globe}");
        assert!(globe.contains("turn"), "{globe}");
        model.handle(Key::Escape);
        model.handle(Key::Char('3'));
        model.handle(Key::Char('?'));
        for query in [
            "next H resumes",
            "seek 10 s",
            "next sealed segment",
            "open tail waits",
            "I then y plays",
            "K then y",
            "L then y",
        ] {
            model.handle(Key::ClearInput);
            model.handle(Key::Paste(query.into()));
            let (recordings, _) = frame(&model, 132, 40);
            assert!(recordings.contains(query), "{recordings}");
        }
        model.handle(Key::Escape);
        model.handle(Key::Char('5'));
        model.handle(Key::Char('?'));
        for query in [
            "next H resumes",
            "seek 10 s",
            "does not continue into the next segment",
            "stored claims",
        ] {
            model.handle(Key::ClearInput);
            model.handle(Key::Paste(query.into()));
            let (findings, _) = frame(&model, 132, 40);
            assert!(findings.contains(query), "{findings}");
        }
    }

    #[test]
    fn full_help_follows_the_workspace_and_fits_eighty_columns() {
        let mut seen = std::collections::BTreeSet::new();
        for workspace in Workspace::ALL {
            let mut model = sample();
            model.handle(Key::Char(workspace.digit()));
            let (text, _) = frame(&model, 80, 24);
            let help = text
                .lines()
                .find(|line| line.starts_with("Help:"))
                .unwrap_or("")
                .to_owned();
            assert!(help.ends_with("? more"), "{workspace:?}: {help}");
            assert!(ratatui::text::Line::raw(help.clone()).width() <= 80);
            seen.insert(help);
        }
        assert!(seen.len() >= 6, "{seen:?}");
        assert!(seen.iter().any(|help| help.contains("turn")));
        let mut system = sample();
        system.handle(Key::Char('6'));
        let (text, _) = frame(&system, 80, 24);
        assert!(text.contains("Captures: 0 scheduled, 1 active"), "{text}");
        assert!(
            text.contains("Quota: 5 B charged, 5 B reserved, 45 B available of 50 B"),
            "{text}"
        );
        assert!(text.contains("Modes: reduced motion on"), "{text}");
        assert!(
            text.contains("Budget global: limit $0.00, available $0.00"),
            "{text}"
        );
    }

    #[test]
    fn local_catalog_says_the_service_is_not_running() {
        let mut model = sample();
        model.note_link(Link::LocalCatalog);
        let (text, _) = frame(&model, 80, 24);
        assert!(
            text.starts_with("Sigy | no service, local catalog | reduced motion on"),
            "{text}"
        );
    }

    #[test]
    fn clipping_counts_cells_and_never_splits_wide_characters() {
        assert_eq!(super::fit("abc", 5), "abc  ");
        assert_eq!(super::clip("abcdef", 4), "abc~");
        assert_eq!(super::clip("東京ラジオ", 6), "東京~");
        assert_eq!(super::fit("東京ラジオ", 6), "東京~ ");
        assert_eq!(super::clip("a\u{1b}[2Jb", 8), "a[2Jb");
        assert_eq!(super::clip("abc", 0), "");
    }

    #[test]
    fn stale_catalog_restart_is_visible_at_minimum_size_and_during_editing()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut model = sample();
        let mut desk = sample_desk_from(&model);
        desk.catalog = Some(sigy_service::control::DirectoryCatalog {
            namespace: "a".repeat(32),
            revision: 5,
            comparison: sigy_service::discovery::ordered::COMPARISON.into(),
        });
        model.apply_desk(desk);
        for (width, height) in [(20, 8), (40, 12), (80, 24), (132, 40), (160, 50)] {
            requested_snapshot(
                &model,
                &format!("ordered-catalog-{width}x{height}.json"),
                width,
                height,
            )?;
        }
        model.note_cursor_changed();
        for (width, height) in [(20, 8), (40, 12), (80, 24), (132, 40), (160, 50)] {
            let (text, _) = frame(&model, width, height);
            assert!(
                text.contains("g first page") || text.contains("g opens the first cached page"),
                "{width}x{height}: {text}"
            );
            requested_snapshot(
                &model,
                &format!("ordered-stale-{width}x{height}.json"),
                width,
                height,
            )?;
        }
        model.handle(Key::Char('/'));
        for (width, height) in [(20, 8), (40, 12), (80, 24), (132, 40), (160, 50)] {
            assert!(
                frame(&model, width, height).0.contains("first page"),
                "{width}x{height}"
            );
            requested_snapshot(
                &model,
                &format!("ordered-stale-edit-{width}x{height}.json"),
                width,
                height,
            )?;
        }
        Ok(())
    }

    #[test]
    fn focused_context_keeps_back_scroll_and_identity_at_every_size()
    -> Result<(), Box<dyn std::error::Error>> {
        for (width, height) in [(20, 8), (40, 12), (80, 24), (132, 40), (160, 50)] {
            for linear in [false, true] {
                let mut model = sample();
                model.modes_for_context_fixture(linear);
                let before = model.current_search();
                let id = model.selected().map(|row| row.id.clone());
                assert_eq!(
                    model.handle(Key::Enter),
                    crate::explorer::state::Effect::None
                );
                let (text, colored) = frame(&model, width, height);
                assert!(
                    text.contains("Esc back") || text.contains("Esc/Backspace back"),
                    "{text}"
                );
                assert!(
                    text.contains("q quit") && text.contains("Up/Down"),
                    "{text}"
                );
                assert!(!colored);
                let Some(identity) = &id else {
                    panic!("selected");
                };
                // Compact UUID is wrapped rather than shortened.
                assert!(text.replace('\n', "").contains(identity), "{text}");
                assert_eq!(text.contains("Cached results"), !linear && width >= 112);
                requested_snapshot(
                    &model,
                    &format!("context-{width}x{height}-linear-{linear}.json"),
                    width,
                    height,
                )?;
                let mut seen = String::new();
                for _ in 0..500 {
                    frame(&model, width, height);
                    let Some(context) = &model.context else {
                        panic!("context");
                    };
                    seen.push_str(
                        &context
                            .visible(usize::from(width), 3, model.now_ms())
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                    seen.push(' ');
                    assert_eq!(
                        model.handle(Key::Down),
                        crate::explorer::state::Effect::None
                    );
                }
                assert!(seen.contains("not inspected. i reads exact links"));
                model.note_cursor_changed();
                let (changed, _) = frame(&model, width, height);
                assert!(changed.contains("changed"), "{changed}");
                requested_snapshot(
                    &model,
                    &format!("context-changed-{width}x{height}-linear-{linear}.json"),
                    width,
                    height,
                )?;
                model.handle(Key::Escape);
                assert_eq!(model.current_search(), before);
                assert_eq!(model.selected().map(|row| row.id.clone()), id);
            }
        }
        Ok(())
    }

    #[test]
    fn compact_help_matches_active_controls() {
        for workspace in '1'..='7' {
            let mut model = sample();
            model.handle(Key::Char(workspace));
            for (width, height) in [(20, 8), (40, 10), (80, 24)] {
                let (text, _) = frame(&model, width, height);
                assert!(text.contains("? more"), "{workspace}: {text}");
            }
        }
        for workspace in ['1', '5'] {
            let mut model = sample();
            model.handle(Key::Char(workspace));
            model.handle(Key::Char('/'));
            for (width, height) in [(20, 8), (40, 10), (80, 24)] {
                let (text, _) = frame(&model, width, height);
                assert!(text.contains("Esc ends edit"), "{workspace}: {text}");
                assert!(!text.contains("q quit"), "{workspace}: {text}");
            }
            model.handle(Key::Escape);
            assert!(frame(&model, 40, 10).0.contains("? more"));
        }
    }

    #[test]
    fn eighty_by_twenty_four_chrome_is_four_rows_and_wide_detail_sits_beside_the_list() {
        let text = frame(&sample(), 80, 24).0;
        let lines: Vec<&str> = text.lines().collect();
        let content = lines
            .iter()
            .position(|line| line.contains("Cache:") || line.contains("Search:"))
            .unwrap_or(usize::MAX);
        assert!(content <= 4, "{text}");
        assert!(text.contains("Search:"), "{text}");
        assert!(text.contains("Selected station:"), "{text}");
        let wide = frame(&sample(), 132, 40).0;
        let wide_lines: Vec<&str> = wide.lines().collect();
        let stations = wide_lines
            .iter()
            .position(|line| line.contains("Stations, page"))
            .unwrap_or(usize::MAX);
        let selected = wide_lines
            .iter()
            .position(|line| line.contains("Selected station:"))
            .unwrap_or(0);
        assert!(
            stations.abs_diff(selected) <= 3,
            "stations {stations} selected {selected}\n{wide}"
        );
    }

    #[test]
    fn sixty_columns_show_every_workspace_and_status_keeps_its_tail() {
        let tabs = frame(&sample(), 60, 20).0;
        assert!(tabs.contains("Home / Find stations"), "{tabs}");
        let mut model = sample();
        model.note_message(
            "Disconnected. Capture was not stopped. Last snapshot kept. r reconnects. Cause: upstream closed the socket",
        );
        let (text, _) = frame(&model, 40, 16);
        assert!(text.contains("upstream closed the socket"), "{text}");
        let words: Vec<&str> = model.status().split_whitespace().collect();
        for line in text.lines() {
            if line.contains("Disconnected") || line.contains("socket") || line.contains("Cause") {
                let trimmed = line.trim_end();
                let last = trimmed.split_whitespace().next_back().unwrap_or("");
                assert!(
                    last == "..." || words.contains(&last),
                    "status row ends mid-word: {trimmed}"
                );
            }
        }
    }

    #[test]
    fn low_space_quota_appears_in_the_header() {
        let mut model = sample();
        let mut desk = sample_desk();
        if let Some(quota) = desk.quota.as_mut() {
            quota.available = 1;
        }
        model.apply_desk(desk);
        let (text, _) = frame(&model, 80, 24);
        assert!(text.contains("1 B free"), "{text}");
    }

    #[test]
    fn minimum_finding_view_keeps_details_and_linear_edit_tail_visible()
    -> Result<(), Box<dyn std::error::Error>> {
        for linear in [false, true] {
            let mut model = Explorer::new(
                Modes {
                    reduced_motion: true,
                    linear,
                    monochrome: true,
                    emphasis: crate::explorer::state::Emphasis::Standard,
                },
                10_000,
            );
            model.apply_desk(sample_desk());
            model.handle(Key::Char('5'));
            let monitor = "m".repeat(128);
            let finding = format!("{}tail", "f".repeat(124));
            model.handle(Key::Char('/'));
            model.handle(Key::Paste(format!("{monitor} {finding}")));
            for width in [20, 40, 80] {
                let (text, _) = frame(&model, width, 10);
                assert!(text.contains("tail]"), "{linear}: {text}");
                assert!(text.contains("Esc ends edit"), "{linear}: {text}");
                requested_snapshot(
                    &model,
                    &format!("finding-edit-linear-{linear}-{width}.json"),
                    width,
                    10,
                )?;
            }
            model.handle(Key::Enter);
            model.findings = crate::explorer::finding::Browser::default();
            assert!(
                model
                    .findings
                    .load("world-news", "one", &crate::explorer::finding::fixture())
            );
            let (initial, _) = frame(&model, 20, 8);
            assert!(
                initial.lines().any(|line| line.starts_with("Finding:")),
                "{initial}"
            );
            let mut visited = String::new();
            for offset in 0..64 {
                let (text, _) = frame(&model, 20, 8);
                visited.push_str(&text);
                if matches!(offset, 0 | 11 | 16 | 18 | 25) {
                    requested_snapshot(
                        &model,
                        &format!("finding-20x8-linear-{linear}-{offset}.json"),
                        20,
                        8,
                    )?;
                }
                model.handle(Key::Down);
            }
            assert!(visited.contains("明日の会議です。"), "{visited}");
            assert!(visited.contains("The meeting is"), "{visited}");
            model.handle(Key::Char('/'));
            model.handle(Key::Enter);
            model.handle(Key::Escape);
            let mut error_visited = String::new();
            for _ in 0..64 {
                error_visited.push_str(&frame(&model, 20, 8).0);
                model.handle(Key::Down);
            }
            assert!(
                error_visited.contains("Enter exactly two"),
                "{error_visited}"
            );
            assert!(
                error_visited.contains("明日の会議です。"),
                "{error_visited}"
            );
        }
        Ok(())
    }

    #[test]
    fn filter_editor_renders_draft_applied_invalid_and_offline_states()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut model = sample();
        model.handle(Key::Char('F'));
        model.handle(Key::Tab);
        model.handle(Key::Paste("ca".into()));
        for (width, height) in [(20, 8), (59, 17), (80, 24), (132, 40)] {
            let (text, colored) = frame(&model, width, height);
            assert!(text.contains("[ca]"), "{text}");
            assert!(text.contains("Enter appl"), "{text}");
            assert!(text.contains("Esc cancel"), "{text}");
            assert!(!colored);
            assert!(!text.contains('\u{1b}'));
            requested_snapshot(
                &model,
                &format!("filters-draft-{width}x{height}.json"),
                width,
                height,
            )?;
        }
        let crate::explorer::state::Effect::Search(query) = model.handle(Key::Enter) else {
            panic!("valid draft reads cache");
        };
        let (pending, _) = frame(&model, 20, 8);
        assert!(pending.contains("Cache read pending"), "{pending}");
        assert!(model.apply_search(
            query.generation,
            model.rows().to_vec(),
            DirectoryView {
                cached_stations: 1,
                maximum_stations: 10_000,
                favorite_stations: 1,
                refresh: None,
            },
            None
        ));
        model.handle(Key::ClearInput);
        model.handle(Key::Paste("Congo".into()));
        model.handle(Key::Enter);
        let (invalid, _) = frame(&model, 20, 8);
        assert!(invalid.contains("Select country code"), "{invalid}");
        requested_snapshot(&model, "filters-invalid-20x8.json", 20, 8)?;
        let (wide, _) = frame(&model, 80, 24);
        assert!(wide.contains("Results: country=CA"), "{wide}");
        assert!(wide.contains("[Congo]"), "{wide}");
        model.note_disconnect(model.now_ms(), "fixture offline");
        let (offline, _) = frame(&model, 20, 8);
        assert!(offline.contains("Offline: read held"), "{offline}");
        requested_snapshot(&model, "filters-offline-20x8.json", 20, 8)?;
        model.handle(Key::Escape);
        let (results, _) = frame(&model, 80, 24);
        assert!(results.contains("Results: country=CA"), "{results}");
        assert!(!results.contains("France"), "{results}");
        requested_snapshot(&model, "filters-applied-offline-80x24.json", 80, 24)?;
        Ok(())
    }

    #[test]
    fn compact_filter_failure_keeps_the_applied_query_visible()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut model = sample();
        model.handle(Key::Char('F'));
        model.handle(Key::Tab);
        model.handle(Key::Paste("CA".into()));
        let crate::explorer::state::Effect::Search(query) = model.handle(Key::Enter) else {
            panic!("valid filters read cache");
        };
        assert!(model.fail_search(query.generation, "fixture cache failure"));
        let (text, _) = frame(&model, 20, 8);
        assert!(text.contains("Cache read failed"), "{text}");
        assert!(text.contains("Results:"), "{text}");
        assert!(!text.contains("Cache read pending"), "{text}");
        requested_snapshot(&model, "filters-failed-20x8.json", 20, 8)?;
        Ok(())
    }

    fn requested_snapshot(
        model: &Explorer,
        name: &str,
        width: u16,
        height: u16,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(directory) = std::env::var_os("SIGY_TUI_SNAPSHOT_DIR") {
            let directory = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&directory)?;
            write_snapshot(&directory.join(name), model, width, height)?;
        }
        Ok(())
    }

    #[test]
    fn offline_country_views_keep_selection_and_native_scripts_visible()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut model = sample();
        let mut desk = sample_desk();
        desk.stations.clear();
        model.apply_desk(desk);
        model.handle(Key::Char('C'));
        for (width, height) in [(20, 8), (80, 24), (132, 40)] {
            let (text, _) = frame(&model, width, height);
            assert!(text.contains("Countries"));
            assert!(text.contains(">AC"));
            assert!(text.contains("Enter pick") || text.contains("Enter sets draft"));
            requested_snapshot(
                &model,
                &format!("countries-world-{width}x{height}.json"),
                width,
                height,
            )?;
        }
        for _ in 0..15 {
            model.handle(Key::Down);
        }
        let code = model
            .search
            .picker
            .as_ref()
            .and_then(|picker| picker.page.as_ref().and_then(|page| page.entries.get(15)))
            .map(|entry| entry.code.as_str())
            .ok_or("selected")?;
        assert!(frame(&model, 20, 8).0.contains(&format!(">{code}")));
        model.handle(Key::Right);
        model.handle(Key::Tab);
        model.handle(Key::Tab);
        model.handle(Key::Tab);
        model.handle(Key::Paste("المغرب".into()));
        for (width, height) in [(20, 8), (80, 24), (132, 40)] {
            let text = frame(&model, width, height).0;
            assert!(text.contains("MA"));
            assert!(text.contains("المغرب"));
            requested_snapshot(
                &model,
                &format!("countries-arabic-{width}x{height}.json"),
                width,
                height,
            )?;
        }
        model.handle(Key::ClearInput);
        model.handle(Key::Paste("Re\u{301}union".into()));
        let text = frame(&model, 80, 24).0;
        assert!(text.contains("RE"));
        requested_snapshot(&model, "countries-combining-80x24.json", 80, 24)?;
        model.handle(Key::ClearInput);
        model.handle(Key::Paste("日本".into()));
        assert!(frame(&model, 20, 8).0.contains("JP"));
        requested_snapshot(&model, "countries-wide-script-20x8.json", 20, 8)?;
        Ok(())
    }

    #[test]
    fn monitor_workspace_is_visible_and_tiny_terminal_recovers() {
        let mut model = sample();
        model.handle(crate::explorer::state::Key::Char('4'));
        assert_eq!(model.workspace(), Workspace::Monitors);
        let (text, _) = frame(&model, 80, 24);
        assert!(text.contains("Watch topics: arrows select, Enter opens"));
        let (small, _) = frame(&model, 10, 4);
        assert!(small.contains("Too small"), "{small}");
        assert!(small.contains("^C quits"), "{small}");
    }

    #[test]
    fn monitor_snapshots_render_coverage_and_keep_details_on_disconnect()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::explorer::state::Key;
        let mut model = sample();
        model.handle(Key::Char('4'));
        model.monitors = crate::explorer::monitor::fixture();
        for (width, height) in [(80, 24), (132, 40)] {
            for (label, scroll) in [("summary", 0), ("coverage", 5), ("passages", 4)] {
                for _ in 0..scroll {
                    model.handle(Key::Down);
                }
                let (text, _) = frame(&model, width, height);
                assert!(text.contains("Help:"));
                assert!(text.contains("Home / Watch topics"), "{text}");
                assert!(!text.contains('\u{1b}'));
                if let Some(directory) = std::env::var_os("SIGY_TUI_SNAPSHOT_DIR") {
                    let directory = std::path::PathBuf::from(directory);
                    std::fs::create_dir_all(&directory)?;
                    let stem = format!("monitor-{width}x{height}-{label}");
                    std::fs::write(directory.join(format!("{stem}.txt")), &text)?;
                    write_snapshot(
                        &directory.join(format!("{stem}.json")),
                        &model,
                        width,
                        height,
                    )?;
                }
            }
            model.monitors = crate::explorer::monitor::fixture();
        }
        model.note_disconnect(model.now_ms(), "service stopped");
        let (text, _) = frame(&model, 80, 24);
        assert!(text.contains("Monitor news v1"));
        assert!(text.contains("Last snapshot kept"));
        assert!(text.contains("Capture was not stopped"));
        Ok(())
    }

    #[test]
    fn finding_frames_preserve_scripts_and_revision_citations()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut model = sample();
        model.handle(Key::Char('5'));
        let page = crate::explorer::finding::fixture();
        for (width, height) in [(80, 24), (132, 40), (40, 10)] {
            model.findings = crate::explorer::finding::Browser::default();
            model.handle(Key::Char('/'));
            model.handle(Key::Paste("world-news one".into()));
            model.handle(Key::Enter);
            assert!(model.findings.load("world-news", "one", &page));
            let mut all = String::new();
            for offset in 0..32 {
                let (text, _) = frame(&model, width, height);
                assert!(!text.contains('\u{1b}'));
                all.push_str(&text);
                if matches!(offset, 0 | 3 | 9 | 13 | 18)
                    && let Some(directory) = std::env::var_os("SIGY_TUI_SNAPSHOT_DIR")
                {
                    let directory = std::path::PathBuf::from(directory);
                    std::fs::create_dir_all(&directory)?;
                    let stem = format!("finding-{width}x{height}-{offset}");
                    std::fs::write(directory.join(format!("{stem}.txt")), &text)?;
                    write_snapshot(
                        &directory.join(format!("{stem}.json")),
                        &model,
                        width,
                        height,
                    )?;
                }
                model.handle(Key::Down);
            }
            assert!(all.contains("world-news"), "{all}");
            assert!(all.contains("明日の会議です。"), "{all}");
            assert!(all.contains("The meeting is tomorrow."), "{all}");
            assert!(all.contains("revision 2"), "{all}");
        }
        model.note_disconnect(model.now_ms(), "service stopped");
        let text = model.findings.detail().join("\n");
        assert!(text.contains("tomorrow"));
        assert!(model.playback().is_some());
        Ok(())
    }

    fn write_snapshot(
        path: &std::path::Path,
        model: &Explorer,
        width: u16,
        height: u16,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut terminal = Terminal::new(TestBackend::new(width, height))?;
        terminal.draw(|frame| render(frame, model))?;
        let buffer = terminal.backend().buffer();
        let mut cells = Vec::new();
        for y in 0..height {
            let mut covered_until = 0;
            for x in 0..width {
                let cell = &buffer[(x, y)];
                let columns = ratatui::text::Span::raw(cell.symbol()).width();
                let continuation = x < covered_until;
                if !continuation {
                    covered_until = x.saturating_add(u16::try_from(columns).unwrap_or(1));
                }
                cells.push(serde_json::json!({"x": x, "y": y, "text": cell.symbol(), "width": columns, "continuation": continuation, "fg": format!("{:?}", cell.fg), "bg": format!("{:?}", cell.bg), "modifiers": format!("{:?}", cell.modifier)}));
            }
        }
        let frame = serde_json::json!({"cols": width, "rows": height, "method": "Ratatui TestBackend, synthetic fixture", "cells": cells});
        std::fs::write(path, serde_json::to_vec(&frame)?)?;
        Ok(())
    }

    #[test]
    fn recording_timeline_frames_keep_gaps_and_unpublished_tail_visible()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut model = sample();
        assert_eq!(
            model.handle(Key::Char('3')),
            crate::explorer::state::Effect::None
        );
        for (width, height) in [(80, 24), (132, 40), (40, 10)] {
            let (text, _) = frame(&model, width, height);
            assert!(!model.recording_detail());
            assert!(!text.contains(")us"), "{text}");
            assert!(!text.contains("Recording rec-1: metadata"), "{text}");
            assert!(!text.contains("[0,"), "{text}");
            if width >= 80 {
                assert!(text.contains("Enter opens the timeline"), "{text}");
                assert!(text.contains("Selected recording: rec-1"), "{text}");
            }
        }
        assert_eq!(model.handle(Key::Enter), Effect::None);
        assert!(model.recording_detail());
        for (width, height) in [(80, 24), (132, 40), (40, 10)] {
            let (text, _) = frame(&model, width, height);
            if width >= 80 {
                assert!(
                    text.contains("Published intervals: 1 available, 1 unavailable; gaps 2"),
                    "{text}"
                );
                assert!(
                    text.contains("# retained, x unavailable, ! gap, . not yet published, + mixed"),
                    "{text}"
                );
                assert!(text.contains("[0,"), "{text}");
                assert!(text.contains(")us"), "{text}");
                assert!(text.contains("Selected recording: rec-1"), "{text}");
                assert!(text.contains("Metadata snapshot"), "{text}");
            } else {
                assert!(text.contains("Recording rec-1: metadata"), "{text}");
                assert!(
                    text.contains("# retained x unavail ! gap . open +mix"),
                    "{text}"
                );
                assert!(text.contains("########xxxxxxxx!!!!!!!!"), "{text}");
            }
            if let Some(directory) = std::env::var_os("SIGY_TUI_SNAPSHOT_DIR") {
                let directory = std::path::PathBuf::from(directory);
                std::fs::create_dir_all(&directory)?;
                let stem = format!("recording-{width}x{height}");
                std::fs::write(directory.join(format!("{stem}.txt")), text)?;
                write_snapshot(
                    &directory.join(format!("{stem}.json")),
                    &model,
                    width,
                    height,
                )?;
            }
        }
        Ok(())
    }

    #[test]
    fn truncated_recording_metadata_never_renders_a_fabricated_clock_or_tail()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut desk = sample_desk();
        desk.recordings[0].timeline = crate::explorer::timeline::truncated_fixture();
        let mut model = sample();
        model.apply_desk(desk);
        model.handle(Key::Char('3'));
        for (width, height) in [(80, 24), (132, 40), (40, 10)] {
            let (list, _) = frame(&model, width, height);
            assert!(!list.contains("0:10"), "{list}");
            assert!(!list.contains("10000000"), "{list}");
            assert!(!list.contains(")us"), "{list}");
            assert!(!list.contains("Timeline unavailable"), "{list}");
        }
        assert_eq!(model.handle(Key::Enter), Effect::None);
        for (width, height) in [(80, 24), (132, 40), (40, 10)] {
            let (text, _) = frame(&model, width, height);
            assert!(text.contains("Timeline unavailable: metadata"));
            assert!(text.contains("Partial counts:"));
            assert!(!text.contains("Clock:"));
            assert!(!text.contains("10000000us"));
            assert!(!text.contains("#:audio"));
            assert!(!text.contains("+ mixed"));
            assert!(!text.contains("!!!!"));
            if let Some(directory) = std::env::var_os("SIGY_TUI_SNAPSHOT_DIR") {
                let directory = std::path::PathBuf::from(directory);
                std::fs::create_dir_all(&directory)?;
                let stem = format!("recording-limit-{width}x{height}");
                std::fs::write(directory.join(format!("{stem}.txt")), text)?;
                write_snapshot(
                    &directory.join(format!("{stem}.json")),
                    &model,
                    width,
                    height,
                )?;
            }
        }
        Ok(())
    }

    #[test]
    fn colored_mode_uses_color_only_when_monochrome_is_off() {
        let mut model = Explorer::new(
            Modes {
                reduced_motion: false,
                linear: false,
                monochrome: false,
                emphasis: crate::explorer::state::Emphasis::Standard,
            },
            10_000,
        );
        model.apply_desk(sample_desk());
        model.handle(crate::explorer::state::Key::Char('/'));
        let (text, colored) = frame(&model, 80, 24);
        assert!(colored, "{text}");
        assert_eq!(fg_of(&model, "succeeded"), Some(Color::Green));
        assert_eq!(fg_of_within(&model, "> KTNN", "★"), Some(Color::LightBlue));
        assert_eq!(fg_of(&model, "Sigy"), Some(Color::Reset));
        assert_eq!(fg_of(&model, "Help:"), Some(Color::Reset));
        assert!(!text.contains('\u{1b}'));
        let disconnected = Explorer::new(
            Modes {
                reduced_motion: false,
                linear: false,
                monochrome: false,
                emphasis: crate::explorer::state::Emphasis::Standard,
            },
            10_000,
        );
        assert_eq!(fg_of(&disconnected, "disconnected"), Some(Color::Red));
        assert_eq!(model.animation_frames(), 0);
    }

    #[test]
    fn linear_keeps_status_color_until_monochrome() {
        let mut model = Explorer::new(
            Modes {
                reduced_motion: true,
                linear: true,
                monochrome: false,
                emphasis: crate::explorer::state::Emphasis::Standard,
            },
            10_000,
        );
        model.apply_desk(sample_desk());
        let (text, colored) = frame(&model, 80, 24);
        assert!(colored, "{text}");
        assert_eq!(fg_of(&model, "succeeded"), Some(Color::Green));
        assert!(text.contains("> KTNN 東京 *"), "{text}");
        assert!(!text.contains('★'), "{text}");
    }

    #[test]
    fn high_contrast_reverses_focus_and_keeps_failure_and_live_color() {
        let mut model = Explorer::new(
            Modes {
                reduced_motion: true,
                linear: false,
                monochrome: false,
                emphasis: crate::explorer::state::Emphasis::HighContrast,
            },
            10_000,
        );
        model.apply_desk(sample_desk());
        model.handle(Key::Char('/'));
        let (text, colored) = frame(&model, 80, 24);
        assert!(colored, "{text}");
        assert!(text.contains("high contrast on"), "{text}");
        assert!(text.contains('★'), "{text}");
        assert_eq!(fg_of(&model, "Sigy"), Some(Color::Reset));
        assert_eq!(fg_of(&model, "succeeded"), Some(Color::Reset));
        assert_eq!(
            fg_of_within(&model, "Listen:", "running"),
            Some(Color::Green)
        );
        assert_eq!(
            fg_of_within(&model, "Recording:", "REC"),
            Some(Color::LightRed)
        );
        let search = line_cells(&model, "Search:");
        assert!(
            search
                .iter()
                .take(8)
                .all(|cell| cell.modifier.contains(ratatui::style::Modifier::REVERSED)),
            "focused search is reversed"
        );
    }

    fn line_cells(model: &Explorer, needle: &str) -> Vec<ratatui::buffer::Cell> {
        let mut terminal =
            Terminal::new(TestBackend::new(80, 24)).unwrap_or_else(|error| match error {});
        if terminal.draw(|ui| render(ui, model)).is_err() {
            return Vec::new();
        }
        let buffer = terminal.backend().buffer().clone();
        for y in 0..24 {
            let text: String = (0..80)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect();
            if text.contains(needle) {
                return (0..80).map(|x| buffer[(x, y)].clone()).collect();
            }
        }
        Vec::new()
    }

    fn fg_of(model: &Explorer, word: &str) -> Option<Color> {
        fg_of_within(model, "", word)
    }

    fn fg_of_within(model: &Explorer, line_has: &str, word: &str) -> Option<Color> {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap_or_else(|error| match error {});
        let drawn = terminal.draw(|ui| render(ui, model));
        if drawn.is_err() {
            return None;
        }
        let view = terminal.backend().buffer().clone();
        for y in 0..24 {
            let mut text = String::new();
            let mut colors = Vec::new();
            for x in 0..80 {
                let cell = &view[(x, y)];
                text.push_str(cell.symbol());
                colors.push(cell.fg);
            }
            if !line_has.is_empty() && !text.contains(line_has) {
                continue;
            }
            if text.contains(word) {
                let mut acc = String::new();
                for (index, color) in colors.into_iter().enumerate() {
                    acc.push_str(view[(u16::try_from(index).unwrap_or(0), y)].symbol());
                    if acc.ends_with(word) {
                        return Some(color);
                    }
                }
            }
        }
        None
    }

    #[test]
    fn help_and_docs_reject_retired_synonyms() {
        const RETIRED: &[&str] = &[
            "quick-play",
            "quick listen",
            "g restart",
            "Enter reads",
            "Enter read",
            "f save",
            "f saves",
        ];
        let mut blobs = vec![
            HELP_PRIMARY.to_owned(),
            HELP_SELECTION.to_owned(),
            include_str!("../../../../README.md").to_owned(),
            include_str!("../../../../docs/usage.md").to_owned(),
        ];
        let mut model = sample();
        for workspace in Workspace::ALL {
            model.handle(Key::Char(workspace.digit()));
            blobs.push(frame(&model, 80, 24).0);
            blobs.push(frame(&model, 40, 12).0);
        }
        model.note_cursor_changed();
        blobs.push(frame(&model, 80, 24).0);
        blobs.push(frame(&model, 30, 10).0);
        model.handle(Key::Char('/'));
        blobs.push(frame(&model, 80, 24).0);
        for blob in &blobs {
            for phrase in RETIRED {
                if let Some(index) = blob.find(phrase) {
                    let start = blob.floor_char_boundary(index.saturating_sub(48));
                    let end = blob.ceil_char_boundary(
                        index
                            .saturating_add(phrase.len().saturating_add(48))
                            .min(blob.len()),
                    );
                    panic!("retired synonym {phrase} near {}", &blob[start..end]);
                }
            }
        }
    }

    #[test]
    fn action_table_matches_dispatch_for_every_workspace_and_focus() {
        let base = action_fixture();
        for workspace in Workspace::ALL {
            for focus in FOCI {
                let mut model = base.clone();
                model.place_for_actions(workspace, focus);
                if editing(&model) {
                    assert_editing_keys(&model, workspace, focus);
                    continue;
                }
                assert_footer_and_overlay(&model, workspace);
                for key in crate::explorer::actions::keys_for(workspace) {
                    assert!(
                        handled(&model, key.clone()),
                        "{workspace:?} {focus:?} does not handle {key:?}"
                    );
                }
                for key in probe_keys() {
                    if reacts(&model, key.clone()) {
                        assert!(
                            crate::explorer::actions::covers(workspace, &key),
                            "{workspace:?} {focus:?} handles {key:?} with no table row"
                        );
                    }
                }
            }
        }
        assert_linear_matches_monochrome();
        let mut globe = base.clone();
        globe.place_for_actions(Workspace::Globe, Focus::Results);
        assert_eq!(globe.handle(Key::Char('r')), Effect::Reload);
        assert!(!globe.spin_requested());
    }

    #[test]
    fn home_action_table_matches_dispatch() {
        let mut model = action_fixture();
        model.show_home();
        model.handle(Key::Down);
        model.handle(Key::Down);
        model.handle(Key::Down);
        assert_eq!(model.home_index(), 3);
        assert!(model.at_home());
        let help = hint_text(&model, 80);
        assert!(help.ends_with("? more"), "{help}");
        assert!(help.contains("Enter open"), "{help}");
        assert!(!help.contains("Esc back"), "{help}");
        for key in crate::explorer::actions::home_keys() {
            assert!(handled(&model, key.clone()), "home does not handle {key:?}");
        }
        for key in probe_keys() {
            if reacts(&model, key.clone()) {
                assert!(
                    crate::explorer::actions::covers_home(&key),
                    "home handles {key:?} with no table row"
                );
            }
        }
        let before = model.clone();
        assert_eq!(model.handle(Key::Escape), Effect::None);
        assert_eq!(model.handle(Key::Backspace), Effect::None);
        assert_eq!(model.handle(Key::Char('0')), Effect::None);
        assert!(model.at_home());
        assert_eq!(model.home_index(), before.home_index());
        assert_eq!(model.workspace(), before.workspace());
        assert_eq!(model.status(), before.status());
    }

    #[test]
    fn home_opens_tasks_and_escape_returns_one_level() {
        home_menu_opens_each_task();
        escape_returns_one_level();
    }

    fn home_menu_opens_each_task() {
        let mut home = sample();
        home.show_home();
        let (text, _) = frame(&home, 80, 24);
        for task in [
            "Find stations",
            "Listen",
            "Recordings",
            "Watch topics",
            "Findings",
            "System",
            "Globe",
            "Jobs",
        ] {
            assert!(text.contains(task), "{task} missing from {text}");
        }
        assert!(!text.contains("Cache:"), "{text}");
        assert!(!text.contains("Search:"), "{text}");
        let selected = row_cells(&home, 80, 24, ">");
        assert!(
            selected
                .iter()
                .take(8)
                .all(|cell| cell.modifier.contains(ratatui::style::Modifier::REVERSED)),
            "home selection is reversed"
        );

        assert_eq!(home.handle(Key::Char('7')), Effect::None);
        assert!(!home.at_home());
        assert_eq!(home.workspace(), Workspace::Globe);
        let globe = frame(&home, 80, 24).0;
        assert!(globe.contains("Home / Globe"), "{globe}");
        assert!(globe.contains("Cache:"), "{globe}");
        assert!(globe.contains("Esc back"), "{globe}");
        assert_eq!(home.handle(Key::Escape), Effect::None);
        assert!(home.at_home());
        assert!(frame(&home, 80, 24).0.contains("> 7 Globe"));

        let mut live = sample();
        live.show_home();
        live.handle(Key::Down);
        let Effect::Search(query) = live.handle(Key::Enter) else {
            panic!("Listen reads cached favorites");
        };
        assert!(query.favorites_only);
        assert!(query.after.is_none());
        assert_eq!(live.workspace(), Workspace::Live);
        assert!(!live.at_home());
        let live_text = frame(&live, 80, 24).0;
        assert!(live_text.contains("Home / Listen"), "{live_text}");
        assert!(live_text.contains("listen-1"), "{live_text}");
        assert!(!live_text.contains("Cache:"), "{live_text}");
        assert!(!live_text.contains("Search:"), "{live_text}");
        assert!(!live_text.contains("Selected station:"), "{live_text}");
        assert!(!live_text.contains("y confirms"), "{live_text}");

        let mut monitors = sample();
        monitors.show_home();
        for _ in 0..3 {
            monitors.handle(Key::Down);
        }
        assert_eq!(monitors.handle(Key::Enter), Effect::MonitorList);
        assert_eq!(monitors.workspace(), Workspace::Monitors);

        let mut random = sample();
        random.show_home();
        assert!(matches!(
            random.handle(Key::Char('e')),
            Effect::ExploreRandom(_)
        ));
        assert!(!random.at_home());
        assert_eq!(random.workspace(), Workspace::Globe);

        for digit in ['2', '3', '4', '5', '6'] {
            let mut model = sample();
            model.handle(Key::Char(digit));
            let text = frame(&model, 80, 24).0;
            assert!(!text.contains("Cache:"), "{digit} {text}");
            assert!(!text.contains("Search:"), "{digit} {text}");
        }
    }

    fn escape_returns_one_level() {
        let mut context = sample();
        let search = context.current_search();
        assert_eq!(context.handle(Key::Enter), Effect::None);
        assert!(context.context.is_some());
        assert_eq!(context.handle(Key::Escape), Effect::None);
        assert!(context.context.is_none());
        assert!(!context.at_home());
        assert_eq!(context.current_search(), search);
        assert_eq!(context.handle(Key::Escape), Effect::None);
        assert!(context.at_home());
        assert_eq!(context.current_search(), search);

        let mut confirm = sample();
        confirm.handle(Key::Char('P'));
        assert_eq!(confirm.handle(Key::Escape), Effect::None);
        assert!(!confirm.at_home());
        assert!(
            confirm.status().contains("discarded"),
            "{}",
            confirm.status()
        );

        let mut editing = sample();
        editing.handle(Key::Char('/'));
        editing.handle(Key::Char('a'));
        assert_eq!(editing.handle(Key::Escape), Effect::None);
        assert!(!editing.at_home());
        assert_eq!(editing.focus(), Focus::Results);

        let mut keys = sample();
        keys.handle(Key::Char('?'));
        assert!(keys.keys_open());
        assert_eq!(keys.handle(Key::Escape), Effect::None);
        assert!(!keys.keys_open());
        assert!(!keys.at_home());

        let mut detail = sample();
        detail.handle(Key::Char('4'));
        detail.monitors = crate::explorer::monitor::passage_fixture();
        assert!(
            detail
                .monitors
                .lines(12)
                .join("\n")
                .contains("Classification"),
            "monitor detail fixture"
        );
        assert_eq!(detail.handle(Key::Escape), Effect::None);
        assert!(!detail.at_home());
        assert!(detail.monitors.lines(4).join("\n").contains('>'));
        assert_eq!(detail.handle(Key::Backspace), Effect::None);
        assert!(detail.at_home());

        let mut claims = sample();
        claims.handle(Key::Char('5'));
        claims.claims.open_list();
        assert!(claims.claims.open());
        assert_eq!(claims.handle(Key::Escape), Effect::None);
        assert!(!claims.claims.open());
        assert!(!claims.at_home());
        assert_eq!(claims.handle(Key::Escape), Effect::None);
        assert!(claims.at_home());

        let mut recordings = sample();
        recordings.handle(Key::Char('3'));
        assert_eq!(recordings.handle(Key::Char('0')), Effect::None);
        assert!(recordings.at_home());
        assert!(frame(&recordings, 80, 24).0.contains("> 3 Recordings"));

        let mut linear = Explorer::new(
            Modes {
                reduced_motion: true,
                linear: true,
                monochrome: true,
                emphasis: crate::explorer::state::Emphasis::Standard,
            },
            10_000,
        );
        linear.apply_desk(sample_desk());
        linear.show_home();
        let (linear_text, colored) = frame(&linear, 80, 24);
        assert!(!colored);
        assert!(linear_text.contains("1 Find stations"), "{linear_text}");
        assert!(linear_text.contains("4 Watch topics"), "{linear_text}");
    }

    #[test]
    fn blank_filter_opens_home_and_a_startup_filter_does_not() {
        use sigy_service::discovery::StationFilter;
        assert!(crate::explorer::startup_shows_home(
            &StationFilter::default()
        ));
        for filter in [
            StationFilter {
                country: "CA".into(),
                ..StationFilter::default()
            },
            StationFilter {
                name: "news".into(),
                ..StationFilter::default()
            },
            StationFilter {
                language: "fr".into(),
                ..StationFilter::default()
            },
            StationFilter {
                tag: "jazz".into(),
                ..StationFilter::default()
            },
            StationFilter {
                healthy_only: true,
                ..StationFilter::default()
            },
        ] {
            assert!(
                !crate::explorer::startup_shows_home(&filter),
                "{filter:?} should skip Home"
            );
        }
    }

    #[test]
    fn zero_from_a_monitor_detail_closes_it_before_the_next_visit() {
        let mut detail = sample();
        assert_eq!(detail.handle(Key::Char('4')), Effect::MonitorList);
        detail.monitors = crate::explorer::monitor::passage_fixture();
        let open = detail.monitors.lines(12).join("\n");
        assert!(open.contains("Classification"), "{open}");
        assert!(matches!(
            detail.handle(Key::Char('r')),
            Effect::MonitorDetail { .. }
        ));
        assert_eq!(detail.handle(Key::Char('0')), Effect::None);
        assert!(detail.at_home());
        let home = frame(&detail, 80, 24).0;
        assert!(home.contains("> 4 Watch topics"), "{home}");
        let parked = detail.monitors.lines(8).join("\n");
        assert!(
            parked.contains("Watch topics:") && !parked.contains("Read-only snapshot"),
            "0 leaves the detail {parked}"
        );
        assert_eq!(detail.handle(Key::Char('4')), Effect::MonitorList);
        let list = detail.monitors.lines(8).join("\n");
        assert!(
            list.contains("> Reports") || list.contains("> news"),
            "{list}"
        );
        assert!(
            !list.contains("Read-only snapshot"),
            "the next visit is the list {list}"
        );
        assert_eq!(detail.handle(Key::Char('r')), Effect::MonitorList);
        assert_eq!(detail.handle(Key::Escape), Effect::None);
        assert!(detail.at_home());
    }

    #[test]
    fn returning_to_watch_topics_shows_the_list_not_a_parked_detail() {
        let mut detail = sample();
        detail.handle(Key::Char('4'));
        detail.monitors = crate::explorer::monitor::passage_fixture();
        assert_eq!(detail.handle(Key::Char('1')), Effect::None);
        assert_eq!(detail.workspace(), Workspace::Explore);
        assert_eq!(detail.handle(Key::Char('4')), Effect::MonitorList);
        let list = detail.monitors.lines(8).join("\n");
        assert!(list.contains("Watch topics:"), "{list}");
        assert!(
            !list.contains("Read-only snapshot"),
            "the list is showing {list}"
        );
        assert_eq!(detail.handle(Key::Char('r')), Effect::MonitorList);
    }

    #[test]
    fn explore_from_home_stays_when_the_random_read_is_refused() {
        let mut home = Explorer::new(
            Modes {
                reduced_motion: true,
                linear: false,
                monochrome: true,
                emphasis: crate::explorer::state::Emphasis::Standard,
            },
            10_000,
        );
        home.show_home();
        assert_eq!(home.handle(Key::Char('e')), Effect::None);
        assert!(home.at_home());
        assert_eq!(home.workspace(), Workspace::Explore);
        assert!(home.status().contains("not submitted"), "{}", home.status());
    }

    #[test]
    fn an_empty_topic_list_is_counted_after_it_is_read() {
        let mut home = sample();
        home.show_home();
        let unread = frame(&home, 80, 24).0;
        assert!(unread.contains("Not loaded"), "{unread}");
        home.monitors.load_ids(Vec::new());
        let empty = frame(&home, 80, 24).0;
        assert!(empty.contains("0 topics"), "{empty}");
        assert!(!empty.contains("Not loaded"), "{empty}");
        home.monitors.load_ids(vec!["news".into()]);
        let one = frame(&home, 80, 24).0;
        assert!(one.contains("1 topic"), "{one}");
        assert!(!one.contains("1 topics"), "{one}");
        home.monitors
            .load_ids(vec!["news".into(), "weather".into()]);
        let two = frame(&home, 80, 24).0;
        assert!(two.contains("2 topics"), "{two}");
    }

    #[test]
    fn key_overlay_says_back_goes_up_one_level() {
        let mut model = sample();
        model.handle(Key::Char('?'));
        assert_overlay_back(&crate::explorer::actions::overlay_lines(&model));
        model.place_for_actions(Workspace::Monitors, Focus::Results);
        model.monitors = crate::explorer::monitor::passage_fixture();
        model.handle(Key::Char('?'));
        assert_overlay_back(&crate::explorer::actions::overlay_lines(&model));
    }

    fn assert_overlay_back(lines: &[String]) {
        assert!(
            lines.iter().any(|line| line.contains("goes up one level")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("0 returns home")),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.contains("Esc") && line.contains("returns home")),
            "{lines:?}"
        );
    }

    #[test]
    fn zero_in_a_field_or_confirmation_does_not_jump_home() {
        let mut search = sample();
        search.handle(Key::Char('/'));
        assert_eq!(search.handle(Key::Char('0')), Effect::None);
        assert!(!search.at_home());
        assert_eq!(search.focus(), Focus::Search);
        assert_eq!(search.query(), "0");

        let mut filters = sample();
        filters.handle(Key::Char('F'));
        filters.handle(Key::Char('z'));
        assert_eq!(filters.handle(Key::Backspace), Effect::None);
        assert!(!filters.at_home());
        assert_eq!(filters.query(), "");
        assert_eq!(filters.focus(), Focus::Search);

        let mut countries = sample();
        countries.handle(Key::Char('C'));
        assert!(countries.search.picker.is_some());
        assert_eq!(countries.handle(Key::Char('0')), Effect::None);
        assert!(!countries.at_home());
        assert!(countries.search.picker.is_some());

        let mut confirm = sample();
        confirm.handle(Key::Char('P'));
        assert!(
            confirm.status().contains("confirms"),
            "{}",
            confirm.status()
        );
        assert_eq!(confirm.handle(Key::Char('0')), Effect::None);
        assert!(!confirm.at_home());
        assert!(
            confirm.status().contains("confirms"),
            "{}",
            confirm.status()
        );
        assert_eq!(confirm.handle(Key::Escape), Effect::None);
        assert!(
            confirm.status().contains("discarded"),
            "{}",
            confirm.status()
        );
    }

    #[test]
    fn zero_from_context_claims_and_the_key_list_follows_the_open_level() {
        let mut context = sample();
        let search = context.current_search();
        assert_eq!(context.handle(Key::Enter), Effect::None);
        assert!(context.context.is_some());
        assert_eq!(context.handle(Key::Char('0')), Effect::None);
        assert!(context.at_home());
        assert!(context.context.is_none());
        assert_eq!(context.current_search(), search);
        assert_eq!(context.handle(Key::Enter), Effect::None);
        assert!(!context.at_home());
        assert!(context.context.is_none());

        let mut claims = sample();
        claims.handle(Key::Char('5'));
        claims.claims.open_list();
        assert_eq!(claims.handle(Key::Char('0')), Effect::None);
        assert!(claims.at_home());
        assert!(!claims.claims.open());
        assert_eq!(claims.handle(Key::Enter), Effect::ClaimList);
        assert_eq!(claims.workspace(), Workspace::Findings);
        assert!(!claims.claims.open());

        let mut keys = sample();
        keys.handle(Key::Char('?'));
        assert_eq!(keys.handle(Key::Char('0')), Effect::None);
        assert!(keys.keys_open());
        assert!(!keys.at_home());
        assert_eq!(keys.handle(Key::Escape), Effect::None);
        assert!(!keys.keys_open());
        assert_eq!(keys.handle(Key::Char('0')), Effect::None);
        assert!(keys.at_home());
    }

    #[test]
    fn home_play_and_stop_do_not_dispatch() {
        let mut home = sample();
        home.show_home();
        let playing = home.playback().map(|session| session.id.clone());
        assert_eq!(home.handle(Key::Char('P')), Effect::None);
        assert_eq!(home.handle(Key::Char('S')), Effect::None);
        assert!(home.at_home());
        assert_eq!(home.playback().map(|session| session.id.clone()), playing);
        assert!(!home.status().contains("confirms"), "{}", home.status());
        assert!(!home.status().contains("stopped"), "{}", home.status());
    }

    const FOCI: [Focus; 6] = [
        Focus::Search,
        Focus::Results,
        Focus::Detail,
        Focus::Playback,
        Focus::Help,
        Focus::Workspaces,
    ];

    fn action_fixture() -> Explorer {
        let mut model = sample();
        model.triplicate_lists_for_test();
        model
            .monitors
            .load_ids(vec!["one".into(), "two".into(), "three".into()]);
        model.monitors.move_selection(true);
        let page = sigy_service::monitor::FindingPage {
            monitor_id: "mon".into(),
            id: "find".into(),
            transcript_id: "cue".into(),
            transcript_revision: 1,
            translation_revision: 1,
            translation_target: Some("en".into()),
            cue_ordinal: 0,
            original: sigy_service::monitor::FindingOriginal::Retained,
            recording_id: "rec".into(),
            start_us: Some(0),
            end_us: Some(1),
            original_script: "original script line for scroll".into(),
            english: None,
            untranslated_reason: None,
            stale_transcript: None,
            stale_translation: None,
        };
        assert!(model.findings.load("mon", "find", &page));
        let before = model.findings.clone();
        let _ = model.findings.handle(&Key::Down);
        assert_ne!(model.findings, before, "finding scroll did not move");
        model.jobs.load_data(
            vec![
                crate::explorer::jobs::CaptureJob {
                    id: "rec-1".into(),
                    source: "radio:v1".into(),
                    elapsed_seconds: 10,
                    bound_seconds: 60,
                    max_bytes: 10_000,
                    running: true,
                    management_cmd: "sigy record show rec-1".into(),
                },
                crate::explorer::jobs::CaptureJob {
                    id: "rec-2".into(),
                    source: "radio:v2".into(),
                    elapsed_seconds: 20,
                    bound_seconds: 120,
                    max_bytes: 20_000,
                    running: true,
                    management_cmd: "sigy record show rec-2".into(),
                },
                crate::explorer::jobs::CaptureJob {
                    id: "rec-3".into(),
                    source: "radio:v3".into(),
                    elapsed_seconds: 30,
                    bound_seconds: 180,
                    max_bytes: 30_000,
                    running: true,
                    management_cmd: "sigy record show rec-3".into(),
                },
            ],
            Vec::new(),
            Vec::new(),
            10_000,
        );
        let before_jobs = model.jobs.clone();
        let _ = model.jobs.handle(&Key::Down);
        assert_ne!(model.jobs, before_jobs, "jobs selection did not move");
        model
    }

    fn assert_footer_and_overlay(model: &Explorer, workspace: Workspace) {
        let help = hint_text(model, 80);
        assert!(help.ends_with("? more"), "{workspace:?} {help}");
        if workspace == Workspace::Live {
            assert!(help.contains("P play"), "{help}");
            assert!(help.contains("S stop"), "{help}");
            assert!(help.contains("f favorite"), "{help}");
            assert!(!help.contains("H pause"), "{help}");
        }
        if workspace == Workspace::Globe {
            assert!(help.contains("P play"), "{help}");
            assert!(help.contains("Enter inspect"), "{help}");
            assert!(!help.contains("r spin"), "{help}");
        }
        let mut open = model.clone();
        let _ = open.handle(Key::Char('?'));
        for item in open.palette_rows() {
            open.handle(Key::ClearInput);
            open.handle(Key::Paste(item.label.clone()));
            let overlay = frame(&open, 200, 64).0;
            assert!(
                overlay.contains(&item.label),
                "{workspace:?} overlay missing {}",
                item.label
            );
            if let Some(command) = item.command {
                assert!(overlay.contains(&command), "{overlay}");
            }
        }
    }

    fn assert_editing_keys(model: &Explorer, workspace: Workspace, focus: Focus) {
        for pair in hint_pairs(model) {
            let key = if pair.contains("Esc") {
                Key::Escape
            } else if pair.contains("Enter") {
                Key::Enter
            } else if pair.starts_with('g') {
                Key::Char('g')
            } else {
                panic!("unexpected editing hint {pair}");
            };
            assert!(
                reacts(model, key),
                "{workspace:?} {focus:?} editing hint {pair} is not handled"
            );
        }
    }

    fn assert_linear_matches_monochrome() {
        let linear = mode_model(true, false);
        let monochrome = mode_model(false, true);
        for workspace in Workspace::ALL {
            let mut left = linear.clone();
            let mut right = monochrome.clone();
            left.place_for_actions(workspace, Focus::Results);
            right.place_for_actions(workspace, Focus::Results);
            assert_eq!(hint_text(&left, 80), hint_text(&right, 80), "{workspace:?}");
            assert_eq!(
                crate::explorer::actions::overlay_lines(&left),
                crate::explorer::actions::overlay_lines(&right),
                "{workspace:?}"
            );
        }
    }

    fn mode_model(linear: bool, monochrome: bool) -> Explorer {
        Explorer::new(
            Modes {
                reduced_motion: false,
                linear,
                monochrome,
                emphasis: crate::explorer::state::Emphasis::Standard,
            },
            10_000,
        )
    }

    fn handled(model: &Explorer, key: Key) -> bool {
        if reacts(model, key.clone()) {
            return true;
        }
        if !matches!(key, Key::Enter) || model.focus() != Focus::Detail {
            return false;
        }
        if !matches!(
            model.workspace(),
            Workspace::Live | Workspace::System | Workspace::Recordings
        ) {
            return false;
        }
        let mut results = model.clone();
        results.place_for_actions(model.workspace(), Focus::Results);
        reacts(&results, key)
    }

    fn reacts(model: &Explorer, key: Key) -> bool {
        let mut next = model.clone();
        let effect = next.handle(key);
        effect != Effect::None || next != *model
    }

    fn probe_keys() -> Vec<Key> {
        let mut keys = Vec::new();
        let characters = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789/?[].,";
        for character in characters.chars() {
            keys.push(Key::Char(character));
        }
        keys.extend([
            Key::Tab,
            Key::BackTab,
            Key::Enter,
            Key::Escape,
            Key::Up,
            Key::Down,
            Key::Left,
            Key::Right,
            Key::Backspace,
        ]);
        keys
    }
}
