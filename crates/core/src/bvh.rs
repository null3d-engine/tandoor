//! A deterministic binary bounding-volume hierarchy over a flat triangle list.
//!
//! The hardware tracer casts rays through ray queries. The software tracer
//! walks this tree instead. Every split takes the median of the centroids along
//! the longest axis, so the tree's shape and node order depend only on the
//! input order. The node layout is the one the compute shader reads: bounds,
//! child indices or a leaf range.

use bytemuck::{Pod, Zeroable};

/// The number of triangles a leaf holds before the builder splits it.
const LEAF_SIZE: usize = 4;

/// The high bit of a leaf's first index marks a leaf node.
pub const LEAF_FLAG: u32 = 0x8000_0000;

/// The most nodes on the traversal stack. Median splits keep the tree
/// balanced, so every u32-length triangle list fits.
pub const STACK_SIZE: usize = 64;

/// One node of the hierarchy.
///
/// The field order matches the shader's structure: a `vec3f` is followed by a
/// scalar, so the bounds and both indices pack into 32 bytes with no padding.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Pod, Zeroable)]
pub struct Node {
    /// The lower corner of the node's bounds.
    pub min: [f32; 3],
    /// An internal node holds the left child's index. A leaf holds the leaf
    /// flag with the first index into the triangle order.
    pub left: u32,
    /// The upper corner of the node's bounds.
    pub max: [f32; 3],
    /// An internal node holds the right child's index. A leaf holds its
    /// triangle count.
    pub right: u32,
}

/// A ray in world space.
#[derive(Debug, Clone, Copy)]
pub struct Ray {
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    pub t_min: f32,
    pub t_max: f32,
}

/// The nearest triangle that a ray meets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// The triangle's index in the flat triangle list.
    pub triangle: u32,
    /// The barycentric weights of the second and third vertices.
    pub bary: [f32; 2],
    /// The distance along the ray.
    pub t: f32,
    /// True when the ray meets the triangle's front face.
    pub front_face: bool,
}

/// A built hierarchy: the nodes and the triangle order its leaves index.
#[derive(Debug, Clone)]
pub struct Bvh {
    nodes: Vec<Node>,
    order: Vec<u32>,
}

impl Bvh {
    /// Build the hierarchy over a flat triangle list.
    ///
    /// An empty list builds one empty leaf, so a traversal always finds a root.
    pub fn build(triangles: &[[[f32; 3]; 3]]) -> Self {
        let mut bvh = Self {
            nodes: Vec::new(),
            order: Vec::with_capacity(triangles.len()),
        };
        if triangles.is_empty() {
            bvh.nodes.push(Node {
                left: LEAF_FLAG,
                ..Node::default()
            });
            return bvh;
        }
        let centroids: Vec<[f32; 3]> = triangles
            .iter()
            .map(|&triangle| centroid(triangle))
            .collect();
        let mut indices: Vec<u32> = (0..triangles.len() as u32).collect();
        bvh.build_node(&mut indices, triangles, |index| centroids[index]);
        bvh
    }

    /// The nodes, in creation order. The root is node 0.
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The triangle indices that the leaves hold, leaf by leaf.
    pub fn order(&self) -> &[u32] {
        &self.order
    }

    /// True when the node is a leaf.
    pub fn is_leaf(node: &Node) -> bool {
        node.left & LEAF_FLAG != 0
    }

    /// Trace a ray to its nearest accepted triangle.
    ///
    /// The mask test matches the hardware path: a triangle is visible when one
    /// of its mask bits is in the ray's cull mask. Of two triangles at exactly
    /// one distance, the one with the lower index is the hit.
    pub fn intersect(
        &self,
        triangles: &[[[f32; 3]; 3]],
        masks: &[u32],
        ray: &Ray,
        cull_mask: u32,
    ) -> Option<Hit> {
        self.intersect_excluding(triangles, masks, ray, cull_mask, None)
    }

    /// Trace a ray while ignoring one triangle, as a shadow ray ignores the
    /// surface it starts from.
    pub fn intersect_excluding(
        &self,
        triangles: &[[[f32; 3]; 3]],
        masks: &[u32],
        ray: &Ray,
        cull_mask: u32,
        excluded: Option<u32>,
    ) -> Option<Hit> {
        assert_eq!(masks.len(), triangles.len(), "one mask for each triangle");
        if self.nodes.is_empty() {
            return None;
        }

        let inverse = inverse_direction(ray.direction);
        let mut best = None;
        // An exact distance tie takes the lowest triangle index, as the shader
        // does, so the tree's order never shows. No index is below the first
        // one, so a triangle exactly at the ray's end is not met.
        let mut nearest = (ray.t_max, 0_u32);
        // The boxes are searched a little beyond the nearest hit, because
        // rounding can put another hit at or before it in a box behind it.
        let mut reach = ray.t_max;
        let mut stack = [0_u32; STACK_SIZE];
        let mut top = 0_usize;
        stack[top] = 0;
        top += 1;
        while top > 0 {
            top -= 1;
            let node = &self.nodes[stack[top] as usize];
            if !box_hit(node, ray, &inverse, reach) {
                continue;
            }
            if Self::is_leaf(node) {
                let first = (node.left & !LEAF_FLAG) as usize;
                let count = node.right as usize;
                for &triangle in &self.order[first..first + count] {
                    if excluded == Some(triangle) || masks[triangle as usize] & cull_mask == 0 {
                        continue;
                    }
                    let positions = &triangles[triangle as usize];
                    if let Some((t, bary)) = intersect_triangle(ray, positions)
                        && (t, triangle) < nearest
                    {
                        nearest = (t, triangle);
                        reach = t + distance_rounding(ray, positions, t);
                        best = Some(Hit {
                            triangle,
                            bary,
                            t,
                            front_face: front_face(positions, ray.direction),
                        });
                    }
                }
            } else {
                debug_assert!(top + 2 <= STACK_SIZE, "the tree is deeper than the stack");
                stack[top] = node.left;
                top += 1;
                stack[top] = node.right;
                top += 1;
            }
        }
        best
    }

    fn build_node<C: Fn(usize) -> [f32; 3] + Copy>(
        &mut self,
        indices: &mut [u32],
        triangles: &[[[f32; 3]; 3]],
        centroid_of: C,
    ) -> u32 {
        let index = self.nodes.len() as u32;
        self.nodes.push(Node::default());
        let (min, max) = bounds(indices, triangles);
        if indices.len() <= LEAF_SIZE {
            let first = self.order.len() as u32;
            self.order.extend_from_slice(indices);
            self.nodes[index as usize] = Node {
                min,
                left: LEAF_FLAG | first,
                max,
                right: indices.len() as u32,
            };
            return index;
        }

        let (centroid_min, centroid_max) = centroid_bounds(indices, centroid_of);
        let axis = longest_axis(centroid_min, centroid_max);
        indices.sort_unstable_by(|&a, &b| {
            centroid_of(a as usize)[axis]
                .total_cmp(&centroid_of(b as usize)[axis])
                .then_with(|| a.cmp(&b))
        });
        let middle = indices.len() / 2;
        let (left_indices, right_indices) = indices.split_at_mut(middle);
        let left = self.build_node(left_indices, triangles, centroid_of);
        let right = self.build_node(right_indices, triangles, centroid_of);
        self.nodes[index as usize] = Node {
            min,
            left,
            max,
            right,
        };
        index
    }
}

/// A box that holds every point where a ray can hit one of the triangles.
///
/// The hit test accepts a weight that is a little below zero, so a hit can lie
/// outside its triangle by that share of the triangle's extent, for each of two
/// weights. The box grows by twice as much, and by the rounding of its corners.
fn bounds(indices: &[u32], triangles: &[[[f32; 3]; 3]]) -> ([f32; 3], [f32; 3]) {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for &index in indices {
        for vertex in &triangles[index as usize] {
            for ((low, high), &value) in min.iter_mut().zip(max.iter_mut()).zip(vertex.iter()) {
                *low = (*low).min(value);
                *high = (*high).max(value);
            }
        }
    }
    for (low, high) in min.iter_mut().zip(max.iter_mut()) {
        let farthest = low.abs().max(high.abs());
        let slack = 4.0 * BARYCENTRIC_EPSILON * (*high - *low) + f32::EPSILON * farthest;
        *low -= slack;
        *high += slack;
    }
    (min, max)
}

fn centroid_bounds<C: Fn(usize) -> [f32; 3]>(
    indices: &[u32],
    centroid_of: C,
) -> ([f32; 3], [f32; 3]) {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for &index in indices {
        let centre = centroid_of(index as usize);
        for ((low, high), &value) in min.iter_mut().zip(max.iter_mut()).zip(centre.iter()) {
            *low = (*low).min(value);
            *high = (*high).max(value);
        }
    }
    (min, max)
}

fn centroid(triangle: [[f32; 3]; 3]) -> [f32; 3] {
    [
        (triangle[0][0] + triangle[1][0] + triangle[2][0]) / 3.0,
        (triangle[0][1] + triangle[1][1] + triangle[2][1]) / 3.0,
        (triangle[0][2] + triangle[1][2] + triangle[2][2]) / 3.0,
    ]
}

fn longest_axis(min: [f32; 3], max: [f32; 3]) -> usize {
    first_largest([max[0] - min[0], max[1] - min[1], max[2] - min[2]])
}

/// The axis with the largest value, and the first of equal ones, as in the
/// shader.
fn first_largest(values: [f32; 3]) -> usize {
    let mut axis = 0;
    if values[1] > values[axis] {
        axis = 1;
    }
    if values[2] > values[axis] {
        axis = 2;
    }
    axis
}

fn box_hit(node: &Node, ray: &Ray, inverse: &[f32; 3], t_max: f32) -> bool {
    let mut near = ray.t_min;
    let mut far = t_max;
    for (axis, &inverse) in inverse.iter().enumerate() {
        let origin = ray.origin[axis];
        if !inverse.is_finite() {
            // The ray runs parallel to this slab, so it enters only when its
            // origin lies inside. Multiplying by infinity would give a
            // non-finite interval. The small tolerance keeps a ray that starts
            // on the boundary inside.
            const SLAB_EPSILON: f32 = 1e-6;
            if origin < node.min[axis] - SLAB_EPSILON || origin > node.max[axis] + SLAB_EPSILON {
                return false;
            }
            continue;
        }
        let first = (node.min[axis] - origin) * inverse;
        let second = (node.max[axis] - origin) * inverse;
        let (low, high) = if first <= second {
            (first, second)
        } else {
            (second, first)
        };
        near = near.max(low);
        far = far.min(high);
    }
    // The triangle's distance comes from other arithmetic. Without this margin,
    // rounding could cull the box of a triangle that the ray hits.
    near * (1.0 - SLAB_ROUNDING) <= far * (1.0 + SLAB_ROUNDING)
}

/// Four times the relative rounding of a box distance and a triangle distance
/// together, for a triangle square to an axis.
const SLAB_ROUNDING: f32 = 16.0 * f32::EPSILON;

/// How far rounding can move the distance to a triangle's plane.
///
/// The distance is one sum over another, and each part of the normal in them is
/// a difference of two products. Where the terms cancel, on a plane that is not
/// square to an axis or on a thin triangle, the error is a share of the terms
/// and not of the result.
fn distance_rounding(ray: &Ray, triangle: &[[f32; 3]; 3], distance: f32) -> f32 {
    let [first, second] = [1, 2].map(|corner| subtract(triangle[corner], triangle[0]));
    let offset = subtract(triangle[0], ray.origin);
    let terms: f32 = (0..3)
        .map(|axis| {
            let (next, last) = ((axis + 1) % 3, (axis + 2) % 3);
            let products = (first[next] * second[last]).abs() + (first[last] * second[next]).abs();
            (offset[axis].abs() + distance * ray.direction[axis].abs()) * products
        })
        .sum();
    SLAB_ROUNDING * terms / dot(face_normal(triangle), ray.direction).abs()
}

/// A direction component below this moves a ray by nothing that matters, so the
/// ray runs parallel to that slab.
const PARALLEL_DIRECTION: f32 = 1e-30;

/// One over each direction component, infinite where the ray runs parallel.
fn inverse_direction(direction: [f32; 3]) -> [f32; 3] {
    direction.map(|value| {
        if value.abs() < PARALLEL_DIRECTION {
            f32::INFINITY
        } else {
            1.0 / value
        }
    })
}

/// How far a barycentric weight may fall below zero and still count as a hit.
///
/// Two triangles that share an edge evaluate the edge's weight with different
/// rounding, and either can land a few float32 steps below zero. Accepting that
/// step keeps a ray on the shared edge from slipping between them. The value
/// matches the rasteriser's edge tolerance.
const BARYCENTRIC_EPSILON: f32 = 1e-6;

/// The watertight ray-triangle test of Woop, Benthin and Wald.
///
/// The ray is sheared so that it runs along the third axis, and the three
/// scaled barycentrics come from shared edge functions. A shared edge may
/// evaluate a weight a few float32 steps below zero; the accept test allows
/// that much so a ray on the edge still hits. The shader runs the same
/// arithmetic.
fn intersect_triangle(ray: &Ray, triangle: &[[f32; 3]; 3]) -> Option<(f32, [f32; 2])> {
    let direction = ray.direction;
    let absolute = [direction[0].abs(), direction[1].abs(), direction[2].abs()];
    let kz = first_largest(absolute);
    let mut kx = (kz + 1) % 3;
    let mut ky = (kx + 1) % 3;
    if direction[kz] < 0.0 {
        std::mem::swap(&mut kx, &mut ky);
    }
    let shear_x = direction[kx] / direction[kz];
    let shear_y = direction[ky] / direction[kz];

    let a = subtract(triangle[0], ray.origin);
    let b = subtract(triangle[1], ray.origin);
    let c = subtract(triangle[2], ray.origin);
    let ax = a[kx] - shear_x * a[kz];
    let ay = a[ky] - shear_y * a[kz];
    let bx = b[kx] - shear_x * b[kz];
    let by = b[ky] - shear_y * b[kz];
    let cx = c[kx] - shear_x * c[kz];
    let cy = c[ky] - shear_y * c[kz];

    let u = cx * by - cy * bx;
    let v = ax * cy - ay * cx;
    let w = bx * ay - by * ax;
    let determinant = u + v + w;
    if determinant == 0.0 {
        return None;
    }
    // The distance comes from the triangle's plane, as in Cycles, so a point on
    // the plane gives a stable zero.
    let normal = face_normal(triangle);
    let denominator = dot(normal, direction);
    if denominator == 0.0 {
        return None;
    }
    let t = dot(a, normal) / denominator;
    if !(t >= ray.t_min && t <= ray.t_max) {
        return None;
    }

    let (u, v, w, determinant) = if determinant < 0.0 {
        (-u, -v, -w, -determinant)
    } else {
        (u, v, w, determinant)
    };
    let tolerance = BARYCENTRIC_EPSILON * determinant;
    if u < -tolerance || v < -tolerance || w < -tolerance {
        return None;
    }
    Some((t, [v / determinant, w / determinant]))
}

fn front_face(triangle: &[[f32; 3]; 3], direction: [f32; 3]) -> bool {
    dot(face_normal(triangle), direction) < 0.0
}

/// The normal of the side that a front hit sees, as long as twice the area.
fn face_normal(triangle: &[[f32; 3]; 3]) -> [f32; 3] {
    let first = subtract(triangle[1], triangle[0]);
    let second = subtract(triangle[2], triangle[0]);
    cross(first, second)
}

fn subtract(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHADOW_MASK: u32 = 0xFF;
    const NO_SHADOW_MASK: u32 = 0x01;
    const SHADOW_CULL: u32 = 0xFE;
    const GATHER_CULL: u32 = 0xFF;

    fn ray(origin: [f32; 3], direction: [f32; 3]) -> Ray {
        Ray {
            origin,
            direction,
            t_min: 1e-4,
            t_max: 1e30,
        }
    }

    /// A triangle in the z = 0 plane, facing the positive z axis.
    fn facing_z() -> [[f32; 3]; 3] {
        [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]]
    }

    #[test]
    fn a_ray_hits_a_triangle() {
        let triangles = [facing_z()];
        let bvh = Bvh::build(&triangles);
        let hit = bvh
            .intersect(
                &triangles,
                &[SHADOW_MASK],
                &ray([0.0, 0.0, 1.0], [0.0, 0.0, -1.0]),
                GATHER_CULL,
            )
            .expect("a hit");

        assert_eq!(hit.triangle, 0);
        assert!((hit.t - 1.0).abs() < 1e-5);
        assert!((hit.bary[0] - 0.25).abs() < 1e-5);
        assert!((hit.bary[1] - 0.5).abs() < 1e-5);
        assert!(hit.front_face);
    }

    #[test]
    fn a_ray_misses_every_triangle() {
        let triangles = [facing_z()];
        let bvh = Bvh::build(&triangles);
        assert!(
            bvh.intersect(
                &triangles,
                &[SHADOW_MASK],
                &ray([0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
                GATHER_CULL,
            )
            .is_none()
        );
    }

    #[test]
    fn a_ray_parallel_to_a_slab_outside_it_misses() {
        let triangles = [facing_z()];
        let bvh = Bvh::build(&triangles);
        assert!(
            bvh.intersect(
                &triangles,
                &[SHADOW_MASK],
                &ray([2.0, 0.0, 1.0], [0.0, 0.0, -1.0]),
                GATHER_CULL,
            )
            .is_none()
        );
    }

    #[test]
    fn a_ray_on_a_slab_boundary_still_enters() {
        let triangles = [[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]];
        let bvh = Bvh::build(&triangles);
        let hit = bvh
            .intersect(
                &triangles,
                &[SHADOW_MASK],
                &ray([0.0, 0.0, 1.0], [0.0, 0.0, -1.0]),
                GATHER_CULL,
            )
            .expect("a ray on the slab boundary enters");
        assert!((hit.t - 1.0).abs() < 1e-5);
    }

    #[test]
    fn a_ray_along_each_axis_hits_its_triangle() {
        let z = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
        let x = [[5.0, 4.0, 4.0], [5.0, 6.0, 4.0], [5.0, 5.0, 6.0]];
        let y = [[-6.0, -5.0, -6.0], [-4.0, -5.0, -6.0], [-5.0, -5.0, -4.0]];
        let triangles = [z, x, y];
        let bvh = Bvh::build(&triangles);
        let masks = [SHADOW_MASK; 3];
        let cases = [
            ([0.0, 0.0, 1.0], [0.0, 0.0, -1.0], 0_u32),
            ([0.0, 0.0, -1.0], [0.0, 0.0, 1.0], 0),
            ([6.0, 5.0, 5.0], [-1.0, 0.0, 0.0], 1),
            ([4.0, 5.0, 5.0], [1.0, 0.0, 0.0], 1),
            ([-5.0, -6.0, -5.0], [0.0, 1.0, 0.0], 2),
            ([-5.0, -4.0, -5.0], [0.0, -1.0, 0.0], 2),
        ];
        for (origin, direction, expected) in cases {
            let hit = bvh
                .intersect(&triangles, &masks, &ray(origin, direction), GATHER_CULL)
                .unwrap_or_else(|| panic!("the ray {origin:?} {direction:?} must hit"));
            assert_eq!(hit.triangle, expected, "ray {origin:?} {direction:?}");
            assert!((hit.t - 1.0).abs() < 1e-5);
        }
    }

    fn brute_force(triangles: &[[[f32; 3]; 3]], ray: &Ray) -> Option<(u32, f32)> {
        let mut best: Option<(u32, f32)> = None;
        for (index, positions) in triangles.iter().enumerate() {
            if let Some((t, _)) = intersect_triangle(ray, positions)
                && best.is_none_or(|(_, best_t)| t < best_t)
            {
                best = Some((index as u32, t));
            }
        }
        best
    }

    #[test]
    fn axis_aligned_rays_match_brute_force() {
        let z = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
        let x = [[5.0, 4.0, 4.0], [5.0, 6.0, 4.0], [5.0, 5.0, 6.0]];
        let y = [[-6.0, -5.0, -6.0], [-4.0, -5.0, -6.0], [-5.0, -5.0, -4.0]];
        let triangles = [z, x, y];
        let bvh = Bvh::build(&triangles);
        let masks = [SHADOW_MASK; 3];
        let xs = [-6.0_f32, -1.0, 0.0, 1.0, 5.0, 6.0];
        let ys = [-5.0_f32, -1.0, 0.0, 1.0, 5.0, 6.0];
        let zs = [-6.0_f32, -2.0, 0.0, 1.0, 5.0, 6.0];
        let directions = [
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
        ];
        let mut checked = 0;
        for direction in directions {
            for &x0 in &xs {
                for &y0 in &ys {
                    for &z0 in &zs {
                        let origin = [x0, y0, z0];
                        let cast = ray(origin, direction);
                        let expected = brute_force(&triangles, &cast);
                        let actual = bvh
                            .intersect(&triangles, &masks, &cast, GATHER_CULL)
                            .map(|hit| (hit.triangle, hit.t));
                        match (actual, expected) {
                            (None, None) => {}
                            (Some((triangle, t)), Some((expected_triangle, expected_t))) => {
                                assert_eq!(
                                    triangle, expected_triangle,
                                    "ray {origin:?} {direction:?}"
                                );
                                assert!(
                                    (t - expected_t).abs() < 1e-5,
                                    "ray {origin:?} {direction:?}: {t} against {expected_t}"
                                );
                            }
                            (actual, expected) => panic!(
                                "ray {origin:?} {direction:?}: {actual:?} against {expected:?}"
                            ),
                        }
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(checked, 1_296, "the axis-aligned set ran");
    }

    #[test]
    fn the_nearest_hit_wins() {
        let far = [[-2.0, -2.0, -2.0], [2.0, -2.0, -2.0], [0.0, 2.0, -2.0]];
        let near = [[-2.0, -2.0, 0.0], [2.0, -2.0, 0.0], [0.0, 2.0, 0.0]];
        let triangles = [far, near];
        let bvh = Bvh::build(&triangles);
        let hit = bvh
            .intersect(
                &triangles,
                &[SHADOW_MASK; 2],
                &ray([0.0, 0.0, 1.0], [0.0, 0.0, -1.0]),
                GATHER_CULL,
            )
            .expect("a hit");

        assert_eq!(hit.triangle, 1);
        assert!((hit.t - 1.0).abs() < 1e-5);
    }

    #[test]
    fn leaves_hold_a_contiguous_range_in_a_stable_order() {
        let mut triangles = Vec::new();
        for index in 0..12 {
            let x = index as f32 * 3.0;
            triangles.push([[x, 0.0, 0.0], [x + 1.0, 0.0, 0.0], [x, 1.0, 0.0]]);
        }
        let first = Bvh::build(&triangles);
        let second = Bvh::build(&triangles);
        assert_eq!(first.nodes(), second.nodes());
        assert_eq!(first.order(), second.order());

        let mut sorted = first.order().to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..triangles.len() as u32).collect::<Vec<_>>());

        let mut leaves = 0;
        for node in first.nodes() {
            if !Bvh::is_leaf(node) {
                continue;
            }
            leaves += 1;
            let start = (node.left & !LEAF_FLAG) as usize;
            let end = start + node.right as usize;
            assert!(end <= first.order().len());
            for &triangle in &first.order()[start..end] {
                for vertex in &triangles[triangle as usize] {
                    for (axis, &value) in vertex.iter().enumerate() {
                        assert!(value >= node.min[axis]);
                        assert!(value <= node.max[axis]);
                    }
                }
            }
        }
        assert!(leaves > 1);
    }

    #[test]
    fn an_excluded_triangle_leaves_its_neighbour_visible() {
        // Two adjacent triangles share the edge between their first two
        // vertices. The second rises from that edge. A ray leaves a point on
        // the first triangle and meets the second; excluding the first
        // triangle must still report the second, on the same mesh list.
        let source = [[-1.0_f32, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
        let neighbour = [[-1.0_f32, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.5]];
        let triangles = [source, neighbour];
        let masks = [SHADOW_MASK; 2];
        let bvh = Bvh::build(&triangles);
        let origin = [0.0_f32, -0.5, 0.0];
        let ray = Ray {
            origin,
            direction: [0.0, 0.0, 1.0],
            t_min: 0.0,
            t_max: 10.0,
        };

        let source_hit = bvh
            .intersect_excluding(&triangles, &masks, &ray, SHADOW_CULL, None)
            .expect("without exclusion the source triangle is met at the origin");
        assert_eq!(source_hit.triangle, 0);
        assert!(
            source_hit.t <= 1e-6,
            "the source hit is at t = {}",
            source_hit.t
        );

        let neighbour_hit = bvh
            .intersect_excluding(&triangles, &masks, &ray, SHADOW_CULL, Some(0))
            .expect("excluding the source leaves the neighbour");
        assert_eq!(neighbour_hit.triangle, 1);
        assert!(
            neighbour_hit.t > 0.05 && neighbour_hit.t < 0.3,
            "the neighbour hit is at t = {}",
            neighbour_hit.t
        );

        let single = [source];
        let alone = Bvh::build(&single);
        assert!(
            alone
                .intersect_excluding(&single, &[SHADOW_MASK], &ray, SHADOW_CULL, Some(0))
                .is_none(),
            "excluding the only triangle leaves no hit"
        );
    }

    #[test]
    fn a_mask_decides_which_triangle_the_ray_meets() {
        let near = [[-2.0, -2.0, 0.0], [2.0, -2.0, 0.0], [0.0, 2.0, 0.0]];
        let far = [[-2.0, -2.0, -2.0], [2.0, -2.0, -2.0], [0.0, 2.0, -2.0]];
        let triangles = [near, far];
        let masks = [NO_SHADOW_MASK, SHADOW_MASK];
        let bvh = Bvh::build(&triangles);
        let origin = [0.0, 0.0, 1.0];
        let direction = [0.0, 0.0, -1.0];

        let gather = bvh
            .intersect(&triangles, &masks, &ray(origin, direction), GATHER_CULL)
            .expect("the near triangle is visible to a gather ray");
        assert_eq!(gather.triangle, 0);

        let shadow = bvh
            .intersect(&triangles, &masks, &ray(origin, direction), SHADOW_CULL)
            .expect("the far triangle is visible to a shadow ray");
        assert_eq!(shadow.triangle, 1);
    }

    #[test]
    fn a_node_is_the_size_and_layout_the_shader_reads() {
        assert_eq!(std::mem::size_of::<Node>(), 32);
        assert_eq!(std::mem::offset_of!(Node, min), 0);
        assert_eq!(std::mem::offset_of!(Node, left), 12);
        assert_eq!(std::mem::offset_of!(Node, max), 16);
        assert_eq!(std::mem::offset_of!(Node, right), 28);
    }

    #[test]
    fn a_ray_exactly_on_a_shared_edge_still_hits() {
        // These two triangles share the edge A-B and a ray meets that edge at
        // a quarter of the way along it. Each triangle evaluates the opposite
        // vertex's weight at about -1.4e-8, so a zero test rejects both and the
        // ray slips between them. The hardware ray query reports a hit, so the
        // software hierarchy must report it too.
        let a = [-1.0_f32, -1.0, 0.0];
        let b = [-1.75, -1.0, -1.75];
        let c = [1.25, 1.5, -1.5];
        let d = [0.75, 1.5, -1.25];
        let triangles = [[a, b, c], [b, a, d]];
        let bvh = Bvh::build(&triangles);

        let point = [
            a[0] + (b[0] - a[0]) * 0.25,
            a[1] + (b[1] - a[1]) * 0.25,
            a[2] + (b[2] - a[2]) * 0.25,
        ];
        let direction = [0.610_725_9_f32, 0.219_196_2, 0.760_898_7];
        let origin = [
            point[0] - direction[0],
            point[1] - direction[1],
            point[2] - direction[2],
        ];

        let hit = bvh
            .intersect(
                &triangles,
                &[SHADOW_MASK; 2],
                &ray(origin, direction),
                SHADOW_CULL,
            )
            .expect("a ray on the shared edge is a hit");
        assert!((hit.t - 1.0).abs() < 1e-5, "the edge is at t = {}", hit.t);
        assert!(hit.triangle < 2, "the hit is one of the pair");
        let first = 1.0 - hit.bary[0] - hit.bary[1];
        for weight in [first, hit.bary[0], hit.bary[1]] {
            assert!(
                (-BARYCENTRIC_EPSILON..=1.0 + BARYCENTRIC_EPSILON).contains(&weight),
                "the weight {weight} is outside the edge tolerance"
            );
        }
        assert!(
            first.min(hit.bary[0]).min(hit.bary[1]).abs() < BARYCENTRIC_EPSILON,
            "the hit is not on the shared edge: {:?}",
            hit.bary
        );
    }

    #[test]
    fn an_open_edge_keeps_its_edge() {
        // The tolerance accepts a hit a few float32 steps outside an edge. It
        // must not grow into a crack: a point clearly outside still misses,
        // and a point just inside still hits.
        let triangles = [[[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]];
        let bvh = Bvh::build(&triangles);
        let outside = bvh.intersect(
            &triangles,
            &[SHADOW_MASK],
            &ray([0.501, 0.501, 1.0], [0.0, 0.0, -1.0]),
            GATHER_CULL,
        );
        assert!(outside.is_none(), "a point outside the edge is a miss");

        let inside = bvh
            .intersect(
                &triangles,
                &[SHADOW_MASK],
                &ray([0.499_999, 0.5, 1.0], [0.0, 0.0, -1.0]),
                GATHER_CULL,
            )
            .expect("a point just inside the edge is a hit");
        assert!((inside.t - 1.0).abs() < 1e-5);
    }

    #[test]
    fn a_nearer_triangle_still_wins_over_a_shared_edge() {
        // A nearer triangle must beat the shared-edge pair at the same ray.
        // Accepting a second hit on the edge must not replace a closer one.
        let left = [[0.0_f32, -1.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]];
        let right = [[0.0_f32, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let near = [[-1.0_f32, -1.0, 0.5], [1.0, -1.0, 0.5], [0.0, 2.0, 0.5]];
        let triangles = [left, right, near];
        let bvh = Bvh::build(&triangles);

        let hit = bvh
            .intersect(
                &triangles,
                &[SHADOW_MASK; 3],
                &ray([0.0, 0.3, 1.0], [0.0, 0.0, -1.0]),
                GATHER_CULL,
            )
            .expect("a hit");
        assert_eq!(hit.triangle, 2, "the nearer triangle wins");
        assert!(
            (hit.t - 0.5).abs() < 1e-5,
            "the near hit is at t = {}",
            hit.t
        );
    }

    /// The hierarchy built while recomputing every triangle centroid.
    fn reference_build(triangles: &[[[f32; 3]; 3]]) -> (Vec<Node>, Vec<u32>) {
        let mut bvh = Bvh {
            nodes: Vec::new(),
            order: Vec::with_capacity(triangles.len()),
        };
        if triangles.is_empty() {
            bvh.nodes.push(Node {
                left: LEAF_FLAG,
                ..Node::default()
            });
            return (bvh.nodes, bvh.order);
        }
        let mut indices: Vec<u32> = (0..triangles.len() as u32).collect();
        bvh.build_node(&mut indices, triangles, |index| centroid(triangles[index]));
        (bvh.nodes, bvh.order)
    }

    #[test]
    fn precomputed_centroids_build_the_same_nodes_and_order() {
        let mut state = 0x1234_5678_9abc_def0_u64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) as f32 / (1_u32 << 31) as f32 - 0.5) * 20.0
        };
        let mut triangles: Vec<[[f32; 3]; 3]> = Vec::new();
        for index in 0..300 {
            let centre = [next(), next(), next()];
            let triangle = [
                [centre[0] + next(), centre[1] + next(), centre[2] + next()],
                [centre[0] + next(), centre[1] + next(), centre[2] + next()],
                [centre[0] + next(), centre[1] + next(), centre[2] + next()],
            ];
            triangles.push(triangle);
            if index % 17 == 0 {
                triangles.push([triangle[2], triangle[0], triangle[1]]);
            }
            if index % 29 == 0 {
                let tied = [
                    [centre[0], centre[1], centre[2]],
                    [centre[0] + 1.0, centre[1], centre[2]],
                    [centre[0], centre[1] + 1.0, centre[2]],
                ];
                triangles.push(tied);
                let shifted = [
                    [centre[0] + 0.5, centre[1] + 0.5, centre[2]],
                    [centre[0] + 1.5, centre[1] + 0.5, centre[2]],
                    [centre[0] + 0.5, centre[1] + 1.5, centre[2]],
                ];
                triangles.push(shifted);
            }
        }
        for geometry in [Vec::new(), triangles[..1].to_vec(), triangles] {
            let built = Bvh::build(&geometry);
            let (nodes, order) = reference_build(&geometry);
            assert_eq!(built.nodes(), nodes.as_slice());
            assert_eq!(built.order(), order.as_slice());
        }
    }

    #[test]
    fn precomputed_centroids_match_the_reference_on_the_demo_scene() {
        let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo");
        let bake = crate::bake::BakeDescription::load(demo.join("demo-room.bake.json"))
            .expect("bake description");
        let scene = crate::scene::Scene::load(demo.join("demo-room.glb"), &bake.pages[0])
            .expect("demo scene");
        let raster = crate::raster::rasterise(&scene, &bake.pages[0]).expect("demo raster");
        let triangles: Vec<[[f32; 3]; 3]> = raster
            .triangles
            .iter()
            .map(|triangle| triangle.positions)
            .collect();
        let built = Bvh::build(&triangles);
        let (nodes, order) = reference_build(&triangles);
        assert_eq!(built.nodes(), nodes.as_slice());
        assert_eq!(built.order(), order.as_slice());
    }

    /// The triangles below one child, in the order that the leaves list them.
    fn below(bvh: &Bvh, node: u32) -> Vec<u32> {
        let node = &bvh.nodes()[node as usize];
        if Bvh::is_leaf(node) {
            let first = (node.left & !LEAF_FLAG) as usize;
            return bvh.order()[first..first + node.right as usize].to_vec();
        }
        [below(bvh, node.left), below(bvh, node.right)].concat()
    }

    #[test]
    fn a_split_halves_the_triangles_along_the_longest_axis() {
        // Sixteen triangles take shuffled places along each axis, with a
        // different spacing for each. The root must part the lower eight places
        // of the axis with the widest spacing from the upper eight.
        let places = |step: usize| (0..16).map(move |index| (index * step + 3) % 16);
        for spacing in [
            [5.0, 1.0, 2.0],
            [5.0, 2.0, 1.0],
            [1.0, 5.0, 2.0],
            [2.0, 5.0, 1.0],
            [1.0, 2.0, 5.0],
            [2.0, 1.0, 5.0],
        ] {
            let centres: Vec<[f32; 3]> = places(5)
                .zip(places(7))
                .zip(places(11))
                .map(|((x, y), z)| {
                    [
                        x as f32 * spacing[0] - 500.0,
                        y as f32 * spacing[1] - 300.0,
                        z as f32 * spacing[2] + 400.0,
                    ]
                })
                .collect();
            // Offsets that sum to zero keep each centroid at its centre.
            let triangles: Vec<[[f32; 3]; 3]> = centres
                .iter()
                .map(|centre| {
                    [[0.5, -0.25, 0.0], [-0.5, 0.0, 0.25], [0.0, 0.25, -0.25]]
                        .map(|offset| [0, 1, 2].map(|axis| centre[axis] + offset[axis]))
                })
                .collect();
            let bvh = Bvh::build(&triangles);
            let root = &bvh.nodes()[0];
            assert!(!Bvh::is_leaf(root));

            let axis = (0..3).find(|&axis| spacing[axis] == 5.0).expect("a widest");
            let mut sorted: Vec<u32> = (0..16).collect();
            sorted
                .sort_by(|&a, &b| centres[a as usize][axis].total_cmp(&centres[b as usize][axis]));
            for (child, half) in [(root.left, &sorted[..8]), (root.right, &sorted[8..])] {
                let (mut found, mut half) = (below(&bvh, child), half.to_vec());
                found.sort_unstable();
                half.sort_unstable();
                assert_eq!(found, half, "spacing {spacing:?}");
            }
        }
    }

    #[test]
    fn an_exact_tie_takes_the_lowest_index_and_the_ray_ends_before_its_limit() {
        // Nine copies of one triangle fill three leaves. The shader takes the
        // lowest index of a tie, and the hierarchy must name the same one
        // whichever leaf it reaches first, and whichever copies the ray sees.
        let triangles = [facing_z(); 9];
        let bvh = Bvh::build(&triangles);
        assert!(bvh.nodes().len() > 3);
        let down = ray([0.1, -0.2, 1.0], [0.0, 0.0, -1.0]);
        for lowest in 0..9 {
            let masks: Vec<u32> = (0..9).map(|index| u32::from(index >= lowest)).collect();
            let hit = bvh.intersect(&triangles, &masks, &down, 1).expect("a copy");
            assert_eq!(hit.triangle, lowest);
            assert_eq!(hit.t, 1.0);
        }

        // The end of the ray is not part of it, for the shader as well.
        let ends_at = |t_max| {
            let cast = Ray { t_max, ..down };
            bvh.intersect(&triangles, &[1; 9], &cast, 1)
        };
        assert_eq!(ends_at(1.0), None);
        assert!(ends_at(1.0 + f32::EPSILON).is_some());
    }

    /// Whether a line segment meets a box, from its crossing of each face.
    fn segment_meets_box(min: [f64; 3], max: [f64; 3], from: [f64; 3], to: [f64; 3]) -> bool {
        let inside = |point: [f64; 3], skip: usize| {
            (0..3).all(|axis| axis == skip || (min[axis]..=max[axis]).contains(&point[axis]))
        };
        let crosses = |axis: usize, face: f64| {
            let share = (face - from[axis]) / (to[axis] - from[axis]);
            let point = [0, 1, 2].map(|other| from[other] + share * (to[other] - from[other]));
            (0.0..=1.0).contains(&share) && inside(point, axis)
        };
        inside(from, 3) || (0..3).any(|axis| crosses(axis, min[axis]) || crosses(axis, max[axis]))
    }

    #[test]
    fn a_box_is_entered_where_the_ray_crosses_a_face() {
        let node = Node {
            min: [1.0, 2.0, 3.0],
            max: [2.0, 4.5, 7.0],
            ..Node::default()
        };
        let mut state = 7_u32;
        let mut next = |low: f32, high: f32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            low + (high - low) * ((state >> 16) as f32 / 65536.0)
        };
        let mut met = 0;
        for _ in 0..2000 {
            let direction = [next(-3.0, 3.0), next(-3.0, 3.0), next(-3.0, 3.0)];
            let ray = Ray {
                origin: [next(0.0, 3.0), next(1.0, 6.0), next(2.0, 8.0)],
                direction,
                t_min: next(0.0, 0.5),
                t_max: 1e30,
            };
            let limit = next(0.5, 3.0);
            let at = |t: f32| {
                [0, 1, 2].map(|axis| {
                    f64::from(ray.origin[axis]) + f64::from(t) * f64::from(direction[axis])
                })
            };
            let expected = segment_meets_box(
                node.min.map(f64::from),
                node.max.map(f64::from),
                at(ray.t_min),
                at(limit),
            );
            let inverse = inverse_direction(direction);
            assert_eq!(box_hit(&node, &ray, &inverse, limit), expected, "{ray:?}");
            met += usize::from(expected);
        }
        assert!((200..1800).contains(&met), "{met} rays meet the box");
    }

    #[test]
    fn a_ray_along_a_box_stays_inside_the_other_two_slabs() {
        // One corner is at zero, where the tolerance of a millionth is exact.
        let boxes = [
            ([0.0, 0.0, 0.0], [2.0, 3.0, 4.0]),
            ([-2.0, -3.0, -4.0], [0.0, 0.0, 0.0]),
            ([1.0, 2.0, 3.0], [2.0, 4.0, 6.0]),
            // The tolerance is below the spacing of f32 here.
            ([32.0, 64.0, 128.0], [40.0, 80.0, 160.0]),
        ];
        for (min, max) in boxes {
            let node = Node {
                min,
                max,
                ..Node::default()
            };
            for along in 0..3 {
                let mut direction = [0.0; 3];
                direction[along] = 1.0;
                let hit = |across: usize, place: f32| {
                    let mut origin = [0, 1, 2].map(|axis| (min[axis] + max[axis]) * 0.5);
                    origin[along] = min[along] - 1.0;
                    origin[across] = place;
                    let inverse = inverse_direction(direction);
                    box_hit(&node, &ray(origin, direction), &inverse, 1e30)
                };
                for across in (0..3).filter(|&axis| axis != along) {
                    assert!(hit(across, min[across]) && hit(across, max[across]));
                    assert!(hit(across, min[across] + 0.5) && hit(across, max[across] - 0.5));
                    assert!(hit(across, min[across] - 1e-6) && hit(across, max[across] + 1e-6));
                    assert!(!hit(across, min[across] - 1e-3) && !hit(across, max[across] + 1e-3));
                }
            }
        }
    }

    #[test]
    fn the_edge_tolerance_does_not_depend_on_the_triangle_size() {
        // The point misses the edge by a thousandth of the triangle's size. The
        // tolerance is a millionth of it, so the ray misses at every size.
        for size in [1e-4_f32, 1e-2, 1.0, 1e2, 1e4] {
            let triangle = [[0.0, 0.0, 0.0], [size, 0.0, 0.0], [0.0, size, 0.0]];
            for (x, y) in [(-0.001, 0.4), (0.3, -0.001), (0.6, 0.401)] {
                let cast = ray([x * size, y * size, 1.0], [0.0, 0.0, -1.0]);
                assert_eq!(intersect_triangle(&cast, &triangle), None, "size {size}");
            }
            let cast = ray([0.3 * size, 0.4 * size, 1.0], [0.0, 0.0, -1.0]);
            let (_, bary) = intersect_triangle(&cast, &triangle).expect("inside");
            assert!((bary[0] - 0.3).abs() < 1e-5 && (bary[1] - 0.4).abs() < 1e-5);
        }
    }

    #[test]
    fn a_ray_on_an_edge_or_at_the_tolerance_still_hits() {
        // The middle of each edge, in exact float32 coordinates.
        let up = |x: f32, y: f32| ray([x, y, -1.0], [0.0, 0.0, 1.0]);
        let triangle = [[-1.0, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 1.0, 0.0]];
        for (x, y, bary) in [
            (1.0, 0.0, [0.5, 0.5]),
            (-1.0, 0.0, [0.0, 0.5]),
            (1.0, -1.0, [0.5, 0.0]),
        ] {
            assert_eq!(intersect_triangle(&up(x, y), &triangle), Some((1.0, bary)));
        }

        // A weight that is below zero by exactly the tolerance is accepted, as
        // the shader accepts it. The origin's scaled weights are one, a
        // millionth and minus a millionth in each order; the last triangle
        // carries the rounding of its own sum.
        let e = BARYCENTRIC_EPSILON;
        let (a, b, c) = ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [-e, e, 0.0]);
        let below_one = 1.0 - f32::EPSILON * 0.5;
        let last = [
            [1.0, 0.0, 0.0],
            [0.0, e * below_one, 0.0],
            [0.0, 1.0 + 8.0 * f32::EPSILON, 0.0],
        ];
        for (corner, triangle) in [(0, [a, b, c]), (1, [c, a, b]), (2, last)] {
            let (_, [second, third]) =
                intersect_triangle(&up(0.0, 0.0), &triangle).expect("the tolerance itself");
            let weight = [1.0 - second - third, second, third][corner];
            assert!((weight + e).abs() < 2e-7, "weight {corner} is {weight}");
        }
    }

    #[test]
    fn a_slanted_ray_names_the_point_it_was_aimed_at() {
        // Each ray starts three units before a chosen point of the triangle, so
        // its distance and weights are known. It sees the front when it runs
        // against the normal, which glam computes from the same corners. Every
        // case also runs with its axes turned and at a quarter of the size.
        let triangles = [
            [[1.0_f32, 2.0, 0.5], [4.0, 2.5, -1.0], [1.5, 5.0, 2.0]],
            [[-2.0, 0.5, 1.0], [-1.0, 3.5, 2.0], [-2.5, 1.0, 5.0]],
            [[0.5, -3.0, 2.0], [1.0, -2.0, 5.5], [4.0, -2.5, 1.0]],
        ];
        let directions = [
            [2.0_f32, 3.0, 6.0],
            [-3.0, 6.0, 2.0],
            [6.0, -2.0, 3.0],
            [2.0, -6.0, -3.0],
        ];
        for (triangle, direction) in triangles
            .iter()
            .flat_map(|triangle| directions.map(|direction| (*triangle, direction)))
        {
            for turn in 0..3 {
                let turned = |mut point: [f32; 3]| {
                    point.rotate_left(turn);
                    glam::Vec3::from(point)
                };
                let direction = turned(direction) / 7.0;
                for size in [1.0, 0.25] {
                    let corners = triangle.map(|corner| turned(corner) * size);
                    let [a, b, c] = corners;
                    let normal = (b - a).cross(c - a);
                    let point = a * 0.2 + b * 0.3 + c * 0.5;
                    let triangle = [corners.map(<[f32; 3]>::from)];
                    let bvh = Bvh::build(&triangle);
                    for direction in [direction, -direction] {
                        let cast = ray((point - direction * 3.0).into(), direction.into());
                        let hit = bvh
                            .intersect(&triangle, &[SHADOW_MASK], &cast, GATHER_CULL)
                            .expect("the ray was aimed at the triangle");
                        assert!((hit.t - 3.0).abs() < 1e-4, "{hit:?}");
                        assert!((hit.bary[0] - 0.3).abs() < 1e-4, "{hit:?}");
                        assert!((hit.bary[1] - 0.5).abs() < 1e-4, "{hit:?}");
                        assert_eq!(hit.front_face, normal.dot(direction) < 0.0);
                    }
                }
            }
        }
    }

    /// The two triangles of a square, from its corners in order.
    fn square([a, b, c, d]: [[f32; 3]; 4]) -> [[[f32; 3]; 3]; 2] {
        [[a, b, c], [a, c, d]]
    }

    /// The two triangles of a tile on the plane at `y`.
    fn floor_tile(x: [f32; 2], y: f32, z: [f32; 2]) -> [[[f32; 3]; 3]; 2] {
        square([
            [x[0], y, z[0]],
            [x[1], y, z[0]],
            [x[1], y, z[1]],
            [x[0], y, z[1]],
        ])
    }

    /// The first of the nearest triangles, from a test of every one.
    fn nearest_of_all(ray: &Ray, triangles: &[[[f32; 3]; 3]]) -> Option<(f32, u32)> {
        (0_u32..)
            .zip(triangles)
            .filter_map(|(id, triangle)| Some((intersect_triangle(ray, triangle)?.0, id)))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
    }

    #[test]
    fn rounding_never_culls_the_box_of_the_nearest_triangle() {
        // A large tile covers a floor of small ones in the same plane, whose box
        // has no thickness. The large one has the lowest indices, so it takes
        // every tie. The stairs have boxes that end at the tread the ray meets.
        let mut sheets = floor_tile([0.0, 4.0], 0.1, [0.0, 4.0]).to_vec();
        let mut stairs = Vec::new();
        for column in 0..12_u8 {
            for row in 0..12_u8 {
                let [x, z] = [column, row].map(|step| [step, step + 1].map(f32::from));
                let quarter = |steps: [f32; 2]| steps.map(|step| step * 0.25);
                sheets.extend(floor_tile(quarter(x), 0.1, quarter(z)));
                let [low, high] = x.map(|step| step * 0.17);
                let [x, [near, far]] = [x, z].map(|steps| steps.map(|step| step * 0.3));
                stairs.extend(floor_tile(x, low, [near, far]));
                stairs.extend(square([
                    [x[1], low, near],
                    [x[1], high, near],
                    [x[1], high, far],
                    [x[1], low, far],
                ]));
            }
        }
        // This ray meets the corner of a tread and a riser.
        let corner = ray(
            [0.184_209_88, 3.817_651_3, 2.85],
            [0.799_208, -0.601_054_67, 0.0],
        );
        let rounds = 1500;
        let mut state = 11_u32;
        let mut next = |low: f32, high: f32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            low + (high - low) * ((state >> 16) as f32 / 65536.0)
        };
        for triangles in [sheets, stairs] {
            let bvh = Bvh::build(&triangles);
            let masks = vec![1; triangles.len()];
            let mut met = 0;
            for round in 0..rounds {
                // A third of the rays start far away, where the distances to a
                // box round by more than its size.
                let reach = if round % 3 == 2 { 300.0 } else { 1.0 };
                let origin = [next(0.1, 3.0), next(2.5, 4.0), next(0.1, 3.0)];
                let origin = origin.map(|place| place * reach);
                let toward = triangles[round % triangles.len()][round / 3 % 3];
                let aimed = [0, 1, 2].map(|axis| {
                    let miss = if round % 2 == 0 { 0.0 } else { next(-0.2, 0.2) };
                    toward[axis] + miss - origin[axis]
                });
                let size = dot(aimed, aimed).sqrt();
                let random = ray(origin, aimed.map(|value| value / size));
                let cast = if round == 0 { corner } else { random };
                let found = bvh.intersect(&triangles, &masks, &cast, 1);
                let nearest = nearest_of_all(&cast, &triangles);
                assert_eq!(found.map(|hit| (hit.t, hit.triangle)), nearest, "{cast:?}");
                met += usize::from(nearest.is_some());
            }
            assert!(met > rounds / 2, "{met} rays meet a triangle");
        }
    }

    #[test]
    fn equal_values_take_the_first_axis() {
        for (values, axis) in [
            ([1.0, 1.0, 1.0], 0),
            ([2.0, 2.0, 1.0], 0),
            ([2.0, 1.0, 2.0], 0),
            ([1.0, 2.0, 2.0], 1),
            ([3.0, 2.0, 1.0], 0),
            ([1.0, 3.0, 2.0], 1),
            ([1.0, 2.0, 3.0], 2),
            ([2.0, 1.0, 3.0], 2),
        ] {
            assert_eq!(first_largest(values), axis, "{values:?}");
        }
    }

    #[test]
    fn a_box_holds_every_hit_that_the_triangle_test_accepts() {
        // The hit test takes a ray that passes an edge by up to a millionth of
        // the triangle, so neighbours with rounded corners leave no gap.
        let triangle = [[0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [0.0, 100.0, 0.0]];
        let bvh = Bvh::build(&[triangle]);
        for (x, y) in [(-5e-5, 50.0), (50.0, -5e-5), (100.000_02, 0.0)] {
            let down = ray([x, y, 1.0], [0.0, 0.0, -1.0]);
            let direct = intersect_triangle(&down, &triangle).map(|(t, _)| t);
            let found = bvh.intersect(&[triangle], &[1], &down, 1).map(|hit| hit.t);
            assert_eq!(direct, Some(1.0), "{x} {y}");
            assert_eq!(found, direct, "{x} {y}");
        }
    }

    #[test]
    fn a_box_grows_with_its_size_and_its_distance_from_the_origin() {
        for (low, high) in [
            (0.0, 1.0),
            (-300.0, 0.0),
            (5000.0, 5001.0),
            (-8000.0, -7990.0),
        ] {
            let triangle = [[low, low, low], [high, low, high], [low, high, high]];
            let (min, max) = bounds(&[0], &[triangle]);
            let [low, high, size] = [low, high, high - low].map(f64::from);
            let ulp = low.abs().max(high.abs()) * f64::from(f32::EPSILON);
            for (min, max) in min.map(f64::from).into_iter().zip(max.map(f64::from)) {
                for growth in [low - min, max - high] {
                    let least = 3e-6 * size + 0.5 * ulp;
                    assert!(
                        (least..3.0 * least).contains(&growth),
                        "{low} to {high}: {growth}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_direction_too_small_to_matter_has_an_infinite_inverse() {
        let inverse = inverse_direction([9e-31, -9e-31, 0.0]);
        assert_eq!(inverse, [f32::INFINITY; 3]);
        let inverse = inverse_direction([1e-30, -1e-30, 0.5]);
        assert_eq!(inverse, [1.0 / 1e-30, -1.0 / 1e-30, 2.0]);
    }

    #[test]
    fn the_rounding_of_a_distance_follows_the_terms_of_its_sum() {
        // The edges are (2, -2, 1) and (1, 3, -1), so the normal is (-1, 3, 8)
        // from products of 5, 3 and 8. The offset is (2, -4, 4), the way to the
        // plane (1.125, 1.125, 1.96875), and the ray crosses it with 32.
        let triangle = [[3.0, -3.0, 7.0], [5.0, -5.0, 8.0], [4.0, 0.0, 6.0]];
        for turn in [1.0, -1.0] {
            let cast = ray([1.0, 1.0, 3.0], [2.0, 2.0, 3.5].map(|part| part * turn));
            let terms = (2.0 + 1.125) * 5.0 + (4.0 + 1.125) * 3.0 + (4.0 + 1.968_75) * 8.0;
            let rounding = distance_rounding(&cast, &triangle, 0.5625);
            assert_eq!(rounding, terms / 32.0 * SLAB_ROUNDING);
        }
    }

    #[test]
    fn a_tilted_surface_keeps_its_first_and_nearest_triangle() {
        // On a tilted plane the terms of a distance cancel, so it rounds by far
        // more than the distance to a box. These rays meet edges of the roof.
        let at = |x: f32, z: f32| [x, 0.37 * x - 0.21 * z, z];
        // A large tile covers the small ones, as rounding allows.
        let mut roof =
            square([at(-6.0, -6.0), at(4.0, -6.0), at(4.0, 4.0), at(-6.0, 4.0)]).to_vec();
        for column in 0..16_u8 {
            for row in 0..16_u8 {
                let [x, z] = [column, row].map(|step| [step, step + 1].map(f32::from));
                let [x, z] = [x, z].map(|steps| steps.map(|step| step * 0.25));
                roof.extend(square([
                    at(x[0], z[0]),
                    at(x[1], z[0]),
                    at(x[1], z[1]),
                    at(x[0], z[1]),
                ]));
            }
        }
        let bvh = Bvh::build(&roof);
        let masks = vec![1; roof.len()];
        for (origin, direction, expected) in [
            // Two triangles at one distance.
            (
                [4.442_015, 1.207_138_5, 2.075_304_5],
                [-0.897_323_4, -0.378_810_58, 0.226_524_44],
                466,
            ),
            // A ray that nearly runs in the plane.
            (
                [3.305_524_8, 0.636_431_16, 2.758_918_5],
                [-0.500_384_4, -0.000_548_540_85, -0.865_803_2],
                228,
            ),
        ] {
            let cast = ray(origin, direction);
            let found = bvh.intersect(&roof, &masks, &cast, 1);
            let nearest = nearest_of_all(&cast, &roof);
            assert_eq!(nearest.map(|(_, id)| id), Some(expected), "{cast:?}");
            assert_eq!(found.map(|hit| (hit.t, hit.triangle)), nearest, "{cast:?}");
        }
    }
}
