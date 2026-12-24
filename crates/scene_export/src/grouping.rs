//! Sorting items into groups by a key, with all groups in one list.

use rustc_hash::FxHashMap;
use std::hash::Hash;

/// Items put together by their key. The groups come in the order of the hash table that
/// found them, the items of each in the order they were given.
pub struct Groups<T> {
    /// The items, one group after another.
    members: Vec<T>,
    /// Where each group starts and ends in `members`.
    ranges: Vec<(usize, usize)>,
}

impl<T: Copy> Groups<T> {
    pub fn by_key<K: Hash + Eq>(items: impl Iterator<Item = (K, T)>) -> Self {
        let mut found: FxHashMap<K, usize> = FxHashMap::default();
        let mut sizes: Vec<usize> = Vec::new();
        let mut group_of: Vec<usize> = Vec::with_capacity(items.size_hint().0);
        let mut members: Vec<T> = Vec::with_capacity(items.size_hint().0);
        for (key, item) in items {
            let group = *found.entry(key).or_insert(sizes.len());
            if group == sizes.len() {
                sizes.push(0);
            }
            sizes[group] += 1;
            group_of.push(group);
            members.push(item);
        }

        let mut start = 0;
        let mut ranges = Vec::with_capacity(sizes.len());
        // From here on, where the next item of each group goes.
        let mut places = sizes;
        for group in found.into_values() {
            let end = start + places[group];
            ranges.push((start, end));
            places[group] = start;
            start = end;
        }
        let given = members.clone();
        for (group, item) in group_of.into_iter().zip(given) {
            members[places[group]] = item;
            places[group] += 1;
        }
        Self { members, ranges }
    }

    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    pub fn get(&self, group: usize) -> &[T] {
        let (start, end) = self.ranges[group];
        &self.members[start..end]
    }

    pub fn get_mut(&mut self, group: usize) -> &mut [T] {
        let (start, end) = self.ranges[group];
        &mut self.members[start..end]
    }

    pub fn iter(&self) -> impl Iterator<Item = &[T]> {
        (0..self.len()).map(|group| self.get(group))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_match_a_table_of_lists() {
        for count in [0, 1, 7, 1000] {
            let items = || (0..count).map(|i: usize| (i * i % 97, i));
            let mut lists: FxHashMap<usize, Vec<usize>> = FxHashMap::default();
            for (key, item) in items() {
                lists.entry(key).or_default().push(item);
            }
            let expected: Vec<Vec<usize>> = lists.into_values().collect();
            let groups = Groups::by_key(items());
            assert_eq!(groups.iter().collect::<Vec<_>>(), expected);
        }
    }
}
