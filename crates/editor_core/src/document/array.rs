//! Arrays: copies of the selection in a line, a grid, a ring or scattered over a disc.
//! The copies stay a preview, made again whenever the parameters change, until they are
//! confirmed or cancelled; the whole array undoes in one step.
use super::*;
use crate::i18n::translation_key;

/// The most copies one array makes, as the error for more says.
pub const MAX_COPIES: usize = 1024;

/// How an array lays out its copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrayKind {
    /// `count` items, each one `step` on from the last and turned `turn` degrees more.
    Line,
    /// `columns` × `rows` × `layers` items, `step` apart along X, Y and Z.
    Grid,
    /// `count` items spread over `angle` degrees of a ring about `axis`, `radius` from
    /// the selection's centre.
    Radial,
    /// `count` copies at random places within `radius` of the selection's centre, across
    /// `axis`.
    Scatter,
}

impl ArrayKind {
    pub const ALL: [Self; 4] = [Self::Line, Self::Grid, Self::Radial, Self::Scatter];
}

/// What an array makes. Counts include the original.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArrayParameters {
    pub kind: ArrayKind,
    /// Items in a line, a ring or a scatter (with the original), or a grid's columns,
    /// rows and layers.
    pub count: [u32; 3],
    /// The offset between neighbours in a line or a grid.
    pub step: Vec3d,
    /// How far each item in a line turns about `axis` from the one before, in degrees.
    pub turn: f64,
    /// The axis a line turns about, a ring goes round and a scatter lies across.
    pub axis: Axis,
    /// How much of the ring a radial array covers, in degrees; 360 is a full ring.
    pub angle: f64,
    /// A ring's radius, or how far a scatter reaches.
    pub radius: f64,
    /// Whether the copies in a ring turn to face its centre, and the copies in a scatter
    /// turn at random about `axis`.
    pub rotate: bool,
    /// The scatter's random sequence.
    pub seed: u32,
    /// Make each copy of a group a linked duplicate of it.
    pub linked: bool,
}

impl Default for ArrayParameters {
    fn default() -> Self {
        Self {
            kind: ArrayKind::Line,
            count: [4, 3, 1],
            step: Vec3d::new(64.0, 0.0, 0.0),
            turn: 0.0,
            axis: Axis::Z,
            angle: 360.0,
            radius: 256.0,
            rotate: true,
            seed: 1,
            linked: false,
        }
    }
}

/// A unit vector along `axis`.
fn unit(axis: Axis) -> Vec3d {
    match axis {
        Axis::X => Vec3d::new(1.0, 0.0, 0.0),
        Axis::Y => Vec3d::new(0.0, 1.0, 0.0),
        Axis::Z => Vec3d::new(0.0, 0.0, 1.0),
    }
}

/// The two unit vectors across `axis`, in turning order.
fn across(axis: Axis) -> (Vec3d, Vec3d) {
    match axis {
        Axis::X => (unit(Axis::Y), unit(Axis::Z)),
        Axis::Y => (unit(Axis::Z), unit(Axis::X)),
        Axis::Z => (unit(Axis::X), unit(Axis::Y)),
    }
}

/// A turn of `degrees` about `axis` through `pivot`.
fn turn_about(pivot: Vec3d, axis: Axis, degrees: f64) -> Mat4x4d {
    mat_ext::translation_matrix(pivot)
        * mat_ext::rotation_matrix_about_axis(unit(axis), scalar::to_radians(degrees))
        * mat_ext::translation_matrix(-pivot)
}

/// SplitMix64: a scatter is the same for the same seed on every platform.
struct Random(u64);
impl Random {
    /// A number in [0, 1).
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Where each copy goes, as a transform of the selection centred on `centre`. The
/// original is not among them.
pub fn array_transforms(
    parameters: &ArrayParameters,
    centre: Vec3d,
) -> Result<Vec<Mat4x4d>, &'static str> {
    let p = parameters;
    let finite = [
        centre.x(),
        centre.y(),
        centre.z(),
        p.step.x(),
        p.step.y(),
        p.step.z(),
        p.turn,
        p.angle,
        p.radius,
    ]
    .iter()
    .all(|v| v.is_finite());
    if !finite {
        return Err(translation_key("Enter numbers for every value."));
    }
    let count = p.count[0] as usize;
    let items = match p.kind {
        ArrayKind::Grid => p
            .count
            .iter()
            .map(|&n| n.max(1) as usize)
            .fold(1, usize::saturating_mul),
        _ => count,
    };
    if items < 2 {
        return Err(translation_key("An array needs at least two items."));
    }
    if items - 1 > MAX_COPIES {
        return Err(translation_key("An array makes at most 1024 copies."));
    }
    let transforms = match p.kind {
        ArrayKind::Line => (1..count)
            .map(|i| {
                let i = i as f64;
                mat_ext::translation_matrix(p.step * i) * turn_about(centre, p.axis, p.turn * i)
            })
            .collect(),
        ArrayKind::Grid => {
            let [columns, rows, layers] = p.count.map(|n| n.max(1));
            let mut transforms = Vec::with_capacity(items - 1);
            for z in 0..layers {
                for y in 0..rows {
                    for x in 0..columns {
                        if (x, y, z) != (0, 0, 0) {
                            let offset = Vec3d::new(
                                p.step.x() * f64::from(x),
                                p.step.y() * f64::from(y),
                                p.step.z() * f64::from(z),
                            );
                            transforms.push(mat_ext::translation_matrix(offset));
                        }
                    }
                }
            }
            transforms
        }
        ArrayKind::Radial => {
            if p.angle == 0.0 {
                return Err(translation_key("Set an angle for the ring."));
            }
            // A full ring spaces the items evenly round it; an arc puts the last at its end.
            let full = (p.angle.abs() - 360.0).abs() < 1e-9;
            let spacing = if full {
                p.angle / count as f64
            } else {
                p.angle / (count - 1) as f64
            };
            let pivot = centre - across(p.axis).0 * p.radius;
            (1..count)
                .map(|i| {
                    let turn = turn_about(pivot, p.axis, spacing * i as f64);
                    if p.rotate {
                        turn
                    } else {
                        mat_ext::translation_matrix(turn * centre - centre)
                    }
                })
                .collect()
        }
        ArrayKind::Scatter => {
            if p.radius <= 0.0 {
                return Err(translation_key("Set a radius for the scatter."));
            }
            let (u, v) = across(p.axis);
            let mut random = Random(u64::from(p.seed));
            (1..count)
                .map(|_| {
                    // Uniform over the disc; whole units keep integer planes integer.
                    let distance = p.radius * random.next().sqrt();
                    let bearing = random.next() * std::f64::consts::TAU;
                    let offset = (u * bearing.cos() + v * bearing.sin()) * distance;
                    let offset =
                        Vec3d::new(offset.x().round(), offset.y().round(), offset.z().round());
                    let spin = if p.rotate { random.next() * 360.0 } else { 0.0 };
                    mat_ext::translation_matrix(offset) * turn_about(centre, p.axis, spin)
                })
                .collect()
        }
    };
    if transforms
        .iter()
        .any(|m| (0..4).any(|c| (0..4).any(|r| !m[c][r].is_finite())))
    {
        return Err(translation_key("Enter numbers for every value."));
    }
    Ok(transforms)
}

/// An array being previewed: the selection it copies and the edit that made it.
pub(super) struct ArrayPreview {
    originals: HashSet<NodeId>,
    parameters: ArrayParameters,
    /// Whether the originals are one whole group.
    linkable: bool,
    revision: u64,
}

impl Document {
    /// Whether the selection is one whole group, which an array can copy as linked
    /// duplicates.
    pub fn can_link_array(&self) -> bool {
        if let Some(preview) = self
            .array_preview
            .as_ref()
            .filter(|_| self.has_array_preview())
        {
            return preview.linkable;
        }
        node::groups_with_contents(&self.tree.world)
            .iter()
            .any(|group| {
                !group.contents.is_empty()
                    && group.contents.len() == self.selection.len()
                    && group.contents.iter().all(|id| self.selection.contains(id))
            })
    }

    /// Copies the selection where `parameters` say, as one undo step, and selects the
    /// original with the copies. The copies can be made again with other parameters
    /// until [`Document::finish_array_preview`] or [`Document::cancel_array_preview`].
    /// Returns how many copies there are.
    pub fn begin_array_preview(
        &mut self,
        parameters: ArrayParameters,
    ) -> Result<usize, &'static str> {
        if self.in_transaction() {
            return Err(translation_key("Finish the current drag first."));
        }
        if self.selection.is_empty() {
            return Err(translation_key("Select what to copy first."));
        }
        self.array_preview = None;
        let originals = self.selection.clone();
        let linkable = self.can_link_array();
        let copies = self.make_array(&originals, &parameters, linkable)?;
        self.array_preview = Some(ArrayPreview {
            originals,
            parameters,
            linkable,
            revision: self.revision(),
        });
        Ok(copies)
    }

    /// Whether the selection is still the previewed array, with nothing edited since.
    pub fn has_array_preview(&self) -> bool {
        self.array_preview
            .as_ref()
            .is_some_and(|preview| preview.revision == self.revision())
    }

    /// The parameters the preview was last made with.
    pub fn array_preview_parameters(&self) -> Option<ArrayParameters> {
        self.array_preview
            .as_ref()
            .filter(|_| self.has_array_preview())
            .map(|preview| preview.parameters)
    }

    /// Makes the previewed array again with `parameters`. On an error the previous array
    /// stays. Returns how many copies there are now.
    pub fn update_array_preview(
        &mut self,
        parameters: ArrayParameters,
    ) -> Result<usize, &'static str> {
        if !self.has_array_preview() || self.in_transaction() {
            return Err(translation_key("The array is no longer being previewed."));
        }
        let preview = self.array_preview.take().expect("checked");
        // Taken back first, so the copies are made from the original selection again.
        if self.undo().is_none() {
            self.array_preview = Some(preview);
            return Err(translation_key("The array is no longer being previewed."));
        }
        self.selection.clone_from(&preview.originals);
        let made = self.make_array(&preview.originals, &parameters, preview.linkable);
        let parameters = if made.is_ok() {
            parameters
        } else {
            // Puts the last good array back.
            self.make_array(&preview.originals, &preview.parameters, preview.linkable)?;
            preview.parameters
        };
        self.array_preview = Some(ArrayPreview {
            parameters,
            revision: self.revision(),
            ..preview
        });
        made
    }

    /// Keeps the array as it is: the original and the copies stay selected.
    pub fn finish_array_preview(&mut self) -> bool {
        let finished = self.array_preview.take().is_some();
        if finished {
            self.mark_selection_changed();
        }
        finished
    }

    /// Takes the copies away and selects the original again.
    pub fn cancel_array_preview(&mut self) -> bool {
        if !self.has_array_preview() {
            self.array_preview = None;
            return false;
        }
        let preview = self.array_preview.take().expect("checked");
        if self.undo().is_none() {
            self.array_preview = Some(preview);
            return false;
        }
        self.selection = preview.originals;
        self.face_selection.clear();
        self.mark_selection_changed();
        true
    }

    /// Copies `originals` to every place [`array_transforms`] gives, as one undo step, and
    /// selects the originals with the copies. Changes nothing on an error.
    fn make_array(
        &mut self,
        originals: &HashSet<NodeId>,
        parameters: &ArrayParameters,
        linkable: bool,
    ) -> Result<usize, &'static str> {
        let centre = self
            .selection_bounds()
            .ok_or(translation_key("Select what to copy first."))?
            .center();
        let transforms = array_transforms(parameters, centre)?;
        let linked = parameters.linked && linkable;
        // Every copy is made before the first one goes into the map.
        let (edit, selections) = if linked {
            let (change, copies) = self
                .linked_copies_edit(Vec3d::zero(), transforms.len())
                .ok_or(translation_key("The selection could not be copied."))?;
            let mut copies: Vec<Vec<Node>> = copies.into_iter().map(|copy| vec![copy]).collect();
            let selections = self.place_copies(&mut copies, &transforms)?;
            let copies = copies.into_iter().flatten().collect();
            (groups::linked_copies_batch(change, copies), selections)
        } else {
            self.array_edit(&transforms)?
        };
        let made = if linked {
            self.apply_group_edit(edit)
        } else {
            self.apply_and_record(edit)
        };
        if !made {
            return Err(translation_key("The selection could not be copied."));
        }
        // Repeat makes the last copy again, as if it had been duplicated and moved by hand.
        self.selection = selections.last().cloned().unwrap_or_default();
        if !linked {
            self.remember_repeatable(Repeatable::Duplicate {
                delta: Vec3d::zero(),
                keep_links: false,
            });
        }
        if let Some(transform) = transforms.last() {
            self.remember_repeatable(Repeatable::Transform(*transform));
        }
        self.selection = originals.clone();
        self.selection.extend(selections.into_iter().flatten());
        self.face_selection.clear();
        self.mark_selection_changed();
        Ok(transforms.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(document: &mut Document) -> NodeId {
        let bounds = Bbox3d::new(Vec3d::new(0.0, 0.0, 0.0), Vec3d::new(32.0, 32.0, 32.0));
        document.add_brushes(vec![map_model::shapes::create_cuboid(
            &document.world_bounds(),
            &bounds,
            map_model::shapes::DEFAULT_MATERIAL,
        )
        .unwrap()]);
        *document.selection_ids().iter().next().unwrap()
    }

    fn centres(document: &Document) -> Vec<[i64; 3]> {
        let mut centres: Vec<_> = node::brushes_by_layer(document.tree_world())
            .into_iter()
            .map(|(_, brush, _)| {
                let c = brush.bounds().center();
                [
                    c.x().round() as i64,
                    c.y().round() as i64,
                    c.z().round() as i64,
                ]
            })
            .collect();
        centres.sort();
        centres
    }

    #[test]
    fn rejects_overflow_before_placing_copies() {
        let grid = ArrayParameters {
            kind: ArrayKind::Grid,
            count: [u32::MAX; 3],
            ..Default::default()
        };
        assert!(array_transforms(&grid, Vec3d::zero()).is_err());
        let line = ArrayParameters {
            step: Vec3d::fill(f64::MAX),
            ..Default::default()
        };
        assert!(array_transforms(&line, Vec3d::zero()).is_err());
        assert!(array_transforms(&Default::default(), Vec3d::fill(f64::NAN)).is_err());
    }

    #[test]
    fn line_grid_ring_and_scatter_place_their_copies() {
        let mut d = Document::new(Default::default());
        cube(&mut d);
        let before = d.to_map_text();
        let line = ArrayParameters {
            count: [3, 1, 1],
            step: Vec3d::new(64.0, 0.0, 0.0),
            ..Default::default()
        };
        assert_eq!(d.begin_array_preview(line).unwrap(), 2);
        assert_eq!(centres(&d), vec![[16, 16, 16], [80, 16, 16], [144, 16, 16]]);
        assert_eq!(d.selection_count(), 3);

        let grid = ArrayParameters {
            kind: ArrayKind::Grid,
            count: [2, 3, 1],
            step: Vec3d::new(48.0, 64.0, 0.0),
            ..line
        };
        assert_eq!(d.update_array_preview(grid).unwrap(), 5);
        assert_eq!(centres(&d).len(), 6);
        assert!(centres(&d).contains(&[64, 144, 16]));

        let ring = ArrayParameters {
            kind: ArrayKind::Radial,
            count: [4, 1, 1],
            radius: 100.0,
            ..line
        };
        assert_eq!(d.update_array_preview(ring).unwrap(), 3);
        // The ring's centre is 100 units along -X from the cube's centre.
        assert_eq!(
            centres(&d),
            vec![[-184, 16, 16], [-84, -84, 16], [-84, 116, 16], [16, 16, 16]]
        );

        let scatter = ArrayParameters {
            kind: ArrayKind::Scatter,
            count: [6, 1, 1],
            radius: 200.0,
            seed: 7,
            ..line
        };
        assert_eq!(d.update_array_preview(scatter).unwrap(), 5);
        let first = centres(&d);
        assert!(first
            .iter()
            .all(
                |c| ((c[0] - 16).pow(2) + (c[1] - 16).pow(2)) as f64 <= 201.0f64.powi(2)
                    && c[2] == 16
            ));
        assert_eq!(
            d.update_array_preview(ArrayParameters { seed: 8, ..scatter })
                .unwrap(),
            5
        );
        assert_ne!(centres(&d), first, "another seed scatters differently");
        assert_eq!(d.update_array_preview(scatter).unwrap(), 5);
        assert_eq!(centres(&d), first, "the same seed scatters the same");

        // The preview is one undo step, and cancelling it leaves the map as it was.
        assert!(d.has_array_preview());
        assert!(d.cancel_array_preview());
        assert_eq!(d.to_map_text(), before);
        assert_eq!(d.selection_count(), 1);
    }

    #[test]
    fn a_bad_update_keeps_the_last_array_and_a_finished_one_undoes_at_once() {
        let mut d = Document::new(Default::default());
        cube(&mut d);
        let before = d.to_map_text();
        let line = ArrayParameters {
            count: [3, 1, 1],
            ..Default::default()
        };
        d.begin_array_preview(line).unwrap();
        let three = centres(&d);
        assert!(d
            .update_array_preview(ArrayParameters {
                count: [1, 1, 1],
                ..line
            })
            .is_err());
        assert!(d
            .update_array_preview(ArrayParameters {
                step: Vec3d::new(1e9, 0.0, 0.0),
                ..line
            })
            .is_err());
        // The last good array is made again, with new ids.
        assert_eq!(centres(&d), three);
        assert_eq!(d.selection_count(), 3);
        let three = d.to_map_text();
        assert_eq!(d.array_preview_parameters(), Some(line));
        assert!(d.finish_array_preview());
        assert!(!d.has_array_preview());
        d.undo();
        assert_eq!(d.to_map_text(), before);
        d.redo();
        assert_eq!(d.to_map_text(), three);
    }

    #[test]
    fn an_edit_ends_the_preview() {
        let mut d = Document::new(Default::default());
        cube(&mut d);
        d.begin_array_preview(ArrayParameters::default()).unwrap();
        d.translate_selection(Vec3d::new(16.0, 0.0, 0.0));
        assert!(!d.has_array_preview());
        assert!(d.update_array_preview(ArrayParameters::default()).is_err());
        assert!(!d.cancel_array_preview());
    }

    #[test]
    fn a_group_can_be_arrayed_as_linked_copies() {
        let mut d = Document::new(Default::default());
        cube(&mut d);
        d.group_selection("pillar");
        assert!(d.can_link_array());
        let ring = ArrayParameters {
            kind: ArrayKind::Radial,
            count: [4, 1, 1],
            radius: 100.0,
            linked: true,
            ..Default::default()
        };
        assert_eq!(d.begin_array_preview(ring).unwrap(), 3);
        d.finish_array_preview();
        let groups = node::groups_with_contents(d.tree_world());
        assert_eq!(groups.len(), 4);
        let links: HashSet<_> = groups
            .iter()
            .filter_map(|g| match &g.node.kind {
                NodeKind::Group(group) => group.linked_group_id.clone(),
                _ => None,
            })
            .collect();
        assert_eq!(links.len(), 1, "every copy is in the original's linked set");
        let placed = centres(&d);
        // Syncing the set keeps every copy where the array put it.
        d.sync_linked_groups();
        assert_eq!(centres(&d), placed);
        assert_eq!(placed.len(), 4);
    }

    /// The lines of the map text without the ids, which are never the same twice.
    fn without_ids(document: &Document) -> Vec<String> {
        document
            .to_map_text()
            .lines()
            .filter(|line| {
                !line.starts_with("// heron_brush id")
                    && !line.starts_with("\"_tb_id\"")
                    && !line.starts_with("\"_tb_group\"")
                    && !line.starts_with("\"_tb_linked_group_id\"")
            })
            .map(str::to_owned)
            .collect()
    }

    fn assert_same(made: &[String], by_hand: &[String]) {
        for (at, (a, b)) in made.iter().zip(by_hand).enumerate() {
            assert_eq!(a, b, "line {at}");
        }
        assert_eq!(made.len(), by_hand.len());
    }

    /// The array made one duplicate and one transform at a time.
    fn step_by_step(d: &mut Document, transforms: &[Mat4x4d], linked: bool) {
        let originals = d.selection.clone();
        let mut selected = originals.clone();
        for transform in transforms {
            d.selection.clone_from(&originals);
            if linked {
                d.create_linked_duplicate(0.0).unwrap();
            } else {
                assert!(d.duplicate_selection_by_mode(Vec3d::zero(), false) > 0);
            }
            assert!(d.transform_selection(transform));
            selected.extend(d.selection.iter().copied());
        }
        d.selection = selected;
    }

    /// A cube, a group with a linked group and a light inside, a door of two brushes and
    /// a light, everything selected.
    fn mixed() -> Document {
        let mut d = Document::new(Default::default());
        let box_at = |d: &mut Document, x: f64| {
            d.add_brushes(vec![map_model::shapes::create_cuboid(
                &d.world_bounds(),
                &Bbox3d::new(Vec3d::new(x, 0.0, 0.0), Vec3d::new(x + 32.0, 48.0, 64.0)),
                "stone",
            )
            .unwrap()]);
            *d.selection.iter().next().unwrap()
        };
        box_at(&mut d, 0.0);
        let inner = box_at(&mut d, 64.0);
        d.select_only(inner);
        d.group_selection("inner").unwrap();
        d.create_linked_duplicate(32.0).unwrap();
        let light = d.create_point_entity("light", Vec3d::new(80.0, 8.0, 96.0));
        d.selection.insert(light);
        d.group_selection("outer").unwrap();
        let door = [box_at(&mut d, 256.0), box_at(&mut d, 320.0)];
        d.selection = door.into_iter().collect();
        d.create_brush_entity("func_door");
        d.create_point_entity("light_spot", Vec3d::new(-64.0, 8.0, 16.0));
        d.select_all();
        d
    }

    #[test]
    fn an_array_is_what_duplicating_and_transforming_one_by_one_makes() {
        let ring = ArrayParameters {
            kind: ArrayKind::Radial,
            count: [5, 1, 1],
            radius: 300.0,
            ..Default::default()
        };
        // Everything; one brush of the door; the open group's own members.
        for case in 0..3 {
            let mut d = mixed();
            match case {
                0 => {}
                1 => {
                    let (_, door) = node::entities_with_ids(d.tree_world())
                        .into_iter()
                        .find(|(_, e)| !e.children.is_empty())
                        .unwrap();
                    d.selection = std::iter::once(door.children[0].id).collect();
                }
                _ => {
                    let outer = node::groups_with_ids(d.tree_world())
                        .into_iter()
                        .find(|(_, group)| group.name == "outer")
                        .unwrap()
                        .0;
                    d.open_group = Some(outer);
                    d.selection = node::contents_of(d.tree_world(), outer)
                        .into_iter()
                        .collect();
                }
            }
            let start = d.to_map_text();
            let selection = d.selection.clone();
            let centre = d.selection_bounds().unwrap().center();
            let transforms = array_transforms(&ring, centre).unwrap();

            assert_eq!(d.begin_array_preview(ring).unwrap(), 4, "case {case}");
            let (made, count) = (without_ids(&d), d.selection_count());
            let repeat = format!("{:?}", d.repeat_stack);
            assert!(d.cancel_array_preview());
            assert_eq!(d.to_map_text(), start);

            d.selection = selection;
            step_by_step(&mut d, &transforms, false);
            assert_same(&made, &without_ids(&d));
            assert_eq!(count, d.selection_count());
            assert_eq!(repeat, format!("{:?}", d.repeat_stack));
        }
    }

    #[test]
    fn a_linked_array_is_what_linking_one_by_one_makes() {
        let line = ArrayParameters {
            count: [4, 1, 1],
            step: Vec3d::new(0.0, 256.0, 0.0),
            turn: 30.0,
            linked: true,
            ..Default::default()
        };
        let mut d = mixed();
        let outer = node::groups_with_ids(d.tree_world())
            .into_iter()
            .find(|(_, group)| group.name == "outer")
            .unwrap()
            .0;
        d.selection = node::contents_of(d.tree_world(), outer)
            .into_iter()
            .collect();
        let selection = d.selection.clone();
        let centre = d.selection_bounds().unwrap().center();
        let transforms = array_transforms(&line, centre).unwrap();
        assert_eq!(d.begin_array_preview(line).unwrap(), 3);
        let made = without_ids(&d);
        assert!(d.cancel_array_preview());
        d.selection = selection;
        step_by_step(&mut d, &transforms, true);
        assert_same(&made, &without_ids(&d));
    }

    #[test]
    fn an_array_that_does_not_fit_leaves_history_and_redo_alone() {
        let mut d = Document::new(Default::default());
        cube(&mut d);
        assert!(d.translate_selection(Vec3d::new(16.0, 0.0, 0.0)));
        d.undo().unwrap();
        let (text, mark) = (d.to_map_text(), d.history_mark());
        let edits = std::rc::Rc::new(std::cell::Cell::new(0));
        let sent = edits.clone();
        d.set_on_edit(std::rc::Rc::new(move |_, _| sent.set(sent.get() + 1)));
        // The first copies fit, a later one is outside the world.
        let step = d.world_bounds().max.x() / 3.0;
        let line = ArrayParameters {
            count: [8, 1, 1],
            step: Vec3d::new(step, 0.0, 0.0),
            ..Default::default()
        };
        assert!(d.begin_array_preview(line).is_err());
        assert_eq!(edits.get(), 0, "nothing was sent to the others");
        assert_eq!(d.to_map_text(), text);
        assert_eq!(d.history_mark(), mark);
        assert_eq!(d.selection_count(), 1);
        d.redo().expect("the earlier redo is still there");
        assert_ne!(d.to_map_text(), text);
        assert_eq!(d.brush_count(), 1);
    }
}
