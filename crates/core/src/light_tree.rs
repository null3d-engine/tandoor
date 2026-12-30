//! The Cycles-equivalent light tree: construction, selection and PDFs.
//!
//! The construction mirrors `scene/light_tree.cpp` from Cycles 5.3, including
//! the twelve-bucket surface-area-orientation heuristic and the leaf limit of
//! eight emitters. The runtime importance and traversal mirror
//! `kernel/light/tree.h`, so the selection density a sample divides by matches
//! the density that produced it.

use crate::bake::LightKind;
use crate::light::{
    LightRecord, PI, add, dot, length, length_squared, normalize_or, orthonormals, scale,
    spot_attenuation, subtract,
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

    /// Grow the box to include one point.
    pub fn grow_point(&mut self, point: [f32; 3]) {
        for (axis, &coordinate) in point.iter().enumerate() {
            self.min[axis] = self.min[axis].min(coordinate);
            self.max[axis] = self.max[axis].max(coordinate);
        }
    }

    /// Grow the box to include another box.
    pub fn grow(&mut self, other: &Self) {
        self.grow_point(other.min);
        self.grow_point(other.max);
    }

    /// The box's edge lengths.
    pub fn size(&self) -> [f32; 3] {
        subtract(self.max, self.min)
    }

    /// The box's surface-area measure: the sum of its three face pairs' areas.
    pub fn area(&self) -> f32 {
        let extent = self.size();
        extent[0] * extent[1] + extent[1] * extent[2] + extent[2] * extent[0]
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
    measure: LightTreeMeasure,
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
        Self {
            nodes,
            emitters: emitters
                .into_iter()
                .map(|emitter| LightTreeEmitter {
                    light_index: emitter.light_index,
                    centroid: emitter.centroid,
                    bbox: emitter.measure.bbox,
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
        if count > 1 {
            *rand = *rand * 2.0 - if sample_max { 1.0 } else { 0.0 };
        }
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
                let centroid = scale(add(bbox.min, bbox.max), 0.5);
                let bbox_extent = subtract(bbox.max, centroid);
                let absolute = |value: [f32; 3]| [value[0].abs(), value[1].abs(), value[2].abs()];
                let visible = has_transmission
                    || (dot(normal, subtract(centroid, point))
                        + dot(absolute(normal), absolute(bbox_extent))
                        > 0.0);
                if !visible {
                    return (0.0, 0.0);
                }
                let offset = subtract(centroid, point);
                let (direction, mut distance) = normalize_len(offset);
                let distance_sq = length_squared(offset);
                let radius_sq = length_squared(subtract(bbox.max, centroid));
                let cos_theta_u = if distance_sq <= radius_sq {
                    -1.0
                } else {
                    (1.0 - radius_sq / distance_sq).max(0.0).sqrt()
                };
                distance = distance.max(0.5 * length(subtract(centroid, bbox.max)));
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
            let cos_theta_u = (emitter.theta_o + emitter.theta_e).cos();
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
        let (point_to_centroid, min_distance) = normalize_len(subtract(centroid, point));
        let radius = light.radius.max(0.0);
        let is_sphere = radius > 0.0 && matches!(light.kind, LightKind::Point | LightKind::Spot);
        let mut max_distance = min_distance;
        let mut min_param_distance = min_distance;
        let cos_theta_u;
        match light.kind {
            LightKind::Point => {
                if is_sphere {
                    if min_distance > radius {
                        cos_theta_u = cos_from_sin(radius / min_distance);
                        max_distance = min_distance / cos_theta_u.max(f32::MIN_POSITIVE);
                    } else {
                        cos_theta_u = -1.0;
                        max_distance = radius / std::f32::consts::SQRT_2;
                        min_param_distance = max_distance;
                    }
                } else {
                    let hypotenuse = (radius * radius + min_distance * min_distance).sqrt();
                    cos_theta_u = if hypotenuse > 0.0 {
                        min_distance / hypotenuse
                    } else {
                        1.0
                    };
                    max_distance = hypotenuse;
                }
                let point_bcone = OrientationBounds {
                    axis: bcone.axis,
                    theta_o: 0.0,
                    theta_e: bcone.theta_e,
                };
                light_tree_importance(
                    normal,
                    has_transmission,
                    point_to_centroid,
                    cos_theta_u,
                    point_bcone,
                    max_distance,
                    min_param_distance,
                    emitter.energy,
                )
            }
            LightKind::Spot => {
                if is_sphere {
                    if min_distance > radius {
                        cos_theta_u = cos_from_sin(radius / min_distance);
                        max_distance = min_distance / cos_theta_u.max(f32::MIN_POSITIVE);
                    } else {
                        cos_theta_u = -1.0;
                        max_distance = radius / std::f32::consts::SQRT_2;
                        min_param_distance = max_distance;
                    }
                } else {
                    let hypotenuse = (radius * radius + min_distance * min_distance).sqrt();
                    cos_theta_u = if hypotenuse > 0.0 {
                        min_distance / hypotenuse
                    } else {
                        1.0
                    };
                    max_distance = hypotenuse;
                }
                let axis_to_point = scale(point_to_centroid, -1.0);
                let cos_axis_point = dot(bcone.axis, axis_to_point).clamp(-1.0, 1.0);
                let cos_theta_u_clamped = cos_theta_u.clamp(-1.0, 1.0);
                let cos_min_outgoing_angle = (cos_axis_point.acos() - cos_theta_u_clamped.acos())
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
                    cos_theta_u,
                    bcone,
                    max_distance,
                    min_param_distance,
                    energy,
                )
            }
            LightKind::Area => {
                let (extent_u, extent_v) = light.area_sides();
                let mut bound_cos = f32::MAX;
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
                if !(front_facing && above_surface) {
                    return (0.0, 0.0);
                }
                light_tree_importance(
                    normal,
                    has_transmission,
                    point_to_centroid,
                    bound_cos,
                    bcone,
                    max_distance,
                    min_param_distance,
                    emitter.energy,
                )
            }
            LightKind::Sun => unreachable!("handled above"),
        }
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
    // Nothing with a size can be this near: this is a lamp with no size at the
    // point itself, or a rectangle seen edge-on from its centre. It gives the
    // point no light, and an infinite weight would hide every other lamp.
    if min_distance <= 0.0 {
        return (0.0, 0.0);
    }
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
    let mut bbox = Bounds::EMPTY;
    match light.kind {
        LightKind::Point | LightKind::Spot => {
            let radius = light.radius.max(0.0);
            bbox.grow_point(add(centroid, [-radius; 3]));
            bbox.grow_point(add(centroid, [radius; 3]));
        }
        LightKind::Area => {
            let (width, height) = light.area_sides();
            for (su, sv) in [(-0.5, -0.5), (0.5, -0.5), (-0.5, 0.5), (0.5, 0.5)] {
                let corner = add(centroid, add(scale(width, su), scale(height, sv)));
                bbox.grow_point(corner);
            }
        }
        LightKind::Sun => {}
    }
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
        light_set: 1,
        bit_trail: 0,
    })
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
    let node_index = nodes.len();
    nodes.push(LightTreeNode {
        measure: LightTreeMeasure::EMPTY,
        bit_trail,
        kind: TreeNodeKind::Leaf {
            first: start,
            count: end - start,
        },
    });
    let mut middle = (start + end) / 2;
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
        let mut right_buckets = vec![Bucket::default(); NUM_BUCKETS - 1];
        right_buckets[NUM_BUCKETS - 2].measure = buckets[NUM_BUCKETS - 1].measure;
        right_buckets[NUM_BUCKETS - 2].count = buckets[NUM_BUCKETS - 1].count;
        for index in (0..NUM_BUCKETS - 2).rev() {
            let mut combined = right_buckets[index + 1].measure;
            combined.add(&buckets[index + 1].measure);
            right_buckets[index].measure = combined;
            right_buckets[index].count = right_buckets[index + 1].count + buckets[index + 1].count;
        }
        let regularization = max_extent * inv_extent;
        for split in 0..NUM_BUCKETS - 1 {
            let left_cost = left_buckets[split].measure.calculate();
            let right_cost = right_buckets[split].measure.calculate();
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
        match len {
            0 | 1 => return,
            2 => {
                if less(emitters, last - 1, first, dim) {
                    emitters.swap(first, last - 1);
                }
                return;
            }
            3 => {
                sort3(emitters, first, first + 1, last - 1, dim);
                return;
            }
            _ => {}
        }
        if len <= LIMIT {
            selection_sort(emitters, first, last, dim);
            return;
        }
        let mut m = first + len / 2;
        let lm1 = last - 1;
        let mut swaps = sort3(emitters, first, m, lm1, dim);
        let mut i = first;
        let mut j = lm1;
        if !less(emitters, i, m, dim) {
            if nth_element_find_guard(emitters, &mut i, &mut j, m, dim) {
                emitters.swap(i, j);
                swaps += 1;
            } else {
                i += 1;
                j = last - 1;
                if !less(emitters, first, j, dim) {
                    loop {
                        if i == j {
                            return;
                        } else if less(emitters, first, i, dim) {
                            emitters.swap(i, j);
                            swaps += 1;
                            i += 1;
                            break;
                        }
                        i += 1;
                    }
                }
                if i == j {
                    return;
                }
                loop {
                    while !less(emitters, first, i, dim) {
                        i += 1;
                        if i == last {
                            break;
                        }
                    }
                    loop {
                        j -= 1;
                        if !less(emitters, first, j, dim) {
                            break;
                        }
                        if j == first {
                            break;
                        }
                    }
                    if i >= j {
                        break;
                    }
                    emitters.swap(i, j);
                    swaps += 1;
                    i += 1;
                }
                if nth < i {
                    return;
                }
                first = i;
                continue;
            }
        }
        i += 1;
        if i < j {
            loop {
                while less(emitters, i, m, dim) {
                    i += 1;
                    if i == last {
                        break;
                    }
                }
                loop {
                    j -= 1;
                    if less(emitters, j, m, dim) || j == first {
                        break;
                    }
                }
                if i >= j {
                    break;
                }
                emitters.swap(i, j);
                swaps += 1;
                if m == i {
                    m = j;
                }
                i += 1;
            }
        }
        if i != m && less(emitters, m, i, dim) {
            emitters.swap(i, m);
            swaps += 1;
        }
        if nth == i {
            return;
        }
        if swaps == 0 {
            if nth < i {
                let mut check = first;
                let mut previous = first;
                loop {
                    check += 1;
                    if check == i {
                        return;
                    }
                    if less(emitters, check, previous, dim) {
                        break;
                    }
                    previous = check;
                }
            } else {
                let mut check = i;
                let mut previous = i;
                loop {
                    check += 1;
                    if check == last {
                        return;
                    }
                    if less(emitters, check, previous, dim) {
                        break;
                    }
                    previous = check;
                }
            }
        }
        if nth < i {
            last = i;
        } else {
            i += 1;
            first = i;
        }
    }
}

fn less(emitters: &[BuildEmitter], a: usize, b: usize, dim: usize) -> bool {
    emitters[a].centroid[dim] < emitters[b].centroid[dim]
}

fn sort3(emitters: &mut [BuildEmitter], x: usize, y: usize, z: usize, dim: usize) -> u32 {
    if !less(emitters, y, x, dim) {
        if !less(emitters, z, y, dim) {
            return 0;
        }
        emitters.swap(y, z);
        if less(emitters, y, x, dim) {
            emitters.swap(x, y);
        }
        return 1;
    }
    if less(emitters, z, y, dim) {
        emitters.swap(x, z);
        return 1;
    }
    emitters.swap(x, y);
    let mut swaps = 1;
    if less(emitters, z, y, dim) {
        emitters.swap(y, z);
        swaps += 1;
    }
    swaps
}

fn selection_sort(emitters: &mut [BuildEmitter], first: usize, last: usize, dim: usize) {
    if first >= last {
        return;
    }
    for index in first..last - 1 {
        let mut minimum = index;
        for candidate in index + 1..last {
            if less(emitters, candidate, minimum, dim) {
                minimum = candidate;
            }
        }
        if minimum != index {
            emitters.swap(index, minimum);
        }
    }
}

fn nth_element_find_guard(
    emitters: &[BuildEmitter],
    i: &mut usize,
    j: &mut usize,
    m: usize,
    dim: usize,
) -> bool {
    loop {
        *j -= 1;
        if *i == *j {
            return false;
        }
        if less(emitters, *j, m, dim) {
            return true;
        }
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
mod tests {
    use super::*;
    use crate::bake::{LightMode, spot_cosines};
    use crate::light::{
        Extent, LightRecord, Random, area_width_axis, clamp_indirect, has_emitter_mis,
        power_heuristic, spot_smooth_factor,
    };

    fn base_record(kind: LightKind, position: [f32; 3], watts: f32) -> LightRecord {
        LightRecord {
            name: "light".to_owned(),
            kind,
            mode: LightMode::Indirect,
            position,
            direction: [0.0, -1.0, 0.0],
            color: [1.0, 1.0, 1.0],
            watts,
            radius: 0.0,
            cos_outer: 0.0,
            spot_smooth: 0.0,
            range: 0.0,
            cast_shadows: true,
            area: [0.0, 0.0],
            width_axis: [0.0; 3],
            extent: Extent::Delta,
        }
    }

    fn point_light(position: [f32; 3], watts: f32, color: [f32; 3]) -> LightRecord {
        LightRecord {
            color,
            ..base_record(LightKind::Point, position, watts)
        }
    }

    fn spot_light(
        position: [f32; 3],
        target: [f32; 3],
        angle_deg: f32,
        blend: f32,
        watts: f32,
    ) -> LightRecord {
        let (cos_outer, _) = spot_cosines(angle_deg, blend);
        LightRecord {
            kind: LightKind::Spot,
            direction: normalize_or(subtract(target, position), [0.0, -1.0, 0.0]),
            cos_outer,
            spot_smooth: spot_smooth_factor(angle_deg, blend),
            ..base_record(LightKind::Spot, position, watts)
        }
    }

    fn area_light(position: [f32; 3], normal: [f32; 3], size: [f32; 2], watts: f32) -> LightRecord {
        LightRecord {
            kind: LightKind::Area,
            direction: normalize_or(normal, [0.0, -1.0, 0.0]),
            area: size,
            width_axis: area_width_axis(normal, None),
            extent: Extent::Rectangle,
            ..base_record(LightKind::Area, position, watts)
        }
    }

    fn sun_light(toward: [f32; 3], watts: f32) -> LightRecord {
        LightRecord {
            kind: LightKind::Sun,
            direction: normalize_or(toward, [0.0, 0.0, 1.0]),
            ..base_record(LightKind::Sun, [0.0; 3], watts)
        }
    }

    fn sphere_light(radius: f32) -> LightRecord {
        LightRecord {
            radius,
            extent: Extent::Sphere,
            ..point_light([0.0, 1.5, 0.0], 100.0, [1.0; 3])
        }
    }

    #[test]
    fn the_tree_keeps_leaves_bounded_and_covers_every_light() {
        let mut lights = Vec::new();
        for index in 0..24 {
            let x = (index % 6) as f32 - 2.5;
            let y = (index / 6) as f32 + 0.5;
            let z = ((index * 7) % 5) as f32 * 0.3 - 0.6;
            lights.push(point_light([x, y, z], 10.0 + index as f32, [1.0; 3]));
        }
        let tree = LightTree::build(&lights);
        assert!(tree.root.is_some());
        assert_eq!(tree.emitters.len(), lights.len());
        let mut seen: Vec<usize> = tree.emitters.iter().map(|e| e.light_index).collect();
        seen.sort_unstable();
        assert_eq!(seen, (0..lights.len()).collect::<Vec<_>>());
        for node in &tree.nodes {
            if let Some((_, count)) = node.emitter_range() {
                assert!(count <= MAX_LIGHTS_IN_LEAF, "leaf holds {count} emitters");
            }
        }
        // The selection PDFs at a reachable point sum to one.
        let point = [0.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];
        let mut total = 0.0_f32;
        for light_index in 0..lights.len() {
            let pdf = tree.pdf_for_light(&lights, point, normal, false, light_index);
            assert!(pdf >= 0.0);
            total += pdf;
        }
        assert!((total - 1.0).abs() < 1e-4, "the PDFs sum to {total}");
        // Every emitter has a bit trail consistent with being inside its leaf.
        for (index, _emitter) in tree.emitters.iter().enumerate() {
            let pdf = tree.pdf(&lights, point, normal, false, index);
            assert!(pdf > 0.0, "emitter {index} has no reachable PDF");
        }
    }

    #[test]
    fn the_selection_pdf_matches_the_sampled_distribution() {
        let lights = vec![
            point_light([1.0, 1.0, 0.0], 100.0, [1.0, 0.5, 0.2]),
            point_light([-1.0, 1.5, 0.2], 200.0, [0.2, 0.5, 1.0]),
            point_light([0.2, 2.0, -1.0], 50.0, [0.6, 0.6, 0.6]),
            spot_light([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 50.0, 0.4, 300.0),
            spot_light([0.8, 2.2, 0.5], [0.0, 0.0, 0.0], 35.0, 0.2, 150.0),
            area_light([-0.5, 1.8, 0.5], [0.0, -1.0, 0.0], [0.6, 0.4], 400.0),
            sun_light([0.3, 0.9, 0.2], 4.0),
        ];
        let tree = LightTree::build(&lights);
        let point = [0.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];
        let pdfs: Vec<f32> = (0..lights.len())
            .map(|index| tree.pdf_for_light(&lights, point, normal, false, index))
            .collect();
        let total: f32 = pdfs.iter().sum();
        assert!((total - 1.0).abs() < 1e-4, "PDF sum is {total}: {pdfs:?}");
        for (index, &pdf) in pdfs.iter().enumerate() {
            let empirical = tree.sample_light_frequency(&lights, point, normal, index, 200_000);
            let tolerance = 4.0 * (pdf * (1.0 - pdf) / 200_000.0).sqrt() + 0.001;
            assert!(
                (empirical - pdf).abs() <= tolerance,
                "light {index}: empirical {empirical} against PDF {pdf}"
            );
        }
    }

    #[test]
    fn the_importance_matches_the_analytic_point_and_spot_values() {
        let point = [0.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];
        let light = point_light([0.0, 2.0, 0.0], 100.0, [1.0, 1.0, 1.0]);
        let tree = LightTree::build(std::slice::from_ref(&light));
        let energy = 100.0 * 0.25 / PI;
        let (max_importance, min_importance) =
            tree.emitter_importance(std::slice::from_ref(&light), 0, point, normal, false);
        assert!((max_importance - energy / 4.0).abs() < 1e-5);
        assert!((min_importance - energy / 4.0).abs() < 1e-5);

        // Behind the surface the point emitter has zero importance.
        let (behind_max, behind_min) = tree.emitter_importance(
            std::slice::from_ref(&light),
            0,
            point,
            [0.0, -1.0, 0.0],
            false,
        );
        assert_eq!(behind_max, 0.0);
        assert_eq!(behind_min, 0.0);

        // A spot outside its cone is invisible; inside it scales by the cone
        // smoothing and the outgoing cosine.
        let spot = spot_light([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 40.0, 0.5, 100.0);
        let spot_tree = LightTree::build(std::slice::from_ref(&spot));
        let (inside_max, _) =
            spot_tree.emitter_importance(std::slice::from_ref(&spot), 0, point, normal, false);
        let silhouette = (20.0_f32).to_radians();
        let outer_cosine = silhouette.cos();
        let smooth = spot_smooth_factor(40.0, 0.5);
        let expected_attenuation = spot_attenuation(1.0, outer_cosine, smooth);
        // At the axis the outgoing cosine is one, the incidence cosine one,
        // and the distance is two.
        let expected = energy * expected_attenuation / 4.0;
        assert!(
            (inside_max - expected).abs() <= 1e-4 * expected.abs().max(1.0),
            "{inside_max} against {expected}"
        );
        // A point far off the axis is outside the cone.
        let (outside_max, _) = spot_tree.emitter_importance(
            std::slice::from_ref(&spot),
            0,
            [2.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            false,
        );
        assert_eq!(outside_max, 0.0);
    }

    #[test]
    fn an_area_emitter_bounds_the_rectangle_on_its_own_sides() {
        let mut lamp = area_light([1.0, 2.0, 3.0], [0.0, -1.0, 0.0], [3.0, 1.0], 100.0);
        for (width_axis, half) in [
            ([1.0, 0.0, 0.0], [1.5, 0.0, 0.5]),
            ([0.0, 0.0, 1.0], [0.5, 0.0, 1.5]),
        ] {
            lamp.width_axis = width_axis;
            let bounds = build_emitter(0, &lamp).expect("an emitter").measure.bbox;
            assert_eq!(bounds.min, subtract(lamp.position, half));
            assert_eq!(bounds.max, add(lamp.position, half));
        }
    }

    #[test]
    fn the_emitter_sampling_converts_area_to_solid_angle() {
        // Point: fixed position, inverse-square contribution, no range cut.
        let mut point = point_light([0.0, 2.0, 0.0], 100.0, [1.0, 1.0, 1.0]);
        point.range = 0.1;
        let sample = point
            .sample([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], 0.3, 0.7, false)
            .expect("a point sample");
        assert!((sample.pdf - 4.0).abs() < 1e-6);
        let value = point.sampled_contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &sample);
        assert!((value[0] - 100.0 / (4.0 * PI * PI * 4.0)).abs() < 1e-5);
        assert!(!has_emitter_mis(&point));

        // Spot smoothing band: the midpoint attenuation is one half.
        let spot = spot_light([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 40.0, 0.5, 100.0);
        let (outer, _) = spot_cosines(40.0, 0.5);
        let smooth = spot_smooth_factor(40.0, 0.5);
        let midpoint = outer + 0.5 / smooth;
        let angle = midpoint.acos();
        let point_at = [2.0 * angle.sin(), 2.0 - 2.0 * angle.cos(), 0.0];
        let spot_sample = spot
            .sample(point_at, [0.0, 1.0, 0.0], 0.1, 0.2, false)
            .expect("a spot sample");
        assert!((spot_sample.attenuation - 0.5).abs() < 1e-4);
        assert!(!has_emitter_mis(&spot));

        // Sphere: the sampled solid-angle density matches the analytic
        // forward density, and the mean approaches the point limit.
        let sphere = sphere_light(0.05);
        let point = [0.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];
        let mut rng = Random::new(7);
        let mut sum = 0.0_f64;
        for _ in 0..50_000 {
            let u1 = rng.uniform();
            let u2 = rng.uniform();
            let sample = sphere
                .sample(point, normal, u1, u2, false)
                .expect("a sphere sample");
            let density = sphere.emitter_pdf_solid(point, normal, sample.position, false);
            assert!(
                (sample.pdf - density).abs() <= 1e-4 * density,
                "sphere pdf {} against forward {}",
                sample.pdf,
                density
            );
            let value = sphere.sampled_contribution_over_pi(point, normal, &sample)[0];
            sum += f64::from(value);
        }
        let mean = (sum / 50_000.0) as f32;
        let expected = 100.0 / (4.0 * PI * PI * 1.5 * 1.5);
        assert!(
            (mean - expected).abs() / expected < 0.01,
            "{mean} against {expected}"
        );
        assert!(has_emitter_mis(&sphere));

        // Area rectangle: uniform area density converts to the same solid-angle
        // density and the mean approaches the flat light limit.
        let area = area_light([0.0, 1.5, 0.0], [0.0, -1.0, 0.0], [0.05, 0.03], 100.0);
        let mut area_sum = 0.0_f64;
        for _ in 0..100_000 {
            let sample = area
                .sample(point, normal, rng.uniform(), rng.uniform(), false)
                .expect("an area sample");
            let density = area.emitter_pdf_solid(point, normal, sample.position, false);
            assert!(
                (sample.pdf - density).abs() <= 1e-3 * density,
                "area pdf {} against forward {}",
                sample.pdf,
                density
            );
            let value = area.sampled_contribution_over_pi(point, normal, &sample)[0];
            area_sum += f64::from(value);
        }
        let area_mean = (area_sum / 100_000.0) as f32;
        let small = area_light([0.0, 1.5, 0.0], [0.0, -1.0, 0.0], [0.005, 0.005], 100.0);
        let flat = 100.0 / (PI * PI * 1.5 * 1.5);
        assert!(
            (area_mean - flat).abs() / flat < 0.01,
            "{area_mean} against {flat}"
        );
        assert!(has_emitter_mis(&area));
        assert!(
            small.emitter_pdf_solid([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.5, 0.0], false) > 0.0
        );
    }

    #[test]
    fn the_mis_weights_sum_to_one_for_a_finite_emitter() {
        let nee = 0.7_f32;
        let forward = 1.3_f32;
        let nee_weight = power_heuristic(nee, forward);
        let forward_weight = power_heuristic(forward, nee);
        assert!((nee_weight + forward_weight - 1.0).abs() < 1e-6);
        assert_eq!(power_heuristic(1.0, 0.0), 1.0);
        assert_eq!(power_heuristic(0.0, 0.0), 0.0);
        // A delta point has no forward hit and no MIS.
        let delta = point_light([0.0, 1.0, 0.0], 10.0, [1.0; 3]);
        assert!(!has_emitter_mis(&delta));
        let sun = sun_light([0.0, 1.0, 0.0], 1.0);
        assert!(!has_emitter_mis(&sun));
    }

    /// A point's clamped expectation under the tree estimator, computed by
    /// enumerating the tree's selection probability.
    #[test]
    fn the_tree_keeps_the_clamped_mean_exact() {
        let lights = vec![
            spot_light([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 120.0, 0.5, 100.0),
            spot_light([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 10.0, 0.0, 2000.0),
        ];
        let tree = LightTree::build(&lights);
        let point = [0.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];
        let mut expected = [0.0_f32; 3];
        for (index, light) in lights.iter().enumerate() {
            let pdf = tree.pdf_for_light(&lights, point, normal, false, index);
            if pdf <= 0.0 {
                continue;
            }
            let sample = light.sample(point, normal, 0.5, 0.5, false).unwrap();
            let contribution = light.sampled_contribution_over_pi(point, normal, &sample);
            let scaled = [
                contribution[0] / pdf,
                contribution[1] / pdf,
                contribution[2] / pdf,
            ];
            let clamped = clamp_indirect(scaled, 1.0);
            for channel in 0..3 {
                expected[channel] += pdf * clamped[channel];
            }
        }
        let mut rng = Random::new(0x5EED);
        let samples = 200_000_u32;
        let mut sums = [0.0_f64; 3];
        for _ in 0..samples {
            let selection = tree
                .sample(&lights, point, normal, false, rng.uniform())
                .expect("a tree sample");
            let light = &lights[selection.light_index];
            let sample = light
                .sample(point, normal, rng.uniform(), rng.uniform(), false)
                .expect("an emitter sample");
            let contribution = light.sampled_contribution_over_pi(point, normal, &sample);
            let scaled = [
                contribution[0] / selection.pdf_selection,
                contribution[1] / selection.pdf_selection,
                contribution[2] / selection.pdf_selection,
            ];
            let clamped = clamp_indirect(scaled, 1.0);
            for channel in 0..3 {
                sums[channel] += f64::from(clamped[channel]);
            }
        }
        for channel in 0..3 {
            let mean = (sums[channel] / f64::from(samples)) as f32;
            let tolerance = 0.02 * expected[channel].max(1.0);
            assert!(
                (mean - expected[channel]).abs() <= tolerance,
                "channel {channel}: {mean} against {expected:?}"
            );
        }
    }

    #[test]
    fn the_tree_matches_the_golden_split_topology() {
        // The golden topology comes from the Cycles 5.3 builder compiled with
        // libc++, including its nth_element tie behaviour.
        let mut lights = Vec::new();
        for i in 0..18_usize {
            let x = [
                -2.0_f32, -2.0, -1.0, 0.0, 1.0, 2.0, 0.0, 0.5, -0.5, 1.5, -1.5, 0.25, 0.25, 0.75,
                -0.75, 1.25, -1.25, 0.0,
            ][i];
            let y = [
                0.5_f32, 0.5, 1.0, 1.5, 1.0, 0.5, 2.0, 2.0, 2.0, 1.0, 1.0, 0.25, 0.75, 1.75, 1.75,
                0.5, 0.5, 0.5,
            ][i];
            let z = [
                0.0_f32, 0.0, 0.5, -0.5, 0.5, -0.5, 0.0, 1.0, -1.0, 0.25, -0.25, 1.5, -1.5, 0.0,
                0.0, 0.75, -0.75, 1.25,
            ][i];
            let watts = (50 + (i * 37) % 400) as f32;
            let color = [1.0, 0.5 + 0.02 * i as f32, 0.2 + 0.03 * i as f32];
            if i % 3 == 0 {
                lights.push(point_light([x, y, z], watts, color));
            } else {
                let angle = if i % 2 != 0 { 40.0 } else { 25.0 };
                let mut light = spot_light([x, y, z], [0.0, 0.0, 0.0], angle, 0.0, watts);
                light.color = color;
                lights.push(light);
            }
        }
        let tree = LightTree::build(&lights);
        let expected_nodes: [(&str, usize, usize, u32); 35] = [
            ("I", 1, 34, 0),
            ("I", 2, 13, 0),
            ("I", 3, 6, 0),
            ("I", 4, 5, 0),
            ("L", 0, 2, 0),
            ("L", 2, 1, 8),
            ("I", 7, 10, 4),
            ("I", 8, 9, 4),
            ("L", 3, 1, 4),
            ("L", 4, 1, 20),
            ("I", 11, 12, 12),
            ("L", 5, 1, 12),
            ("L", 6, 1, 28),
            ("I", 14, 19, 2),
            ("I", 15, 18, 2),
            ("I", 16, 17, 2),
            ("L", 7, 1, 2),
            ("L", 8, 1, 18),
            ("L", 9, 1, 10),
            ("I", 20, 29, 6),
            ("I", 21, 26, 6),
            ("I", 22, 25, 6),
            ("I", 23, 24, 6),
            ("L", 10, 1, 6),
            ("L", 11, 1, 70),
            ("L", 12, 1, 38),
            ("I", 27, 28, 22),
            ("L", 13, 1, 22),
            ("L", 14, 1, 54),
            ("I", 30, 31, 14),
            ("L", 15, 1, 14),
            ("I", 32, 33, 30),
            ("L", 16, 1, 30),
            ("L", 17, 1, 62),
            ("D", 18, 0, 1),
        ];
        assert_eq!(tree.nodes.len(), expected_nodes.len());
        for (index, (node, expected)) in tree.nodes.iter().zip(expected_nodes).enumerate() {
            let (tag, a, b) = match node.kind {
                TreeNodeKind::Inner { left, right } => ("I", left, right),
                TreeNodeKind::Leaf { first, count } => ("L", first, count),
                TreeNodeKind::Distant { first, count } => ("D", first, count),
            };
            assert_eq!((tag, a, b, node.bit_trail), expected, "node {index}");
        }
        let order: Vec<usize> = tree.emitters.iter().map(|e| e.light_index).collect();
        assert_eq!(
            order,
            vec![0, 1, 16, 10, 2, 14, 8, 3, 12, 5, 17, 11, 4, 15, 9, 6, 7, 13]
        );
    }

    /// A 42-emitter mixed point/spot rig, like the clean room's light set,
    /// selects every light with the density the tree reports for it.
    #[test]
    fn the_selection_pdf_matches_the_sampled_distribution_on_a_large_rig() {
        let mut lights = Vec::with_capacity(42);
        for index in 0..42_usize {
            let angle = index as f32 * 2.0 * PI / 42.0;
            let radius = 2.0 + 0.25 * (index % 5) as f32;
            let height = 0.5 + 0.35 * (index % 4) as f32;
            let position = [radius * angle.cos(), height, radius * angle.sin()];
            let color = [
                1.0,
                0.6 + 0.02 * (index % 7) as f32,
                0.3 + 0.03 * (index % 5) as f32,
            ];
            let watts = 50.0 + ((index * 37) % 400) as f32;
            let mut light = if index % 3 == 0 {
                point_light(position, watts, color)
            } else {
                let target = [0.3 * angle.sin(), 0.0, -0.3 * angle.cos()];
                spot_light(
                    position,
                    target,
                    35.0 + (index % 3) as f32 * 15.0,
                    0.2 + 0.1 * (index % 4) as f32,
                    watts,
                )
            };
            light.color = color;
            lights.push(light);
        }
        let tree = LightTree::build(&lights);
        assert_eq!(tree.emitters.len(), 42);
        for (point, normal) in [
            ([0.0_f32, 0.0, 0.0], [0.0_f32, 1.0, 0.0]),
            ([1.2, 0.1, -0.7], [0.2, 0.9, 0.3]),
            ([-0.8, 0.0, 1.1], [-0.4, 0.7, -0.5]),
        ] {
            let normal = normalize_or(normal, [0.0, 1.0, 0.0]);
            let pdfs: Vec<f32> = (0..42)
                .map(|index| tree.pdf_for_light(&lights, point, normal, false, index))
                .collect();
            let total: f32 = pdfs.iter().sum();
            // Unreachable selections return no emitter, so the reachable
            // densities may sum below one; that wasted mass is unbiased.
            assert!(
                total <= 1.0 + 1e-4,
                "the reachable selection PDFs sum to {total}"
            );
            let samples = 200_000_u32;
            let mut counts = [0_u32; 42];
            let mut rng = Random::new(0x5EED);
            for _ in 0..samples {
                if let Some(selected) = tree.sample(&lights, point, normal, false, rng.uniform()) {
                    let index = selected.light_index;
                    let expected = tree.pdf_for_light(&lights, point, normal, false, index);
                    assert!(
                        (selected.pdf_selection - expected).abs() <= 1e-4 * expected.max(1e-6),
                        "light {index}: sampled density {} against PDF {expected}",
                        selected.pdf_selection
                    );
                    counts[index] += 1;
                }
            }
            for (index, &pdf) in pdfs.iter().enumerate() {
                let empirical = counts[index] as f32 / samples as f32;
                let tolerance = 4.0 * (pdf * (1.0 - pdf) / samples as f32).sqrt() + 1.0e-3;
                assert!(
                    (empirical - pdf).abs() <= tolerance,
                    "light {index}: empirical {empirical} against PDF {pdf}"
                );
            }
        }
    }

    #[test]
    fn a_lamp_at_the_point_itself_does_not_hide_the_others() {
        // A lamp with no size gives no light to its own position, and a rectangle
        // gives none to a point in its plane. Neither may weigh on the other lamps,
        // alone in a leaf or together in a cluster with no size.
        let point = [0.3, 0.7, -0.2];
        let lights = [
            point_light(point, 50.0, [1.0; 3]),
            spot_light(point, [0.3, 0.0, -0.2], 60.0, 0.4, 70.0),
            area_light(point, [0.0, -1.0, 0.0], [1.0, 2.0], 30.0),
            point_light([1.4, 2.0, 0.5], 20.0, [1.0; 3]),
            spot_light([-0.5, 2.5, 0.0], point, 60.0, 0.4, 40.0),
        ];
        let normal = [0.0, 1.0, 0.0];
        for has_transmission in [false, true] {
            for run in [
                vec![0, 3, 4],
                vec![1, 3, 4],
                vec![2, 3, 4],
                vec![0, 1, 3, 4],
            ] {
                let items: Vec<_> = run.iter().map(|&index| (index, &lights[index])).collect();
                let tree = LightTree::build_subset(&items);
                let density =
                    |index| tree.pdf_for_light(&lights, point, normal, has_transmission, index);
                for index in 0..3 {
                    assert_eq!(density(index), 0.0, "light {index} of {run:?}");
                }
                let given = density(3) + density(4);
                assert!((given - 1.0).abs() < 1e-6, "{run:?}: {given}");
                assert!(density(3) > 0.0 && density(4) > 0.0, "{run:?}");
            }
        }
    }

    impl LightTree {
        fn sample_light_frequency(
            &self,
            lights: &[LightRecord],
            point: [f32; 3],
            normal: [f32; 3],
            light_index: usize,
            samples: u32,
        ) -> f32 {
            let mut rng = Random::new(0x1234_5678);
            let mut count = 0_u32;
            for _ in 0..samples {
                if let Some(selected) = self.sample(lights, point, normal, false, rng.uniform())
                    && selected.light_index == light_index
                {
                    count += 1;
                }
            }
            count as f32 / samples as f32
        }
    }
}
