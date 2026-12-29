//! Read-only station wall and isolated, visibly synthetic route simulation.
use crate::{
    globe::{
        self, GlobeCamera, GlobeViewport, MapStationPin, PinFreshness, PinSource, ProjectedPin,
    },
    state::{ConnectionState, DesktopModel},
    theme::{DesktopPalette, ThemeMode, f64_to_f32},
};
use eframe::egui::{self, Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, Ui, pos2, vec2};
use sigy_client::ServiceEventKind;
use sigy_core::geo::{Daylight, SolarPosition, UtcInstant, equirectangular};
use std::{collections::VecDeque, time::Duration};

const AMBER: Color32 = Color32::from_rgb(255, 183, 67);
const ICE: Color32 = Color32::from_rgb(178, 216, 255);
const INK: Color32 = Color32::from_rgb(9, 10, 12);
const WHITE: Color32 = Color32::from_rgb(255, 242, 211);
const MUTED: Color32 = Color32::from_rgb(185, 179, 165);
const ROUTES: [(&str, f64, f64); 12] = [
    ("REYKJAVIK", -21.94, 64.15),
    ("LISBON", -9.14, 38.72),
    ("NAIROBI", 36.82, -1.29),
    ("MUMBAI", 72.88, 19.08),
    ("TOKYO", 139.69, 35.68),
    ("PERTH", 115.86, -31.95),
    ("SINGAPORE", 103.82, 1.35),
    ("CAIRO", 31.24, 30.04),
    ("DAKAR", -17.47, 14.72),
    ("RECIFE", -34.88, -8.05),
    ("SANTIAGO", -70.67, -33.45),
    ("MONTREAL", -73.57, 45.5),
];

#[derive(Debug, Clone, Default)]
pub struct Display {
    demo: bool,
    globe: bool,
    hold: bool,
    restore_fullscreen: Option<bool>,
    elapsed: f64,
    last_frame: Option<f64>,
    events: VecDeque<(i64, ServiceEventKind)>,
}

impl Display {
    #[must_use]
    pub fn simulation() -> Self {
        Self {
            restore_fullscreen: Some(false),
            demo: true,
            elapsed: 84.0,
            ..Self::default()
        }
    }

    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.restore_fullscreen.is_some()
    }

    /// Switch the wall on or restore the window state that preceded it.
    pub fn toggle(&mut self, ctx: &egui::Context) {
        self.last_frame = None;
        let fullscreen = if let Some(previous) = self.restore_fullscreen.take() {
            self.demo = false;
            previous
        } else {
            self.restore_fullscreen = Some(ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)));
            true
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(fullscreen));
    }

    /// Start the synthetic route tour in the globe projection.
    #[must_use]
    pub fn orbital_simulation() -> Self {
        Self {
            globe: true,
            ..Self::simulation()
        }
    }

    pub(crate) fn preview(&mut self, ctx: &egui::Context) {
        self.toggle(ctx);
        self.demo = true;
        self.elapsed = 84.0;
        self.globe = false;
        self.hold = false;
    }

    pub(crate) fn receive(&mut self, kind: ServiceEventKind, utc: i64) {
        self.events.push_front((utc, kind));
        self.events.truncate(6);
    }
    pub(crate) fn clear_events(&mut self) {
        self.events.clear();
    }

    fn advance(&mut self, now: f64) {
        if let Some(last) = self.last_frame.replace(now)
            && !self.hold
        {
            self.elapsed += (now - last).max(0.0);
        }
    }

    fn step(&mut self, count: usize, forward: bool) {
        if count == 0 {
            return;
        }
        let current = selection(self.elapsed, count).0;
        let next = if forward {
            (current + 1) % count
        } else if current == 0 {
            count - 1
        } else {
            current - 1
        };
        self.elapsed = f64::from(u32::try_from(next).unwrap_or(0)) * 8.0;
    }

    fn controls(&mut self, ctx: &egui::Context, count: usize) {
        ctx.input(|i| {
            self.advance(i.time);
            if i.key_pressed(egui::Key::Space) {
                self.hold = !self.hold;
            }
            if i.key_pressed(egui::Key::M) {
                self.globe = !self.globe;
            }
            if i.key_pressed(egui::Key::ArrowLeft) {
                self.step(count, false);
            }
            if i.key_pressed(egui::Key::ArrowRight) {
                self.step(count, true);
            }
        });
        ctx.request_repaint_after(Duration::from_millis(if self.hold || count == 0 {
            1000
        } else {
            33
        }));
    }

    /// Set the initial time and projection for deterministic native captures.
    #[must_use]
    pub fn simulation_frame(elapsed: Duration, globe: bool) -> Self {
        Self {
            elapsed: elapsed.as_secs_f64(),
            globe,
            ..Self::simulation()
        }
    }
}

struct Demo(DesktopModel);
impl eframe::App for Demo {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.0.tick_clock();
        show(&mut self.0, ui);
        if !self.0.display.enabled() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// Launch a standalone animation without constructing a bridge or opening a library.
///
/// # Errors
/// Returns a native window or rendering failure.
pub fn run_demo(mut options: eframe::NativeOptions) -> Result<(), Box<dyn std::error::Error>> {
    options.viewport = options.viewport.with_fullscreen(true);
    eframe::run_native(
        "Sigy simulation",
        options,
        Box::new(|_| {
            let mut model = DesktopModel::new("simulation".into(), String::new(), ThemeMode::Dark);
            model.display = Display::simulation();
            Ok(Box::new(Demo(model)))
        }),
    )?;
    Ok(())
}

fn clock(utc: i64) -> String {
    let t = utc.rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

fn event_name(kind: ServiceEventKind) -> &'static str {
    use ServiceEventKind as E;
    match kind {
        E::CaptureChanged => "Capture update",
        E::SegmentSealed => "Segment sealed",
        E::ListenChanged => "Listen update",
        E::RetainedChanged => "Retention update",
        E::PlaybackChanged => "Playback update",
        E::AnalysisChanged => "Analysis update",
        E::DirectoryChanged => "Directory update",
        E::MonitorChanged => "Monitor update",
        E::TaskChanged => "Task update",
        E::ClaimChanged => "Claim update",
        E::ScheduleChanged => "Schedule update",
        E::BudgetChanged => "Budget update",
        E::SourceChanged => "Source update",
        E::ServiceStopping => "Service stopping",
    }
}

fn simulation_pins() -> Vec<MapStationPin> {
    ROUTES
        .iter()
        .map(|&(name, lon, lat)| MapStationPin {
            id: name.into(),
            name: name.into(),
            lon,
            lat,
            selected: false,
            favorite: false,
            source: PinSource::RadioDirectory,
            freshness: PinFreshness::Fresh,
        })
        .collect()
}

fn selection(elapsed: f64, count: usize) -> (usize, f32) {
    let period = 8.0;
    let cycles = elapsed / period;
    let len = u32::try_from(count.max(1)).unwrap_or(1);
    let wrapped = cycles.rem_euclid(f64::from(len));
    let index = (0..len).find(|i| f64::from(i + 1) > wrapped).unwrap_or(0);
    (
        usize::try_from(index).unwrap_or(0),
        f64_to_f32(cycles.fract()),
    )
}

fn header(p: &Painter, r: Rect, model: &DesktopModel, s: f32) {
    let origin = r.left_center();
    for (x, h) in [
        (0.0, 8.0),
        (7.0, 16.0),
        (14.0, 23.0),
        (21.0, 12.0),
        (28.0, 6.0),
    ] {
        p.vline(
            origin.x + (x + 3.0) * s,
            origin.y - h * s..=origin.y + h * s,
            (3.5 * s, AMBER),
        );
    }
    p.text(
        origin + vec2(48.0 * s, 0.0),
        Align2::LEFT_CENTER,
        "SIGY   /   WORLD SIGNALS",
        FontId::monospace(24.0 * s),
        WHITE,
    );
    let (status, color) = if model.display.demo {
        ("SIMULATION", AMBER)
    } else if matches!(model.connection, ConnectionState::Connected { .. }) {
        ("LOCAL SERVICE", ICE)
    } else {
        ("OFFLINE", MUTED)
    };
    let center = r.center();
    p.circle_filled(center - vec2(71.0 * s, 0.0), 4.0 * s, color);
    p.text(
        center + vec2(10.0 * s, 0.0),
        Align2::CENTER_CENTER,
        status,
        FontId::monospace(16.0 * s),
        color,
    );
    p.text(
        r.right_center(),
        Align2::RIGHT_CENTER,
        format!("{} UTC", clock(model.utc_unix_seconds)),
        FontId::monospace(29.0 * s),
        AMBER,
    );
    p.hline(r.x_range(), r.bottom(), (1.0, AMBER.gamma_multiply(0.42)));
}

fn chart(painter: &Painter, viewport: GlobeViewport, solar: Option<SolarPosition>, minute: i64) {
    let top_left = viewport.flat_pos(-1.0, 1.0);
    let bottom_right = viewport.flat_pos(1.0, -1.0);
    let bounds = Rect::from_min_max(top_left, bottom_right);
    for n in -6_i16..=6 {
        let x = viewport.flat_pos(f64::from(n) / 6.0, 0.0).x;
        painter.vline(x, bounds.y_range(), (0.8, AMBER.gamma_multiply(0.14)));
        painter.text(
            pos2(x, top_left.y - 12.0),
            Align2::CENTER_CENTER,
            format!("{:+03}", n * 30),
            FontId::monospace(11.0),
            MUTED,
        );
    }
    for n in -3_i16..=3 {
        let y = viewport.flat_pos(0.0, f64::from(n) / 3.0).y;
        painter.hline(
            bounds.x_range(),
            y,
            (0.8, AMBER.gamma_multiply(if n == 0 { 0.32 } else { 0.14 })),
        );
    }
    for c in [
        top_left,
        bottom_right,
        bounds.left_bottom(),
        bounds.right_top(),
    ] {
        let d = bounds.center() - c;
        painter.line_segment([c, c + vec2(d.x.signum() * 18.0, 0.0)], (2.0, AMBER));
        painter.line_segment([c, c + vec2(0.0, d.y.signum() * 18.0)], (2.0, AMBER));
    }
    let scale = painter.ctx().pixels_per_point();
    let key = egui::Id::unique("wall_land");
    let geometry = (bounds, minute, scale.to_bits());
    let cached = painter.ctx().data(|data| data.get_temp::<LandCache>(key));
    let mesh = if let Some(cache) = cached.filter(|cache| cache.geometry == geometry) {
        cache.mesh
    } else {
        let mesh = std::sync::Arc::new(land_mesh(viewport, bounds, scale, solar));
        painter.ctx().data_mut(|data| {
            data.insert_temp(
                key,
                LandCache {
                    geometry,
                    mesh: mesh.clone(),
                },
            )
        });
        mesh
    };
    painter.add(egui::Shape::Mesh(mesh));
    outlines(painter, viewport, 0.53);
}

#[derive(Clone)]
struct LandCache {
    geometry: (Rect, i64, u32),
    mesh: std::sync::Arc<egui::Mesh>,
}

fn land_mesh(
    viewport: GlobeViewport,
    bounds: Rect,
    scale: f32,
    solar: Option<SolarPosition>,
) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    let size = ((bounds.width() / 360.0).min(bounds.height() / 180.0) * 0.62 * scale)
        .round()
        .max(1.0)
        / scale;
    for &coord in globe::land_texture() {
        let pt = equirectangular(coord);
        let center = viewport.flat_pos(pt.x, pt.y);
        let night = solar.is_some_and(|sun| sun.daylight(coord) == Daylight::Night);
        let tone = if night {
            Color32::from_rgb(116, 102, 77)
        } else {
            Color32::from_rgb(176, 124, 56)
        };
        let corner = ((center - vec2(size, size) * 0.5).to_vec2() * scale).round() / scale;
        mesh.add_colored_rect(
            Rect::from_min_size(corner.to_pos2(), vec2(size, size)),
            tone,
        );
    }
    mesh
}

fn outlines(painter: &Painter, viewport: GlobeViewport, alpha: f32) {
    for coast in globe::coastlines() {
        for edge in coast.windows(2) {
            if (edge[0].lon() - edge[1].lon()).abs() > 180.0 {
                continue;
            }
            let projected = |point| {
                let pos = equirectangular(point);
                viewport.flat_pos(pos.x, pos.y)
            };
            painter.line_segment(
                [projected(edge[0]), projected(edge[1])],
                (0.85, AMBER.gamma_multiply(alpha)),
            );
        }
    }
}

fn trail(p: &Painter, a: Pos2, b: Pos2, phase: f32, age: u16) {
    let mut bend = (b - a).rot90() * 0.26;
    if bend.y > 0.0 {
        bend = -bend;
    }
    let curve = |t: f32| a.lerp(b, t) + bend * (4.0 * t * (1.0 - t));
    let alpha = 1.0 - f32::from(age) / 6.0;
    let tint = if age == 0 { ICE } else { AMBER };
    for step in 0..72_u16 {
        let t = f32::from(step) / 72.0;
        let color = tint.gamma_multiply(alpha * if age == 0 && t > phase { 0.42 } else { 0.97 });
        p.line_segment(
            [curve(t), curve(t + 1.0 / 72.0)],
            (if age == 0 { 2.0 } else { 1.3 }, color),
        );
    }
    if age == 0 {
        // Each completed relay leaves an expanding arrival ring at the new origin.
        let decay = (phase * 3.0).min(1.0);
        p.circle_stroke(
            a,
            15.0 + decay * 64.0,
            (2.0, ICE.gamma_multiply(1.0 - decay)),
        );
        let head = curve(phase);
        for radius in [17.0, 10.0, 6.0] {
            p.circle_filled(head, radius, ICE.gamma_multiply(0.12));
        }
        p.circle_filled(head, 3.5, Color32::WHITE);
    }
}

fn routes(p: &Painter, points: &[ProjectedPin], index: usize, phase: f32) {
    let visible = |n: usize| points.iter().find(|pt| pt.id == ROUTES[n % ROUTES.len()].0);
    for age in (0..=5_u16).rev() {
        let step = index + ROUTES.len() - usize::from(age);
        if let (Some(source), Some(destination)) = (visible(step), visible(step + 1)) {
            trail(p, source.pos, destination.pos, phase, age);
        }
    }
}

fn markers(p: &Painter, points: &[ProjectedPin], phase: f32, s: f32, demo: bool) {
    for pin in points {
        let color = if pin.selected {
            ICE
        } else if pin.favorite {
            WHITE
        } else {
            AMBER
        };
        if pin.selected {
            let t = (phase * 4.0).fract();
            p.circle_stroke(
                pin.pos,
                (10.0 + 32.0 * t) * s,
                Stroke::new(1.8, color.gamma_multiply(1.0 - t)),
            );
            p.circle_stroke(pin.pos, 10.0 * s, (1.5, color));
        }
        p.circle_filled(pin.pos, 6.0 * s, INK);
        p.circle_filled(pin.pos, 4.0 * s, color);
        if demo || pin.selected {
            let name = pin
                .name
                .chars()
                .filter(|c| !c.is_control())
                .take(26)
                .collect::<String>();
            let text = p.layout_no_wrap(
                name,
                FontId::monospace(if pin.selected { 16.0 * s } else { 12.0 * s }),
                color,
            );
            let size = text.size() + vec2(12.0, 6.0);
            let origin = pin.pos + vec2(9.0, -size.y - 4.0);
            let label = p.clip_rect().shrink(1.0).clamp(origin);
            let label = pos2(label.x.min(p.clip_rect().right() - size.x), label.y);
            p.rect_filled(
                Rect::from_min_size(label, size),
                2.0,
                INK.gamma_multiply(0.88),
            );
            p.galley(label + vec2(6.0, 3.0), text, color);
        }
    }
}

fn footer(
    p: &Painter,
    r: Rect,
    model: &DesktopModel,
    pins: &[MapStationPin],
    index: usize,
    s: f32,
) {
    let demo = model.display.demo;
    let count = pins.len();
    let label = |x: f32, y: f32, text: &str, size: f32, color: Color32| {
        p.text(
            r.min + vec2(r.width() * x, y * s),
            Align2::LEFT_TOP,
            text,
            FontId::monospace(size * s),
            color,
        );
    };
    p.hline(r.x_range(), r.top(), (1.0, AMBER.gamma_multiply(0.36)));
    for x in [0.36, 0.62] {
        p.vline(
            r.left() + r.width() * x,
            r.top() + 15.0 * s..=r.bottom() - 8.0 * s,
            (1.0, AMBER.gamma_multiply(0.24)),
        );
    }
    label(
        0.0,
        15.0,
        if demo {
            "RELAY ORIGIN"
        } else if model.signals.news {
            "NEWS COVERAGE"
        } else {
            "STATION TOUR"
        },
        14.0,
        AMBER,
    );
    if let Some(pin) = pins.get(index) {
        let name = pin
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(20)
            .collect::<String>();
        label(0.0, 41.0, &name, 26.0, WHITE);
        label(
            0.0,
            87.0,
            &format!("LAT {:+06.2}   LON {:+07.2}", pin.lat, pin.lon),
            15.0,
            MUTED,
        );
    } else {
        label(0.0, 48.0, "No mapped sources", 18.0, WHITE);
        label(0.0, 82.0, "Select sources in World Desk", 13.0, MUTED);
    }
    if !demo && model.signals.news {
        news_column(model, pins.get(index), &label, p, r, s);
        event_column(model, index, &label);
        return;
    }
    label(
        0.38,
        15.0,
        if demo { "NEXT RELAY" } else { "CURRENT PAGE" },
        14.0,
        AMBER,
    );
    let headline = if demo {
        ROUTES[(index + 1) % ROUTES.len()].0.to_owned()
    } else {
        format!("{count:03} MAPPED")
    };
    label(0.38, 41.0, &headline, 24.0, ICE);
    let detail = if demo {
        "Fictional route".to_owned()
    } else {
        format!(
            "{} mapped favorites",
            pins.iter().filter(|p| p.favorite).count()
        )
    };
    label(0.38, 87.0, &detail, 15.0, MUTED);
    event_column(model, index, &label);
}

fn news_column(
    model: &DesktopModel,
    pin: Option<&MapStationPin>,
    label: &impl Fn(f32, f32, &str, f32, Color32),
    p: &Painter,
    r: Rect,
    s: f32,
) {
    label(0.38, 15.0, "SAVED HEADLINE", 14.0, AMBER);
    let item = pin.and_then(|p| {
        model
            .signals
            .library
            .items
            .iter()
            .find(|s| s.source == p.id)
    });
    let Some(story) = item else {
        label(0.38, 48.0, "No recent article", 16.0, MUTED);
        return;
    };
    let title = story.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut job =
        egui::text::LayoutJob::simple(title, FontId::monospace(15.0 * s), ICE, r.width() * 0.225);
    job.wrap.max_rows = 3;
    p.galley(
        r.min + vec2(r.width() * 0.38, 41.0 * s),
        p.layout_job(job),
        ICE,
    );
}

fn event_column(model: &DesktopModel, index: usize, label: &impl Fn(f32, f32, &str, f32, Color32)) {
    let demo = model.display.demo;
    label(
        0.64,
        15.0,
        if demo {
            "SIMULATED EVENTS"
        } else {
            "SERVICE EVENTS   /   RECEIVED UTC"
        },
        14.0,
        AMBER,
    );
    if !demo && model.display.events.is_empty() {
        label(0.64, 48.0, "No events received", 16.0, MUTED);
    }
    for age in 0..3_u16 {
        let n = usize::from(age);
        let line = if demo {
            let i = (index + ROUTES.len() - n) % ROUTES.len();
            format!(
                "{:02}   {}  >  {}   {}",
                i + 1,
                ROUTES[i].0,
                ROUTES[(i + 1) % ROUTES.len()].0,
                if n == 0 { "TX" } else { "OK" }
            )
        } else if let Some(&(utc, kind)) = model.display.events.get(n) {
            format!("{}   {}", clock(utc), event_name(kind))
        } else {
            break;
        };
        label(
            0.64,
            42.0 + f32::from(age) * 24.0,
            &line,
            15.0,
            if n == 0 { WHITE } else { MUTED },
        );
    }
}

fn locator(
    painter: &Painter,
    bounds: Rect,
    camera: GlobeCamera,
    pins: &[MapStationPin],
    scale: f32,
) {
    let viewport = GlobeViewport::new(bounds);
    painter.rect_stroke(
        bounds,
        3.0,
        (1.0, AMBER.gamma_multiply(0.44)),
        egui::StrokeKind::Inside,
    );
    // The overview shows the entire page including stations behind the horizon.
    outlines(painter, viewport, 0.55);
    let center = viewport.flat_pos(camera.center_lon / 180.0, camera.center_lat / 90.0);
    painter.hline(bounds.x_range(), center.y, (1.0, ICE.gamma_multiply(0.45)));
    painter.vline(center.x, bounds.y_range(), (1.0, ICE.gamma_multiply(0.45)));
    for pin in pins {
        let pos = viewport.flat_pos(pin.lon / 180.0, pin.lat / 90.0);
        painter.circle_filled(pos, 2.5 * scale, if pin.selected { ICE } else { AMBER });
        if pin.selected {
            painter.circle_stroke(pos, 6.0 * scale, (1.0, ICE));
        }
    }
    painter.circle_stroke(center, 4.0 * scale, (1.0, WHITE));
}

fn orbital_instruments(
    painter: &Painter,
    view: GlobeViewport,
    camera: GlobeCamera,
    pins: &[MapStationPin],
    index: usize,
    scale: f32,
) {
    let width = 225.0 * scale;
    if view.center.x - view.radius - view.rect.left() < width + 50.0 * scale || pins.is_empty() {
        return;
    }
    let offset = vec2(8.0 * scale, -108.0 * scale);
    let left = view.rect.left_center() + offset;
    let right = view.rect.right_center() + offset - vec2(width + 16.0 * scale, 0.0);
    let font = FontId::monospace(14.0 * scale);
    painter.text(
        left,
        Align2::LEFT_TOP,
        "01   /   LOCATOR",
        font.clone(),
        AMBER,
    );
    let bounds = Rect::from_min_size(left + vec2(0.0, 32.0 * scale), vec2(width, width * 0.52));
    locator(painter, bounds, camera, pins, scale);
    painter.text(
        bounds.left_bottom() + vec2(0.0, 17.0 * scale),
        Align2::LEFT_TOP,
        format!(
            "VIEW   {:+06.2}   {:+07.2}",
            camera.center_lat, camera.center_lon
        ),
        font.clone(),
        MUTED,
    );
    painter.text(
        right,
        Align2::LEFT_TOP,
        "02   /   SEQUENCE",
        font.clone(),
        AMBER,
    );
    let axis = right + vec2(6.0 * scale, 46.0 * scale);
    let count = pins.len().min(5);
    for row in 0..count {
        let pos = axis
            + vec2(
                0.0,
                f32::from(u8::try_from(row).unwrap_or(0)) * 35.0 * scale,
            );
        if row + 1 < count {
            painter.vline(
                pos.x,
                pos.y..=pos.y + 35.0 * scale,
                (1.0, AMBER.gamma_multiply(0.55)),
            );
        }
        let pin = &pins[(index + row) % pins.len()];
        let color = if row == 0 {
            ICE
        } else if row == 1 {
            WHITE
        } else {
            MUTED
        };
        painter.circle_filled(pos, 4.0 * scale, color);
        if row == 0 {
            painter.circle_stroke(pos, 8.0 * scale, (1.0, color));
        }
        let name = pin
            .name
            .chars()
            .filter(|ch| !ch.is_control())
            .take(18)
            .collect::<String>();
        painter
            .with_clip_rect(Rect::from_min_size(right, vec2(width, 235.0 * scale)))
            .text(
                pos + vec2(20.0 * scale, 0.0),
                Align2::LEFT_CENTER,
                name,
                FontId::monospace(17.0 * scale),
                color,
            );
    }
}

fn draw_world(
    painter: &Painter,
    viewport: GlobeViewport,
    model: &DesktopModel,
    pins: &[MapStationPin],
    index: usize,
    phase: f32,
    s: f32,
) {
    let solar = UtcInstant::from_unix_seconds(model.utc_unix_seconds)
        .ok()
        .map(SolarPosition::at);
    let mut camera = GlobeCamera {
        flat_map: !model.display.globe,
        ..Default::default()
    };
    if camera.flat_map {
        chart(
            painter,
            viewport,
            solar,
            model.utc_unix_seconds.div_euclid(60),
        );
    } else {
        if let Some(pin) = pins.get(index) {
            let (previous, pin, t) = if model.display.demo {
                (pin, &pins[(index + 1) % pins.len()], f64::from(phase))
            } else {
                (
                    &pins[(index + pins.len() - 1) % pins.len()],
                    pin,
                    f64::from((phase * 3.0).min(1.0)),
                )
            };
            let f = t * t * (3.0 - 2.0 * t);
            camera.focus(
                previous.lon + sigy_core::geo::normalize_longitude(pin.lon - previous.lon) * f,
                previous.lat + (pin.lat - previous.lat) * f,
            );
        }
        let palette = DesktopPalette {
            accent: AMBER,
            globe_ocean_day: Color32::from_rgb(62, 45, 19),
            globe_ocean_night: INK,
            globe_coast_day: AMBER,
            globe_coast_night: Color32::from_rgb(167, 110, 41),
            globe_graticule: Color32::from_rgb(89, 67, 37),
            ..DesktopPalette::dark()
        };
        for n in 0..120_i16 {
            let dir = egui::Vec2::angled(f32::from(n) * std::f32::consts::TAU / 120.0);
            painter.line_segment(
                [
                    viewport.center + dir * (viewport.radius + 10.0),
                    viewport.center
                        + dir * (viewport.radius + if n % 5 == 0 { 23.0 } else { 14.0 }),
                ],
                (1.25, AMBER.gamma_multiply(0.55)),
            );
        }
        globe::paint_orthographic_globe(painter, viewport, camera, solar, &palette);
        orbital_instruments(painter, viewport, camera, pins, index, s);
    }
    let projected = globe::project_pins(viewport, camera, pins);
    if model.display.demo {
        routes(painter, &projected, index, phase);
    }
    markers(painter, &projected, phase, s, model.display.demo);
}

pub(crate) fn show(model: &mut DesktopModel, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        model.display.toggle(&ctx);
        return;
    }

    let area = ui.max_rect();
    let scale = (area.width() / 1200.0)
        .min(area.height() / 700.0)
        .clamp(0.65, 2.8);
    let painter = ui.painter();
    painter.rect_filled(area, 0.0, INK);
    let content = area.shrink2(vec2(30.0 * scale, 12.0 * scale));
    let mut pins = if model.display.demo {
        simulation_pins()
    } else {
        model.signal_pins()
    };
    model.display.controls(&ctx, pins.len());
    let (index, phase) = selection(model.display.elapsed, pins.len());
    for (i, pin) in pins.iter_mut().enumerate() {
        pin.selected = i == index;
    }
    header(
        painter,
        Rect::from_min_max(
            content.min,
            pos2(content.right(), content.top() + 65.0 * scale),
        ),
        model,
        scale,
    );
    let map = Rect::from_min_max(
        content.min + vec2(0.0, 68.0 * scale),
        content.max - vec2(0.0, 169.0 * scale),
    );
    if map.is_positive() {
        draw_world(
            &ui.painter_at(map),
            GlobeViewport::new(map),
            model,
            &pins,
            index,
            phase,
            scale,
        );
    }
    if !pins.is_empty() {
        let y = map.bottom() - 6.0 * scale;
        for n in 0..80_i16 {
            let t = f32::from(n) / 80.0;
            let color = if t <= phase {
                ICE
            } else {
                AMBER.gamma_multiply(0.21)
            };
            let x = content.left() + content.width() * t;
            painter.hline(x..=x + content.width() / 100.0, y, (2.0 * scale, color));
        }
    }
    footer(
        painter,
        Rect::from_min_max(
            pos2(content.left(), content.bottom() - 164.0 * scale),
            content.max - vec2(0.0, 41.0 * scale),
        ),
        model,
        &pins,
        index,
        scale,
    );
    controls(ui, model, content, scale, pins.len());
}

fn controls(ui: &Ui, model: &mut DesktopModel, r: Rect, s: f32, count: usize) {
    let ctx = ui.ctx().clone();
    let p = ui.painter();
    let mut x = r.left();
    for (id, title) in [
        (0, "ESC   Exit"),
        (
            1,
            if model.display.globe {
                "M   Map"
            } else {
                "M   Globe"
            },
        ),
        (
            2,
            if model.display.hold {
                "SPACE   Resume"
            } else {
                "SPACE   Hold"
            },
        ),
        (3, "Left   Prev"),
        (4, "Right   Next"),
    ] {
        let bounds = Rect::from_min_size(pos2(x, r.bottom() - 34.0 * s), vec2(149.0 * s, 34.0 * s));
        let response = ui.interact(bounds, ui.scope_id().with(id), egui::Sense::click());
        p.text(
            bounds.left_center(),
            Align2::LEFT_CENTER,
            title,
            FontId::monospace(14.0 * s),
            if response.hovered() { WHITE } else { MUTED },
        );
        if response.clicked() {
            match id {
                0 => model.display.toggle(&ctx),
                1 => model.display.globe = !model.display.globe,
                2 => model.display.hold = !model.display.hold,
                _ => model.display.step(count, id == 4),
            }
        }
        x += bounds.width();
    }
    p.text(
        r.right_bottom() - vec2(0.0, 16.0 * s),
        Align2::RIGHT_CENTER,
        if model.display.demo {
            "SIMULATION   /   NO LIVE TRAFFIC"
        } else {
            "APPROXIMATE LOCATIONS   /   READ ONLY"
        },
        FontId::monospace(13.0 * s),
        AMBER,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timing_uses_elapsed_seconds_independent_of_redraws() {
        let mut tour = Display::simulation();
        for time in [1.0, 1.016, 1.3, 1.3, 5.0] {
            tour.advance(time);
        }
        assert_eq!(selection(tour.elapsed, 12).0, 11);
        tour.hold = true;
        tour.advance(500.0);
        tour.step(12, true);
        assert_eq!(selection(tour.elapsed, 12).0, 0);
        tour.step(12, false);
        tour.hold = false;
        tour.advance(501.0);
        assert_eq!(selection(tour.elapsed, 12), (11, 0.125));
        tour.step(0, true);
        assert_eq!(selection(tour.elapsed, 12).0, 11);
    }

    #[test]
    fn display_renders_both_projections_without_dispatch() {
        let mut model = DesktopModel::new("test".into(), "example".into(), ThemeMode::System);
        let ctx = egui::Context::default();
        for demo in [true, false] {
            model.display = Display::simulation();
            model.display.demo = demo;
            for _ in 0..10 {
                model.display.receive(ServiceEventKind::SegmentSealed, 1234);
            }
            assert_eq!(model.display.events.len(), 6);
            for globe in [true, false] {
                model.display.globe = globe;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))),
                        ..Default::default()
                    },
                    |ui| crate::ui::render_ui(&mut model, ui),
                );
                output.textures_delta.clear();
                assert!(output.shapes.len() > 30);
            }
            model.display.clear_events();
            assert_eq!(model.take_commands(), Vec::new());
        }
        let original = model.tab;
        model.display.toggle(&ctx);
        assert!(!model.display.enabled());
        model.display.preview(&ctx);
        assert!(model.display.demo);
        model.display.toggle(&ctx);
        assert!(!model.display.demo);
        assert_eq!(model.tab, original);
        assert_eq!(clock(-1), "23:59:59");
        assert_eq!(selection(96.0, 12).0, 0);
        assert_eq!(selection(70.0, 0).0, 0);
    }
}
