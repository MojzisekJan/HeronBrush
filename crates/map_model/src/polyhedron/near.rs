//! Finding the point of a growing list that lies at a given position.

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use geometry_math::scalar::Float;
use geometry_math::vec::{self, Vector};

/// Shorter lists are scanned from the front, which is what almost every brush needs.
const SCANNED: usize = 64;

/// A grid over the points of a list, built once the list is too long to scan.
///
/// The grid only narrows the search. The result is always the first point of the list
/// within the tolerance, as a scan finds it.
#[derive(Default)]
pub(super) struct NearPoints {
    cells: FxHashMap<[i64; 3], SmallVec<[u32; 2]>>,
    indexed: usize,
}

impl NearPoints {
    /// The index of the first of `count` points within `epsilon` of `wanted`. `at` gives a
    /// point by its index. Points may only be added to the list between two calls, unless
    /// [`Self::clear`] is called.
    pub(super) fn first<T: Float>(
        &mut self,
        count: usize,
        at: impl Fn(usize) -> Vector<T, 3>,
        wanted: Vector<T, 3>,
        epsilon: T,
    ) -> Option<usize> {
        let is_near =
            |&index: &usize| vec::squared_distance(at(index), wanted) <= epsilon * epsilon;
        if count <= SCANNED || epsilon <= T::ZERO {
            return (0..count).find(is_near);
        }

        let cell_size = epsilon.to_f64() * 4.0;
        for index in self.indexed..count {
            let point = at(index);
            let cell = std::array::from_fn(|axis| cell_of(point[axis].to_f64(), cell_size));
            self.cells.entry(cell).or_default().push(index as u32);
        }
        self.indexed = count;

        // Twice the tolerance, so that rounding cannot put a near point in a cell that is
        // not visited. The range covers at most two cells on each axis.
        let reach = epsilon.to_f64() * 2.0;
        let range = |axis: usize| {
            let position = wanted[axis].to_f64();
            cell_of(position - reach, cell_size)..=cell_of(position + reach, cell_size)
        };
        let mut first: Option<usize> = None;
        for x in range(0) {
            for y in range(1) {
                for z in range(2) {
                    let Some(cell) = self.cells.get(&[x, y, z]) else {
                        continue;
                    };
                    let found = cell.iter().map(|&index| index as usize).find(is_near);
                    first = match (first, found) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                }
            }
        }
        first
    }

    /// Forgets every point, for a list that has shrunk.
    pub(super) fn clear(&mut self) {
        self.cells.clear();
        self.indexed = 0;
    }
}

fn cell_of(position: f64, cell_size: f64) -> i64 {
    (position / cell_size).floor() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use geometry_math::vec::Vec3d;

    #[test]
    fn the_grid_finds_the_same_first_point_as_a_scan() {
        for epsilon in [1e-3, 1e-7] {
            // A small generator, so that many points fall within the tolerance of others.
            let mut state = 1_u64;
            let mut next = || {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((state >> 40) % 9) as f64
            };
            let mut points: Vec<Vec3d> = Vec::new();
            let mut near = NearPoints::default();
            let mut merged = 0;
            for _ in 0..3000 {
                let mut coordinate = || 16384.0 - 4.0 * next() + (next() - 4.0) * epsilon * 0.3;
                let point = Vec3d::new(coordinate(), -coordinate(), coordinate());
                let scanned = points
                    .iter()
                    .position(|p| vec::squared_distance(*p, point) <= epsilon * epsilon);
                let found = near.first(points.len(), |i| points[i], point, epsilon);
                assert_eq!(found, scanned);
                match found {
                    Some(_) => merged += 1,
                    None => points.push(point),
                }
            }
            assert!(
                merged > 100 && points.len() > 1000,
                "{merged} {}",
                points.len()
            );
        }
    }
}
