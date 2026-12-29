use super::*;
use crate::{
    globe::{MapStationPin, hit_test_pin, project_pins, show_globe},
    signals::{Library as NewsLibrary, Outlet},
    state::DesktopModel,
    theme::{ThemeMode, contrast_ratio},
    ui::render_ui,
};
use sigy_client::{NewsCoverageArea, NewsGeoOrigin, OrderedStationPage};
use sigy_core::geo::UtcInstant;
use sigy_service::discovery::{Station, ordered::DirectoryCatalog};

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

fn mask_alpha_at(atlas: &egui::ColorImage, lon: f64, lat: f64) -> u8 {
    let x_f = ((lon + 180.0) / 360.0 * 2048.0).clamp(0.0, 2047.0);
    let y_f = ((90.0 - lat) / 180.0 * 1024.0).clamp(0.0, 1023.0);
    let x = usize::try_from(f64_to_i64(x_f.floor()))
        .unwrap_or(0)
        .min(SIZE[0] - 1);
    let y = usize::try_from(f64_to_i64(y_f.floor()))
        .unwrap_or(0)
        .min(SIZE[1] - 1);
    atlas.pixels()[y * SIZE[0] + x].a()
}

fn f64_to_i64(value: f64) -> i64 {
    let clamped = value.clamp(0.0, 4096.0);
    let mut out = 0_i64;
    let mut bit = 2048_i64;
    let mut rem = clamped;
    while bit > 0 {
        let step = f64::from(i32::try_from(bit).unwrap_or(0));
        if rem >= step {
            out += bit;
            rem -= step;
        }
        bit >>= 1;
    }
    out
}

#[test]
fn land_asset_matches_its_pinned_dimensions_and_has_partial_coasts() {
    assert_eq!(BASEMAP_RLE_BYTES, 100_599);
    assert_eq!(MASK.len(), 100_599);
    assert!(MASK.len().is_multiple_of(3));
    assert_eq!(BASEMAP_RGBA_BYTES, 8_388_608);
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
        (0., 90., false),
        (0., -90., false),
        (179.9, 85., false),
        (-180., -85., false),
        (0., 0., false),
        (12., 52., true),
    ] {
        view.camera.center_lon = lon;
        view.camera.center_lat = lat;
        view.camera.flat_map = flat;
        let (mesh, water) = view.build(egui::TextureId::Managed(1));
        assert!(mesh.is_valid() && mesh.vertices.len() > 8000);
        assert!(mesh.bytes_used() < 1_000_000);
        assert!(
            mesh.vertices.iter().all(|v| {
                v.pos.x.is_finite()
                    && v.pos.y.is_finite()
                    && v.uv.x.is_finite()
                    && v.uv.y.is_finite()
                    && (0.0..=1.0).contains(&v.uv.x)
                    && (0.0..=1.0).contains(&v.uv.y)
            }),
            "non-finite or out-of-range vertex at ({lon}, {lat}, flat={flat})"
        );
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
            source: PinSource::RadioDirectory,
            freshness: match i % 3 {
                0 => PinFreshness::Fresh,
                1 => PinFreshness::Stale,
                _ => PinFreshness::Unknown,
            },
        })
        .collect()
}

fn catalog_pins(count: u16) -> Vec<MapStationPin> {
    (0..count)
        .map(|i| {
            let idx = f64::from(i);
            let lon = -175.0 + (idx * 29.3).rem_euclid(350.0);
            let lat = -60.0 + (idx * 17.1).rem_euclid(130.0);
            MapStationPin {
                id: format!("cat-{i}"),
                name: format!("Catalog Station {i}"),
                lon,
                lat,
                selected: i == 0,
                favorite: i % 19 == 0,
                source: match i % 5 {
                    0 => PinSource::NewsDeclared,
                    1 => PinSource::NewsInferred,
                    _ => PinSource::RadioDirectory,
                },
                freshness: match i % 4 {
                    0 | 1 => PinFreshness::Fresh,
                    2 => PinFreshness::Stale,
                    _ => PinFreshness::Unknown,
                },
            }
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
fn tiny_coastal_islands_keep_exact_station_coordinates_across_surfaces() {
    let atlas = image();
    // Resolved 1:110m island (Iceland) vs tiny oceanic islands omitted at 1:110m.
    assert_eq!(mask_alpha_at(&atlas, -19.0, 64.9), 255);
    assert_eq!(mask_alpha_at(&atlas, -64.7505, 32.3078), 0); // Bermuda
    assert_eq!(mask_alpha_at(&atlas, -5.7089, -15.9650), 0); // Saint Helena

    let island_pins = vec![
        MapStationPin {
            id: "iceland".into(),
            name: "Reykjavik FM".into(),
            lon: -21.9426,
            lat: 64.1466,
            selected: false,
            favorite: true,
            source: PinSource::RadioDirectory,
            freshness: PinFreshness::Fresh,
        },
        MapStationPin {
            id: "bermuda".into(),
            name: "Hamilton Marine".into(),
            lon: -64.7505,
            lat: 32.3078,
            selected: true,
            favorite: false,
            source: PinSource::RadioDirectory,
            freshness: PinFreshness::Fresh,
        },
        MapStationPin {
            id: "st-helena".into(),
            name: "Jamestown Relay".into(),
            lon: -5.7089,
            lat: -15.9650,
            selected: false,
            favorite: false,
            source: PinSource::NewsDeclared,
            freshness: PinFreshness::Unknown,
        },
    ];
    let mut view = fixture();
    view.camera.focus(-30.0, 20.0);
    for flat in [false, true] {
        view.camera.flat_map = flat;
        view.camera.surface = Surface::Schematic;
        let baseline = project_pins(view.viewport, view.camera, &island_pins);
        assert_eq!(baseline.len(), 3);
        for surface in [Surface::Land, Surface::Shaded] {
            view.camera.surface = surface;
            let current = project_pins(view.viewport, view.camera, &island_pins);
            // Planted negative control: pins on omitted islands must never shift to meet coastlines.
            assert_eq!(current, baseline);
            for pin in &current {
                assert_eq!(hit_test_pin(&current, pin.pos, 12.0), Some(pin.id.as_str()));
            }
        }
    }
}

#[test]
fn pin_contrast_and_daylight_continuity_hold_across_all_palettes() {
    let palettes = [
        ("light", DesktopPalette::light()),
        ("dark", DesktopPalette::dark()),
        ("hc_light", DesktopPalette::high_contrast_light()),
        ("hc_dark", DesktopPalette::high_contrast_dark()),
    ];
    for (name, palette) in palettes {
        for surface in [Surface::Land, Surface::Shaded] {
            for light in [0.0_f32, 0.5, 1.0] {
                let fill = land_color(&palette, surface, light);
                let pin_ratio = contrast_ratio(palette.globe_pin, fill);
                let selected_ratio = contrast_ratio(palette.globe_pin_selected, fill);
                assert!(
                    pin_ratio >= 3.0,
                    "{name} {surface:?} light={light} globe_pin contrast {pin_ratio:.2} < 3.0"
                );
                assert!(
                    selected_ratio >= 3.0,
                    "{name} {surface:?} light={light} globe_pin_selected contrast {selected_ratio:.2} < 3.0"
                );
            }
        }
    }
    let sun = UtcInstant::from_unix_seconds(CLOCK)
        .ok()
        .map(SolarPosition::at);
    if let Ok(equator_day) = LonLat::new(0.0, 0.0)
        && let Ok(equator_night) = LonLat::new(180.0, 0.0)
    {
        let day_f = daylight_factor(sun, equator_day);
        let night_f = daylight_factor(sun, equator_night);
        assert!((0.0..=1.0).contains(&day_f));
        assert!((0.0..=1.0).contains(&night_f));
        assert!((day_f - night_f).abs() > 0.5);
    }
}

#[test]
fn provenance_distinguishes_fresh_stale_unknown_and_independent_sources() {
    assert_eq!(classify_freshness(None, CLOCK), PinFreshness::Unknown);
    assert_eq!(classify_freshness(Some(0), CLOCK), PinFreshness::Unknown);
    assert_eq!(
        classify_freshness(Some((CLOCK - 3600) * 1000), CLOCK),
        PinFreshness::Fresh
    );
    assert_eq!(
        classify_freshness(Some((CLOCK - 90_000) * 1000), CLOCK),
        PinFreshness::Stale
    );

    let mixed_pins = vec![
        MapStationPin {
            id: "radio-fresh".into(),
            name: "Nairobi FM".into(),
            lon: 36.8219,
            lat: -1.2921,
            selected: false,
            favorite: false,
            source: PinSource::RadioDirectory,
            freshness: PinFreshness::Fresh,
        },
        MapStationPin {
            id: "news-declared-unknown".into(),
            name: "City Bulletin".into(),
            lon: 36.85,
            lat: -1.30,
            selected: false,
            favorite: false,
            source: PinSource::NewsDeclared,
            freshness: PinFreshness::Unknown,
        },
        MapStationPin {
            id: "news-inferred-stale".into(),
            name: "Regional Wire".into(),
            lon: 36.79,
            lat: -1.27,
            selected: false,
            favorite: false,
            source: PinSource::NewsInferred,
            freshness: PinFreshness::Stale,
        },
    ];
    let prov = LayerProvenance::summarize(
        Surface::Shaded,
        CLOCK,
        true,
        &mixed_pins,
        5,
        Some((CLOCK - 90_000) * 1000),
    );
    assert_eq!(prov.basemap_source, BASEMAP_SOURCE);
    assert!(prov.basemap_status.contains("Static offline basemap"));
    assert!(prov.basemap_status.contains("not live imagery or tracking"));
    assert_eq!(prov.mapped_count, 3);
    assert_eq!(prov.total_count, 5);
    assert_eq!(prov.fresh_count, 1);
    assert_eq!(prov.stale_count, 1);
    assert_eq!(prov.unknown_count, 1);
    assert_eq!(prov.freshness, PinFreshness::Stale);

    let unknown_only =
        LayerProvenance::summarize(Surface::Schematic, CLOCK, false, &mixed_pins[1..2], 1, None);
    assert_eq!(unknown_only.freshness, PinFreshness::Unknown);
    assert!(unknown_only.observed_label.contains("Unknown"));

    // Verify independent source markers render cleanly together at the same viewport.
    let ctx = egui::Context::default();
    let mut camera = GlobeCamera {
        surface: Surface::Shaded,
        ..GlobeCamera::default()
    };
    camera.focus(36.8219, -1.2921);
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(640., 480.),
            )),
            ..Default::default()
        },
        |ui| {
            let _ = show_globe(
                ui,
                &mut camera,
                CLOCK,
                &mixed_pins,
                &DesktopPalette::dark(),
                true,
            );
        },
    );
    assert!(out.shapes.len() > 10);
    out.textures_delta.clear();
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
fn catalog_scale_idle_work_and_byte_budgets() -> Result<(), Box<dyn std::error::Error>> {
    const { assert!(BASEMAP_RLE_BYTES <= 131_072) };
    let stations = catalog_pins(512);
    for flat_map in [false, true] {
        for surface in [Surface::Land, Surface::Shaded] {
            let ctx = egui::Context::default();
            let mut camera = GlobeCamera {
                flat_map,
                surface,
                ..GlobeCamera::default()
            };
            let run_frame = |cam: &mut GlobeCamera| {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(720., 540.),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        let _ =
                            show_globe(ui, cam, CLOCK, &stations, &DesktopPalette::dark(), false);
                    },
                );
                out.textures_delta.clear();
            };
            // Cold first frame uploads texture once and builds mesh once.
            run_frame(&mut camera);
            let after_cold = cache_stats(&ctx).ok_or("missing cache stats after cold frame")?;
            assert_eq!(after_cold.texture_loads, 1);
            assert_eq!(after_cold.mesh_builds, 1);
            assert_eq!(after_cold.cache_hits, 0);
            let max_mesh_bytes = if flat_map { 1_600_000 } else { 600_000 };
            assert!(
                after_cold.mesh_bytes < max_mesh_bytes,
                "flat={flat_map} {surface:?} mesh_bytes={} >= {max_mesh_bytes}",
                after_cold.mesh_bytes
            );

            // 30 idle frames must perform zero mesh rebuilds and zero texture uploads.
            for _ in 0..30 {
                run_frame(&mut camera);
            }
            let after_idle = cache_stats(&ctx).ok_or("missing cache stats after idle frames")?;
            assert_eq!(after_idle.texture_loads, 1);
            assert_eq!(after_idle.mesh_builds, 1);
            assert_eq!(after_idle.cache_hits, 30);
        }
    }
    Ok(())
}

fn populated_world_desk_model() -> DesktopModel {
    let mut model = DesktopModel::new("matrix".into(), "library".into(), ThemeMode::Dark);
    model.utc_unix_seconds = CLOCK;
    model.tab = crate::state::WorkspaceTab::WorldDesk;
    model.station_page = Some(OrderedStationPage {
        entries: vec![
            Station {
                provider: "radio_browser".into(),
                id: "st-fresh".into(),
                name: "Nairobi Jazz".into(),
                country: "KE".into(),
                state: String::new(),
                languages: vec!["english".into()],
                language_codes: vec!["en".into()],
                tags: vec!["jazz".into()],
                codec: "MP3".into(),
                bitrate_kbps: 128,
                hls: false,
                last_check_ok: Some(true),
                latitude: Some(-1.2921),
                longitude: Some(36.8219),
                stream_origin: "https://example.invalid/live.mp3".into(),
                observed_ms: (CLOCK - 1800) * 1000,
                refresh_id: "r1".into(),
            },
            Station {
                provider: "radio_browser".into(),
                id: "st-stale".into(),
                name: "Mombasa Classic".into(),
                country: "KE".into(),
                state: String::new(),
                languages: vec!["swahili".into()],
                language_codes: vec!["sw".into()],
                tags: vec!["news".into()],
                codec: "MP3".into(),
                bitrate_kbps: 96,
                hls: false,
                last_check_ok: None,
                latitude: Some(-4.0435),
                longitude: Some(39.6682),
                stream_origin: "https://example.invalid/mombasa.mp3".into(),
                observed_ms: (CLOCK - 120_000) * 1000,
                refresh_id: "r0".into(),
            },
        ],
        favorite_ids: vec!["st-fresh".into()],
        next_after: None,
        missing_coordinates_count: Some(0),
        catalog: DirectoryCatalog {
            namespace: "radio-browser".into(),
            revision: 1,
            comparison: "matrix".into(),
        },
    });
    model.selected_station_id = Some("st-fresh".into());
    model.signals.library = NewsLibrary {
        outlets: vec![Outlet {
            id: "city-bulletin".into(),
            name: "City Bulletin".into(),
            origin: "https://example.invalid".into(),
            area: NewsCoverageArea {
                country_code: "KE".into(),
                city: Some("Nairobi".into()),
                lat_e5: Some(-129_210),
                lon_e5: Some(3_682_190),
                radius_km: None,
                geo_origin: NewsGeoOrigin::SourceDeclared,
            },
            last_refresh_ms: None,
        }],
        items: Vec::new(),
    };
    model
}

#[test]
fn world_desk_ui_matrix_scales_high_contrast_and_compact_desktop() {
    let mut model = populated_world_desk_model();
    assert_eq!(model.camera.surface, Surface::Schematic);

    for size in [egui::vec2(1280., 820.), egui::vec2(900., 600.)] {
        for scale in [1.0_f32, 1.5, 2.0] {
            for mode in [
                ThemeMode::Light,
                ThemeMode::Dark,
                ThemeMode::HighContrastLight,
                ThemeMode::HighContrastDark,
            ] {
                model.theme_mode = mode;
                for surface in [Surface::Schematic, Surface::Land, Surface::Shaded] {
                    model.camera.surface = surface;
                    let ctx = egui::Context::default();
                    ctx.set_pixels_per_point(scale);
                    let mut out = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ui| {
                            render_ui(&mut model, ui);
                        },
                    );
                    assert!(
                        out.shapes.len() > 20,
                        "empty render for {mode:?} {surface:?} scale={scale} size={size:?}"
                    );
                    out.textures_delta.clear();
                }
            }
        }
    }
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
            "32-pins {surface:?}: {cold} us cold, {} us median, {} us p95",
            times[49], times[94]
        );
    }
}

#[test]
#[ignore = "offline CPU catalog-size measurement, run explicitly with --nocapture"]
fn measure_world_desk_catalog_512() {
    let stations = catalog_pins(512);
    for flat_map in [false, true] {
        for scale in [1.0_f32, 2.0] {
            for surface in [Surface::Schematic, Surface::Land, Surface::Shaded] {
                let ctx = egui::Context::default();
                ctx.set_pixels_per_point(scale);
                let mut camera = GlobeCamera {
                    flat_map,
                    surface,
                    ..GlobeCamera::default()
                };
                camera.focus(12.0, 25.0);
                let mut times = Vec::new();
                for _ in 0..101 {
                    let start = std::time::Instant::now();
                    let raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(720., 540.),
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
                let stats = cache_stats(&ctx).unwrap_or_default();
                println!(
                    "512-pins flat={flat_map} scale={scale:.1} {surface:?}: {cold} us cold, {} us median, {} us p95, builds={}, hits={}, mesh_bytes={}",
                    times[49], times[94], stats.mesh_builds, stats.cache_hits, stats.mesh_bytes
                );
            }
        }
    }
}
