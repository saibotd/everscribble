// SPDX-License-Identifier: ISC

use rstar::{AABB, RTree, RTreeObject};

use crate::element::{Aabb, ElementId};

#[derive(Debug, Clone, Copy, PartialEq)]
struct SpatialEntry {
    id: ElementId,
    bounds: Aabb,
}

impl RTreeObject for SpatialEntry {
    type Envelope = AABB<[f64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        AABB::from_corners(
            [self.bounds.min_x, self.bounds.min_y],
            [self.bounds.max_x, self.bounds.max_y],
        )
    }
}

/// In-memory R*-tree spatial index for fast O(log N) viewport culling and
/// eraser hit-testing.
#[derive(Debug, Default)]
pub struct SpatialIndex {
    tree: RTree<SpatialEntry>,
}

impl SpatialIndex {
    pub fn new() -> Self {
        Self { tree: RTree::new() }
    }

    pub fn bulk_load(entries: impl IntoIterator<Item = (ElementId, Aabb)>) -> Self {
        let items: Vec<SpatialEntry> = entries
            .into_iter()
            .filter(|(_, b)| b.is_valid())
            .map(|(id, bounds)| SpatialEntry { id, bounds })
            .collect();
        Self {
            tree: RTree::bulk_load(items),
        }
    }

    pub fn insert(&mut self, id: ElementId, bounds: Aabb) {
        if bounds.is_valid() {
            self.tree.insert(SpatialEntry { id, bounds });
        }
    }

    pub fn remove(&mut self, id: ElementId, bounds: Aabb) {
        if bounds.is_valid() {
            self.tree.remove(&SpatialEntry { id, bounds });
        }
    }

    pub fn len(&self) -> usize {
        self.tree.size()
    }

    pub fn is_empty(&self) -> bool {
        self.tree.size() == 0
    }

    /// Return all element IDs whose bounding boxes intersect `rect`.
    pub fn query_rect(&self, rect: &Aabb) -> Vec<ElementId> {
        if !rect.is_valid() {
            return Vec::new();
        }
        let env = AABB::from_corners([rect.min_x, rect.min_y], [rect.max_x, rect.max_y]);
        self.tree
            .locate_in_envelope_intersecting(env)
            .map(|e| e.id)
            .collect()
    }

    /// Return all element IDs intersecting a square around `(x, y)` of half-size `radius`.
    pub fn query_point(&self, x: f64, y: f64, radius: f64) -> Vec<ElementId> {
        self.query_rect(&Aabb::from_point(x, y, radius))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_index_culls_outside_viewport() {
        let mut idx = SpatialIndex::new();
        idx.insert(ElementId(1), Aabb::from_point(0.0, 0.0, 10.0));
        idx.insert(ElementId(2), Aabb::from_point(5000.0, 5000.0, 10.0));

        let visible = idx.query_rect(&Aabb {
            min_x: -100.0,
            min_y: -100.0,
            max_x: 100.0,
            max_y: 100.0,
        });
        assert_eq!(visible, vec![ElementId(1)]);
    }
}
