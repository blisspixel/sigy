//! Interactive World Listening Desk globe and equirectangular day/night map.
//!
//! Uses the exact pinned public-domain Natural Earth 1:110m coastlines shared with the TUI
//! and `sigy_core::geo` orthographic / equirectangular projection and geometric solar zenith
//! calculations. Station coordinates come strictly from cached directory metadata and are
//! labeled `(approximate)`.

use std::sync::OnceLock;

use eframe::egui::{self, Pos2, Rect, Sense, Shape, Stroke, Vec2, pos2};
use sigy_core::geo::{
    Daylight, LonLat, MapSegment, Orthographic, SolarPosition, UtcInstant, equirectangular,
    equirectangular_segment, normalize_longitude,
};

use crate::theme::{DesktopPalette, f64_to_f32};

mod atlas;
pub use atlas::{
    BASEMAP_RGBA_BYTES, BASEMAP_RLE_BYTES, BASEMAP_SOURCE, CacheStats, FRESHNESS_WINDOW_MS,
    LayerProvenance, PinFreshness, PinSource, Surface, cache_stats, classify_freshness,
};

const COASTLINE_RAW: &str = include_str!("../../sigy/assets/ne_110m_coastline.txt");

/// Parsed Natural Earth 1:110m coastline polylines shared across all desktop frames.
#[must_use]
pub fn coastlines() -> &'static [Vec<LonLat>] {
    static LINES: OnceLock<Vec<Vec<LonLat>>> = OnceLock::new();
    LINES.get_or_init(|| {
        COASTLINE_RAW
            .lines()
            .map(|line| {
                line.split(' ')
                    .filter_map(|pair| {
                        let (lon, lat) = pair.split_once(',')?;
                        LonLat::new(lon.parse().ok()?, lat.parse().ok()?).ok()
                    })
                    .collect()
            })
            .filter(|line: &Vec<LonLat>| line.len() >= 2)
            .collect()
    })
}

/// Interactive camera state for the World Listening Desk map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlobeCamera {
    pub center_lon: f64,
    pub center_lat: f64,
    pub flat_map: bool,
    pub surface: Surface,
}

impl Default for GlobeCamera {
    fn default() -> Self {
        Self {
            center_lon: -15.0,
            center_lat: 22.0,
            flat_map: false,
            surface: Surface::Schematic,
        }
    }
}

impl GlobeCamera {
    /// Rotate or pan the camera by `(delta_lon, delta_lat)` degrees, wrapping longitude and
    /// clamping latitude to `[-85, 85]`.
    pub fn pan(&mut self, delta_lon: f64, delta_lat: f64) {
        if delta_lon.is_finite() {
            self.center_lon = normalize_longitude(self.center_lon + delta_lon);
        }
        if delta_lat.is_finite() {
            self.center_lat = (self.center_lat + delta_lat).clamp(-85.0, 85.0);
        }
    }

    /// Center directly on a resolved country, city, or station coordinate.
    pub fn focus(&mut self, lon: f64, lat: f64) {
        if lon.is_finite() && lat.is_finite() {
            self.center_lon = normalize_longitude(lon);
            self.center_lat = lat.clamp(-85.0, 85.0);
        }
    }

    /// Construct an [`Orthographic`] projection centered on this camera.
    #[must_use]
    pub fn orthographic(self) -> Orthographic {
        Orthographic::new(self.center_lon, self.center_lat).unwrap_or_else(|_| {
            Orthographic::new(0.0, 0.0).unwrap_or_else(|_| unreachable!("(0, 0) is always valid"))
        })
    }
}

/// One cached directory station or saved outlet plotted on the World Listening Desk globe.
#[derive(Debug, Clone, PartialEq)]
pub struct MapStationPin {
    pub id: String,
    pub name: String,
    pub lon: f64,
    pub lat: f64,
    pub selected: bool,
    pub favorite: bool,
    pub source: PinSource,
    pub freshness: PinFreshness,
}

/// Projected 2D screen-space station marker produced by [`project_pins`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedPin {
    pub id: String,
    pub name: String,
    pub pos: Pos2,
    pub selected: bool,
    pub favorite: bool,
    pub source: PinSource,
    pub freshness: PinFreshness,
}

/// Pure geometric layout bounds for rendering either the orthographic disc or flat map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlobeViewport {
    pub rect: Rect,
    pub center: Pos2,
    pub radius: f32,
}

impl GlobeViewport {
    #[must_use]
    pub fn new(rect: Rect) -> Self {
        let radius = (rect.width().min(rect.height()) * 0.45).max(24.0);
        Self {
            rect,
            center: rect.center(),
            radius,
        }
    }

    #[must_use]
    pub fn ortho_pos(self, x: f64, y: f64) -> Pos2 {
        pos2(
            self.center.x + f64_to_f32(x) * self.radius,
            self.center.y - f64_to_f32(y) * self.radius,
        )
    }

    #[must_use]
    pub fn flat_pos(self, x: f64, y: f64) -> Pos2 {
        let half_w = self.rect.width() * 0.48;
        let half_h = self.rect.height() * 0.44;
        pos2(
            self.center.x + f64_to_f32(x) * half_w,
            self.center.y - f64_to_f32(y) * half_h,
        )
    }
}

/// Project visible station pins into screen coordinates for rendering and click hit-testing.
#[must_use]
pub fn project_pins(
    viewport: GlobeViewport,
    camera: GlobeCamera,
    pins: &[MapStationPin],
) -> Vec<ProjectedPin> {
    let ortho = camera.orthographic();
    let mut out = Vec::with_capacity(pins.len());
    for pin in pins {
        let Ok(coord) = LonLat::new(pin.lon, pin.lat) else {
            continue;
        };
        let screen_pos = if camera.flat_map {
            let pt = equirectangular(coord);
            Some(viewport.flat_pos(pt.x, pt.y))
        } else {
            ortho
                .project(coord)
                .map(|pt| viewport.ortho_pos(pt.x, pt.y))
        };
        if let Some(pos) = screen_pos {
            out.push(ProjectedPin {
                id: pin.id.clone(),
                name: pin.name.clone(),
                pos,
                selected: pin.selected,
                favorite: pin.favorite,
                source: pin.source,
                freshness: pin.freshness,
            });
        }
    }
    out
}

/// Find the closest station pin within `hit_radius_px` of `pointer`.
#[must_use]
pub fn hit_test_pin(pins: &[ProjectedPin], pointer: Pos2, hit_radius_px: f32) -> Option<&str> {
    let mut best: Option<(&str, f32)> = None;
    for pin in pins {
        let dist = pin.pos.distance(pointer);
        if dist <= hit_radius_px && best.is_none_or(|(_, best_d)| dist < best_d) {
            best = Some((pin.id.as_str(), dist));
        }
    }
    best.map(|(id, _)| id)
}

/// Render the interactive World Listening Desk globe or flat day/night map on `egui::Painter`.
///
/// Returns `Some(station_id)` if the user clicked a station pin on the map.
pub fn show_globe(
    ui: &mut egui::Ui,
    camera: &mut GlobeCamera,
    utc_unix_seconds: i64,
    pins: &[MapStationPin],
    palette: &DesktopPalette,
    news: bool,
) -> Option<String> {
    let desired = Vec2::new(
        ui.available_width(),
        (ui.available_height() - if news { 286.0 } else { 174.0 }).clamp(220.0, 820.0),
    );
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    if response.dragged() {
        let delta = response.drag_delta();
        camera.pan(-f64::from(delta.x) * 0.45, f64::from(delta.y) * 0.45);
    }

    let viewport = GlobeViewport::new(Rect::from_min_max(
        rect.min,
        rect.max - egui::vec2(0.0, 24.0),
    ));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, palette.canvas_bg);
    let solar = UtcInstant::from_unix_seconds(utc_unix_seconds)
        .ok()
        .map(SolarPosition::at);

    if camera.flat_map {
        paint_flat_map(&painter, viewport, *camera, solar, palette);
    } else {
        paint_orthographic_globe(&painter, viewport, *camera, solar, palette);
    }

    let projected = project_pins(viewport, *camera, pins);
    for pin in &projected {
        paint_station_pin(&painter, pin, palette);
    }
    if let Some(pointer) = response.hover_pos()
        && let Some(id) = hit_test_pin(&projected, pointer, 12.0)
        && let Some(pin) = projected.iter().find(|pin| pin.id == id)
    {
        response.clone().on_hover_text(format!(
            "{}\n{}   /   {}",
            pin.name,
            pin.source.label(),
            pin.freshness.label()
        ));
    }

    if !camera.flat_map
        && rect.width() > 340.0
        && let Some(pin) = projected.iter().find(|p| p.selected)
        && !projected.iter().any(|p| {
            !p.selected
                && (p.pos.x - pin.pos.x).abs() < 100.0
                && (0.0..80.0).contains(&(pin.pos.y - p.pos.y))
        })
    {
        paint_callout(&painter, viewport, pin, palette);
    }
    paint_pin_legend(&painter, rect, palette, news);
    if response
        .hover_pos()
        .is_some_and(|pos| pos.y > rect.bottom() - 30.0)
    {
        response.clone().on_hover_text(if news {
            "Outlets may share a coverage point. Select an outlet in the list to see its articles."
        } else {
            pin_shape_legend()
        });
    }

    if response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        return hit_test_pin(&projected, pointer, 12.0).map(str::to_owned);
    }
    None
}

fn paint_pin_legend(painter: &egui::Painter, rect: Rect, palette: &DesktopPalette, news: bool) {
    for (offset, name, selected, favorite, source) in [
        (
            16.0,
            if news { "Outlet" } else { "Station" },
            false,
            false,
            if news {
                PinSource::NewsDeclared
            } else {
                PinSource::RadioDirectory
            },
        ),
        (101.0, "Favorite", false, true, PinSource::RadioDirectory),
        (
            if news { 104.0 } else { 198.0 },
            "Selected",
            true,
            false,
            if news {
                PinSource::NewsDeclared
            } else {
                PinSource::RadioDirectory
            },
        ),
    ] {
        if news && favorite {
            continue;
        }
        let pos = pos2(rect.min.x + offset, rect.max.y - 16.0);
        paint_station_pin(
            painter,
            &ProjectedPin {
                id: String::new(),
                name: String::new(),
                pos,
                selected,
                favorite,
                source,
                freshness: PinFreshness::Fresh,
            },
            palette,
        );
        painter.text(
            pos + egui::vec2(if selected { 20.0 } else { 12.0 }, 0.0),
            egui::Align2::LEFT_CENTER,
            name,
            egui::FontId::proportional(13.0),
            palette.text_muted,
        );
    }
}

fn paint_callout(
    painter: &egui::Painter,
    viewport: GlobeViewport,
    pin: &ProjectedPin,
    palette: &DesktopPalette,
) {
    let galley = painter.layout(
        pin.name.clone(),
        egui::FontId::proportional(15.0),
        palette.text_primary,
        150.0,
    );
    if galley.size().y > 48.0 {
        return;
    }
    let size = galley.size() + egui::vec2(26.0, 16.0);
    let x = pin.pos.x.clamp(
        viewport.rect.left() + size.x / 2.0,
        viewport.rect.right() - size.x / 2.0,
    );
    let center = pos2(x, pin.pos.y - 24.0 - size.y / 2.0);
    let label = Rect::from_center_size(center, size);
    if label.top() < viewport.rect.top() {
        return;
    }
    painter.line_segment(
        [pin.pos - egui::vec2(0.0, 12.0), label.center_bottom()],
        (1.4, palette.accent),
    );
    painter.rect_filled(label, 9.0, palette.card_bg);
    painter.rect_stroke(
        label,
        9.0,
        Stroke::new(1.0, palette.accent),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        label.min + egui::vec2(13.0, 8.0),
        galley,
        palette.text_primary,
    );
}

/// Text legend explaining non-color pin shapes on the desktop map (#83).
#[must_use]
pub const fn pin_shape_legend() -> &'static str {
    "Dot   Station      Star   Favorite      Diamond   Selected"
}

fn paint_station_pin(painter: &egui::Painter, pin: &ProjectedPin, palette: &DesktopPalette) {
    if pin.selected {
        painter.circle_filled(pin.pos, 15.0, palette.accent.gamma_multiply(0.3));
        painter.circle_stroke(pin.pos, 14.0, Stroke::new(1.5, palette.accent));
        let r = 6.5_f32;
        let diamond = vec![
            pos2(pin.pos.x, pin.pos.y - r),
            pos2(pin.pos.x + r, pin.pos.y),
            pos2(pin.pos.x, pin.pos.y + r),
            pos2(pin.pos.x - r, pin.pos.y),
        ];
        painter.add(Shape::convex_polygon(
            diamond,
            palette.globe_pin_selected,
            Stroke::new(1.5, palette.text_primary),
        ));
        let arm = r + 3.0;
        let cross = Stroke::new(1.2, palette.text_primary);
        painter.line_segment(
            [
                pos2(pin.pos.x - arm, pin.pos.y),
                pos2(pin.pos.x + arm, pin.pos.y),
            ],
            cross,
        );
        painter.line_segment(
            [
                pos2(pin.pos.x, pin.pos.y - arm),
                pos2(pin.pos.x, pin.pos.y + arm),
            ],
            cross,
        );
    } else if pin.favorite {
        let r_outer = 6.0_f32;
        let pts: [Pos2; 10] = [
            pos2(0.0, -1.0),
            pos2(0.2245, -0.309),
            pos2(0.9511, -0.309),
            pos2(0.3633, 0.118),
            pos2(0.5878, 0.809),
            pos2(0.0, 0.382),
            pos2(-0.5878, 0.809),
            pos2(-0.3633, 0.118),
            pos2(-0.9511, -0.309),
            pos2(-0.2245, -0.309),
        ]
        .map(|off| pos2(pin.pos.x + off.x * r_outer, pin.pos.y + off.y * r_outer));
        painter.add(Shape::closed_line(
            pts.to_vec(),
            Stroke::new(1.6, palette.accent),
        ));
        painter.circle_filled(pin.pos, 2.2, palette.accent);
    } else {
        match pin.source {
            PinSource::RadioDirectory => {
                painter.circle_stroke(pin.pos, 5.0, Stroke::new(2.0, palette.globe_ocean_night));
                painter.circle_filled(pin.pos, 4.5, palette.globe_pin);
            }
            PinSource::NewsDeclared => {
                let box_rect = Rect::from_center_size(pin.pos, Vec2::splat(8.5));
                painter.rect_filled(box_rect, 1.5, palette.globe_pin);
                painter.rect_stroke(
                    box_rect,
                    1.5,
                    Stroke::new(1.5, palette.globe_ocean_night),
                    egui::StrokeKind::Outside,
                );
            }
            PinSource::NewsInferred => {
                let box_rect = Rect::from_center_size(pin.pos, Vec2::splat(8.5));
                painter.rect_filled(box_rect, 1.5, palette.card_bg);
                painter.rect_stroke(
                    box_rect,
                    1.5,
                    Stroke::new(1.8, palette.globe_pin),
                    egui::StrokeKind::Outside,
                );
            }
        }
        match pin.freshness {
            PinFreshness::Fresh => {}
            PinFreshness::Stale => {
                painter.circle_stroke(pin.pos, 7.6, Stroke::new(1.2, palette.warn));
            }
            PinFreshness::Unknown => {
                painter.circle_stroke(
                    pin.pos,
                    7.6,
                    Stroke::new(1.0, palette.text_muted.gamma_multiply(0.85)),
                );
            }
        }
    }
}

// A shared polar mesh keeps the terminator smooth at any display scale.
fn paint_sphere(
    painter: &egui::Painter,
    viewport: GlobeViewport,
    ortho: Orthographic,
    surface: Surface,
    solar: Option<SolarPosition>,
    palette: &DesktopPalette,
) {
    const STEPS: u16 = 96;
    const RINGS: u16 = 32;
    let mut mesh = egui::Mesh::default();
    for ring in 0..=RINGS {
        let radius = f64::from(ring) / f64::from(RINGS);
        for step in 0..STEPS {
            let angle = std::f64::consts::TAU * f64::from(step) / f64::from(STEPS);
            let (x, y) = (radius * angle.cos(), radius * angle.sin());
            let daylight = ortho
                .inverse(sigy_core::geo::MapPoint {
                    x: x * 0.99999,
                    y: y * 0.99999,
                })
                .map_or(1.0, |coord| f64::from(atlas::daylight_factor(solar, coord)));
            let ocean = palette
                .globe_ocean_night
                .lerp_to_gamma(palette.globe_ocean_day, crate::theme::f64_to_f32(daylight));
            let limb_weight = if surface == Surface::Shaded && !palette.high_contrast {
                (0.25 + 0.75 * daylight) * 0.24 * radius.powi(10)
            } else {
                0.22 * radius.powi(12)
            };
            let color = ocean.lerp_to_gamma(
                palette.globe_coast_day,
                crate::theme::f64_to_f32(limb_weight),
            );
            mesh.colored_vertex(viewport.ortho_pos(x, y), color);
            if ring > 0 {
                let a = u32::from((ring - 1) * STEPS + step);
                let b = u32::from((ring - 1) * STEPS + (step + 1) % STEPS);
                let stride = u32::from(STEPS);
                mesh.add_triangle(a, b, b + stride);
                mesh.add_triangle(a, b + stride, a + stride);
            }
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

// Sample along meridians from the Arctic Ocean. Each coast crossing flips
// between land and water. Half-open edges count shared vertices only once.
pub(crate) fn land_texture() -> &'static [LonLat] {
    static LAND: OnceLock<Vec<LonLat>> = OnceLock::new();
    LAND.get_or_init(|| {
        let mut points = Vec::new();
        for col in -180_i16..180 {
            let lon = f64::from(col) + 0.5;
            let mut crossings = Vec::new();
            // The dataset includes an isolated open three-point Black Sea arc.
            // Keep it for strokes, never treat an orphan edge as a land boundary.
            for pair in coastlines()
                .iter()
                .filter(|line| line.len() > 3 || line.first() == line.last())
                .flat_map(|line| line.windows(2))
            {
                let (a, b) = (pair[0], pair[1]);
                if (a.lon() > lon) != (b.lon() > lon) && (b.lon() - a.lon()).abs() < 180.0 {
                    let t = (lon - a.lon()) / (b.lon() - a.lon());
                    crossings.push(a.lat() + t * (b.lat() - a.lat()));
                }
            }
            crossings.sort_by(f64::total_cmp);
            let count = crossings.len();
            for row in (-90_i16..90).rev() {
                let lat = f64::from(row) + 0.5;
                while crossings.last().is_some_and(|&v| v > lat) {
                    crossings.pop();
                }
                if let Ok(point) = LonLat::new(lon, lat)
                    && (count - crossings.len()) % 2 == 1
                {
                    points.push(point);
                }
            }
        }
        points
    })
}

pub(crate) fn paint_orthographic_globe(
    painter: &egui::Painter,
    viewport: GlobeViewport,
    camera: GlobeCamera,
    solar: Option<SolarPosition>,
    palette: &DesktopPalette,
) {
    let ortho = camera.orthographic();

    for i in 1..=22_u8 {
        let r = viewport.radius + f32::from(i) * 1.6;
        painter.circle_stroke(
            viewport.center,
            r,
            Stroke::new(
                2.0,
                palette
                    .accent
                    .gamma_multiply(0.065 * (1.0 - f32::from(i) / 23.0).powi(2)),
            ),
        );
    }
    paint_sphere(painter, viewport, ortho, camera.surface, solar, palette);
    if camera.surface != Surface::Schematic {
        atlas::paint(painter, viewport, camera, solar, palette);
    } else if viewport.radius >= 125.0 {
        for &point in land_texture() {
            if let Some(pos) = ortho.project(point) {
                let center = viewport.ortho_pos(pos.x, pos.y);
                let color = if solar.is_some_and(|sun| sun.daylight(point) == Daylight::Night) {
                    palette.globe_coast_night
                } else {
                    palette.globe_coast_day
                };
                painter.circle_filled(
                    center,
                    (viewport.radius * 0.0048).min(1.9),
                    color.gamma_multiply(0.46),
                );
            }
        }
    }

    // Graticule lines every 30 degrees.
    let grat_stroke = Stroke::new(0.75, palette.globe_graticule);
    for lon_step in (-180_i16..180_i16).step_by(30) {
        let lon = f64::from(lon_step);
        let mut prev = None;
        for lat_step in (-84_i16..=84_i16).step_by(12) {
            if let Ok(pt) = LonLat::new(lon, f64::from(lat_step)) {
                if let Some(a) = prev {
                    paint_ortho_arc(painter, viewport, &ortho, a, pt, grat_stroke);
                }
                prev = Some(pt);
            }
        }
    }

    // Natural Earth 1:110m coastlines shaded by geometric day/night.
    for poly in coastlines() {
        for pair in poly.windows(2) {
            let color = coastline_color(camera.surface, solar, pair[0], pair[1], palette);
            paint_ortho_arc(
                painter,
                viewport,
                &ortho,
                pair[0],
                pair[1],
                Stroke::new(0.9, color),
            );
        }
    }

    if camera.surface == Surface::Shaded && !palette.high_contrast {
        painter.circle_stroke(
            viewport.center,
            viewport.radius + 1.2,
            Stroke::new(1.5, palette.globe_coast_day.gamma_multiply(0.18)),
        );
    }
    painter.circle_stroke(
        viewport.center,
        viewport.radius,
        Stroke::new(1.4, palette.border),
    );
}

fn coastline_color(
    surface: Surface,
    solar: Option<SolarPosition>,
    start: LonLat,
    end: LonLat,
    palette: &DesktopPalette,
) -> egui::Color32 {
    if surface == Surface::Schematic {
        let night = solar.is_some_and(|sun| sun.daylight(start) == Daylight::Night);
        return if night {
            palette.globe_coast_night
        } else {
            palette.globe_coast_day
        };
    }
    let light = f32::midpoint(
        atlas::daylight_factor(solar, start),
        atlas::daylight_factor(solar, end),
    );
    palette
        .globe_coast_night
        .lerp_to_gamma(palette.globe_coast_day, light)
}

fn paint_ortho_arc(
    painter: &egui::Painter,
    viewport: GlobeViewport,
    ortho: &Orthographic,
    a: LonLat,
    b: LonLat,
    stroke: Stroke,
) {
    if let Ok(Some((s_geo, e_geo))) = ortho.clip_arc(a, b)
        && let (Some(start), Some(end)) = (ortho.project(s_geo), ortho.project(e_geo))
    {
        painter.line_segment(
            [
                viewport.ortho_pos(start.x, start.y),
                viewport.ortho_pos(end.x, end.y),
            ],
            stroke,
        );
    }
}

fn paint_flat_map(
    painter: &egui::Painter,
    viewport: GlobeViewport,
    camera: GlobeCamera,
    solar: Option<SolarPosition>,
    palette: &DesktopPalette,
) {
    let map_rect = Rect::from_center_size(
        viewport.center,
        Vec2::new(viewport.rect.width() * 0.96, viewport.rect.height() * 0.88),
    );
    painter.rect_filled(map_rect, 4.0, palette.globe_ocean_day);

    if camera.surface != Surface::Schematic {
        atlas::paint(painter, viewport, camera, solar, palette);
    } else if let Some(sun) = solar {
        let cols = 36_i16;
        let rows = 18_i16;
        let cell_w = map_rect.width() / f32::from(cols);
        let cell_h = map_rect.height() / f32::from(rows);
        for cx in 0..cols {
            let lon = -180.0 + (f64::from(cx) + 0.5) * (360.0 / f64::from(cols));
            for cy in 0..rows {
                let lat = 90.0 - (f64::from(cy) + 0.5) * (180.0 / f64::from(rows));
                if let Ok(coord) = LonLat::new(lon, lat)
                    && sun.daylight(coord) == Daylight::Night
                {
                    let cell = Rect::from_min_size(
                        pos2(
                            map_rect.min.x + f32::from(cx) * cell_w,
                            map_rect.min.y + f32::from(cy) * cell_h,
                        ),
                        Vec2::new(cell_w + 0.5, cell_h + 0.5),
                    );
                    painter.add(Shape::rect_filled(cell, 0.0, palette.globe_ocean_night));
                }
            }
        }
    }

    for poly in coastlines() {
        for pair in poly.windows(2) {
            let color = coastline_color(camera.surface, solar, pair[0], pair[1], palette);
            let stroke = Stroke::new(1.1, color);
            match equirectangular_segment(pair[0], pair[1]) {
                MapSegment::Whole([start, end]) => {
                    painter.line_segment(
                        [
                            viewport.flat_pos(start.x, start.y),
                            viewport.flat_pos(end.x, end.y),
                        ],
                        stroke,
                    );
                }
                MapSegment::Split([s1, e1], [s2, e2]) => {
                    painter.line_segment(
                        [viewport.flat_pos(s1.x, s1.y), viewport.flat_pos(e1.x, e1.y)],
                        stroke,
                    );
                    painter.line_segment(
                        [viewport.flat_pos(s2.x, s2.y), viewport.flat_pos(e2.x, e2.y)],
                        stroke,
                    );
                }
            }
        }
    }

    painter.rect_stroke(
        map_rect,
        4.0,
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continental_texture_marks_land_and_leaves_oceans_clear() {
        let land = |lon: f64, lat: f64| {
            land_texture()
                .iter()
                .any(|p| (p.lon() - lon).abs() < 0.1 && (p.lat() - lat).abs() < 0.1)
        };
        assert!(land(15.5, 22.5));
        assert!(land(38.5, 8.5));
        assert!(!land(38.5, -50.5));
        assert!(land(-98.5, 40.5));
        assert!(!land(-34.5, 1.5));
        assert!(!land(-149.5, 30.5));
    }

    #[test]
    fn coastlines_parse_and_camera_clamps_and_wraps() {
        assert_ne!(coastlines().len(), 0);
        let mut camera = GlobeCamera::default();
        camera.pan(200.0, 95.0);
        assert!((-180.0..180.0).contains(&camera.center_lon));
        assert!((camera.center_lat - 85.0).abs() < 1e-9);
        camera.focus(-73.5673, 45.5017);
        assert!((camera.center_lon - (-73.5673)).abs() < 1e-6);
        assert!((camera.center_lat - 45.5017).abs() < 1e-6);
    }

    #[test]
    fn orthographic_and_flat_projection_hit_testing_works() {
        let viewport =
            GlobeViewport::new(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(600.0, 400.0)));
        let camera = GlobeCamera {
            center_lon: 0.0,
            center_lat: 0.0,
            flat_map: false,
            surface: Surface::Schematic,
        };
        let pins = vec![
            MapStationPin {
                id: "front".into(),
                name: "Front Station".into(),
                lon: 0.0,
                lat: 0.0,
                selected: true,
                favorite: false,
                source: PinSource::RadioDirectory,
                freshness: PinFreshness::Fresh,
            },
            MapStationPin {
                id: "back".into(),
                name: "Back Hemisphere".into(),
                lon: 180.0,
                lat: 0.0,
                selected: false,
                favorite: true,
                source: PinSource::RadioDirectory,
                freshness: PinFreshness::Stale,
            },
        ];
        // On orthographic globe centered at (0, 0), antipode at 180 deg is hidden.
        let ortho_pins = project_pins(viewport, camera, &pins);
        assert_eq!(ortho_pins.len(), 1);
        assert_eq!(ortho_pins[0].id, "front");
        assert_eq!(
            hit_test_pin(&ortho_pins, ortho_pins[0].pos, 10.0),
            Some("front")
        );
        assert_eq!(hit_test_pin(&ortho_pins, pos2(10.0, 10.0), 10.0), None);

        // On flat map, both stations project visibly.
        let flat_pins = project_pins(
            viewport,
            GlobeCamera {
                flat_map: true,
                ..camera
            },
            &pins,
        );
        assert_eq!(flat_pins.len(), 2);
        assert!(pin_shape_legend().contains("Selected"));
    }
}
