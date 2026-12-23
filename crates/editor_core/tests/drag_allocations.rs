//! A step of a drag that only moves, turns or scales brushes, groups or patches works in the buffers they
//! already have. This binary counts allocations, so its tests take turns.

#![allow(missing_docs)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use editor_core::document::Document;
use editor_core::world::WorldBounds;
use geometry_math::vec::Vec3d;
use map_model::node;

struct Counting;

static CALLS: AtomicU64 = AtomicU64::new(0);

// SAFETY: every call goes to `System` with its arguments unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        CALLS.fetch_add(1, Relaxed);
        // SAFETY: the caller upholds `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` through this allocator with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        CALLS.fetch_add(1, Relaxed);
        // SAFETY: `ptr` came from `System` through this allocator with this layout.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const BRUSHES: usize = 40;

static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What a test map has beside its brushes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum With {
    Nothing,
    /// The last eight brushes in four doors, and point entities.
    Entities,
    /// The last eight brushes in two linked groups of two and a group of four, and patches.
    GroupsAndPatches,
}

fn document(with: With) -> Document {
    let entities = with == With::Entities;
    let groups = with == With::GroupsAndPatches;
    let mut text =
        String::from("// Game: Generic\n// Format: Valve\n{\n\"classname\" \"worldspawn\"\n");
    for i in 0..BRUSHES {
        if entities && i >= BRUSHES - 8 && i % 2 == 0 {
            text += "}\n{\n\"classname\" \"func_door\"\n\"angle\" \"90\"\n";
        }
        if groups && [BRUSHES - 8, BRUSHES - 6, BRUSHES - 4].contains(&i) {
            if i == BRUSHES - 8 {
                for x in [0, 128] {
                    text += &format!(
                        "{{\npatchDef2\n{{\nwall\n( 3 3 0 0 0 )\n(\n\
                         ( ( {x} 0 64 0 0 ) ( {x} 32 80 0 1 ) ( {x} 64 64 0 2 ) )\n\
                         ( ( {} 0 64 1 0 ) ( {} 32 80 1 1 ) ( {} 64 64 1 2 ) )\n\
                         ( ( {} 0 64 2 0 ) ( {} 32 80 2 1 ) ( {} 64 64 2 2 ) )\n)\n}}\n}}\n",
                        x + 32,
                        x + 32,
                        x + 32,
                        x + 64,
                        x + 64,
                        x + 64
                    );
                }
            }
            text += &format!(
                "}}\n{{\n\"classname\" \"func_group\"\n\"_tb_type\" \"_tb_group\"\n\
                 \"_tb_name\" \"group\"\n\"_tb_id\" \"{i}\"\n"
            );
            if i < BRUSHES - 4 {
                let along = (i + 8 - BRUSHES) * 96;
                text += &format!(
                    "\"_tb_linked_group_id\" \"pair\"\n\
                     \"_tb_transformation\" \"1 0 0 {along} 0 1 0 0 0 0 1 0 0 0 0 1\"\n"
                );
            }
        }
        let (x, y) = ((i % 8 * 96) as i32, (i / 8 * 96) as i32);
        let (a, b, c) = (x + 64, y + 48, 32);
        text += &format!(
            "{{\n\
             ( {x} {y} 0 ) ( {x} {b} 0 ) ( {x} {y} {c} ) wall [ 0 -1 0 3 ] [ 0 0 -1 5 ] 0 1 1\n\
             ( {x} {y} 0 ) ( {x} {y} {c} ) ( {a} {y} 0 ) wall [ 1 0 0 3 ] [ 0 0 -1 5 ] 0 1 1\n\
             ( {x} {y} 0 ) ( {a} {y} 0 ) ( {x} {b} 0 ) floor [ -1 0 0 3 ] [ 0 -1 0 5 ] 0 1 1\n\
             ( {a} {b} {c} ) ( {a} {y} {c} ) ( {x} {b} {c} ) floor [ 1 0 0 3 ] [ 0 -1 0 5 ] 0 1 1\n\
             ( {a} {b} {c} ) ( {x} {b} {c} ) ( {a} {b} 0 ) wall [ -1 0 0 3 ] [ 0 0 -1 5 ] 0 1 1\n\
             ( {a} {b} {c} ) ( {a} {b} 0 ) ( {a} {y} {c} ) wall [ 0 1 0 3 ] [ 0 0 -1 5 ] 0 1 1\n\
             }}\n"
        );
    }
    text += "}\n";
    if entities {
        for i in 0..6 {
            let class = ["light", "info_player_start"][i % 2];
            text += &format!(
                "{{\n\"classname\" \"{class}\"\n\"origin\" \"{} 24.5 40\"\n\"angle\" \"45\"\n}}\n",
                i * 32
            );
        }
    }
    let path = std::env::temp_dir().join(format!("heron-drag-{}-{with:?}.map", std::process::id()));
    std::fs::write(&path, text).unwrap();
    let mut document = Document::open(&path, WorldBounds::new(8192.0)).unwrap();
    std::fs::remove_file(&path).unwrap();
    document.select_all();
    assert_eq!(document.selectable_brushes().len(), BRUSHES);
    let expected = if groups { (3, 2) } else { (0, 0) };
    let patches = node::patches_by_layer(document.tree_world()).len();
    assert_eq!((document.groups().len(), patches), expected);
    document
}

fn faces(document: &Document) -> Vec<Vec<map_model::brush_face::BrushFace>> {
    let brushes = document.selectable_brushes().into_iter();
    brushes.map(|(_, brush)| brush.faces().to_vec()).collect()
}

fn corners(document: &Document) -> Vec<Vec<Vec3d>> {
    let brushes = document.selectable_brushes().into_iter();
    brushes
        .map(|(_, b)| b.geometry().vertices().iter().map(|v| v.position).collect())
        .collect()
}

/// The map as it would be saved, without the ids every opening draws anew.
fn text(document: &Document) -> String {
    let text = document.to_map_text();
    let lines = text.lines().filter(|l| !l.starts_with("// heron_brush id"));
    lines.collect::<Vec<_>>().join("\n")
}

type Step = fn(&mut Document, f64) -> bool;

const STEPS: [(&str, bool, Step); 4] = [
    ("move by the difference", false, |d, _| {
        d.translate_selection(Vec3d::new(8.0, 0.0, 0.0))
    }),
    ("move from the start", true, |d, n| {
        d.translate_selection(Vec3d::new(8.0 * n, 4.0, 0.0))
    }),
    ("turn", true, |d, n| {
        let centre = Vec3d::new(384.0, 240.0, 16.0);
        d.rotate_selection_about(centre, Vec3d::new(0.0, 0.0, 1.0), 1.5 * n)
    }),
    ("scale", true, |d, n| {
        let mut scale = geometry_math::mat::Mat4x4d::identity();
        scale.v[0].v[0] = 1.0 + n / 16.0;
        d.transform_selection(&scale)
    }),
];

#[test]
fn later_steps_of_a_brush_drag_allocate_nothing() {
    let _turn = ONE_AT_A_TIME.lock().unwrap();
    let kinds = [With::Nothing, With::GroupsAndPatches];
    for (with, (name, from_the_start, step)) in
        kinds.into_iter().flat_map(|with| STEPS.map(|s| (with, s)))
    {
        let mut dragged = document(with);
        let original = (faces(&dragged), corners(&dragged));
        dragged.begin_transaction();
        let mut counted = 0;
        for n in 1..=12 {
            let before = CALLS.load(Relaxed);
            if from_the_start {
                dragged.rollback_transaction();
            }
            assert!(step(&mut dragged, f64::from(n)), "{name}");
            // The first steps copy the brushes away from the undo state and grow the lists.
            if n > 9 {
                counted += CALLS.load(Relaxed) - before;
            }
        }
        assert_eq!(counted, 0, "{name}, {with:?}");
        assert!(dragged.commit_transaction());

        // The general way, outside a transaction, gives the same brushes.
        let mut direct = document(with);
        if from_the_start {
            assert!(step(&mut direct, 12.0));
        } else {
            (0..12).for_each(|_| assert!(step(&mut direct, 0.0)));
        }
        assert_eq!(faces(&dragged), faces(&direct), "{name}");
        assert_eq!(corners(&dragged), corners(&direct), "{name}");
        let moved = (faces(&dragged), corners(&dragged));
        assert_ne!(moved, original);

        dragged.undo().unwrap();
        assert_eq!((faces(&dragged), corners(&dragged)), original, "{name}");
        dragged.redo().unwrap();
        assert_eq!((faces(&dragged), corners(&dragged)), moved, "{name}");

        // A cancelled drag, and one that comes back to where it began.
        dragged.begin_transaction();
        assert!(step(&mut dragged, 3.0));
        dragged.cancel_transaction();
        assert_eq!((faces(&dragged), corners(&dragged)), moved, "{name}");
        dragged.begin_transaction();
        assert!(step(&mut dragged, 3.0));
        dragged.rollback_transaction();
        assert!(!dragged.commit_transaction(), "{name}");
        assert_eq!((faces(&dragged), corners(&dragged)), moved, "{name}");
    }
}

#[test]
fn a_drag_of_anything_matches_one_edit() {
    let _turn = ONE_AT_A_TIME.lock().unwrap();
    let kinds = [With::Entities, With::GroupsAndPatches];
    for (with, (name, from_the_start, step)) in
        kinds.into_iter().flat_map(|with| STEPS.map(|s| (with, s)))
    {
        let mut dragged = document(with);
        let original = text(&dragged);
        dragged.begin_transaction();
        for n in 1..=5 {
            if from_the_start {
                dragged.rollback_transaction();
                assert_eq!(text(&dragged), original, "{name}, step {n}");
            }
            assert!(step(&mut dragged, f64::from(n)), "{name}");
        }
        assert!(dragged.commit_transaction());

        let mut direct = document(with);
        if from_the_start {
            assert!(step(&mut direct, 5.0));
        } else {
            (0..5).for_each(|_| assert!(step(&mut direct, 0.0)));
        }
        let moved = text(&dragged);
        assert_eq!(moved, text(&direct), "{name}");
        assert_ne!(moved, original, "{name}");
        dragged.undo().unwrap();
        assert_eq!(text(&dragged), original, "{name}");
        dragged.redo().unwrap();
        assert_eq!(text(&dragged), moved, "{name}");
    }
}
