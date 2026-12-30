//! The Cycles-equivalent light tree: construction, selection and PDFs.
//!
//! The construction mirrors `scene/light_tree.cpp` from Cycles 5.3, including
//! the twelve-bucket surface-area-orientation heuristic and the leaf limit of
//! eight emitters. The runtime importance and traversal mirror
//! `kernel/light/tree.h`, so the selection density a sample divides by matches
//! the density that produced it.

use std::cmp::Ordering;

use crate::bake::LightKind;
use crate::light::{
    LightRecord, PI, SHORTEST_LENGTH, add, dot, length, length_squared, normalize_or, orthonormals,
    scale, spot_attenuation, subtract,
};

/// The most emitters one leaf node holds, as Cycles passes to its builder.
pub const MAX_LIGHTS_IN_LEAF: usize = 8;

/// The bucket count of the split heuristic.
const NUM_BUCKETS: usize = 12;

/// Bound of a cluster, matching `util::BoundBox`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    /// The minimum corner. An empty box holds `f32::MAX`.
    pub min: [f32; 3],
    /// The maximum corner. An empty box holds `-f32::MAX`.
    pub max: [f32; 3],
}

impl Bounds {
    /// An empty bounding box, which grows to any point added to it.
    pub const EMPTY: Self = Self {
        min: [f32::MAX; 3],
        max: [-f32::MAX; 3],
    };

    /// The box of a lamp that reaches `half` to both sides of its centre, with
    /// the rounding of Cycles.
    fn around(centre: [f32; 3], half: [f32; 3]) -> Self {
        Self {
            min: subtract(centre, half),
            max: add(centre, half),
        }
    }

    /// The same box with each side rounded outwards, so it holds the whole lamp.
    /// A lamp smaller than the spacing of f32 at its place still has a size.
    fn holding(centre: [f32; 3], half: [f32; 3]) -> Self {
        let mut bounds = Self::around(centre, half);
        // The difference of two f32 values is exact in f64.
        let reach = |from: f32, to: f32| f64::from(to) - f64::from(from);
        for axis in 0..3 {
            if reach(bounds.min[axis], centre[axis]) < f64::from(half[axis]) {
                bounds.min[axis] = bounds.min[axis].next_down();
            }
            if reach(centre[axis], bounds.max[axis]) < f64::from(half[axis]) {
                bounds.max[axis] = bounds.max[axis].next_up();
            }
        }
        bounds
    }

    /// The box's middle, and how far the box reaches from it on each axis.
    ///
    /// The middle can round to a corner, so the reach is the larger one of the
    /// two sides.
    fn middle_and_reach(&self) -> ([f32; 3], [f32; 3]) {
        let middle = scale(add(self.min, self.max), 0.5);
        let (below, above) = (subtract(middle, self.min), subtract(self.max, middle));
        let reach = |axis: usize| below[axis].max(above[axis]);
        (middle, std::array::from_fn(reach))
    }

    /// Grow the box to include one point.
    pub fn grow_point(&mut self, point: [f32; 3]) {
        for (axis, &coordinate) in point.iter().enumerate() {
            self.min[axis] = self.min[axis].min(coordinate);
            self.max[axis] = self.max[axis].max(coordinate);
        }
    }

    /// Grow the box to include another box. An empty one adds nothing.
    pub fn grow(&mut self, other: &Self) {
        for axis in 0..3 {
            self.min[axis] = self.min[axis].min(other.min[axis]);
            self.max[axis] = self.max[axis].max(other.max[axis]);
        }
    }

    /// The box's edge lengths.
    pub fn size(&self) -> [f32; 3] {
        subtract(self.max, self.min)
    }

    /// The area of the box's six faces.
    pub fn area(&self) -> f32 {
        let extent = self.size();
        2.0 * (extent[0] * extent[1] + extent[1] * extent[2] + extent[2] * extent[0])
    }
}

/// A bounding cone of emitter normals and emission spread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrientationBounds {
    /// The cone's central axis.
    pub axis: [f32; 3],
    /// The angle that bounds the normals.
    pub theta_o: f32,
    /// The angle that bounds the emission profile.
    pub theta_e: f32,
}

impl OrientationBounds {
    /// The empty orientation bound, whose zero axis marks it empty.
    pub const EMPTY: Self = Self {
        axis: [0.0; 3],
        theta_o: f32::MIN_POSITIVE,
        theta_e: f32::MIN_POSITIVE,
    };

    /// True when no cone has been merged into this bound.
    pub fn is_empty(&self) -> bool {
        self.axis == [0.0; 3]
    }

    /// The orientation measure from `OrientationBounds::calculate_measure`.
    pub fn calculate_measure(&self) -> f32 {
        if self.is_empty() {
            return 0.0;
        }
        let theta_w = (self.theta_o + self.theta_e).min(PI);
        let cos_o = self.theta_o.cos();
        let sin_o = self.theta_o.sin();
        2.0 * PI * (1.0 - cos_o)
            + (PI * 0.5)
                * (2.0 * theta_w * sin_o
                    - (self.theta_o - 2.0 * theta_w).cos()
                    - 2.0 * self.theta_o * sin_o
                    + cos_o)
    }
}

/// Merge two orientation bounds, as `merge(OrientationBounds)` in Cycles.
pub fn merge_orientation(a: OrientationBounds, b: OrientationBounds) -> OrientationBounds {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    let (a, b) = if b.theta_o > a.theta_o {
        (b, a)
    } else {
        (a, b)
    };
    let cos_ab = dot(a.axis, b.axis).clamp(-1.0, 1.0);
    let theta_d = cos_ab.acos();
    let theta_e = a.theta_e.max(b.theta_e);
    if a.theta_o + 5e-4 >= (theta_d + b.theta_o).min(PI) {
        return OrientationBounds {
            axis: a.axis,
            theta_o: a.theta_o,
            theta_e,
        };
    }
    let theta_o = (theta_d + a.theta_o + b.theta_o) * 0.5;
    if theta_o >= PI {
        return OrientationBounds {
            axis: a.axis,
            theta_o: PI,
            theta_e,
        };
    }
    let new_axis = if cos_ab < -0.9995 {
        // Any vector orthogonal to the axis is valid for opposite directions.
        let (u, _) = orthonormals(a.axis);
        u
    } else {
        let theta_r = theta_o - a.theta_o;
        let ortho = normalize_or(
            subtract(b.axis, scale(a.axis, cos_ab)),
            orthonormals(a.axis).0,
        );
        add(scale(a.axis, theta_r.cos()), scale(ortho, theta_r.sin()))
    };
    OrientationBounds {
        axis: new_axis,
        theta_o,
        theta_e,
    }
}

/// The cluster measure used by the split heuristic.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightTreeMeasure {
    /// The emitters' bounding box.
    pub bbox: Bounds,
    /// The merged orientation cone.
    pub bcone: OrientationBounds,
    /// The summed emitter energy.
    pub energy: f32,
}

impl Default for LightTreeMeasure {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl LightTreeMeasure {
    /// The empty measure.
    pub const EMPTY: Self = Self {
        bbox: Bounds::EMPTY,
        bcone: OrientationBounds::EMPTY,
        energy: 0.0,
    };

    /// True when the measure holds no energy.
    pub fn is_zero(&self) -> bool {
        self.energy == 0.0
    }

    /// Add another measure, skipping a zero-energy one.
    pub fn add(&mut self, other: &Self) {
        if !other.is_zero() {
            self.bbox.grow(&other.bbox);
            self.bcone = merge_orientation(self.bcone, other.bcone);
            self.energy += other.energy;
        }
    }

    /// The split cost of this cluster, as `LightTreeMeasure::calculate`.
    pub fn calculate(&self) -> f32 {
        if self.is_zero() {
            return 0.0;
        }
        let area = self.bbox.area();
        let area_measure = if area == 0.0 {
            length(self.bbox.size())
        } else {
            area
        };
        self.energy * area_measure * self.bcone.calculate_measure()
    }
}

/// One leaf-level emitter of the tree.
#[derive(Debug, Clone, PartialEq)]
pub struct LightTreeEmitter {
    /// Index of the light in the light set.
    pub light_index: usize,
    /// The emitter's centroid.
    pub centroid: [f32; 3],
    /// The emitter's bounding box.
    pub bbox: Bounds,
    /// The emitter's cone axis.
    pub axis: [f32; 3],
    /// The emitter's orientation bounds.
    pub theta_o: f32,
    /// The emitter's angular spread.
    pub theta_e: f32,
    /// The emitter's energy weight.
    pub energy: f32,
    /// The bit trail from the root to the leaf that holds the emitter.
    pub bit_trail: u32,
}

/// How a tree node branches or terminates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeNodeKind {
    /// An inner node with two children.
    Inner {
        /// The left child index.
        left: usize,
        /// The right child index.
        right: usize,
    },
    /// A leaf holding a run of emitters in the emitter array.
    Leaf {
        /// The first emitter index.
        first: usize,
        /// The number of emitters.
        count: usize,
    },
    /// The distant-light leaf, holding the run of sun emitters.
    Distant {
        /// The first emitter index.
        first: usize,
        /// The number of emitters.
        count: usize,
    },
}

/// One node of the flattened tree.
#[derive(Debug, Clone, PartialEq)]
pub struct LightTreeNode {
    /// The node's cluster measure.
    pub measure: LightTreeMeasure,
    /// The node's bit trail from the root.
    pub bit_trail: u32,
    /// The node's kind.
    pub kind: TreeNodeKind,
}

impl LightTreeNode {
    /// True when the node terminates in emitters.
    pub fn is_leaf(&self) -> bool {
        !matches!(self.kind, TreeNodeKind::Inner { .. })
    }

    /// The emitter run of a terminal node.
    pub fn emitter_range(&self) -> Option<(usize, usize)> {
        match self.kind {
            TreeNodeKind::Leaf { first, count } | TreeNodeKind::Distant { first, count } => {
                Some((first, count))
            }
            TreeNodeKind::Inner { .. } => None,
        }
    }
}

/// A sampled tree emitter and its selection density.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightTreeSample {
    /// The selected light's index in the light set.
    pub light_index: usize,
    /// The selected emitter's index in the tree emitter array.
    pub emitter_index: usize,
    /// The selection PDF for the emitter, including the leaf probability.
    pub pdf_selection: f32,
}

/// The flattened light tree.
#[derive(Debug, Clone)]
pub struct LightTree {
    /// All nodes, with the root at index zero when the tree is non-empty.
    pub nodes: Vec<LightTreeNode>,
    /// All emitters, in leaf order.
    pub emitters: Vec<LightTreeEmitter>,
    /// The root node index, or none when no light contributes.
    pub root: Option<usize>,
}

struct BuildEmitter {
    light_index: usize,
    centroid: [f32; 3],
    /// What the splits compare. Lamps in a regular grid give equal costs, so
    /// its box keeps the rounding of Cycles.
    measure: LightTreeMeasure,
    /// The box that holds the whole lamp, for the weights.
    bounds: Bounds,
    light_set: u64,
    bit_trail: u32,
}

impl LightTree {
    /// Build a tree from every contributing light in a light set.
    pub fn build(lights: &[LightRecord]) -> Self {
        let items: Vec<(usize, &LightRecord)> = lights.iter().enumerate().collect();
        Self::build_subset(&items)
    }

    /// Build a tree from a subset of lights, letting each emitter keep its
    /// original index in the full light list.
    pub fn build_subset(items: &[(usize, &LightRecord)]) -> Self {
        let mut local = Vec::new();
        let mut distant = Vec::new();
        for &(light_index, light) in items {
            if let Some(emitter) = build_emitter(light_index, light) {
                if light.kind == LightKind::Sun {
                    distant.push(emitter);
                } else {
                    local.push(emitter);
                }
            }
        }
        if local.is_empty() && distant.is_empty() {
            return Self {
                nodes: Vec::new(),
                emitters: Vec::new(),
                root: None,
            };
        }
        let local_count = local.len();
        let distant_count = distant.len();
        let mut emitters = local;
        // The root is created before its left subtree.
        let mut nodes = Vec::new();
        nodes.push(LightTreeNode {
            measure: LightTreeMeasure::EMPTY,
            bit_trail: 0,
            kind: TreeNodeKind::Inner { left: 0, right: 0 },
        });
        let left_root = recursive_build(&mut emitters, 0, local_count, &mut nodes, 0, 1);
        // The right child is the distant leaf, created after the local subtree.
        let mut distant_measure = LightTreeMeasure::EMPTY;
        for emitter in &distant {
            distant_measure.add(&emitter.measure);
        }
        // All emitters share the default light-link membership, so the stable
        // membership sort leaves their order unchanged.
        distant.sort_by_key(|emitter| emitter.light_set);
        let distant_first = emitters.len();
        emitters.extend(distant);
        for emitter in &mut emitters[distant_first..] {
            emitter.bit_trail = 1;
        }
        let right_index = nodes.len();
        nodes.push(LightTreeNode {
            measure: distant_measure,
            bit_trail: 1,
            kind: TreeNodeKind::Distant {
                first: distant_first,
                count: distant_count,
            },
        });
        let mut root_measure = nodes[left_root].measure;
        root_measure.add(&distant_measure);
        nodes[0] = LightTreeNode {
            measure: root_measure,
            bit_trail: 0,
            kind: TreeNodeKind::Inner {
                left: left_root,
                right: right_index,
            },
        };
        hold_every_lamp(&mut nodes, &emitters);
        Self {
            nodes,
            emitters: emitters
                .into_iter()
                .map(|emitter| LightTreeEmitter {
                    light_index: emitter.light_index,
                    centroid: emitter.centroid,
                    bbox: emitter.bounds,
                    axis: emitter.measure.bcone.axis,
                    theta_o: emitter.measure.bcone.theta_o,
                    theta_e: emitter.measure.bcone.theta_e,
                    energy: emitter.measure.energy,
                    bit_trail: emitter.bit_trail,
                })
                .collect(),
            root: Some(0),
        }
    }

    /// True when the tree holds no emitter.
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// The emitter index for a light, when the light is in the tree.
    pub fn emitter_for_light(&self, light_index: usize) -> Option<usize> {
        self.emitters
            .iter()
            .position(|emitter| emitter.light_index == light_index)
    }

    /// Sample one light from the tree at a surface point.
    ///
    /// The value is the selected light, emitter and selection PDF. None means
    /// no emitter has positive importance at this point.
    pub fn sample(
        &self,
        lights: &[LightRecord],
        point: [f32; 3],
        normal: [f32; 3],
        has_transmission: bool,
        rand_selection: f32,
    ) -> Option<LightTreeSample> {
        let mut node_index = self.root?;
        let mut rand = rand_selection;
        let mut pdf_leaf = 1.0_f32;
        let mut pdf_selection = 1.0_f32;
        loop {
            let node = &self.nodes[node_index];
            match node.kind {
                TreeNodeKind::Inner { left, right } => {
                    let left_probability = self.left_probability(
                        lights,
                        left,
                        right,
                        point,
                        normal,
                        has_transmission,
                    )?;
                    let mut selected = left as i64;
                    let mut discard = 0.0_f32;
                    let mut total = left_probability;
                    sample_reservoir(
                        right as i64,
                        1.0 - left_probability,
                        &mut selected,
                        &mut discard,
                        &mut total,
                        &mut rand,
                    );
                    let go_left = selected == left as i64;
                    node_index = if go_left { left } else { right };
                    pdf_leaf *= if go_left {
                        left_probability
                    } else {
                        1.0 - left_probability
                    };
                }
                TreeNodeKind::Leaf { first, count } | TreeNodeKind::Distant { first, count } => {
                    let (emitter, factor) = self.cluster_select_emitter(
                        lights,
                        first,
                        count,
                        &mut rand,
                        point,
                        normal,
                        has_transmission,
                    )?;
                    pdf_selection *= factor;
                    let pdf = pdf_selection * pdf_leaf;
                    return Some(LightTreeSample {
                        light_index: self.emitters[emitter].light_index,
                        emitter_index: emitter,
                        pdf_selection: pdf,
                    });
                }
            }
        }
    }

    /// The selection PDF of one emitter at a surface point.
    pub fn pdf(
        &self,
        lights: &[LightRecord],
        point: [f32; 3],
        normal: [f32; 3],
        has_transmission: bool,
        emitter_index: usize,
    ) -> f32 {
        let Some(mut node_index) = self.root else {
            return 0.0;
        };
        let Some(target) = self.emitters.get(emitter_index) else {
            return 0.0;
        };
        let mut bit_trail = target.bit_trail;
        let mut pdf = 1.0_f32;
        loop {
            let node = &self.nodes[node_index];
            match node.kind {
                TreeNodeKind::Inner { left, right } => {
                    let Some(left_probability) =
                        self.left_probability(lights, left, right, point, normal, has_transmission)
                    else {
                        return 0.0;
                    };
                    let go_left = (bit_trail & 1) == 0;
                    bit_trail >>= 1;
                    node_index = if go_left { left } else { right };
                    pdf *= if go_left {
                        left_probability
                    } else {
                        1.0 - left_probability
                    };
                    if pdf == 0.0 {
                        return 0.0;
                    }
                }
                TreeNodeKind::Leaf { first, count } | TreeNodeKind::Distant { first, count } => {
                    let mut target_max = 0.0_f32;
                    let mut target_min = 0.0_f32;
                    let mut total_max = 0.0_f32;
                    let mut total_min = 0.0_f32;
                    let mut num_has = 0_u32;
                    for offset in 0..count {
                        let emitter = first + offset;
                        let (max_importance, min_importance) = self.emitter_importance(
                            lights,
                            emitter,
                            point,
                            normal,
                            has_transmission,
                        );
                        if max_importance > 0.0 {
                            num_has += 1;
                        }
                        if emitter == emitter_index {
                            target_max = max_importance;
                            target_min = min_importance;
                        }
                        total_max += max_importance;
                        total_min += min_importance;
                    }
                    if target_max > 0.0 {
                        let min_factor = if total_min > 0.0 {
                            target_min / total_min
                        } else {
                            1.0 / num_has as f32
                        };
                        pdf *= 0.5 * (target_max / total_max + min_factor);
                    } else {
                        return 0.0;
                    }
                    return pdf;
                }
            }
        }
    }

    /// The selection PDF of a light at a surface point, or zero when the light
    /// is not in the tree.
    pub fn pdf_for_light(
        &self,
        lights: &[LightRecord],
        point: [f32; 3],
        normal: [f32; 3],
        has_transmission: bool,
        light_index: usize,
    ) -> f32 {
        match self.emitter_for_light(light_index) {
            Some(emitter) => self.pdf(lights, point, normal, has_transmission, emitter),
            None => 0.0,
        }
    }

    /// The probability of taking the left child of an inner node.
    fn left_probability(
        &self,
        lights: &[LightRecord],
        left: usize,
        right: usize,
        point: [f32; 3],
        normal: [f32; 3],
        has_transmission: bool,
    ) -> Option<f32> {
        let (max_left, min_left) =
            self.child_importance(lights, left, point, normal, has_transmission);
        let (max_right, min_right) =
            self.child_importance(lights, right, point, normal, has_transmission);
        let total_max = max_left + max_right;
        if total_max == 0.0 {
            return None;
        }
        let total_min = min_left + min_right;
        let probability_max = max_left / total_max;
        let probability_min = if total_min > 0.0 {
            min_left / total_min
        } else {
            let left_positive = if max_left > 0.0 { 1.0 } else { 0.0 };
            let right_zero = if max_right == 0.0 { 1.0 } else { 0.0 };
            0.5 * (left_positive + right_zero)
        };
        Some(0.5 * (probability_max + probability_min))
    }

    /// Select one emitter from a leaf with the two-bound reservoir.
    #[allow(clippy::too_many_arguments)]
    fn cluster_select_emitter(
        &self,
        lights: &[LightRecord],
        first: usize,
        count: usize,
        rand: &mut f32,
        point: [f32; 3],
        normal: [f32; 3],
        has_transmission: bool,
    ) -> Option<(usize, f32)> {
        // Index 0 is the maximum importance, index 1 the minimum importance.
        let mut selected_importance = [0.0_f32; 2];
        let mut total_importance = [0.0_f32; 2];
        let mut selected_index: i64 = -1;
        let sample_max = *rand > 0.5;
        *rand = *rand * 2.0 - if sample_max { 1.0 } else { 0.0 };
        let pool = if sample_max { 0 } else { 1 };
        let other = if sample_max { 1 } else { 0 };
        let mut has_importance = 0_u32;
        for offset in 0..count {
            let current = first + offset;
            let (max_importance, min_importance) =
                self.emitter_importance(lights, current, point, normal, has_transmission);
            let importance = [max_importance, min_importance];
            sample_reservoir(
                current as i64,
                importance[pool],
                &mut selected_index,
                &mut selected_importance[pool],
                &mut total_importance[pool],
                rand,
            );
            if selected_index == current as i64 {
                selected_importance[other] = importance[other];
            }
            total_importance[other] += importance[other];
            if importance[0] > 0.0 {
                has_importance |= 1_u32 << offset;
            }
        }
        if has_importance == 0 {
            return None;
        }
        if total_importance[1] == 0.0 {
            if sample_max {
                selected_importance[1] = 1.0;
                total_importance[1] = has_importance.count_ones() as f32;
            } else {
                selected_index = -1;
                let mut bits = has_importance;
                for offset in 0..count {
                    let current = first + offset;
                    let weight = (bits & 1) as f32;
                    sample_reservoir(
                        current as i64,
                        weight,
                        &mut selected_index,
                        &mut selected_importance[1],
                        &mut total_importance[1],
                        rand,
                    );
                    bits >>= 1;
                }
                let selected = usize::try_from(selected_index).ok()?;
                let (selected_max, _) =
                    self.emitter_importance(lights, selected, point, normal, has_transmission);
                selected_importance[0] = selected_max;
            }
        }
        let factor = 0.5
            * (selected_importance[0] / total_importance[0]
                + selected_importance[1] / total_importance[1]);
        let selected = usize::try_from(selected_index).ok()?;
        Some((selected, factor))
    }

    /// Importance of a child pointer: a single-emitter leaf uses the emitter
    /// importance, a multi-emitter node or inner node uses the node importance.
    fn child_importance(
        &self,
        lights: &[LightRecord],
        node_index: usize,
        point: [f32; 3],
        normal: [f32; 3],
        has_transmission: bool,
    ) -> (f32, f32) {
        let node = &self.nodes[node_index];
        match node.kind {
            TreeNodeKind::Inner { .. } => {
                self.node_importance(lights, node_index, point, normal, has_transmission)
            }
            TreeNodeKind::Leaf { first, count } | TreeNodeKind::Distant { first, count } => {
                if count == 1 {
                    self.emitter_importance(lights, first, point, normal, has_transmission)
                } else if count != 0 {
                    self.node_importance(lights, node_index, point, normal, has_transmission)
                } else {
                    (0.0, 0.0)
                }
            }
        }
    }

    /// Importance bounds of an internal or multi-emitter node.
    fn node_importance(
        &self,
        _lights: &[LightRecord],
        node_index: usize,
        point: [f32; 3],
        normal: [f32; 3],
        has_transmission: bool,
    ) -> (f32, f32) {
        let node = &self.nodes[node_index];
        let bcone = OrientationBounds {
            axis: node.measure.bcone.axis,
            theta_o: node.measure.bcone.theta_o,
            theta_e: node.measure.bcone.theta_e,
        };
        let bbox = node.measure.bbox;
        let (point_to_centroid, cos_theta_u, distance) =
            if matches!(node.kind, TreeNodeKind::Distant { .. }) {
                (
                    scale(bcone.axis, -1.0),
                    (bcone.theta_o + bcone.theta_e).cos(),
                    1.0_f32,
                )
            } else {
                let (centroid, reach) = bbox.middle_and_reach();
                let absolute = |value: [f32; 3]| [value[0].abs(), value[1].abs(), value[2].abs()];
                let visible = has_transmission
                    || (dot(normal, subtract(centroid, point)) + dot(absolute(normal), reach)
                        > 0.0);
                if !visible {
                    return (0.0, 0.0);
                }
                let offset = subtract(centroid, point);
                let (direction, mut distance) = normalize_len(offset);
                let distance_sq = length_squared(offset);
                let radius_sq = length_squared(reach);
                let cos_theta_u = if distance_sq <= radius_sq {
                    -1.0
                } else {
                    (1.0 - radius_sq / distance_sq).max(0.0).sqrt()
                };
                let half_diagonal = length(reach);
                if distance + half_diagonal < SHORTEST_LENGTH {
                    // Every lamp is a point at the shading point itself, where
                    // it gives no light.
                    return (0.0, 0.0);
                }
                distance = distance.max(0.5 * half_diagonal);
                (direction, cos_theta_u, distance)
            };
        light_tree_importance(
            normal,
            has_transmission,
            point_to_centroid,
            cos_theta_u,
            bcone,
            distance,
            distance,
            node.measure.energy,
        )
    }

    /// Importance bounds of one emitter.
    pub fn emitter_importance(
        &self,
        lights: &[LightRecord],
        emitter_index: usize,
        point: [f32; 3],
        normal: [f32; 3],
        has_transmission: bool,
    ) -> (f32, f32) {
        let Some(emitter) = self.emitters.get(emitter_index) else {
            return (0.0, 0.0);
        };
        let Some(light) = lights.get(emitter.light_index) else {
            return (0.0, 0.0);
        };
        if light.kind == LightKind::Sun {
            let toward_light = normalize_or(light.direction, [0.0, 0.0, 1.0]);
            let bcone = OrientationBounds {
                axis: scale(toward_light, -1.0),
                theta_o: emitter.theta_o,
                theta_e: emitter.theta_e,
            };
            let cos_theta_u = emitter.theta_e.cos();
            return light_tree_importance(
                normal,
                has_transmission,
                toward_light,
                cos_theta_u,
                bcone,
                1.0,
                1.0,
                emitter.energy,
            );
        }
        let centroid = light.position;
        let axis = match light.kind {
            LightKind::Point => normalize_or(subtract(point, centroid), [0.0, 0.0, 1.0]),
            LightKind::Spot | LightKind::Area => normalize_or(light.direction, [0.0, -1.0, 0.0]),
            LightKind::Sun => unreachable!("handled above"),
        };
        let bcone = OrientationBounds {
            axis,
            theta_o: emitter.theta_o,
            theta_e: emitter.theta_e,
        };
        let (point_to_centroid, distance) = normalize_len(subtract(centroid, point));
        match light.kind {
            LightKind::Point => {
                let Some(span) = SphereSpan::new(light.radius.max(0.0), distance) else {
                    return (0.0, 0.0);
                };
                let point_bcone = OrientationBounds {
                    axis: bcone.axis,
                    theta_o: 0.0,
                    theta_e: bcone.theta_e,
                };
                light_tree_importance(
                    normal,
                    has_transmission,
                    point_to_centroid,
                    span.cos_theta_u,
                    point_bcone,
                    span.max_distance,
                    span.min_distance,
                    emitter.energy,
                )
            }
            LightKind::Spot => {
                let Some(span) = SphereSpan::new(light.radius.max(0.0), distance) else {
                    return (0.0, 0.0);
                };
                let axis_to_point = scale(point_to_centroid, -1.0);
                let cos_axis_point = dot(bcone.axis, axis_to_point).clamp(-1.0, 1.0);
                let cos_min_outgoing_angle = (cos_axis_point.acos() - span.cos_theta_u.acos())
                    .max(0.0)
                    .cos();
                let energy = emitter.energy
                    * spot_attenuation(
                        cos_min_outgoing_angle,
                        bcone.theta_e.cos(),
                        light.spot_smooth,
                    );
                light_tree_importance(
                    normal,
                    has_transmission,
                    point_to_centroid,
                    span.cos_theta_u,
                    bcone,
                    span.max_distance,
                    span.min_distance,
                    energy,
                )
            }
            LightKind::Area => {
                let (extent_u, extent_v) = light.area_sides();
                let mut bound_cos = f32::MAX;
                let mut max_distance = distance;
                for corner_index in 0..4_u32 {
                    let su = if corner_index & 1 != 0 { 0.5 } else { -0.5 };
                    let sv = if corner_index & 2 != 0 { 0.5 } else { -0.5 };
                    let corner = add(centroid, add(scale(extent_u, su), scale(extent_v, sv)));
                    let (point_to_corner, corner_distance) = normalize_len(subtract(corner, point));
                    bound_cos = bound_cos.min(dot(point_to_centroid, point_to_corner));
                    max_distance = max_distance.max(corner_distance);
                }
                let front_facing = dot(bcone.axis, point_to_centroid) < 0.0;
                let above_surface = dot(normal, subtract(centroid, point))
                    + dot(normal, extent_u).abs()
                    + dot(normal, extent_v).abs()
                    > 0.0;
                // A surface that transmits can receive the lamp from either side.
                let visible = has_transmission || front_facing && above_surface;
                // The lamp gives nothing in its own plane, where its centre is
                // at the point.
                if !visible || distance == 0.0 {
                    return (0.0, 0.0);
                }
                light_tree_importance(
                    normal,
                    has_transmission,
                    point_to_centroid,
                    bound_cos,
                    bcone,
                    max_distance.max(SHORTEST_LENGTH),
                    distance.max(SHORTEST_LENGTH),
                    emitter.energy,
                )
            }
            LightKind::Sun => unreachable!("handled above"),
        }
    }
}

/// How much of the view a lamp's sphere covers from a distance, and the
/// distances that bound its light.
struct SphereSpan {
    /// The cosine of the angle that the sphere covers around its centre.
    cos_theta_u: f32,
    /// The distance of the lower importance bound.
    max_distance: f32,
    /// The distance of the upper importance bound.
    min_distance: f32,
}

impl SphereSpan {
    /// The span of a sphere whose centre is `distance` away. A lamp with no
    /// size has a zero radius, and at the point itself it has no span and gives
    /// no light.
    fn new(radius: f32, distance: f32) -> Option<Self> {
        if distance.max(radius) < SHORTEST_LENGTH {
            return None;
        }
        Some(if distance > radius {
            // The sphere looks like a disk of the same angle.
            let cos_theta_u = cos_from_sin(radius / distance);
            Self {
                cos_theta_u,
                max_distance: distance / cos_theta_u.max(f32::MIN_POSITIVE),
                min_distance: distance,
            }
        } else {
            // From the inside the sphere covers every direction. Cycles packs
            // the radiance scale into the distance.
            let scaled = radius / std::f32::consts::SQRT_2;
            Self {
                cos_theta_u: -1.0,
                max_distance: scaled,
                min_distance: scaled,
            }
        })
    }
}

/// The Cycles importance formula for one cluster or emitter.
#[allow(clippy::too_many_arguments)]
fn light_tree_importance(
    normal: [f32; 3],
    has_transmission: bool,
    point_to_centroid: [f32; 3],
    cos_theta_u: f32,
    bcone: OrientationBounds,
    max_distance: f32,
    min_distance: f32,
    energy: f32,
) -> (f32, f32) {
    let sin_theta_u = sin_from_cos(cos_theta_u);
    let cos_theta_i = if has_transmission {
        dot(point_to_centroid, normal).abs()
    } else {
        dot(point_to_centroid, normal)
    };
    let sin_theta_i = sin_from_cos(cos_theta_i);
    let cos_min_incidence_angle = if cos_theta_i >= cos_theta_u {
        1.0
    } else {
        cos_theta_i * cos_theta_u + sin_theta_i * sin_theta_u
    };
    if !has_transmission && cos_min_incidence_angle < 0.0 {
        return (0.0, 0.0);
    }
    let cos_max_incidence_angle = (cos_theta_i * cos_theta_u - sin_theta_i * sin_theta_u).max(0.0);

    let opposite = scale(point_to_centroid, -1.0);
    let (cos_theta, sin_theta) = if bcone.axis == opposite {
        (1.0, 0.0)
    } else {
        let cosine = dot(bcone.axis, opposite);
        (cosine, sin_from_cos(cosine))
    };
    let cos_theta_minus_theta_u = cos_theta * cos_theta_u + sin_theta * sin_theta_u;
    let (sin_theta_o, cos_theta_o) = bcone.theta_o.sin_cos();
    let cos_min_outgoing_angle =
        if cos_theta >= cos_theta_u || cos_theta_minus_theta_u >= cos_theta_o {
            1.0
        } else if bcone.theta_o + bcone.theta_e > PI
            || cos_theta_minus_theta_u > (bcone.theta_o + bcone.theta_e).cos()
        {
            let sin_theta_minus_theta_u = sin_from_cos(cos_theta_minus_theta_u);
            cos_theta_minus_theta_u * cos_theta_o + sin_theta_minus_theta_u * sin_theta_o
        } else {
            return (0.0, 0.0);
        };
    let max_importance = (cos_min_incidence_angle * energy * cos_min_outgoing_angle
        / (min_distance * min_distance))
        .abs();
    let cos_theta_plus_theta_u = cos_theta * cos_theta_u - sin_theta * sin_theta_u;
    let min_importance = if bcone.theta_e - bcone.theta_o < 0.0
        || cos_theta < 0.0
        || cos_theta_u < 0.0
        || cos_theta_plus_theta_u < (bcone.theta_e - bcone.theta_o).cos()
    {
        0.0
    } else {
        let sin_theta_plus_theta_u = sin_from_cos(cos_theta_plus_theta_u);
        let cos_max_outgoing_angle =
            cos_theta_plus_theta_u * cos_theta_o - sin_theta_plus_theta_u * sin_theta_o;
        (cos_max_incidence_angle * energy * cos_max_outgoing_angle / (max_distance * max_distance))
            .abs()
    };
    (max_importance, min_importance)
}

/// Weighted reservoir update from `light_tree_cluster_select_emitter`.
fn sample_reservoir(
    current_index: i64,
    current_weight: f32,
    selected_index: &mut i64,
    selected_weight: &mut f32,
    total_weight: &mut f32,
    rand: &mut f32,
) {
    if current_weight <= 0.0 || current_weight.is_nan() {
        return;
    }
    *total_weight += current_weight;
    if *selected_index == -1 {
        *selected_index = current_index;
        *selected_weight = current_weight;
        return;
    }
    let threshold = current_weight / *total_weight;
    if *rand <= threshold {
        *selected_index = current_index;
        *selected_weight = current_weight;
        *rand /= threshold;
    } else {
        *rand = (*rand - threshold) / (1.0 - threshold);
    }
    *rand = saturate(*rand);
}

fn saturate(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

fn sin_from_cos(cosine: f32) -> f32 {
    (1.0 - cosine * cosine).max(0.0).sqrt()
}

fn cos_from_sin(sine: f32) -> f32 {
    (1.0 - sine * sine).max(0.0).sqrt()
}

fn normalize_len(value: [f32; 3]) -> ([f32; 3], f32) {
    let magnitude = length(value);
    if magnitude > 0.0 {
        (scale(value, 1.0 / magnitude), magnitude)
    } else {
        ([0.0; 3], 0.0)
    }
}

/// Build one emitter measure from a light record.
fn build_emitter(light_index: usize, light: &LightRecord) -> Option<BuildEmitter> {
    let strength = scale(light.color, light.watts);
    if strength == [0.0, 0.0, 0.0] {
        return None;
    }
    if light.kind == LightKind::Area
        && (light.extent == crate::light::Extent::Delta
            || light.area[0] <= 0.0
            || light.area[1] <= 0.0)
    {
        return None;
    }
    let average_abs = (strength[0].abs() + strength[1].abs() + strength[2].abs()) / 3.0;
    let energy = match light.kind {
        LightKind::Area => average_abs / PI,
        LightKind::Point | LightKind::Spot => average_abs * 0.25 / PI,
        LightKind::Sun => average_abs,
    };
    let centroid = light.position;
    let axis = match light.kind {
        LightKind::Sun => {
            let toward = normalize_or(light.direction, [0.0, 0.0, 1.0]);
            scale(toward, -1.0)
        }
        LightKind::Point => normalize_or(light.direction, [0.0, -1.0, 0.0]),
        LightKind::Spot | LightKind::Area => normalize_or(light.direction, [0.0, -1.0, 0.0]),
    };
    let (theta_o, theta_e) = match light.kind {
        LightKind::Point => (PI, std::f32::consts::FRAC_PI_2),
        LightKind::Spot => {
            let half_angle = light.cos_outer.clamp(-1.0, 1.0).acos();
            (0.0, half_angle.min(std::f32::consts::FRAC_PI_2))
        }
        LightKind::Area => (0.0, std::f32::consts::FRAC_PI_2),
        LightKind::Sun => (0.0, 0.0),
    };
    let half = match light.kind {
        LightKind::Point | LightKind::Spot => Some([light.radius.max(0.0); 3]),
        LightKind::Area => {
            let (width, height) = light.area_sides();
            let half = |axis: usize| 0.5 * (width[axis].abs() + height[axis].abs());
            Some(std::array::from_fn(half))
        }
        LightKind::Sun => None,
    };
    let bbox = half.map_or(Bounds::EMPTY, |half| Bounds::around(centroid, half));
    let bounds = half.map_or(Bounds::EMPTY, |half| Bounds::holding(centroid, half));
    Some(BuildEmitter {
        light_index,
        centroid,
        measure: LightTreeMeasure {
            bbox,
            bcone: OrientationBounds {
                axis,
                theta_o,
                theta_e,
            },
            energy,
        },
        bounds,
        light_set: 1,
        bit_trail: 0,
    })
}

/// Give each node of a finished tree the box that holds all of its lamps.
fn hold_every_lamp(nodes: &mut [LightTreeNode], emitters: &[BuildEmitter]) {
    // A node comes before its children.
    for index in (0..nodes.len()).rev() {
        let mut bbox = Bounds::EMPTY;
        match nodes[index].kind {
            TreeNodeKind::Inner { left, right } => {
                bbox.grow(&nodes[left].measure.bbox);
                bbox.grow(&nodes[right].measure.bbox);
            }
            TreeNodeKind::Leaf { first, count } | TreeNodeKind::Distant { first, count } => {
                for emitter in &emitters[first..first + count] {
                    bbox.grow(&emitter.bounds);
                }
            }
        }
        nodes[index].measure.bbox = bbox;
    }
}

/// One split candidate's bucket measure.
#[derive(Default, Clone)]
struct Bucket {
    measure: LightTreeMeasure,
    count: usize,
}

impl Bucket {
    fn add(&mut self, emitter: &BuildEmitter) {
        self.measure.add(&emitter.measure);
        self.count += 1;
    }
}

/// Recursive builder mirroring `LightTree::recursive_build` and `should_split`.
fn recursive_build(
    emitters: &mut [BuildEmitter],
    start: usize,
    end: usize,
    nodes: &mut Vec<LightTreeNode>,
    bit_trail: u32,
    depth: u32,
) -> usize {
    // The node takes its place before its children; its content follows below.
    let node_index = nodes.len();
    nodes.push(LightTreeNode {
        measure: LightTreeMeasure::EMPTY,
        bit_trail,
        kind: TreeNodeKind::Leaf {
            first: start,
            count: 0,
        },
    });
    let mut middle = start;
    let mut split_dim: Option<usize> = None;
    let mut measure = LightTreeMeasure::EMPTY;
    let split = should_split(
        emitters,
        start,
        end,
        &mut middle,
        &mut measure,
        &mut split_dim,
    );
    if split {
        if let Some(dim) = split_dim {
            libcxx_nth_element(emitters, start, middle, end, dim);
        }
        let left = recursive_build(emitters, start, middle, nodes, bit_trail, depth + 1);
        let right = recursive_build(
            emitters,
            middle,
            end,
            nodes,
            bit_trail | (1_u32 << depth),
            depth + 1,
        );
        nodes[node_index] = LightTreeNode {
            measure,
            bit_trail,
            kind: TreeNodeKind::Inner { left, right },
        };
    } else {
        // All emitters share the default light-link set, so the leaf's
        // membership sort leaves their order unchanged.
        for emitter in &mut emitters[start..end] {
            emitter.light_set = 1;
        }
        nodes[node_index] = LightTreeNode {
            measure,
            bit_trail,
            kind: TreeNodeKind::Leaf {
                first: start,
                count: end - start,
            },
        };
        for emitter in &mut emitters[start..end] {
            emitter.bit_trail = bit_trail;
        }
    }
    node_index
}

/// The split test from `LightTree::should_split`, including the bucket count
/// and the strict best-cost comparison.
fn should_split(
    emitters: &[BuildEmitter],
    start: usize,
    end: usize,
    middle: &mut usize,
    measure: &mut LightTreeMeasure,
    split_dim: &mut Option<usize>,
) -> bool {
    let num_emitters = end - start;
    if num_emitters < 2 {
        if num_emitters == 1 {
            *measure = emitters[start].measure;
        }
        return false;
    }
    *middle = (start + end) / 2;
    let mut centroid_bbox = Bounds::EMPTY;
    for emitter in &emitters[start..end] {
        centroid_bbox.grow_point(emitter.centroid);
    }
    let extent = centroid_bbox.size();
    let max_extent = extent[0].max(extent[1]).max(extent[2]).max(0.0);
    let mut total_cost = 0.0_f32;
    let mut min_cost = f32::MAX;
    for dim in 0..3 {
        let mut buckets = vec![Bucket::default(); NUM_BUCKETS];
        let inv_extent;
        if centroid_bbox.size()[dim] == 0.0 {
            if dim != 0 {
                continue;
            }
            inv_extent = f32::MAX;
            for emitter in &emitters[start..end] {
                buckets[0].add(emitter);
            }
        } else {
            inv_extent = 1.0 / centroid_bbox.size()[dim];
            for emitter in &emitters[start..end] {
                let bucket_index = NUM_BUCKETS as f32
                    * (emitter.centroid[dim] - centroid_bbox.min[dim])
                    * inv_extent;
                let index = (bucket_index as isize).clamp(0, (NUM_BUCKETS - 1) as isize) as usize;
                buckets[index].add(emitter);
            }
        }
        let mut left_buckets = vec![Bucket::default(); NUM_BUCKETS - 1];
        {
            let mut accumulated = Bucket::default();
            for index in 0..NUM_BUCKETS - 1 {
                accumulated.measure.add(&buckets[index].measure);
                accumulated.count += buckets[index].count;
                left_buckets[index] = accumulated.clone();
            }
        }
        if dim == 0 {
            *measure = left_buckets[NUM_BUCKETS - 2].measure;
            measure.add(&buckets[NUM_BUCKETS - 1].measure);
            if centroid_bbox.size() == [0.0; 3] {
                break;
            }
            if centroid_bbox.size()[dim] == 0.0 {
                continue;
            }
            total_cost = measure.calculate();
            if total_cost == 0.0 {
                break;
            }
        }
        let mut right_measures = vec![LightTreeMeasure::EMPTY; NUM_BUCKETS - 1];
        right_measures[NUM_BUCKETS - 2] = buckets[NUM_BUCKETS - 1].measure;
        for index in (0..NUM_BUCKETS - 2).rev() {
            let mut combined = right_measures[index + 1];
            combined.add(&buckets[index + 1].measure);
            right_measures[index] = combined;
        }
        let regularization = max_extent * inv_extent;
        for split in 0..NUM_BUCKETS - 1 {
            let left_cost = left_buckets[split].measure.calculate();
            let right_cost = right_measures[split].calculate();
            let cost = regularization * (left_cost + right_cost);
            if cost < total_cost && cost < min_cost {
                min_cost = cost;
                *split_dim = Some(dim);
                *middle = start + left_buckets[split].count;
            }
        }
    }
    min_cost < total_cost || num_emitters > MAX_LIGHTS_IN_LEAF
}

/// The libc++ `std::nth_element` used by Cycles' builder, so ties and the
/// resulting partition follow the same order.
///
/// It makes the swaps of libc++ in the same order. libc++ also stops early when
/// a run is already sorted, which saves time and moves nothing.
fn libcxx_nth_element(
    emitters: &mut [BuildEmitter],
    mut first: usize,
    nth: usize,
    mut last: usize,
    dim: usize,
) {
    const LIMIT: usize = 7;
    loop {
        if nth == last {
            return;
        }
        let len = last - first;
        if len == 3 {
            sort3(emitters, first, first + 1, last - 1, dim);
            return;
        }
        if len <= LIMIT {
            selection_sort(emitters, first, last, dim);
            return;
        }
        let mut pivot = first + len / 2;
        sort3(emitters, first, pivot, last - 1, dim);
        let mut high = last;
        if !less(emitters, first, pivot, dim) {
            // The first emitter ties with the pivot, so it needs a smaller one
            // in its place.
            let smaller = (first..high)
                .rev()
                .find(|&at| less(emitters, at, pivot, dim));
            let Some(smaller) = smaller else {
                // No emitter is smaller than the first one.
                let above = part_ties(emitters, first, last, dim);
                if nth < above {
                    return;
                }
                first = above;
                continue;
            };
            emitters.swap(first, smaller);
            high = smaller;
        }
        // The pivot stops the search upward and the first emitter the search
        // downward.
        let mut low = first;
        loop {
            low = (low..last)
                .find(|&at| !less(emitters, at, pivot, dim))
                .expect("the pivot is not below itself");
            high = (first..high)
                .rev()
                .find(|&at| less(emitters, at, pivot, dim))
                .expect("the first emitter is below the pivot");
            if low >= high {
                break;
            }
            emitters.swap(low, high);
            if pivot == low {
                pivot = high;
            }
        }
        if less(emitters, pivot, low, dim) {
            emitters.swap(low, pivot);
        }
        match nth.cmp(&low) {
            Ordering::Less => last = low,
            Ordering::Equal => return,
            Ordering::Greater => first = low + 1,
        }
    }
}

/// Put the emitters that tie with the first one before the others, when no
/// emitter is smaller. The result is where the others start.
fn part_ties(emitters: &mut [BuildEmitter], first: usize, last: usize, dim: usize) -> usize {
    let mut low = first;
    let mut high = last - 1;
    if !less(emitters, first, high, dim) {
        // A larger emitter at the end stops the search upward.
        let larger = (first..high).find(|&at| less(emitters, first, at, dim));
        let Some(larger) = larger else {
            return last;
        };
        emitters.swap(larger, high);
        low = larger;
    }
    loop {
        low = (low..last)
            .find(|&at| less(emitters, first, at, dim))
            .expect("the last emitter is larger");
        high = (first..high)
            .rev()
            .find(|&at| !less(emitters, first, at, dim))
            .expect("the first emitter ties with itself");
        if low >= high {
            return low;
        }
        emitters.swap(low, high);
    }
}

fn less(emitters: &[BuildEmitter], a: usize, b: usize, dim: usize) -> bool {
    emitters[a].centroid[dim] < emitters[b].centroid[dim]
}

/// Sort three emitters, with the swaps that libc++ makes.
fn sort3(emitters: &mut [BuildEmitter], x: usize, y: usize, z: usize, dim: usize) {
    if !less(emitters, y, x, dim) {
        if less(emitters, z, y, dim) {
            emitters.swap(y, z);
            if less(emitters, y, x, dim) {
                emitters.swap(x, y);
            }
        }
    } else if less(emitters, z, y, dim) {
        emitters.swap(x, z);
    } else {
        emitters.swap(x, y);
        if less(emitters, z, y, dim) {
            emitters.swap(y, z);
        }
    }
}

fn selection_sort(emitters: &mut [BuildEmitter], first: usize, last: usize, dim: usize) {
    for index in first..last {
        let mut minimum = index;
        for candidate in index..last {
            if less(emitters, candidate, minimum, dim) {
                minimum = candidate;
            }
        }
        emitters.swap(index, minimum);
    }
}

/// The light tree's default max-leaf builder used by the light set.
impl Default for LightTree {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            emitters: Vec::new(),
            root: None,
        }
    }
}

#[cfg(test)]
mod tests;
