//! Check the geometry of the generated Godot fixture.

use geometry_math::bbox::Bbox3d;
use map_model::{io::map_reader::read_map, node};

#[test]
fn the_curves_demo_retains_the_dome_cap() {
    let source = include_str!("../../../examples/engine-checks/godot/maps/curves.map");
    let file = read_map(source, None).unwrap();
    let tree = node::build_tree_owned(file, &Bbox3d::from_scalars(-16384., 16384.));
    assert!(tree.warnings.is_empty(), "{:?}", tree.warnings);
    // Room, two towers, arch, five dome rings and the closing prism.
    assert_eq!(
        node::brushes(&tree.world).len(),
        6 + 2 * 16 + 12 + 5 * 16 + 1
    );
}
