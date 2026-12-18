//! Whether a patch survives being read, held in the node tree and written back.

use geometry_math::bbox::Bbox3d;
use map_model::io::map_reader::read_map;
use map_model::io::map_writer::write_map;
use map_model::map_format::MapFormat;
use map_model::node::{build_tree, flatten_tree};

const WITH_A_PATCH: &str = r#"
{
"classname" "worldspawn"
{
patchDef2
{
common/caulk
( 3 3 0 0 0 )
(
( ( -64 -64 0 0 0 ) ( -64 0 32 0 0.5 ) ( -64 64 0 0 1 ) )
( ( 0 -64 32 0.5 0 ) ( 0 0 64 0.5 0.5 ) ( 0 64 32 0.5 1 ) )
( ( 64 -64 0 1 0 ) ( 64 0 32 1 0.5 ) ( 64 64 0 1 1 ) )
)
}
}
}
"#;

#[test]
fn a_patch_is_read_from_the_file() {
    let map = read_map(WITH_A_PATCH, None).expect("it reads");
    assert_eq!(map.entities.len(), 1);
    assert_eq!(map.entities[0].patches.len(), 1);
    assert_eq!(map.entities[0].patches[0].control_points.len(), 9);
}

#[test]
fn a_patch_survives_the_node_tree() {
    let map = read_map(WITH_A_PATCH, None).expect("it reads");
    let world_bounds = Bbox3d::from_scalars(-16384.0, 16384.0);
    let tree = build_tree(&map, &world_bounds);

    let flattened = flatten_tree(&tree.world, MapFormat::Valve, None);
    let patches: usize = flattened
        .entities
        .iter()
        .map(|entity| entity.patches.len())
        .sum();
    assert_eq!(patches, 1, "the patch was lost between reading and writing");
}

#[test]
fn a_patch_is_written_back() {
    let map = read_map(WITH_A_PATCH, None).expect("it reads");
    let world_bounds = Bbox3d::from_scalars(-16384.0, 16384.0);
    let tree = build_tree(&map, &world_bounds);
    let flattened = flatten_tree(&tree.world, MapFormat::Valve, None);

    let written = write_map(&flattened);
    assert!(
        written.contains("patchDef2"),
        "the patch is not in the output"
    );
    assert!(written.contains("common/caulk"));
}

#[test]
fn material_spelling_on_brushes_and_patches_survives_two_tree_saves() {
    use map_model::io::map_reader::Brush;
    let bounds = Bbox3d::from_scalars(-16384., 16384.);
    for name in [
        "0012",
        "+01",
        "1e3",
        "-0",
        "012345678901234567890",
        "stone",
        "water/foam",
        "/wet",
        "water//foam",
        "/*caulk",
        "water/*foam*/",
        "raw stone\\",
        "quoted \"wall\"\\",
        "žluť//pěna",
        "room [blue]",
        "",
    ] {
        let mut map = read_map(WITH_A_PATCH, None).unwrap();
        let cube =
            map_model::shapes::create_cuboid(&bounds, &Bbox3d::from_scalars(-32., 32.), name)
                .unwrap();
        map.entities[0].brushes.push(Brush {
            faces: cube.faces().to_vec(),
            ..Default::default()
        });
        map.entities[0].patches[0].material_name = name.into();
        for _ in 0..2 {
            let tree = map_model::node::build_tree_owned(map, &bounds);
            let source = write_map(&flatten_tree(&tree.world, MapFormat::LOSSLESS, None));
            map = read_map(&source, None).unwrap_or_else(|e| panic!("{name:?}: {e}\n{source}"));
            let entity = &map.entities[0];
            assert_eq!(entity.patches[0].material_name, name);
            assert_eq!(entity.brushes[0].faces.len(), 6);
            for face in &entity.brushes[0].faces {
                assert_eq!(face.material_name, name);
            }
        }
    }
}

#[test]
fn bare_numeric_materials_retain_their_spelling() {
    for name in ["0012", "+01", "1e3", "012345678901234567890"] {
        let source = WITH_A_PATCH.replace("common/caulk", name);
        let map = read_map(&source, None).unwrap();
        assert_eq!(map.entities[0].patches[0].material_name, name);
        assert!(write_map(&map).contains(&format!("\"{name}\"")));
        let face = format!("{{ {{ ( 0 0 0 ) ( 0 1 0 ) ( 0 0 1 ) {name} 0 0 0 1 1 }} }}");
        let map = read_map(&face, None).unwrap();
        assert_eq!(map.entities[0].brushes[0].faces[0].material_name, name);
    }
}

fn explicit_patch() -> map_model::io::map_reader::MapFile {
    let source = WITH_A_PATCH
        .replace("patchDef2", "patchDef3")
        .replace("3 3 0 0 0", "3 3 4 6 1 2 3");
    read_map(&source, None).unwrap()
}

#[test]
fn explicit_steps_and_parameters_survive_edits_and_both_lossless_writers() {
    use map_model::io::map_writer::{write_doom3_map, write_quake3_map};
    use map_model::patch_edit::{add_columns, add_rows, remove_columns, remove_rows};
    let mut map = explicit_patch();
    let patch = &map.entities[0].patches[0];
    assert_eq!(patch.subdivisions, Some([4, 6]));
    assert_eq!(patch.parameters, [1., 2., 3.]);
    let wide = add_columns(patch).unwrap();
    let big = add_rows(&wide).unwrap();
    let small = remove_rows(&remove_columns(&big).unwrap()).unwrap();
    assert_eq!(small.subdivisions, patch.subdivisions);
    assert_eq!(small.parameters, patch.parameters);
    map.entities[0].patches[0] = small;
    let bounds = Bbox3d::from_scalars(-16384., 16384.);
    let tree = build_tree(&map, &bounds);
    let flattened = flatten_tree(&tree.world, MapFormat::LOSSLESS, None);
    for text in [
        write_map(&flattened),
        write_doom3_map(&flattened, &mut |_| None).unwrap(),
    ] {
        assert!(text.contains("patchDef3"));
        assert!(text.contains("( 3 3 4 6 1 2 3 )"));
        let loaded = read_map(&text, None).unwrap();
        let read = &loaded.entities[0].patches[0];
        assert_eq!(read, &map.entities[0].patches[0]);
        assert_eq!(map_model::patch_mesh::tessellate(read, 6).len(), 48);
    }
    let error = write_quake3_map(&flattened, &mut |_| None).unwrap_err();
    assert!(error.contains("4 × 6"));
}

#[test]
fn flags_on_patchdef2_survive_and_explicit_zero_steps_remain_explicit() {
    let source = WITH_A_PATCH.replace("3 3 0 0 0", "3 3 4294967295 -2 0.5");
    let map = read_map(&source, None).unwrap();
    let original = &map.entities[0].patches[0];
    assert_eq!(original.parameters, [4294967295., -2., 0.5]);
    assert_eq!(original.subdivisions, None);
    let saved = map_model::io::map_writer::write_quake3_map(&map, &mut |_| None).unwrap();
    assert_eq!(
        &read_map(&saved, None).unwrap().entities[0].patches[0],
        original
    );
    let mut changed = original.clone();
    changed.id = Some(999);
    changed.line += 1;
    assert_eq!(&changed, original);
    changed.parameters[2] += 1.;
    assert_ne!(&changed, original);
    changed.parameters = original.parameters;
    changed.subdivisions = Some([0, 0]);
    assert_ne!(&changed, original);
    let mut map = map.clone();
    map.entities[0].patches[0] = changed.clone();
    assert_eq!(
        read_map(&write_map(&map), None).unwrap().entities[0].patches[0],
        changed
    );
}

#[cfg(feature = "serde")]
#[test]
fn older_wire_patches_without_parameters_still_load() {
    use map_model::io::map_reader::Patch;
    let map = explicit_patch();
    let patch = &map.entities[0].patches[0];
    let mut value = serde_json::to_value(patch).unwrap();
    assert_eq!(
        &serde_json::from_value::<Patch>(value.clone()).unwrap(),
        patch
    );
    let fields = value.as_object_mut().unwrap();
    fields.remove("subdivisions");
    fields.remove("parameters");
    let legacy: Patch = serde_json::from_value(value).unwrap();
    assert_eq!(legacy.subdivisions, None);
    assert_eq!(legacy.parameters, [0.; 3]);
}
