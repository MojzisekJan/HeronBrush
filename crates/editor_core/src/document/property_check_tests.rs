//! Regression tests for property propagation through editing and previews.
use super::*;

struct Fixture {
    root: super::tests::FixtureFolder,
    previous: crate::preferences::Preferences,
}
impl Fixture {
    fn new(game: &str) -> Self {
        // A timestamp can coincide across parallel tests. Reserve a private
        // directory before another fixture can create or delete its models.
        let root = super::tests::FixtureFolder::new("property-check");
        let previous = crate::preferences::pref(Clone::clone);
        crate::preferences::edit(|p| {
            p.game = game.into();
            p.game_path = root.to_string_lossy().into_owned();
            p.game_mods.clear();
        });
        Self { root, previous }
    }
    fn obj(&self, name: &str, x: f64) -> PathBuf {
        let p = self.root.join(name);
        std::fs::write(
            &p,
            format!("v 0 0 0\nv {x} 0 0\nv 0 3 0\nvn 0 0 1\nf 1//1 2//1 3//1\n"),
        )
        .unwrap();
        p
    }
    fn document(&self, definition: &str) -> Document {
        let p = self.root.join("check.fgd");
        std::fs::write(&p, definition).unwrap();
        let mut d = Document::new(Default::default());
        d.load_definitions(&p).unwrap();
        d
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        crate::preferences::edit(|p| *p = self.previous.clone());
    }
}
// Every OBJ fixture above has exactly one triangle. An empty preview or
// a missing vertex must fail before zip can silently skip the comparison.
fn points(d: &Document) -> [Vec3d; 3] {
    let triangles = d.triangles(&Default::default());
    assert_eq!(triangles.len(), 1);
    triangles[0].positions
}
fn close(actual: Vec3d, expected: Vec3d) {
    assert!(
        vec::length(actual - expected) < 1e-8,
        "actual {actual:?}, expected {expected:?}"
    );
}

#[test]
fn check_dynamic_model_path_changes_geometry() {
    let f = Fixture::new("Generic");
    f.obj("a.obj", 2.);
    f.obj("b.obj", 8.);
    let mut d =
        f.document(r#"@PointClass model({{ spawnflags & 1 -> "b.obj", "a.obj" }}) = prop []"#);
    let id = d.create_point_entity("prop", Vec3d::zero());
    assert!(points(&d).contains(&Vec3d::new(2., 0., 0.)));
    d.set_entity_property_on(&[id], "spawnflags", "1");
    let entity = d.selected_entity().unwrap().1;
    assert_eq!(
        d.definitions
            .as_ref()
            .unwrap()
            .find("prop")
            .unwrap()
            .model
            .as_ref()
            .unwrap()
            .resolve(&entity.properties)
            .unwrap()
            .path,
        PathBuf::from("b.obj")
    );
    assert!(
        points(&d).contains(&Vec3d::new(8., 0., 0.)),
        "model path resolves to b.obj but geometry stayed at a.obj"
    );
}

#[test]
fn check_model_path_without_default_draws_model() {
    let f = Fixture::new("Generic");
    f.obj("a.obj", 2.);
    let mut d = f.document(r#"@PointClass model({ "path": model }) = prop []"#);
    let id = d.create_point_entity("prop", Vec3d::zero());
    d.set_entity_property_on(&[id], "model", "a.obj");
    assert_eq!(
        d.triangles(&Default::default()).len(),
        1,
        "model entity remains a fallback box"
    );
}

#[test]
fn check_quake_three_modelscale_reaches_preview() {
    let f = Fixture::new("Quake 3");
    f.obj("a.obj", 2.);
    let mut d = f.document(r#"@PointClass model("a.obj") = prop []"#);
    let id = d.create_point_entity("prop", Vec3d::zero());
    assert!(points(&d).contains(&Vec3d::new(2., 0., 0.)));
    d.set_entity_property_on(&[id], "modelscale", "4");
    assert!(
        points(&d).contains(&Vec3d::new(8., 0., 0.)),
        "modelscale=4 did not scale the preview"
    );
}

#[test]
fn check_imported_model_rotates_in_the_requested_direction() {
    let f = Fixture::new("Generic");
    let path = f.obj("a.obj", 2.);
    let mut d = Document::new(Default::default());
    d.import_model(&path, Vec3d::zero()).unwrap();
    let before = points(&d);
    d.rotate_selection_about(Vec3d::zero(), Vec3d::new(0., 1., 0.), 90.);
    let after = points(&d);
    for (a, b) in after.into_iter().zip(before) {
        close(a, Vec3d::new(b.z(), b.y(), -b.x()));
    }
}

#[test]
fn check_scaling_imported_model_changes_its_geometry() {
    let f = Fixture::new("Generic");
    let path = f.obj("a.obj", 2.);
    let mut d = Document::new(Default::default());
    d.import_model(&path, Vec3d::zero()).unwrap();
    let before = points(&d);
    d.transform_selection(&mat_ext::scaling_matrix(Vec3d::new(2., 2., 2.)));
    for (a, b) in points(&d).into_iter().zip(before) {
        close(a, b * 2.);
    }
}

#[test]
fn check_singular_model_scale_never_emits_nonfinite_normals() {
    let f = Fixture::new("Generic");
    f.obj("a.obj", 2.);
    let mut d = f.document(r#"@PointClass model({ "path": "a.obj", "scale": "1 1 0" }) = prop []"#);
    let id = d.create_point_entity("prop", Vec3d::zero());
    assert!(
        d.model_of(id).is_none(),
        "a singular transform must fall back to the entity box"
    );
    let triangles = d.triangles(&Default::default());
    assert_eq!(triangles.len(), 12);
    for t in triangles {
        for n in std::iter::once(t.normal).chain(t.corner_normals.into_iter().flatten()) {
            assert!(
                [n.x(), n.y(), n.z()].iter().all(|v| v.is_finite()),
                "nonfinite normal {n:?}"
            );
        }
    }
}

#[test]
fn check_mirrored_class_model_keeps_normals_and_winding_consistent() {
    let f = Fixture::new("Generic");
    f.obj("a.obj", 2.);
    let mut d =
        f.document(r#"@PointClass model({ "path": "a.obj", "scale": "-1 1 1" }) = prop []"#);
    d.create_point_entity("prop", Vec3d::zero());
    let triangles = d.triangles(&Default::default());
    assert_eq!(triangles.len(), 1);
    let t = &triangles[0];
    for n in t.corner_normals.unwrap() {
        assert!(
            vec::dot(t.normal, n) > 0.99,
            "face and vertex normals disagree"
        );
    }
}

#[test]
fn check_half_life_light_uses_colour_and_fourth_component() {
    let _f = Fixture::new("Generic");
    let mut d = Document::new(Default::default());
    let id = d.create_point_entity("light", Vec3d::zero());
    d.set_entity_property_on(&[id], "_light", "0 255 0 200");
    let lights = d.scene_lights();
    assert_eq!(lights.len(), 1);
    assert!(
        lights[0].color[1] > 0. && lights[0].color[0] == 0. && lights[0].color[2] == 0.,
        "green light renders as {:?}",
        lights[0].color
    );
    d.set_entity_property_on(&[id], "_light", "0 255 0 400");
    close(
        Vec3d::new(f64::from(d.scene_lights()[0].color[1]), 0., 0.),
        Vec3d::new(f64::from(lights[0].color[1]) * 2., 0., 0.),
    );
}

#[test]
fn check_spotlight_faces_its_target() {
    let _f = Fixture::new("Generic");
    let mut d = Document::new(Default::default());
    let target = d.create_point_entity("info_null", Vec3d::new(0., 128., 0.));
    d.set_entity_property_on(&[target], "targetname", "aim");
    let light = d.create_point_entity("light_spot", Vec3d::zero());
    d.set_entity_property_on(&[light], "target", "aim");
    let direction = d.scene_lights()[0].spot.unwrap().0;
    close(
        Vec3d::new(
            direction[0].into(),
            direction[1].into(),
            direction[2].into(),
        ),
        Vec3d::new(0., 1., 0.),
    );
}

#[test]
fn check_definition_selects_requested_skin() {
    let f = Fixture::new("Generic");
    let mut mdl = crate::entity_models::tests::one_triangle_model();
    mdl[48..52].copy_from_slice(&2i32.to_le_bytes());
    mdl.splice(92..92, [0, 0, 0, 0, 100, 100, 100, 100]);
    std::fs::write(f.root.join("two.mdl"), mdl).unwrap();
    let mut d = f.document(r#"@PointClass model({ "path": "two.mdl", "skin": 1 }) = prop []"#);
    let id = d.create_point_entity("prop", Vec3d::zero());
    let (model, _, _) = d.model_of(id).unwrap();
    assert_eq!(
        &model.skin.pixels[..4],
        &[100, 100, 100, 255],
        "requested skin 1, got skin 0"
    );
}

#[test]
fn check_half_life_light_brightness_changes_preview() {
    let _f = Fixture::new("Generic");
    let mut d = Document::new(Default::default());
    let id = d.create_point_entity("light", Vec3d::zero());
    d.set_entity_property_on(&[id], "_light", "255 128 0 200");
    let first = d.scene_lights()[0].color[0];
    d.set_entity_property_on(&[id], "_light", "255 128 0 400");
    assert!(
        (d.scene_lights()[0].color[0] - first * 2.).abs() < 1e-5,
        "brightness change did not reach preview"
    );
}

#[test]
fn check_definition_selects_requested_frame() {
    let f = Fixture::new("Generic");
    let mut mdl = crate::entity_models::tests::one_triangle_model();
    mdl[68..72].copy_from_slice(&2i32.to_le_bytes());
    let mut second_frame = mdl[144..].to_vec();
    assert_eq!(second_frame.len(), 40);
    for i in [28, 32, 36] {
        second_frame[i] += 20;
    }
    mdl.extend(second_frame);
    std::fs::write(f.root.join("two.mdl"), mdl).unwrap();
    let mut d = f.document(r#"@PointClass model({ "path": "two.mdl", "frame": 1 }) = prop []"#);
    let id = d.create_point_entity("prop", Vec3d::zero());
    let (model, _, _) = d.model_of(id).unwrap();
    assert!(
        model.triangles[0].positions.iter().all(|p| p.x() >= 20.),
        "requested frame 1 but drew frame 0"
    );
}

#[test]
fn check_unchanged_entity_property_does_not_add_history() {
    let _f = Fixture::new("Generic");
    let mut d = Document::new(Default::default());
    let id = d.create_point_entity("info_player_start", Vec3d::zero());
    d.set_entity_property_on(&[id], "angle", "90");
    assert!(
        !d.set_entity_property_on(&[id], "angle", "90"),
        "an unchanged property reports an edit"
    );
    d.undo().unwrap();
    assert_eq!(d.selected_entity().unwrap().1.property("angle"), None);
}

#[test]
fn check_asset_with_light_lands_geometry_on_the_requested_surface() {
    let _f = Fixture::new("Generic");
    let text = include_str!("../../../../assets/outpost_pendant_light.map");
    let mut d = Document::new(Default::default());
    d.paste_asset_on_grid(
        text,
        Vec3d::new(-128., 96., 64.),
        "Lamp",
        &crate::grid::Grid::new(2),
    );
    let bounds = Bbox3d::merge_all(
        node::brushes_with_ids(d.tree_world())
            .into_iter()
            .flat_map(|(_, b)| [b.bounds().min, b.bounds().max]),
    )
    .unwrap();
    assert!(
        (bounds.min.z() - 64.).abs() < 1e-8,
        "solid geometry starts at Z={}, requested Z=64",
        bounds.min.z()
    );
}

#[test]
fn check_control_imported_yaw_and_explicit_scale_work() {
    let f = Fixture::new("Generic");
    let path = f.obj("a.obj", 2.);
    let mut d = Document::new(Default::default());
    let id = d.import_model(&path, Vec3d::zero()).unwrap();
    let before = points(&d);
    d.rotate_selection_about(Vec3d::zero(), Vec3d::new(0., 0., 1.), 90.);
    for (a, b) in points(&d).into_iter().zip(&before) {
        close(a, Vec3d::new(-b.y(), b.x(), b.z()));
    }
    d.undo().unwrap();
    d.set_entity_property_on(&[id], "modelscale", "2");
    for (a, b) in points(&d).into_iter().zip(before) {
        close(a, b * 2.);
    }
}

#[test]
fn check_control_accepted_coarse_corner_join_has_no_overlap() {
    let _f = Fixture::new("Generic");
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../heron-brush/tests/data/ten_brushes.map");
    let mut d = Document::open(path, Default::default()).unwrap();
    d.select_all();
    let before = d.to_map_text();
    let options = crate::corner_join::Rounding {
        outer: Some((8., 8)),
        inner: Some((13., 9)),
        concentric: false,
        wedges: true,
        preserve_thickness: true,
        snap: Some(1.),
        textures: true,
    };
    let draft = d.preview_corner_join_options(options).unwrap();
    for (i, a) in draft.after_all.iter().enumerate() {
        for b in &draft.after_all[i + 1..] {
            assert!(crate::corner_join::shared_volume(a, b) < 1e-4);
        }
    }
    d.join_corner_options(draft.revision, options).unwrap();
    d.undo().unwrap();
    assert_eq!(d.to_map_text(), before);
}

#[test]
fn colour_picker_preserves_units_brightness_and_undo_for_each_entity() {
    let f = Fixture::new("Generic");
    let mut d = f.document(
        r#"@PointClass = lamp [
        tint(color1) : "Tint" : "0.05 0.38 0.48"
        _light(color255) : "Light" : "255 255 128 200"
    ]"#,
    );
    let a = d.create_point_entity("lamp", Vec3d::zero());
    let b = d.create_point_entity("lamp", Vec3d::new(1., 0., 0.));
    d.set_entity_property_on(&[a], "_light", "0 255 0 400");
    let before = d.to_map_text();
    let history = d.history.undo_len();
    assert!(d.set_entity_colour_on(&[a, b], "_light", [1, 0, 0]));
    let get = |d: &Document, id, key| {
        let NodeKind::Entity(e) = &node::find_node(d.tree_world(), id).unwrap().kind else {
            panic!()
        };
        e.property(key).unwrap().to_string()
    };
    assert_eq!(get(&d, a, "_light"), "1 0 0 400");
    assert_eq!(get(&d, b, "_light"), "1 0 0 200");
    assert_eq!(d.history.undo_len(), history + 1);
    d.undo().unwrap();
    assert_eq!(d.to_map_text(), before);
    d.set_entity_colour_on(&[a, b], "tint", [13, 97, 122]);
    let rgb = crate::entity_panel::parse_declared_colour(&get(&d, a, "tint"), true).unwrap();
    for (v, byte) in rgb.into_iter().zip([13., 97., 122.]) {
        assert!((v * 255. - byte).abs() < 1e-4);
    }
    let dark = crate::entity_panel::parse_declared_colour("1 0 0 400", false).unwrap();
    assert!((dark[0] - 1. / 255.).abs() < 1e-6);
    assert_eq!(
        crate::entity_panel::parse_declared_colour("0.5 0 1 400", true),
        Some([0.5, 0., 1.])
    );
    assert!(crate::entity_panel::parse_declared_colour("NaN 0 1", true).is_none());
}

#[test]
fn unchanged_property_keeps_saved_state_history_and_redo() {
    let _f = Fixture::new("Generic");
    let mut d = Document::new(Default::default());
    let id = d.create_point_entity("info_null", Vec3d::zero());
    d.set_entity_property_on(&[id], "angle", "90");
    d.history.mark_saved();
    let history = d.history.undo_len();
    assert!(!d.set_entity_property_on(&[id], "angle", "90"));
    assert_eq!(d.history.undo_len(), history);
    assert!(d.history.is_saved());
    d.set_entity_property_on(&[id], "angle", "180");
    d.undo().unwrap();
    assert!(!d.set_entity_property_on(&[id], "angle", "90"));
    d.redo().unwrap();
    assert_eq!(
        d.selected_entity().unwrap().1.property("angle"),
        Some("180")
    );
}

#[test]
fn model_variants_follow_undo_and_missing_file_does_not_reuse_previous_geometry() {
    let f = Fixture::new("Generic");
    f.obj("a.obj", 2.);
    f.obj("b.obj", 8.);
    let mut d = f.document(r#"@PointClass model({ "path": model }) = prop []"#);
    let id = d.create_point_entity("prop", Vec3d::zero());
    d.set_entity_property_on(&[id], "model", "a.obj");
    let first = d.model_of(id).unwrap().0;
    d.set_entity_property_on(&[id], "model", "b.obj");
    let other = d.model_of(id).unwrap().0;
    assert!(!std::rc::Rc::ptr_eq(&first, &other));
    d.undo().unwrap();
    assert!(std::rc::Rc::ptr_eq(&first, &d.model_of(id).unwrap().0));
    d.redo().unwrap();
    assert!(std::rc::Rc::ptr_eq(&other, &d.model_of(id).unwrap().0));
    d.set_entity_property_on(&[id], "model", "missing.obj");
    assert!(d.model_of(id).is_none());
    d.undo().unwrap();
    assert!(std::rc::Rc::ptr_eq(&other, &d.model_of(id).unwrap().0));
}

#[test]
fn imported_nonuniform_scale_rotation_and_undo_preserve_geometry() {
    let f = Fixture::new("Generic");
    let path = f.obj("a.obj", 2.);
    let mut d = Document::new(Default::default());
    d.import_model(&path, Vec3d::new(8., 4., 2.)).unwrap();
    let before = points(&d);
    let text = d.to_map_text();
    let scale = mat_ext::scaling_matrix(Vec3d::new(2., 3., 4.));
    assert!(d.transform_selection(&scale));
    let turn = mat_ext::rotation_matrix_about_axis(Vec3d::new(0., 1., 0.), 0.234);
    assert!(d.transform_selection(&turn));
    for (a, b) in points(&d).into_iter().zip(before) {
        close(a, turn * (scale * b));
    }
    d.undo().unwrap();
    d.undo().unwrap();
    assert_eq!(d.to_map_text(), text);
}

#[test]
fn imported_mirroring_preserves_normals_and_singular_or_shear_edits_are_atomic() {
    let f = Fixture::new("Generic");
    let path = f.obj("a.obj", 2.);
    let mut d = Document::new(Default::default());
    d.import_model(&path, Vec3d::zero()).unwrap();
    assert!(d.transform_selection(&mat_ext::scaling_matrix(Vec3d::new(-2., 3., 4.))));
    let triangles = d.triangles(&Default::default());
    assert_eq!(triangles.len(), 1);
    for t in triangles {
        for n in t.corner_normals.unwrap() {
            assert!(vec::dot(t.normal, n) > 0.99);
        }
    }
    let before = d.to_map_text();
    let history = d.history.undo_len();
    assert!(!d.transform_selection(&mat_ext::scaling_matrix(Vec3d::new(0., 1., 1.))));
    let mut shear = Mat4x4d::identity();
    shear[1][0] = 0.5;
    assert!(!d.transform_selection(&shear));
    assert_eq!(d.to_map_text(), before);
    assert_eq!(d.history.undo_len(), history);
}

#[test]
fn spotlight_target_movement_undo_and_missing_target_use_current_state() {
    let _f = Fixture::new("Generic");
    let mut d = Document::new(Default::default());
    let target = d.create_point_entity("info_null", Vec3d::new(0., 128., 0.));
    d.set_entity_property_on(&[target], "targetname", "aim");
    let light = d.create_point_entity("light_spot", Vec3d::zero());
    d.set_entity_property_on(&[light], "target", "aim");
    d.set_entity_property_on(&[light], "angles", "0 0 0");
    assert_eq!(d.scene_lights()[0].spot.unwrap().0, [0., 1., 0.]);
    d.set_entity_property_on(&[target], "origin", "0 0 128");
    assert_eq!(d.scene_lights()[0].spot.unwrap().0, [0., 0., 1.]);
    d.undo().unwrap();
    assert_eq!(d.scene_lights()[0].spot.unwrap().0, [0., 1., 0.]);
    d.set_entity_property_on(&[light], "target", "missing");
    assert_eq!(d.scene_lights()[0].spot.unwrap().0, [1., 0., 0.]);
    d.set_entity_property_on(&[light], "target", "aim");
    d.set_entity_property_on(&[target], "origin", "0 0 0");
    assert_eq!(d.scene_lights()[0].spot.unwrap().0, [1., 0., 0.]);
}
