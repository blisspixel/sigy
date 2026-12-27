//! Optional local land layer. Keep the date line split in texture space even
//! when both edges project to the same point. Clip each grid cell at the limb.
use super::{
    DesktopPalette, GlobeCamera, GlobeViewport, LonLat, Orthographic, SolarPosition, egui,
    f64_to_f32, pos2,
};
use egui::{Color32, Mesh, Pos2, TextureHandle, epaint::Vertex};
use std::sync::Arc;

const MASK: &[u8] = include_bytes!("../../../sigy/assets/ne_110m_land.rle");
const SIZE: [usize; 2] = [2048, 1024];

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Surface {
    #[default]
    Schematic,
    Land,
    Shaded,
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
        Some(c) if c.view == view => c,
        previous => {
            let texture = previous.map_or_else(
                || ctx.load_texture("Natural Earth 110m", image(), egui::TextureOptions::LINEAR),
                |c| c.texture,
            );
            let (land, water) = view.build(texture.id());
            let updated = Cache {
                view,
                texture,
                land: Arc::new(land),
                water: water.map(Arc::new),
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
        self.sun.map_or(1., |sun| {
            f64_to_f32(((99. - sun.zenith_deg(geo)) / 18.).clamp(0., 1.))
        })
    }

    fn ocean(self, light: f32) -> Color32 {
        self.palette
            .globe_ocean_night
            .lerp_to_gamma(self.palette.globe_ocean_day, light)
    }

    fn vertex(self, mesh: &mut Mesh, ortho: Orthographic, geo: LonLat, uv: Pos2) -> Option<u32> {
        let pos = if self.camera.flat_map {
            self.viewport
                .flat_pos(f64::from(uv.x) * 2. - 1., 1. - f64::from(uv.y) * 2.)
        } else {
            let xy = ortho.project(geo)?;
            self.viewport.ortho_pos(xy.x, xy.y)
        };
        let light = self.light(geo);
        let coast = self
            .palette
            .globe_coast_night
            .lerp_to_gamma(self.palette.globe_coast_day, light);
        let strength = if self.camera.surface == Surface::Land {
            0.23
        } else {
            0.16 + 0.25 * light
        };
        let color = self.ocean(light).lerp_to_gamma(coast, strength);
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
                let t = f64_to_f32(
                    last.geo.angular_distance(edge) / last.geo.angular_distance(node.geo),
                )
                .clamp(0., 1.);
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
