//! Optional local land layer and map layer provenance. Keep the date line split
//! in texture space even when both edges project to the same point. Clip each
//! grid cell at the limb without producing non-finite coordinates or UVs.
use super::{
    DesktopPalette, GlobeCamera, GlobeViewport, LonLat, MapStationPin, Orthographic, SolarPosition,
    egui, f64_to_f32, pos2,
};
use egui::{Color32, Mesh, Pos2, TextureHandle, epaint::Vertex};
use std::sync::Arc;

const MASK: &[u8] = include_bytes!("../../../sigy/assets/ne_110m_land.rle");
const SIZE: [usize; 2] = [2048, 1024];

/// Attribution and version for the bundled public-domain basemap asset.
pub const BASEMAP_SOURCE: &str = "Natural Earth 1:110m v5.1.2 (public domain)";
/// Exact compressed size in bytes of the bundled offline land mask.
pub const BASEMAP_RLE_BYTES: usize = MASK.len();
/// Expanded RGBA texture footprint in bytes uploaded once per desktop context.
pub const BASEMAP_RGBA_BYTES: usize = SIZE[0] * SIZE[1] * 4;
/// Freshness window (24 hours in milliseconds), matching `sigy_service` directory freshness.
pub const FRESHNESS_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Surface {
    #[default]
    Schematic,
    Land,
    Shaded,
}

impl Surface {
    /// Human-readable surface label for menus and provenance summaries.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Schematic => "Schematic",
            Self::Land => "Land",
            Self::Shaded => "Shaded land",
        }
    }
}

/// Independent origin class for a plotted World Desk marker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PinSource {
    #[default]
    RadioDirectory,
    NewsDeclared,
    NewsInferred,
}

impl PinSource {
    /// Concise non-ambiguous description of how the marker coordinates were derived.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::RadioDirectory => "Radio directory (approximate coordinates)",
            Self::NewsDeclared => "News outlet (source-declared coverage)",
            Self::NewsInferred => "News coverage (text-inferred place)",
        }
    }
}

/// Explicit freshness classification for plotted records (never inferring fresh when unknown).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PinFreshness {
    Fresh,
    Stale,
    #[default]
    Unknown,
}

impl PinFreshness {
    /// Short label suitable for status lines and pin tooltips.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fresh => "Fresh",
            Self::Stale => "Stale",
            Self::Unknown => "Unknown observation time",
        }
    }

    /// Compact badge label for summary headers.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Fresh => "Fresh",
            Self::Stale => "Stale",
            Self::Unknown => "Unknown",
        }
    }
}

/// Classify an optional observation timestamp against an explicit UTC clock instant.
///
/// Missing or non-positive timestamps always classify as [`PinFreshness::Unknown`]
/// rather than claiming freshness.
#[must_use]
pub const fn classify_freshness(observed_ms: Option<i64>, utc_unix_seconds: i64) -> PinFreshness {
    let Some(observed) = observed_ms else {
        return PinFreshness::Unknown;
    };
    if observed <= 0 {
        return PinFreshness::Unknown;
    }
    let now_ms = utc_unix_seconds.saturating_mul(1000);
    let age_ms = now_ms.saturating_sub(observed);
    if age_ms > FRESHNESS_WINDOW_MS {
        PinFreshness::Stale
    } else {
        PinFreshness::Fresh
    }
}

/// Honest provenance summary for the active World Desk map layers and visible records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerProvenance {
    pub surface: Surface,
    pub basemap_source: &'static str,
    pub basemap_status: &'static str,
    pub terminator_note: &'static str,
    pub utc_label: String,
    pub feed_source: &'static str,
    pub mapped_count: usize,
    pub total_count: usize,
    pub fresh_count: usize,
    pub stale_count: usize,
    pub unknown_count: usize,
    pub freshness: PinFreshness,
    pub observed_label: String,
}

impl LayerProvenance {
    /// Summarize layer provenance and freshness for the active World Desk viewport.
    #[must_use]
    pub fn summarize(
        surface: Surface,
        utc_unix_seconds: i64,
        news_mode: bool,
        pins: &[MapStationPin],
        total_count: usize,
        latest_observed_ms: Option<i64>,
    ) -> Self {
        let mut fresh_count = 0_usize;
        let mut stale_count = 0_usize;
        let mut unknown_count = 0_usize;
        for pin in pins {
            match pin.freshness {
                PinFreshness::Fresh => fresh_count += 1,
                PinFreshness::Stale => stale_count += 1,
                PinFreshness::Unknown => unknown_count += 1,
            }
        }
        let freshness = if pins.is_empty() {
            classify_freshness(latest_observed_ms, utc_unix_seconds)
        } else if stale_count > 0 {
            PinFreshness::Stale
        } else if unknown_count > 0 {
            PinFreshness::Unknown
        } else {
            PinFreshness::Fresh
        };
        let utc_mod = utc_unix_seconds.rem_euclid(86_400);
        let utc_label = format!("{:02}:{:02} UTC", utc_mod / 3600, (utc_mod / 60) % 60);
        let observed_label = format_observed_age(latest_observed_ms, utc_unix_seconds);

        Self {
            surface,
            basemap_source: BASEMAP_SOURCE,
            basemap_status: "Static offline basemap (not live imagery or tracking; small islands may be omitted)",
            terminator_note: "Approximate geometric solar zenith at UTC instant (not a reception forecast)",
            utc_label,
            feed_source: if news_mode {
                "Saved local news outlets"
            } else {
                "Cached radio directory"
            },
            mapped_count: pins.len(),
            total_count,
            fresh_count,
            stale_count,
            unknown_count,
            freshness,
            observed_label,
        }
    }
}

fn format_observed_age(observed_ms: Option<i64>, utc_unix_seconds: i64) -> String {
    let Some(observed) = observed_ms.filter(|&ms| ms > 0) else {
        return "Unknown (not yet refreshed)".to_owned();
    };
    let age_secs = utc_unix_seconds
        .saturating_sub(observed.div_euclid(1000))
        .max(0);
    let mins = age_secs / 60;
    if mins < 60 {
        format!("Observed {mins}m ago")
    } else if mins < 1440 {
        format!("Observed {}h ago", mins / 60)
    } else {
        format!("Observed {}d ago", mins / 1440)
    }
}

/// Runtime cache metrics for the offline atlas layer (used to verify zero idle rebuilds).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub texture_loads: u64,
    pub mesh_builds: u64,
    pub cache_hits: u64,
    pub land_vertices: usize,
    pub land_indices: usize,
    pub water_vertices: usize,
    pub water_indices: usize,
    pub mesh_bytes: usize,
}

/// Inspect cached atlas mesh/texture reuse statistics for an `egui::Context`.
#[must_use]
pub fn cache_stats(ctx: &egui::Context) -> Option<CacheStats> {
    let key = egui::Id::unique("world-desk-atlas");
    ctx.data(|d| d.get_temp::<Cache>(key).map(|c| c.stats))
}

/// Smooth geometric twilight ramp (`0.0` deep night to `1.0` full daylight) shared by fill and coastlines.
#[must_use]
pub(super) fn daylight_factor(sun: Option<SolarPosition>, geo: LonLat) -> f32 {
    sun.map_or(1.0, |s| {
        f64_to_f32(((99.0 - s.zenith_deg(geo)) / 18.0).clamp(0.0, 1.0))
    })
}

/// Restrained land fill color tuned per theme and high-contrast mode so pins stay >= 3.0:1 WCAG AA.
#[must_use]
pub(super) fn land_color(palette: &DesktopPalette, surface: Surface, light: f32) -> Color32 {
    let ocean = palette
        .globe_ocean_night
        .lerp_to_gamma(palette.globe_ocean_day, light);
    let coast = palette
        .globe_coast_night
        .lerp_to_gamma(palette.globe_coast_day, light);
    let strength = match (surface, palette.high_contrast, palette.is_dark) {
        (Surface::Schematic, _, _) => 0.0,
        (Surface::Land, true, true) => 0.18,
        (Surface::Land, true, false) => 0.14,
        (Surface::Land, false, true) => 0.22,
        (Surface::Land, false, false) => 0.13,
        (Surface::Shaded, true, true) => 0.14 + 0.12 * light,
        (Surface::Shaded, true, false) => 0.12 + 0.12 * light,
        (Surface::Shaded, false, true) => 0.15 + 0.13 * light,
        (Surface::Shaded, false, false) => 0.12 + 0.16 * light,
    };
    ocean.lerp_to_gamma(coast, strength)
}

fn image() -> egui::ColorImage {
    let mut pixels = Vec::with_capacity(SIZE[0] * SIZE[1]);
    for run in MASK.as_chunks::<3>().0 {
        let count = usize::from(u16::from_le_bytes([run[0], run[1]]));
        pixels.extend(std::iter::repeat_n(
            Color32::from_white_alpha(run[2]),
            count,
        ));
    }
    egui::ColorImage::new(SIZE, pixels)
}

#[derive(Clone, Copy, PartialEq)]
struct View {
    camera: GlobeCamera,
    viewport: GlobeViewport,
    sun: Option<SolarPosition>,
    palette: DesktopPalette,
    scale: f32,
}

#[derive(Clone)]
struct Cache {
    view: View,
    texture: TextureHandle,
    land: Arc<Mesh>,
    water: Option<Arc<Mesh>>,
    stats: CacheStats,
}

fn mesh_byte_size(mesh: &Mesh) -> usize {
    mesh.vertices
        .len()
        .saturating_mul(std::mem::size_of::<Vertex>())
        .saturating_add(
            mesh.indices
                .len()
                .saturating_mul(std::mem::size_of::<u32>()),
        )
}

pub(super) fn paint(
    painter: &egui::Painter,
    viewport: GlobeViewport,
    camera: GlobeCamera,
    sun: Option<SolarPosition>,
    palette: &DesktopPalette,
) {
    let ctx = painter.ctx();
    let view = View {
        camera,
        viewport,
        sun,
        palette: *palette,
        scale: ctx.pixels_per_point(),
    };
    let key = egui::Id::unique("world-desk-atlas");
    let cached = ctx.data(|d| d.get_temp::<Cache>(key));
    let cache = match cached {
        Some(mut c) if c.view == view => {
            c.stats.cache_hits = c.stats.cache_hits.saturating_add(1);
            ctx.data_mut(|d| d.insert_temp(key, c.clone()));
            c
        }
        previous => {
            let (texture, mut stats) = match previous {
                Some(prev) => (prev.texture, prev.stats),
                None => (
                    ctx.load_texture("Natural Earth 110m", image(), egui::TextureOptions::LINEAR),
                    CacheStats {
                        texture_loads: 1,
                        ..CacheStats::default()
                    },
                ),
            };
            let (land, water) = view.build(texture.id());
            stats.mesh_builds = stats.mesh_builds.saturating_add(1);
            stats.land_vertices = land.vertices.len();
            stats.land_indices = land.indices.len();
            stats.water_vertices = water.as_ref().map_or(0, |m| m.vertices.len());
            stats.water_indices = water.as_ref().map_or(0, |m| m.indices.len());
            stats.mesh_bytes =
                mesh_byte_size(&land).saturating_add(water.as_ref().map_or(0, mesh_byte_size));
            let updated = Cache {
                view,
                texture,
                land: Arc::new(land),
                water: water.map(Arc::new),
                stats,
            };
            ctx.data_mut(|d| d.insert_temp(key, updated.clone()));
            updated
        }
    };
    if let Some(water) = cache.water {
        painter.add(egui::Shape::mesh(water));
    }
    painter.add(egui::Shape::mesh(cache.land));
}

#[derive(Clone, Copy)]
struct Node {
    geo: LonLat,
    uv: Pos2,
    index: Option<u32>,
}

impl View {
    fn build(self, texture: egui::TextureId) -> (Mesh, Option<Mesh>) {
        const COLS: u16 = 180;
        const ROWS: u16 = 90;
        let mut land = Mesh::with_texture(texture);
        let mut water = self.camera.flat_map.then(Mesh::default);
        let ortho = self.camera.orthographic();
        let mut previous = Vec::<Node>::new();
        for row in 0..=ROWS {
            let mut current = Vec::with_capacity(usize::from(COLS) + 1);
            for col in 0..=COLS {
                let uv = pos2(
                    f32::from(col) / f32::from(COLS),
                    f32::from(row) / f32::from(ROWS),
                );
                let Ok(geo) = LonLat::new(f64::from(col) * 2. - 180., 90. - f64::from(row) * 2.)
                else {
                    continue;
                };
                let index = self.vertex(&mut land, ortho, geo, uv);
                if let (Some(sea), Some(v)) = (&mut water, land.vertices.last()) {
                    sea.colored_vertex(v.pos, self.ocean(self.light(geo)));
                }
                current.push(Node { geo, uv, index });
            }
            for (top, bottom) in previous
                .array_windows::<2>()
                .zip(current.array_windows::<2>())
            {
                self.cell(&mut land, ortho, [top[0], top[1], bottom[1], bottom[0]]);
            }
            previous = current;
        }
        if let Some(sea) = &mut water {
            sea.indices.clone_from(&land.indices);
        }
        (land, water)
    }

    fn light(self, geo: LonLat) -> f32 {
        daylight_factor(self.sun, geo)
    }

    fn ocean(self, light: f32) -> Color32 {
        self.palette
            .globe_ocean_night
            .lerp_to_gamma(self.palette.globe_ocean_day, light)
    }

    fn vertex(self, mesh: &mut Mesh, ortho: Orthographic, geo: LonLat, uv: Pos2) -> Option<u32> {
        let (pos, radial) = if self.camera.flat_map {
            (
                self.viewport
                    .flat_pos(f64::from(uv.x) * 2. - 1., 1. - f64::from(uv.y) * 2.),
                0.0_f64,
            )
        } else {
            let xy = ortho.project(geo)?;
            (
                self.viewport.ortho_pos(xy.x, xy.y),
                xy.x.hypot(xy.y).clamp(0.0, 1.0),
            )
        };
        let light = self.light(geo);
        let mut color = land_color(&self.palette, self.camera.surface, light);
        if self.camera.surface == Surface::Shaded
            && !self.camera.flat_map
            && !self.palette.high_contrast
        {
            // Subtle day-weighted grazing-angle atmospheric limb blend on Shaded globe.
            let limb = f64_to_f32((0.20 + 0.80 * f64::from(light)) * 0.16 * radial.powi(8));
            color = color.lerp_to_gamma(self.palette.globe_coast_day, limb);
        }
        let index = u32::try_from(mesh.vertices.len()).ok()?;
        mesh.vertices.push(Vertex { pos, uv, color });
        Some(index)
    }

    fn cell(self, mesh: &mut Mesh, ortho: Orthographic, nodes: [Node; 4]) {
        if let [Some(a), Some(b), Some(c), Some(d)] = nodes.map(|p| p.index) {
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(a, c, d);
            return;
        }
        if nodes.iter().all(|n| n.index.is_none()) {
            return;
        }
        let mut polygon = Vec::with_capacity(6);
        let mut last = nodes[3];
        for node in nodes {
            if node.index.is_some() != last.index.is_some()
                && let Ok(Some((a, b))) = ortho.clip_arc(last.geo, node.geo)
            {
                let edge = if last.index.is_some() { b } else { a };
                let denom = last.geo.angular_distance(node.geo);
                let t = if denom > 1e-12 {
                    f64_to_f32(last.geo.angular_distance(edge) / denom).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if let Some(i) = self.vertex(mesh, ortho, edge, last.uv.lerp(node.uv, t)) {
                    polygon.push(i);
                }
            }
            if let Some(i) = node.index {
                polygon.push(i);
            }
            last = node;
        }
        for i in 2..polygon.len() {
            mesh.add_triangle(polygon[0], polygon[i - 1], polygon[i]);
        }
    }
}
