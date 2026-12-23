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
}

impl Default for GlobeCamera {
    fn default() -> Self {
        Self {
            center_lon: -15.0,
            center_lat: 22.0,
            flat_map: false,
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

/// One cached directory station plotted on the World Listening Desk globe.
#[derive(Debug, Clone, PartialEq)]
pub struct MapStationPin {
    pub id: String,
    pub name: String,
    pub lon: f64,
    pub lat: f64,
    pub selected: bool,
    pub favorite: bool,
}

/// Projected 2D screen-space station marker produced by [`project_pins`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedPin {
    pub id: String,
    pub name: String,
    pub pos: Pos2,
    pub selected: bool,
    pub favorite: bool,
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
) -> Option<String> {
    let desired = Vec2::new(ui.available_width().max(260.0), 340.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    if response.dragged() {
        let delta = response.drag_delta();
        camera.pan(-f64::from(delta.x) * 0.45, f64::from(delta.y) * 0.45);
    }

    let viewport = GlobeViewport::new(rect);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, palette.canvas_bg);
    painter.rect_stroke(
        rect,
        8.0,
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );

    let solar = UtcInstant::from_unix_seconds(utc_unix_seconds)
        .ok()
        .map(SolarPosition::at);

    if camera.flat_map {
        paint_flat_map(&painter, viewport, solar, palette);
    } else {
        paint_orthographic_globe(&painter, viewport, *camera, solar, palette);
    }

    let projected = project_pins(viewport, *camera, pins);
    for pin in &projected {
        paint_station_pin(&painter, pin, palette);
    }
    painter.text(
        pos2(rect.min.x + 8.0, rect.max.y - 10.0),
        egui::Align2::LEFT_CENTER,
        pin_shape_legend(),
        egui::FontId::monospace(10.0),
        palette.text_muted,
    );

    if response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        return hit_test_pin(&projected, pointer, 12.0).map(str::to_owned);
    }
    None
}

/// Text legend explaining non-color pin shapes on the desktop map (#83).
#[must_use]
pub const fn pin_shape_legend() -> &'static str {
    "o Station   * Favorite   <> Selected"
}

fn paint_station_pin(painter: &egui::Painter, pin: &ProjectedPin, palette: &DesktopPalette) {
    if pin.selected {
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
        painter.circle_filled(pin.pos, 3.8, palette.globe_pin);
    }
}

fn paint_orthographic_globe(
    painter: &egui::Painter,
    viewport: GlobeViewport,
    camera: GlobeCamera,
    solar: Option<SolarPosition>,
    palette: &DesktopPalette,
) {
    let ortho = camera.orthographic();
    painter.circle_filled(viewport.center, viewport.radius, palette.globe_ocean_day);

    // Subtle geometric night shading via inverse-projected sphere samples.
    if let Some(sun) = solar {
        let step = 7_i16;
        let step_f = f32::from(step);
        let grid_count = 36_i16;
        let cell_radius = (viewport.radius * 2.0 / f32::from(grid_count)).max(step_f * 0.65);
        for gx in -18_i16..=18_i16 {
            for gy in -18_i16..=18_i16 {
                let nx = f64::from(gx) / 18.0;
                let ny = f64::from(gy) / 18.0;
                if nx * nx + ny * ny > 0.985 {
                    continue;
                }
                if let Some(coord) = ortho.inverse(sigy_core::geo::MapPoint { x: nx, y: ny })
                    && sun.daylight(coord) == Daylight::Night
                {
                    painter.circle_filled(
                        viewport.ortho_pos(nx, ny),
                        cell_radius,
                        palette.globe_ocean_night,
                    );
                }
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
            let night = solar.is_some_and(|sun| sun.daylight(pair[0]) == Daylight::Night);
            let color = if night {
                palette.globe_coast_night
            } else {
                palette.globe_coast_day
            };
            paint_ortho_arc(
                painter,
                viewport,
                &ortho,
                pair[0],
                pair[1],
                Stroke::new(1.2, color),
            );
        }
    }

    painter.circle_stroke(
        viewport.center,
        viewport.radius,
        Stroke::new(1.4, palette.border),
    );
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
    solar: Option<SolarPosition>,
    palette: &DesktopPalette,
) {
    let map_rect = Rect::from_center_size(
        viewport.center,
        Vec2::new(viewport.rect.width() * 0.96, viewport.rect.height() * 0.88),
    );
    painter.rect_filled(map_rect, 4.0, palette.globe_ocean_day);

    if let Some(sun) = solar {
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
            let night = solar.is_some_and(|sun| sun.daylight(pair[0]) == Daylight::Night);
            let color = if night {
                palette.globe_coast_night
            } else {
                palette.globe_coast_day
            };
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
        };
        let pins = vec![
            MapStationPin {
                id: "front".into(),
                name: "Front Station".into(),
                lon: 0.0,
                lat: 0.0,
                selected: true,
                favorite: false,
            },
            MapStationPin {
                id: "back".into(),
                name: "Back Hemisphere".into(),
                lon: 180.0,
                lat: 0.0,
                selected: false,
                favorite: true,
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
