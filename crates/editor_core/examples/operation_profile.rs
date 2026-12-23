//! Editor workload for external profilers, on one thread unless a third argument asks
//! for more. Run from the workspace root. See docs/performance.md for inputs and how to check allocation budgets.
use editor_core::{
    document::Document,
    render_scene::{Pose, SceneTracker},
    view_filters::ViewFilters,
    world::WorldBounds,
};
use geometry_math::{ray::Ray3d, vec::Vec3d};
use scene_export::{
    builder::{self, LevelOptions, MeshFormat},
    geometry::{self, SolidOptions, TextureSizes},
    indexmap::IndexMap,
    settings::Settings,
    writer::gltf,
};
use std::{hint::black_box, time::Instant};

const MAP: &str = "demos/lantern_lane/lantern_lane.map";

#[inline(never)]
fn measured<F: FnMut() -> usize>(f: &mut F) -> usize {
    black_box(f())
}

fn run(name: &str, n: usize, mut f: impl FnMut() -> usize) {
    let expected = f();
    assert!(expected > 0, "empty workload: {name}");
    let mut samples = Vec::with_capacity(n);
    let mark = std::env::var_os("HERON_PROFILE_ALLOCATIONS").is_some();
    // Distinct sizes delimit this region in Heaptrack's allocation stream.
    // The analysis rejects missing or duplicate markers.
    if mark {
        drop(black_box(Vec::<u8>::with_capacity(390017)));
    }
    for _ in 0..n {
        let start = Instant::now();
        let actual = measured(&mut f);
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(actual, expected, "unstable output: {name}");
        samples.push(elapsed);
    }
    if mark {
        drop(black_box(Vec::<u8>::with_capacity(390019)));
    }
    println!(
        "{}",
        serde_json::json!({"case":name,"result":expected,"samples_ns":samples})
    );
}

fn open() -> Document {
    let doc = Document::open(MAP, WorldBounds::default()).unwrap();
    assert_eq!(doc.brush_count(), 2860);
    doc
}

#[derive(Default)]
struct Sink(usize);
impl editor_core::render_scene::SceneSink for Sink {
    fn set_materials(&mut self, _: &[map_model::material::Material]) {}
    fn clear(&mut self) {}
    fn remove(&mut self, _: editor_core::render_scene::ObjectKey) {}
    fn upsert(
        &mut self,
        _: editor_core::render_scene::ObjectKey,
        t: &[render::Triangle],
        _: editor_core::render_scene::ObjectState,
    ) {
        self.0 += t.len()
    }
    fn set_state(
        &mut self,
        _: editor_core::render_scene::ObjectKey,
        _: editor_core::render_scene::ObjectState,
    ) {
    }
}
fn main() {
    let name = std::env::args()
        .nth(1)
        .expect("case: parse/open/write/preview/pick/move/level/glb");
    let n: usize = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "1".into())
        .parse()
        .expect("number of repetitions");
    assert!((1..=1000000).contains(&n));
    let threads: usize = std::env::args()
        .nth(3)
        .unwrap_or_else(|| "1".into())
        .parse()
        .expect("number of threads");
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .use_current_thread()
        .build_global()
        .unwrap();
    let filters = ViewFilters::default();
    match name.as_str() {
        "parse" => {
            let src = std::fs::read_to_string(MAP).unwrap();
            run(&name, n, || {
                let map = map_model::io::map_reader::read_map(black_box(&src), None).unwrap();
                let count: usize = black_box(&map)
                    .entities
                    .iter()
                    .map(|e| e.brushes.len())
                    .sum();
                assert_eq!(count, 2860);
                count
            })
        }
        "open" => run(&name, n, || {
            let d = open();
            black_box(&d);
            2860
        }),
        "write" => {
            let d = open();
            let text = d.to_map_text();
            run(&name, n, || black_box(d.to_map_text()).len());
            assert_eq!(d.to_map_text(), text);
        }
        "preview" => {
            let mut d = open();
            run(&name, n, || {
                d.mark_changed();
                black_box(d.preview_mesh(&filters)).triangles.len()
            })
        }
        "pick" => {
            let d = open();
            let rays: Vec<_> = (0..256)
                .map(|i| {
                    Ray3d::new(
                        Vec3d::new(
                            -1196.5 + 128. * (i % 16) as f64,
                            -816.5 + 96. * (i / 16) as f64,
                            2048.,
                        ),
                        Vec3d::new(0., 0., -1.),
                    )
                })
                .collect();
            run(&name, n, || {
                rays.iter()
                    .filter(|r| black_box(d.pick(black_box(r))).is_some())
                    .count()
            })
        }
        "move" => {
            let mut d = open();
            let original = d.to_map_text();
            let ids: Vec<_> = d
                .selectable_brushes()
                .iter()
                .take(100)
                .map(|x| x.0)
                .collect();
            for id in ids {
                d.toggle_selected(id);
            }
            assert_eq!(d.selection_count(), 100);
            let mut tracker = SceneTracker::new();
            let mut sink = Sink::default();
            tracker.sync(&d, &filters, None, Pose::Rest, &mut sink);
            run(&name, n, || {
                sink.0 = 0;
                assert!(d.translate_selection(Vec3d::new(8., 0., 0.)));
                tracker.sync(&d, &filters, None, Pose::Rest, &mut sink);
                d.undo().expect("restore");
                tracker.sync(&d, &filters, None, Pose::Rest, &mut sink);
                assert_eq!(d.selection_count(), 100);
                sink.0
            });
            assert_eq!(d.to_map_text(), original);
        }
        "level" | "glb" => {
            let text = std::fs::read_to_string("assets/dragon.map").unwrap();
            let map = scene_export::map::parse(&text, "dragon").unwrap();
            let settings = Settings::default();
            if name == "level" {
                let options = LevelOptions {
                    name: "dragon".into(),
                    mesh_dir: "dragon".into(),
                    collision: true,
                    inline_collision: true,
                    mesh_collision: true,
                    convex_collision: false,
                    mesh_format: MeshFormat::Glb,
                };
                let classes = IndexMap::new();
                run(&name, n, || {
                    let out = builder::build_level(black_box(&map), &classes, &settings, &options);
                    black_box(&out).meshes.iter().map(|m| m.bytes.len()).sum()
                })
            } else {
                let sizes = TextureSizes::new(64.);
                let meshes: Vec<_> = map
                    .entities
                    .iter()
                    .map(|e| {
                        geometry::build_solid(e, &settings, SolidOptions::default(), &sizes).mesh
                    })
                    .filter(|m| !m.is_empty())
                    .collect();
                let collision = gltf::Collision::default();
                run(&name, n, || {
                    meshes
                        .iter()
                        .map(|mesh| {
                            let out = gltf::write(
                                black_box(mesh),
                                &collision,
                                "dragon",
                                gltf::GltfOptions::default(),
                            )
                            .unwrap();
                            black_box(out).bytes.len()
                        })
                        .sum()
                })
            }
        }
        _ => panic!("unknown operation"),
    }
}
