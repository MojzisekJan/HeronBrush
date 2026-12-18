//! Local selection index. Partition once per operation, with one slot per item
//! regardless of the volume of the bounding box. Callers refine candidate lists.
use super::Bbox3d;

pub(super) struct BoundsIndex {
    bounds: Bbox3d,
    indices: Vec<usize>,
    children: Option<Box<[BoundsIndex; 2]>>,
}
impl BoundsIndex {
    pub(super) fn build(mut indices: Vec<usize>, get: &impl Fn(usize) -> Bbox3d) -> Self {
        let bounds = indices
            .iter()
            .map(|&i| get(i))
            .reduce(|a, b| a.merged(&b))
            .expect("index needs a nonempty slice");
        if indices.len() <= 8 {
            return Self {
                bounds,
                indices,
                children: None,
            };
        }
        let size = bounds.size();
        let axis = (0..3)
            .max_by(|&a, &b| size[a].total_cmp(&size[b]))
            .expect("three coordinate axes");
        let middle = indices.len() / 2;
        indices.select_nth_unstable_by(middle, |&a, &b| {
            get(a).center()[axis].total_cmp(&get(b).center()[axis])
        });
        let right = indices.split_off(indices.len() / 2);
        Self {
            bounds,
            indices: Vec::new(),
            children: Some(Box::new([
                Self::build(indices, get),
                Self::build(right, get),
            ])),
        }
    }
    pub(super) fn query(&self, bounds: &Bbox3d, out: &mut Vec<usize>) {
        if !self.bounds.intersects(bounds) {
            return;
        }
        if let Some(children) = &self.children {
            for child in children.iter() {
                child.query(bounds, out);
            }
        } else {
            out.extend(&self.indices);
        }
    }
}
