//! The page audit's faults, as people read them: by node, not by triangle.
//!
//! One bad placement can make thousands of triangle pairs collide. The faults
//! of one kind between one pair of nodes at one page size are one entry.

use std::collections::HashMap;

use crate::raster::{PageAudit, Rasterised};
use crate::scene::Scene;

/// What is wrong with a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditFaultKind {
    /// Two charts cover the same texel.
    Overlap,
    /// Two charts are closer than the margin.
    Margin,
    /// Triangles have no area in the light map.
    NoArea,
}

/// One fault of an audited page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditFault {
    pub kind: AuditFaultKind,
    /// What is wrong, naming the nodes, the materials and a first triangle.
    pub message: String,
    /// The node, or the two nodes, at fault.
    pub nodes: Vec<String>,
    /// The material, or the two materials, at fault.
    pub materials: Vec<String>,
}

/// The faults that an audit found, coarsest page size first.
///
/// `scene` and `raster` are the ones the audit read.
pub fn audit_faults(audit: &PageAudit, scene: &Scene, raster: &Rasterised) -> Vec<AuditFault> {
    let names = Names { scene, raster };
    let mut faults = Vec::new();
    for size in &audit.sizes {
        let overlaps = size
            .overlaps
            .iter()
            .map(|overlap| ([overlap.first, overlap.second], overlap.texels));
        for found in names.by_node_pair(overlaps, |total, texels| total + texels) {
            let [first, second] = names.surfaces(&found);
            let subject = if names.is_one_node(&found) {
                format!("{first} overlaps itself")
            } else {
                format!("{first} and {second} overlap")
            };
            let message = format!(
                "at {} texels: {subject}; {} triangle pair(s) share {} texel(s), first {} and {}",
                size.size, found.count, found.amount, found.first[0], found.first[1]
            );
            faults.push(names.fault(AuditFaultKind::Overlap, &found, message));
        }

        let margins = size.margin_conflicts.iter().map(|conflict| {
            (
                [conflict.first_triangle, conflict.second_triangle],
                u64::from(conflict.distance),
            )
        });
        for found in names.by_node_pair(margins, u64::min) {
            let [first, second] = names.surfaces(&found);
            let message = format!(
                "at {} texels: {first} and {second} are {} texel(s) apart, closer than the {:.0}-texel margin; {} chart pair(s), first at triangles {} and {}",
                size.size,
                found.amount,
                size.margin_texels,
                found.count,
                found.first[0],
                found.first[1]
            );
            faults.push(names.fault(AuditFaultKind::Margin, &found, message));
        }
    }

    let flat = audit
        .zero_area
        .iter()
        .map(|zero| ([zero.triangle, zero.triangle], 0));
    for found in names.by_node_pair(flat, |total, _| total) {
        let [surface, _] = names.surfaces(&found);
        let message = format!(
            "{surface} has {} triangle(s) with no light-map area, first triangle {}",
            found.count, found.first[0]
        );
        faults.push(names.fault(AuditFaultKind::NoArea, &found, message));
    }
    faults
}

/// The collisions between one pair of nodes.
struct Collisions {
    /// The first two triangles that collide.
    first: [u32; 2],
    count: u64,
    /// The shared texels, or the least distance.
    amount: u64,
}

/// One node's surface with one material.
struct Surface {
    node: String,
    material: String,
}

impl std::fmt::Display for Surface {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} (material {})", self.node, self.material)
    }
}

/// The scene that turns triangle numbers into names.
struct Names<'a> {
    scene: &'a Scene,
    raster: &'a Rasterised,
}

impl Names<'_> {
    /// The glTF node of a triangle. Two nodes can share a name, so the
    /// collisions are grouped by node and not by name.
    fn group(&self, triangle: u32) -> u32 {
        self.raster.triangles[triangle as usize].group
    }

    /// Join the colliding triangle pairs of the same two nodes, in the order
    /// the pairs first appear.
    fn by_node_pair(
        &self,
        pairs: impl Iterator<Item = ([u32; 2], u64)>,
        join: impl Fn(u64, u64) -> u64,
    ) -> Vec<Collisions> {
        let mut found: Vec<Collisions> = Vec::new();
        let mut index: HashMap<[u32; 2], usize> = HashMap::new();
        for (triangles, amount) in pairs {
            let mut key = triangles.map(|triangle| self.group(triangle));
            key.sort_unstable();
            match index.get(&key) {
                Some(&entry) => {
                    found[entry].count += 1;
                    found[entry].amount = join(found[entry].amount, amount);
                }
                None => {
                    index.insert(key, found.len());
                    found.push(Collisions {
                        first: triangles,
                        count: 1,
                        amount,
                    });
                }
            }
        }
        found
    }

    fn is_one_node(&self, found: &Collisions) -> bool {
        self.group(found.first[0]) == self.group(found.first[1])
    }

    fn surfaces(&self, found: &Collisions) -> [Surface; 2] {
        found.first.map(|triangle| {
            let triangle = &self.raster.triangles[triangle as usize];
            // The first primitive of a node carries the node's own name.
            let node = self
                .scene
                .meshes
                .iter()
                .find(|mesh| mesh.group == triangle.group)
                .map_or_else(
                    || format!("mesh {}", triangle.mesh),
                    |mesh| mesh.name.clone(),
                );
            let material = self
                .scene
                .materials
                .get(triangle.material as usize)
                .map_or_else(
                    || triangle.material.to_string(),
                    |material| material.name.clone(),
                );
            Surface { node, material }
        })
    }

    fn fault(&self, kind: AuditFaultKind, found: &Collisions, message: String) -> AuditFault {
        let [first, second] = self.surfaces(found);
        let mut nodes = vec![first.node];
        if !self.is_one_node(found) {
            nodes.push(second.node);
        }
        let mut materials = vec![first.material, second.material];
        materials.dedup();
        AuditFault {
            kind,
            message,
            nodes,
            materials,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::{MARGIN_TEXELS, SizeAudit, Triangle, TriangleOverlap, ZeroAreaTriangle};
    use crate::scene::{Material, Mesh};

    /// Two nodes: `floor` has the triangles 0 and 1 in two primitives, `wall`
    /// has the triangle 2.
    fn fixture() -> (Scene, Rasterised) {
        let mesh = |name: &str, material: usize, group: u32| Mesh {
            name: name.to_owned(),
            positions: Vec::new(),
            normals: Vec::new(),
            light_uvs: Vec::new(),
            material_uvs: Vec::new(),
            indices: Vec::new(),
            material,
            target: true,
            blocker: false,
            casts_shadow: true,
            group,
        };
        let material = |name: &str| Material {
            name: name.to_owned(),
            ..Material::default()
        };
        let scene = Scene {
            meshes: vec![
                mesh("floor", 0, 4),
                mesh("floor-1", 1, 4),
                mesh("wall", 1, 7),
            ],
            materials: vec![material("oak"), material("paint")],
            images: Vec::new(),
            triangle_count: 3,
        };
        let triangles = [(0, 0, 4), (1, 1, 4), (2, 1, 7)]
            .map(|(mesh, material, group)| Triangle {
                positions: [[0.0; 3]; 3],
                normals: [[0.0; 3]; 3],
                uvs: [[0.0; 2]; 3],
                material,
                mesh,
                group,
            })
            .to_vec();
        let raster = Rasterised {
            width: 1,
            height: 1,
            triangles,
            texels: Vec::new(),
            owners: Vec::new(),
            covered: Vec::new(),
            overlaps: Vec::new(),
            zero_area: Vec::new(),
            mirrored_triangles: 0,
            degenerate_triangles: 0,
            mesh_triangle_start: Vec::new(),
            islands: Vec::new(),
        };
        (scene, raster)
    }

    fn overlap(first: u32, second: u32, texels: u64) -> TriangleOverlap {
        TriangleOverlap {
            first,
            second,
            first_material: 0,
            second_material: 0,
            texels,
        }
    }

    fn overlapping(overlaps: Vec<TriangleOverlap>) -> PageAudit {
        PageAudit {
            sizes: vec![SizeAudit {
                size: 64,
                margin_texels: MARGIN_TEXELS,
                charts: 2,
                sub_texel_shares: None,
                overlaps,
                margin_conflicts: Vec::new(),
                models: Vec::new(),
                worst_margin_texels: None,
            }],
            zero_area: Vec::new(),
        }
    }

    #[test]
    fn one_node_pair_is_one_fault_whatever_the_triangle_order() {
        let (scene, raster) = fixture();
        let audit = overlapping(vec![overlap(0, 2, 5), overlap(2, 1, 3)]);
        let faults = audit_faults(&audit, &scene, &raster);
        assert_eq!(
            faults,
            [AuditFault {
                kind: AuditFaultKind::Overlap,
                message: "at 64 texels: floor (material oak) and wall (material paint) overlap; 2 triangle pair(s) share 8 texel(s), first 0 and 2".to_owned(),
                nodes: vec!["floor".to_owned(), "wall".to_owned()],
                materials: vec!["oak".to_owned(), "paint".to_owned()],
            }]
        );
    }

    #[test]
    fn two_primitives_of_one_node_overlap_the_node_itself() {
        let (scene, raster) = fixture();
        let faults = audit_faults(&overlapping(vec![overlap(1, 0, 2)]), &scene, &raster);
        assert_eq!(
            faults[0].message,
            "at 64 texels: floor (material paint) overlaps itself; 1 triangle pair(s) share 2 texel(s), first 1 and 0"
        );
        assert_eq!(faults[0].nodes, ["floor"]);
        assert_eq!(faults[0].materials, ["paint", "oak"]);
    }

    #[test]
    fn flat_triangles_are_counted_for_each_node() {
        let (scene, raster) = fixture();
        let flat = |triangle| ZeroAreaTriangle {
            triangle,
            material: 0,
        };
        let audit = PageAudit {
            sizes: Vec::new(),
            zero_area: vec![flat(1), flat(0), flat(2)],
        };
        let messages: Vec<String> = audit_faults(&audit, &scene, &raster)
            .into_iter()
            .map(|fault| fault.message)
            .collect();
        assert_eq!(
            messages,
            [
                "floor (material paint) has 2 triangle(s) with no light-map area, first triangle 1",
                "wall (material paint) has 1 triangle(s) with no light-map area, first triangle 2",
            ]
        );
    }
}
