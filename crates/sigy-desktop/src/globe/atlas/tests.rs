use super::*;
use crate::globe::{MapStationPin, hit_test_pin, project_pins, show_globe};
use sigy_core::geo::UtcInstant;

const CLOCK: i64 = 1_792_598_400;

fn fixture() -> View {
    View {
        camera: GlobeCamera {
            surface: Surface::Shaded,
            ..GlobeCamera::default()
        },
        viewport: GlobeViewport::new(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(480., 320.),
        )),
        sun: UtcInstant::from_unix_seconds(CLOCK)
            .ok()
            .map(SolarPosition::at),
        palette: DesktopPalette::dark(),
        scale: 1.5,
    }
}

#[test]
fn land_asset_matches_its_pinned_dimensions_and_has_partial_coasts() {
    assert_eq!(MASK.len(), 100_599);
    assert!(MASK.len().is_multiple_of(3));
    let atlas = image();
    let pixels = atlas.pixels();
    assert_eq!(pixels.len(), SIZE[0] * SIZE[1]);
    assert!(pixels.iter().any(|p| (1..255).contains(&p.a())));
    // Madagascar, Iceland, Greenland, Antarctica, and open ocean.
    for (x, y, alpha) in [
        (1291, 626, 255),
        (917, 142, 255),
        (776, 102, 255),
        (1024, 1018, 255),
        (1024, 512, 0),
        (128, 512, 0),
    ] {
        assert_eq!(pixels[y * SIZE[0] + x].a(), alpha, "{x},{y}");
    }
}

#[test]
fn grid_clips_at_poles_and_never_stretches_across_the_date_line()
-> Result<(), Box<dyn std::error::Error>> {
    let mut view = fixture();
    let sun = view.sun.ok_or("solar fixture")?;
    assert!((view.light(sun.subsolar_point()) - 1.).abs() < f32::EPSILON);
    assert!(view.light(sun.subsolar_point().antipode()).abs() < f32::EPSILON);
    for (lon, lat, flat) in [
        (179.9, 85., false),
        (-180., -85., false),
        (0., 0., false),
        (12., 52., true),
    ] {
        view.camera.focus(lon, lat);
        view.camera.flat_map = flat;
        let (mesh, water) = view.build(egui::TextureId::Managed(1));
        assert!(mesh.is_valid() && mesh.vertices.len() > 8000);
        assert!(mesh.bytes_used() < 1_000_000);
        assert_eq!(water.is_some(), flat);
        if let Some(sea) = water {
            assert!(sea.is_valid());
            assert_eq!(mesh.indices, sea.indices);
        } else {
            let r = view.viewport.radius;
            assert!(
                mesh.vertices
                    .iter()
                    .all(|v| v.pos.distance(view.viewport.center) <= r + 0.001)
            );
            let area: f32 = mesh
                .indices
                .as_chunks::<3>()
                .0
                .iter()
                .map(|i| {
                    let pos = |n: u32| mesh.vertices[n as usize].pos;
                    let a = pos(i[1]) - pos(i[0]);
                    let b = pos(i[2]) - pos(i[0]);
                    (a.x * b.y - b.x * a.y).abs() * 0.5
                })
                .sum();
            assert!(
                (area / (std::f32::consts::PI * r * r) - 1.).abs() < 0.002,
                "{area}"
            );
        }
        for tri in mesh.indices.as_chunks::<3>().0 {
            let u = |i: u32| mesh.vertices[i as usize].uv.x;
            assert!((u(tri[0]) - u(tri[1])).abs() < 0.006 && (u(tri[1]) - u(tri[2])).abs() < 0.006);
        }
    }
    Ok(())
}

fn pins(count: u16) -> Vec<MapStationPin> {
    (0..count)
        .map(|i| MapStationPin {
            id: format!("station-{i}"),
            name: format!("Station {i}"),
            lon: if i == 0 {
                0.0
            } else {
                179.8 + f64::from(i % 10) * 0.01
            },
            lat: if i == 0 {
                0.0
            } else {
                f64::from(i % 20) * 0.01
            },
            selected: i == 0,
            favorite: i == 1,
        })
        .collect()
}

#[test]
fn layers_keep_dense_pins_and_far_side_selection_identical() {
    let mut view = fixture();
    view.camera.focus(180., 0.);
    let stations = pins(32);
    for flat in [true, false] {
        view.camera.flat_map = flat;
        let reference = project_pins(view.viewport, view.camera, &stations);
        assert_eq!(reference.len(), if flat { 32 } else { 31 });
        assert_eq!(reference.iter().any(|p| p.selected), flat);
        for surface in [Surface::Schematic, Surface::Land, Surface::Shaded] {
            view.camera.surface = surface;
            let points = project_pins(view.viewport, view.camera, &stations);
            assert_eq!(points, reference);
            let star = points.iter().find(|p| p.favorite).map(|p| p.pos);
            assert_eq!(
                star.and_then(|pos| hit_test_pin(&points, pos, 12.)),
                Some("station-1")
            );
        }
    }
}

#[test]
fn cache_reuses_the_texture_and_invalidates_the_mesh() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = egui::Context::default();
    let mut view = fixture();
    let render = |v: View| {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint(ui.painter(), v.viewport, v.camera, v.sun, &v.palette);
        });
        out.textures_delta.clear();
        ctx.data(|d| d.get_temp::<Cache>(egui::Id::unique("world-desk-atlas")))
            .ok_or("no atlas")
    };
    let first = render(view)?;
    assert!(Arc::ptr_eq(&first.land, &render(view)?.land));
    let mut last = first;
    for change in 0..6 {
        match change {
            0 => view.camera.pan(12., -9.),
            1 => view.camera.surface = Surface::Land,
            2 => view.palette = DesktopPalette::light(),
            3 => view.sun = None,
            4 => view.camera.flat_map = true,
            _ => view.viewport = GlobeViewport::new(view.viewport.rect.shrink(16.)),
        }
        let current = render(view)?;
        assert_eq!(last.texture.id(), current.texture.id());
        assert!(!Arc::ptr_eq(&last.land, &current.land));
        last = current;
    }
    Ok(())
}

#[test]
#[ignore = "offline CPU frame measurement, run explicitly with --nocapture"]
fn measure_world_desk_layers() {
    let stations = pins(32);
    for surface in [Surface::Schematic, Surface::Land, Surface::Shaded] {
        let ctx = egui::Context::default();
        let mut camera = GlobeCamera {
            surface,
            ..GlobeCamera::default()
        };
        camera.focus(179.9, 0.);
        let mut times = Vec::new();
        for _ in 0..101 {
            let start = std::time::Instant::now();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(640., 640.),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                show_globe(
                    ui,
                    &mut camera,
                    CLOCK,
                    &stations,
                    &DesktopPalette::dark(),
                    false,
                );
            });
            out.textures_delta.clear();
            std::hint::black_box(ctx.tessellate(out.shapes, out.pixels_per_point));
            times.push(start.elapsed().as_micros());
        }
        let cold = times.remove(0);
        times.sort_unstable();
        println!(
            "{surface:?}, {cold} us first, {} us p95, {} us median",
            times[94], times[49]
        );
    }
}
