//! Repeatable CPU samples on a real map. See scripts/bench-interactions.py.
use super::*;
use crate::{
    camera2d::{Camera2d, ViewPlane},
    view_filters::ViewFilters,
};
use std::{hint::black_box, time::Instant};

fn measure<T>(name: &str, n: usize, mut run: impl FnMut(usize) -> T) {
    let mut samples = Vec::with_capacity(n);
    for i in 0..n {
        let start = Instant::now();
        let value = black_box(run(i));
        samples.push(start.elapsed().as_nanos());
        drop(value);
    }
    samples.sort_unstable();
    eprintln!(
        "HERON {name} {} {}",
        samples[n / 2],
        samples[(n * 95).div_ceil(100) - 1]
    );
}

#[test]
#[ignore = "read-only interaction benchmark using HERON_PROFILE_MAP"]
fn bench_interactions() {
    let path = std::path::PathBuf::from(std::env::var_os("HERON_PROFILE_MAP").unwrap());
    let open = || Document::open(&path, Default::default()).unwrap();
    let mut doc = open();
    let bounds = doc.bounds().unwrap();
    let ids: Vec<_> = doc.selectable_brushes().iter().map(|(id, _)| *id).collect();
    assert!(ids.len() > 1);
    let rays: Vec<_> = (0..64)
        .map(|i| {
            let p = doc
                .brush(ids[i * (ids.len() - 1) / 63])
                .unwrap()
                .bounds()
                .center();
            Ray3d::new(
                Vec3d::new(p.x(), p.y(), bounds.max.z() + 64.0),
                Vec3d::new(0.0, 0.0, -1.0),
            )
        })
        .collect();
    measure("pick_first", 1, |_| doc.pick(&rays[0]));
    measure("pick", 128, |i| doc.pick(&rays[i % 64]));
    measure("pick_flat", 128, |i| doc.pick_flat(&rays[i % 64]));
    let viewport = (1200.0, 800.0);
    {
        let edges = doc.edges();
        for (name, zoom) in [("pan", 1.0), ("zoom", 8.0)] {
            let mut camera = Camera2d::new(ViewPlane::Top, 8192.0);
            camera.frame(&bounds, viewport);
            camera.zoom *= zoom;
            measure(name, 24, |i| {
                camera.position[0] += 4.0;
                camera.zoom *= if i % 2 == 0 { 1.01 } else { 1.0 / 1.01 };
                crate::view2d::projected_segments(camera, &edges, viewport, 1.0)
                    .map(black_box)
                    .count()
            });
        }
    }
    doc.select_nodes(&ids[..ids.len().min(128)]).unwrap();
    assert!(doc.translate_selection(Vec3d::new(1.0, 0.0, 0.0)));
    measure("undo_redo", 10, |_| {
        doc.undo().unwrap();
        doc.redo().unwrap();
    });
    measure("materials", 24, |_| doc.materials_in_use());
    measure("open", 3, |_| open());
    measure("snapshot_ui", 4, |_| doc.recovery_snapshot(&path));
    measure("recovery", 4, |_| doc.recovery_text(&path));
    let mut filters = ViewFilters {
        animation_frame: Some(30),
        animation_fps: 30,
        onion_frames: 2,
        onion_step: 5,
        ..Default::default()
    };
    let mut animated = open();
    let id = animated.selectable_brushes()[0].0;
    animated.select_only(id);
    if let Some(entity) = animated.create_brush_entity("func_animate") {
        animated.set_entity_property(entity, "animation_keys", "0 0 0 0 0 0 0; 2 128 96 64 0 0 0");
        animated.select_only(id);
    }
    {
        let warm = animated.animation_wireframe(&filters);
        assert!(warm
            .ghosts
            .iter()
            .any(|(past, _, edges)| *past && !edges.is_empty()));
        assert!(warm
            .ghosts
            .iter()
            .any(|(past, _, edges)| !past && !edges.is_empty()));
        eprintln!("COUNTER onion_ghosts {}", warm.ghosts.len());
    }
    measure("onion", 24, |i| {
        filters.animation_frame = Some(20 + i as u32);
        let frame = animated.animation_wireframe(&filters);
        black_box((frame.plain.len(), frame.ghosts.len()))
    });
    measure("idle_cached", 128, |_| {
        black_box(animated.animation_wireframe(&filters));
        black_box(animated.edges());
    });
}

/// Sample retained process memory after each document is dropped. RSS includes
/// allocator caches. A trend is a signal to investigate, not proof of a leak.
#[test]
#[ignore = "set HERON_PROFILE_MAP and HERON_BENCH_CYCLES"]
fn bench_document_lifetime() {
    let path = std::env::var_os("HERON_PROFILE_MAP").unwrap();
    let cycles: usize = std::env::var("HERON_BENCH_CYCLES")
        .unwrap()
        .parse()
        .unwrap();
    assert!(cycles > 0);
    let phase = std::env::var("HERON_PROFILE_PHASE").unwrap_or_else(|_| "all".into());
    assert!(matches!(
        phase.as_str(),
        "open" | "edit" | "preview" | "all"
    ));
    let mut count = None;
    let mut samples = Vec::new();
    for i in 1..=cycles {
        let start = Instant::now();
        {
            let mut doc = Document::open(&path, Default::default()).unwrap();
            let ids: Vec<_> = doc
                .selectable_brushes()
                .iter()
                .take(64)
                .map(|(id, _)| *id)
                .collect();
            assert_eq!(*count.get_or_insert(doc.brush_count()), doc.brush_count());
            if matches!(phase.as_str(), "all" | "edit") {
                doc.select_nodes(&ids).unwrap();
                let before = doc.to_map_text();
                for _ in 0..4 {
                    assert!(doc.translate_selection(Vec3d::new(1.0, 0.0, 0.0)));
                }
                for _ in 0..4 {
                    doc.undo().unwrap();
                }
                assert_eq!(doc.to_map_text(), before);
                for _ in 0..4 {
                    doc.redo().unwrap();
                }
            }
            if matches!(phase.as_str(), "all" | "preview") {
                black_box(doc.edges());
                black_box(doc.preview_mesh(&ViewFilters::default()));
                if i == 1 {
                    doc.with_preview_surfaces(&ViewFilters::default(), None, |cache| {
                        let mut allocated = 0;
                        let mut triangles = 0;
                        for &id in cache.order() {
                            let surface = cache.get(id).unwrap();
                            let (len, capacity) = surface.len_and_capacity();
                            allocated += capacity;
                            triangles += len;
                        }
                        eprintln!("COUNTER triangle_slots {allocated}");
                        eprintln!("COUNTER drawn_triangles {triangles}");
                    });
                }
                black_box(doc.materials_in_use());
                let center = doc.bounds().unwrap().center();
                for _ in 0..12 {
                    black_box(doc.pick(&Ray3d::new(center, Vec3d::new(0., 0., -1.))));
                }
            }
        }
        samples.push(start.elapsed().as_nanos());
        #[cfg(unix)]
        if let Ok(result) = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
        {
            if let Ok(kib) = String::from_utf8_lossy(&result.stdout)
                .trim()
                .parse::<usize>()
            {
                eprintln!("COUNTER rss_kib_{i} {kib}");
            }
        }
    }
    samples.sort_unstable();
    eprintln!(
        "HERON lifetime {} {}",
        samples[cycles / 2],
        samples[(cycles * 95).div_ceil(100) - 1]
    );
}
