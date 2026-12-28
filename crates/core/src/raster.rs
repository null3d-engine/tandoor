//! Conservative texel rasterisation in light-map UV space.
//!
//! The page is an atlas. A texel takes the triangle whose chart covers its
//! centre, or one of its four sub-samples at an edge. A chart no larger than
//! one texel keeps the texel that holds its centroid, so a tiny visible surface
//! still owns a piece of the map. The result is a compact list of valid texels
//! and a coverage mask for the whole page. Blender's bake margin and the
//! encoder's zero fill are not part of this step.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use glam::{Vec2, Vec3};
use thiserror::Error;

use crate::bake::Page;
use crate::scene::Scene;

/// One flat triangle, in world space, with its material and mesh.
#[derive(Debug, Clone, Copy)]
pub struct Triangle {
    pub positions: [[f32; 3]; 3],
    pub normals: [[f32; 3]; 3],
    pub uvs: [[f32; 2]; 3],
    pub material: u32,
    pub mesh: u32,
    /// The engine-mesh identity: the glTF node instance that owns the
    /// primitive. Primitives of one node share it; two nodes that reference
    /// one glTF mesh do not.
    pub group: u32,
}

/// One valid texel: its page index, its flat triangle, and two packed
/// barycentrics. The third is one minus the other two.
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct Texel {
    pub page: u32,
    pub triangle: u32,
    pub bary: u32,
}

/// Two triangles whose charts both cover a texel centre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TriangleOverlap {
    pub first: u32,
    pub second: u32,
    pub first_material: u32,
    pub second_material: u32,
    /// How many texel centres both triangles cover.
    pub texels: u64,
}

/// A target triangle with no light-map area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZeroAreaTriangle {
    pub triangle: u32,
    pub material: u32,
}

/// The chart-margin default for a sampled size the page does not declare.
///
/// A page's `chartMarginTexels` map overrides this per sampled size, in that
/// size's texels. A size the page lists uses the page's value; a size it does
/// not list uses this default.
pub const MARGIN_TEXELS: f32 = 8.0;

/// The UV-space area and determinant below which a triangle or an edge is
/// treated as degenerate. The raster skip and the barycentric solvers share
/// it so a kept triangle always has a solvable determinant.
const UV_EPSILON: f32 = 1e-20;

/// Two charts whose margin rings meet at one sampled size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarginConflict {
    pub first_chart: u32,
    pub second_chart: u32,
    /// The least distance between the charts, in this sampled size's texels.
    pub distance: u32,
    pub first_triangle: u32,
    pub first_material: u32,
    pub second_triangle: u32,
    pub second_material: u32,
}

/// One model's share of a shared page at one sampled size.
#[derive(Debug, Clone)]
pub struct ModelAudit {
    pub mesh: u32,
    pub name: String,
    /// Chart texels at this sampled size for each square metre of world surface.
    pub density: f64,
    /// The least distance from one of the model's charts to another chart, in
    /// this sampled size's texels. None means no pair came within the margin.
    pub worst_margin_texels: Option<f32>,
}

/// One sampled size's audit.
#[derive(Debug, Clone)]
pub struct SizeAudit {
    pub size: u32,
    /// The chart margin this size was audited with, in this size's texels.
    pub margin_texels: f32,
    pub charts: u64,
    /// Shares allowed by the same-mesh sub-texel rule, when any.
    pub sub_texel_shares: Option<SubTexelShares>,
    pub overlaps: Vec<TriangleOverlap>,
    pub margin_conflicts: Vec<MarginConflict>,
    pub models: Vec<ModelAudit>,
    /// The least margin over all chart pairs that came within the ring.
    pub worst_margin_texels: Option<f32>,
}

/// The sub-texel shares the overlap rule allowed at one sampled size.
///
/// The pairs are in one engine mesh but different light-map islands, or they
/// are joined by a sub-texel UV-only weld. The pair's smaller triangle is
/// below one square texel, and the UV interiors do not overlap above the
/// epsilon. The share is resolution rounding, not a collision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SubTexelShares {
    /// The shared texel centres, summed over the allowed pairs.
    pub count: u64,
    /// The largest smaller-triangle area among the allowed pairs, in square
    /// texels at the sampled size named by `worst_uv_area_size`. This is the
    /// resolution-loss value: the finer triangle of the pair.
    pub worst_uv_area: f32,
    /// The sampled size whose texels `worst_uv_area` counts.
    pub worst_uv_area_size: u32,
    /// The larger triangle's area for the pair that set `worst_uv_area`, in
    /// square texels at the same size.
    pub worst_larger_area: f32,
    /// The least UV gap between an allowed pair, in texels at the sampled size
    /// named by `worst_gap_size`.
    pub worst_gap: f32,
    /// The sampled size whose texels `worst_gap` counts.
    pub worst_gap_size: u32,
}

/// The input audit of one page over every sampled size.
#[derive(Debug, Clone, Default)]
pub struct PageAudit {
    /// Ascending by size; the first is the coarsest sampled page.
    pub sizes: Vec<SizeAudit>,
    pub zero_area: Vec<ZeroAreaTriangle>,
}

impl PageAudit {
    /// True when no audit found a fault.
    pub fn is_clean(&self) -> bool {
        self.zero_area.is_empty()
            && self
                .sizes
                .iter()
                .all(|size| size.overlaps.is_empty() && size.margin_conflicts.is_empty())
    }

    /// The audit at the shipped size, when it was sampled.
    pub fn shipped(&self, shipped_size: u32) -> Option<&SizeAudit> {
        self.sizes.iter().find(|size| size.size == shipped_size)
    }

    /// The coarsest sampled page.
    pub fn coarsest(&self) -> Option<&SizeAudit> {
        self.sizes.first()
    }

    /// The least margin at the coarsest sampled size.
    pub fn worst_margin_texels(&self) -> Option<f32> {
        self.coarsest()?.worst_margin_texels
    }

    /// The models with their shipped-size density and coarsest-size margin.
    pub fn models(&self, shipped_size: u32) -> Vec<ModelAudit> {
        let Some(shipped) = self.shipped(shipped_size) else {
            return Vec::new();
        };
        let coarsest = self.coarsest();
        shipped
            .models
            .iter()
            .map(|model| ModelAudit {
                mesh: model.mesh,
                name: model.name.clone(),
                density: model.density,
                worst_margin_texels: coarsest
                    .and_then(|size| size.models.iter().find(|entry| entry.mesh == model.mesh))
                    .and_then(|entry| entry.worst_margin_texels),
            })
            .collect()
    }

    /// Chart-pair overlaps over every sampled size.
    pub fn chart_overlaps(&self) -> u64 {
        self.sizes
            .iter()
            .map(|size| size.overlaps.len() as u64)
            .sum()
    }

    /// The sub-texel shares allowed over every sampled size, when any.
    pub fn sub_texel_shares(&self) -> Option<SubTexelShares> {
        let mut total: Option<SubTexelShares> = None;
        for shares in self.sizes.iter().filter_map(|size| size.sub_texel_shares) {
            let record = total.get_or_insert(SubTexelShares {
                count: 0,
                worst_uv_area: 0.0,
                worst_uv_area_size: 0,
                worst_larger_area: 0.0,
                worst_gap: f32::INFINITY,
                worst_gap_size: 0,
            });
            record.count += shares.count;
            if shares.worst_uv_area > record.worst_uv_area {
                record.worst_uv_area = shares.worst_uv_area;
                record.worst_uv_area_size = shares.worst_uv_area_size;
                record.worst_larger_area = shares.worst_larger_area;
            }
            if shares.worst_gap < record.worst_gap {
                record.worst_gap = shares.worst_gap;
                record.worst_gap_size = shares.worst_gap_size;
            }
        }
        if let Some(record) = &mut total
            && !record.worst_gap.is_finite()
        {
            record.worst_gap = 0.0;
            record.worst_gap_size = 0;
        }
        total
    }

    /// Margin conflicts over every sampled size.
    pub fn margin_conflicts(&self) -> u64 {
        self.sizes
            .iter()
            .map(|size| size.margin_conflicts.len() as u64)
            .sum()
    }

    /// The chart count at the shipped size, or at the coarsest if it was not
    /// sampled.
    pub fn charts(&self, shipped_size: u32) -> u64 {
        self.shipped(shipped_size)
            .or_else(|| self.sizes.first())
            .map_or(0, |size| size.charts)
    }
}

/// The result of a rasterisation.
#[derive(Debug, Clone)]
pub struct Rasterised {
    pub width: u32,
    pub height: u32,
    pub triangles: Vec<Triangle>,
    pub texels: Vec<Texel>,
    pub covered: Vec<u8>,
    pub mesh_triangle_start: Vec<u32>,
    pub mirrored_triangles: u64,
    pub degenerate_triangles: u64,
    /// The triangle that claimed each page texel, or `u32::MAX` for none.
    pub owners: Vec<u32>,
    /// The light-map island of each triangle, parallel to `triangles`. A
    /// blocker, or a target triangle the rasteriser skips (no UV area or
    /// collapsed in world space), is `u32::MAX` and carries no island
    /// identity. Triangles in one island share a light-map edge whose 3D
    /// positions also match, so a shared texel between them is one chart's
    /// packing.
    pub islands: Vec<u32>,
    /// Triangle pairs that cover the same texel centre.
    pub overlaps: Vec<TriangleOverlap>,
    /// Target triangles with no light-map area.
    pub zero_area: Vec<ZeroAreaTriangle>,
}

impl Rasterised {
    /// The number of valid texels.
    /// The number of chart texels: a centre inside a target triangle, or a
    /// triangle's centroid.
    pub fn valid_texels(&self) -> u64 {
        self.covered_texels()
    }

    /// The number of shading points the rasteriser emitted, including the
    /// sub-sample fallback for edge texels that are not chart.
    pub fn shading_texels(&self) -> u64 {
        self.texels.len() as u64
    }

    /// True when the page's coverage mask marks a texel.
    pub fn is_covered(&self, x: u32, y: u32) -> bool {
        let index = (y * self.width + x) as usize;
        self.covered[index / 8] & (1 << (index % 8)) != 0
    }

    /// The number of page texels that a packed chart covers.
    pub fn covered_texels(&self) -> u64 {
        self.covered
            .iter()
            .map(|byte| u64::from(byte.count_ones()))
            .sum()
    }

    /// The covered texels as a share of the whole page.
    pub fn covered_share(&self) -> f64 {
        let page_texels = u64::from(self.width) * u64::from(self.height);
        if page_texels == 0 {
            return 0.0;
        }
        self.covered_texels() as f64 / page_texels as f64
    }
}

/// A page that cannot be rasterised.
#[derive(Debug, Error)]
pub enum RasterError {
    #[error("page {name} has a zero side")]
    ZeroSide { name: String },
    #[error("target {name} has no light-map coordinates")]
    MissingLightUv { name: String },
    #[error("the island labels cover {found} triangles but the scene has {expected}")]
    IslandCount { expected: usize, found: usize },
    #[error("island label {label} at triangle {triangle} does not match the triangle's identity")]
    IslandLabel { triangle: usize, label: u32 },
}

/// One scene's flat triangles and the light-map identity data the audit needs.
struct FlatScene {
    triangles: Vec<Triangle>,
    /// True for a target triangle that can carry light-map identity. Blockers,
    /// triangles with no UV area, and triangles collapsed in world space are
    /// false.
    usable: Vec<bool>,
    mesh_triangle_start: Vec<u32>,
    mirrored_triangles: u64,
    degenerate_triangles: u64,
    zero_area: Vec<ZeroAreaTriangle>,
}

/// Flatten every mesh's index triples into the audit's triangle order.
fn flat_scene(scene: &Scene) -> Result<FlatScene, RasterError> {
    let mut triangles = Vec::with_capacity(scene.triangle_count as usize);
    let mut usable = Vec::with_capacity(scene.triangle_count as usize);
    let mut mesh_triangle_start = Vec::with_capacity(scene.meshes.len());
    let mut zero_area = Vec::new();
    let mut mirrored_triangles = 0_u64;
    let mut degenerate_triangles = 0_u64;

    for (mesh_index, mesh) in scene.meshes.iter().enumerate() {
        mesh_triangle_start.push(triangles.len() as u32);
        if mesh.target && mesh.light_uvs.is_empty() {
            return Err(RasterError::MissingLightUv {
                name: mesh.name.clone(),
            });
        }
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let a = triangle[0] as usize;
            let b = triangle[1] as usize;
            let c = triangle[2] as usize;
            // A mesh that takes no light needs no light-map coordinates, so a
            // blocker may omit them.
            let uvs = if mesh.target {
                [mesh.light_uvs[a], mesh.light_uvs[b], mesh.light_uvs[c]]
            } else {
                [[0.0, 0.0]; 3]
            };
            let flat = Triangle {
                positions: [mesh.positions[a], mesh.positions[b], mesh.positions[c]],
                normals: [mesh.normals[a], mesh.normals[b], mesh.normals[c]],
                uvs,
                material: mesh.material as u32,
                mesh: mesh_index as u32,
                group: mesh.group,
            };
            let id = triangles.len() as u32;
            triangles.push(flat);
            usable.push(false);
            if !mesh.target {
                continue;
            }

            let [a_uv, b_uv, c_uv] = flat.uvs;
            let area = (b_uv[0] - a_uv[0]) * (c_uv[1] - a_uv[1])
                - (c_uv[0] - a_uv[0]) * (b_uv[1] - a_uv[1]);
            let world_area = (Vec3::from_array(flat.positions[1])
                - Vec3::from_array(flat.positions[0]))
            .cross(Vec3::from_array(flat.positions[2]) - Vec3::from_array(flat.positions[0]))
            .length()
                * 0.5;
            if area.abs() < UV_EPSILON {
                // A triangle with visible area and no light-map area is a fault;
                // a collapsed sliver is not.
                if world_area > 1e-7 {
                    zero_area.push(ZeroAreaTriangle {
                        triangle: id,
                        material: flat.material,
                    });
                }
                degenerate_triangles += 1;
                continue;
            }
            if world_area <= 1e-7 {
                // Collapsed in the scene: there is no surface to map, so it
                // claims no texel and cannot carry light-map identity.
                degenerate_triangles += 1;
                continue;
            }
            if area < 0.0 {
                mirrored_triangles += 1;
            }
            usable[id as usize] = true;
        }
    }

    Ok(FlatScene {
        triangles,
        usable,
        mesh_triangle_start,
        mirrored_triangles,
        degenerate_triangles,
        zero_area,
    })
}

/// Rasterise every target mesh's light-map charts into the page.
pub fn rasterise(scene: &Scene, page: &Page) -> Result<Rasterised, RasterError> {
    rasterise_inner(scene, page, None)
}

/// Rasterise with island labels already computed for this scene.
///
/// Islands depend on UV and 3D topology, not on a page side. A caller that
/// audits one scene at several sampled sizes computes them once with
/// [`scene_islands`] and passes the same labels to every call. The triangle
/// order depends only on the scene, so the labels are parallel in every
/// raster. The labels must come from [`scene_islands`] for the same scene; the
/// constructor is private so a caller cannot pass arbitrary numbers.
pub fn rasterise_with_islands(
    scene: &Scene,
    page: &Page,
    islands: &SceneIslands,
) -> Result<Rasterised, RasterError> {
    rasterise_inner(scene, page, Some(islands))
}

fn rasterise_inner(
    scene: &Scene,
    page: &Page,
    islands: Option<&SceneIslands>,
) -> Result<Rasterised, RasterError> {
    if page.width == 0 || page.height == 0 {
        return Err(RasterError::ZeroSide {
            name: page.name.clone(),
        });
    }

    let width = page.width;
    let height = page.height;
    let FlatScene {
        triangles,
        usable,
        mesh_triangle_start,
        mirrored_triangles,
        degenerate_triangles,
        zero_area,
    } = flat_scene(scene)?;
    // Refuse a misused label set before any raster work, so the named error
    // wins over a claim or an index that the labels do not describe.
    if let Some(given) = islands {
        validate_islands(&given.labels, &usable)?;
    }
    let page_texels = width as usize * height as usize;
    let mut shading: Vec<Texel> = Vec::new();
    let mut shading_index = vec![u32::MAX; page_texels];
    let mut shading_priority = vec![0_u8; page_texels];
    let mut covered = vec![0_u8; page_texels.div_ceil(8)];
    let mut owners = vec![u32::MAX; page_texels];
    let mut centroid_owners = vec![false; page_texels];
    let mut overlap_texels: BTreeSet<(u32, u32, u32)> = BTreeSet::new();

    for (id, triangle) in triangles.iter().enumerate() {
        if !usable[id] {
            continue;
        }
        let id = id as u32;
        let [a_uv, b_uv, c_uv] = triangle.uvs;

        let min_u = a_uv[0].min(b_uv[0]).min(c_uv[0]);
        let max_u = a_uv[0].max(b_uv[0]).max(c_uv[0]);
        let min_v = a_uv[1].min(b_uv[1]).min(c_uv[1]);
        let max_v = a_uv[1].max(b_uv[1]).max(c_uv[1]);
        // A coordinate far off the page takes the largest integer, which one
        // more step must not wrap.
        let first = |least: f32, side: u32| {
            ((least * side as f32).floor() as i64)
                .saturating_sub(1)
                .max(0)
        };
        let last = |most: f32, side: u32| {
            ((most * side as f32).ceil() as i64)
                .saturating_add(1)
                .min(i64::from(side) - 1)
        };
        let (x0, y0) = (first(min_u, width), first(min_v, height));
        let (x1, y1) = (last(max_u, width), last(max_v, height));
        if x0 > x1 || y0 > y1 {
            continue;
        }

        for y in y0..=y1 {
            for x in x0..=x1 {
                let page_index = y as u32 * width + x as u32;
                let byte = page_index as usize / 8;
                let bit = 1_u8 << (page_index % 8);
                let centre = Vec2::new(
                    (x as f32 + 0.5) / width as f32,
                    (y as f32 + 0.5) / height as f32,
                );
                // The chart rule is the centre rule: a texel is chart when its
                // centre is inside a target triangle. A centre on a shared
                // edge is claimed by the first triangle and counted once; the
                // later triangle records the pair for the audit.
                if let Some([l0, l1, l2]) = barycentric(centre, a_uv, b_uv, c_uv) {
                    let _ = l0;
                    if covered[byte] & bit != 0 {
                        let owner = owners[page_index as usize];
                        if owner != u32::MAX && owner != id {
                            let owner_uvs = triangles[owner as usize].uvs;
                            let owner_holds_centre =
                                barycentric(centre, owner_uvs[0], owner_uvs[1], owner_uvs[2])
                                    .is_some();
                            if owner_holds_centre || centroid_owners[page_index as usize] {
                                let key = if owner < id { (owner, id) } else { (id, owner) };
                                overlap_texels.insert((key.0, key.1, page_index));
                            }
                        }
                    } else {
                        covered[byte] |= bit;
                        owners[page_index as usize] = id;
                        centroid_owners[page_index as usize] = false;
                        shade_texel(
                            &mut shading,
                            &mut shading_index,
                            &mut shading_priority,
                            page_index,
                            3,
                            id,
                            packed_bary(l1, l2),
                        );
                    }
                    continue;
                }
                // A sub-sample is the internal shading fallback for a chart's
                // edge texels. It does not make the texel chart. The shading
                // point is the triangle's closest point in UV to the texel
                // centre, which is the surface point the texel represents.
                for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                    let u = (x as f32 + sx) / width as f32;
                    let v = (y as f32 + sy) / height as f32;
                    if barycentric(Vec2::new(u, v), a_uv, b_uv, c_uv).is_some() {
                        if let Some([_, c1, c2]) = closest_barycentric(centre, a_uv, b_uv, c_uv) {
                            shade_texel(
                                &mut shading,
                                &mut shading_index,
                                &mut shading_priority,
                                page_index,
                                1,
                                id,
                                packed_bary(c1, c2),
                            );
                        }
                        break;
                    }
                }
            }
        }

        // Every target triangle's centroid is chart, as the engine's mask
        // states. A centroid texel that another triangle already owns is the
        // weak-claim overlap the audit classifies.
        let centroid = Vec2::new(
            (a_uv[0] + b_uv[0] + c_uv[0]) / 3.0,
            (a_uv[1] + b_uv[1] + c_uv[1]) / 3.0,
        );
        if (0.0..1.0).contains(&centroid.x) && (0.0..1.0).contains(&centroid.y) {
            let x = (centroid.x * width as f32).floor() as u32;
            let y = (centroid.y * height as f32).floor() as u32;
            let page_index = y * width + x;
            let byte = page_index as usize / 8;
            let bit = 1_u8 << (page_index % 8);
            if covered[byte] & bit != 0 {
                let owner = owners[page_index as usize];
                if owner != u32::MAX && owner != id {
                    let key = if owner < id { (owner, id) } else { (id, owner) };
                    overlap_texels.insert((key.0, key.1, page_index));
                }
            } else {
                let centre = Vec2::new(
                    (x as f32 + 0.5) / width as f32,
                    (y as f32 + 0.5) / height as f32,
                );
                let (l1, l2) = match closest_barycentric(centre, a_uv, b_uv, c_uv) {
                    Some([_, l1, l2]) => (l1, l2),
                    None => (1.0 / 3.0, 1.0 / 3.0),
                };
                covered[byte] |= bit;
                owners[page_index as usize] = id;
                centroid_owners[page_index as usize] = true;
                shade_texel(
                    &mut shading,
                    &mut shading_index,
                    &mut shading_priority,
                    page_index,
                    2,
                    id,
                    packed_bary(l1, l2),
                );
            }
        }
    }

    // A target triangle collapsed in world space shades no visible surface,
    // but its light-map coordinates still define a chart. Cover the texels
    // whose centres fall inside that UV triangle so the chart mask contains
    // the island: a chart's texels must not decode as zeros, because they lie
    // inside the chart rather than in the padded gutter. The triangle keeps no
    // island identity and takes no part in the overlap or margin audits, so
    // this pass claims only uncovered texels and records their shading point.
    for (id, triangle) in triangles.iter().enumerate() {
        if usable[id] {
            continue;
        }
        let mesh = &scene.meshes[triangle.mesh as usize];
        if !mesh.target {
            continue;
        }
        let [a_uv, b_uv, c_uv] = triangle.uvs;
        let area =
            (b_uv[0] - a_uv[0]) * (c_uv[1] - a_uv[1]) - (c_uv[0] - a_uv[0]) * (b_uv[1] - a_uv[1]);
        if area.abs() < UV_EPSILON {
            continue;
        }
        let id = id as u32;
        let min_u = a_uv[0].min(b_uv[0]).min(c_uv[0]);
        let max_u = a_uv[0].max(b_uv[0]).max(c_uv[0]);
        let min_v = a_uv[1].min(b_uv[1]).min(c_uv[1]);
        let max_v = a_uv[1].max(b_uv[1]).max(c_uv[1]);
        let x0 = ((min_u * width as f32).floor() as i64).max(0);
        let y0 = ((min_v * height as f32).floor() as i64).max(0);
        let x1 = ((max_u * width as f32).ceil() as i64).min(width as i64 - 1);
        let y1 = ((max_v * height as f32).ceil() as i64).min(height as i64 - 1);
        if x0 > x1 || y0 > y1 {
            continue;
        }
        for y in y0..=y1 {
            for x in x0..=x1 {
                let page_index = y as u32 * width + x as u32;
                let byte = page_index as usize / 8;
                let bit = 1_u8 << (page_index % 8);
                if covered[byte] & bit != 0 {
                    continue;
                }
                let centre = Vec2::new(
                    (x as f32 + 0.5) / width as f32,
                    (y as f32 + 0.5) / height as f32,
                );
                let Some([_, l1, l2]) = barycentric(centre, a_uv, b_uv, c_uv) else {
                    continue;
                };
                covered[byte] |= bit;
                owners[page_index as usize] = id;
                centroid_owners[page_index as usize] = false;
                shade_texel(
                    &mut shading,
                    &mut shading_index,
                    &mut shading_priority,
                    page_index,
                    3,
                    id,
                    packed_bary(l1, l2),
                );
            }
        }
    }

    let mut texels: Vec<Texel> = shading_index
        .iter()
        .filter(|&&index| index != u32::MAX)
        .map(|&index| shading[index as usize])
        .collect();

    texels.sort_by_key(|texel| texel.page);
    let islands = match islands {
        Some(given) => given.labels.clone(),
        None => uv_islands(&triangles, &usable),
    };
    let mut overlap_counts: BTreeMap<(u32, u32), u64> = BTreeMap::new();
    for (first, second, _) in overlap_texels {
        *overlap_counts.entry((first, second)).or_insert(0) += 1;
    }
    let overlaps: Vec<TriangleOverlap> = overlap_counts
        .into_iter()
        .map(|((first, second), texels)| TriangleOverlap {
            first,
            second,
            first_material: triangles[first as usize].material,
            second_material: triangles[second as usize].material,
            texels,
        })
        .collect();

    Ok(Rasterised {
        width,
        height,
        triangles,
        texels,
        covered,
        mesh_triangle_start,
        mirrored_triangles,
        degenerate_triangles,
        owners,
        islands,
        overlaps,
        zero_area,
    })
}

/// Light-map island labels for one scene, parallel to its triangle order.
///
/// Build it with [`scene_islands`]. The labels are private so a caller cannot
/// hand arbitrary numbers to [`rasterise_with_islands`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneIslands {
    labels: Vec<u32>,
}

impl SceneIslands {
    /// The labels, parallel to the scene's triangle order.
    pub fn labels(&self) -> &[u32] {
        &self.labels
    }
}

/// Check that reused labels match the scene's usable triangles.
fn validate_islands(labels: &[u32], usable: &[bool]) -> Result<(), RasterError> {
    if labels.len() != usable.len() {
        return Err(RasterError::IslandCount {
            expected: usable.len(),
            found: labels.len(),
        });
    }
    let mut distinct = HashSet::new();
    for (triangle, &label) in labels.iter().enumerate() {
        if usable[triangle] {
            if label == u32::MAX {
                return Err(RasterError::IslandLabel { triangle, label });
            }
            distinct.insert(label);
        } else if label != u32::MAX {
            return Err(RasterError::IslandLabel { triangle, label });
        }
    }
    let charts = distinct.len();
    for (triangle, &label) in labels.iter().enumerate() {
        if usable[triangle] && label as usize >= charts {
            return Err(RasterError::IslandLabel { triangle, label });
        }
    }
    Ok(())
}

/// The light-map island labels for one scene.
///
/// Islands depend on UV and 3D topology only, not on a page side, so a caller
/// that audits several sampled sizes computes them once.
pub fn scene_islands(scene: &Scene) -> Result<SceneIslands, RasterError> {
    let FlatScene {
        triangles, usable, ..
    } = flat_scene(scene)?;
    Ok(SceneIslands {
        labels: uv_islands(&triangles, &usable),
    })
}

/// Label each usable target triangle's light-map island.
///
/// Two triangles join when they share a light-map edge and that edge's two
/// endpoints are also the same 3D edge, welded in position. A UV-only weld
/// across surfaces that are not adjacent in 3D is not one island. Primitives
/// of one engine mesh (one glTF node instance) join across their shared seam.
/// Blockers, triangles with no UV area, and triangles collapsed in world space
/// get `u32::MAX` and carry no island identity.
type UvEdge = (
    u32,
    (i64, i64),
    (i64, i64),
    (i64, i64, i64),
    (i64, i64, i64),
);

fn uv_islands(triangles: &[Triangle], usable: &[bool]) -> Vec<u32> {
    fn find(parent: &mut [usize], mut index: usize) -> usize {
        while parent[index] != index {
            parent[index] = parent[parent[index]];
            index = parent[index];
        }
        index
    }
    const UV_WELD: f64 = 1e-5;
    const POS_WELD: f64 = 1e-6;
    let quantise_uv = |uv: [f32; 2]| {
        (
            (f64::from(uv[0]) / UV_WELD).round() as i64,
            (f64::from(uv[1]) / UV_WELD).round() as i64,
        )
    };
    let quantise_pos = |position: [f32; 3]| {
        (
            (f64::from(position[0]) / POS_WELD).round() as i64,
            (f64::from(position[1]) / POS_WELD).round() as i64,
            (f64::from(position[2]) / POS_WELD).round() as i64,
        )
    };
    let count = triangles.len();
    let mut parent: Vec<usize> = (0..count).collect();
    let mut edges: HashMap<UvEdge, usize> = HashMap::new();
    for (id, triangle) in triangles.iter().enumerate() {
        if !usable.get(id).copied().unwrap_or(false) {
            continue;
        }
        for index in 0..3 {
            let next = (index + 1) % 3;
            let uv_a = quantise_uv(triangle.uvs[index]);
            let uv_b = quantise_uv(triangle.uvs[next]);
            let pos_a = quantise_pos(triangle.positions[index]);
            let pos_b = quantise_pos(triangle.positions[next]);
            let (first_uv, first_pos, second_uv, second_pos) = if (uv_b, pos_b) < (uv_a, pos_a) {
                (uv_b, pos_b, uv_a, pos_a)
            } else {
                (uv_a, pos_a, uv_b, pos_b)
            };
            let key = (triangle.group, first_uv, second_uv, first_pos, second_pos);
            if let Some(&other) = edges.get(&key) {
                let first = find(&mut parent, id);
                let second = find(&mut parent, other);
                if first != second {
                    parent[first] = second;
                }
            } else {
                edges.insert(key, id);
            }
        }
    }
    let mut labels = vec![u32::MAX; count];
    let mut roots: HashMap<usize, u32> = HashMap::new();
    let mut next = 0_u32;
    for (id, label) in labels.iter_mut().enumerate() {
        if !usable.get(id).copied().unwrap_or(false) {
            continue;
        }
        let root = find(&mut parent, id);
        *label = *roots.entry(root).or_insert_with(|| {
            let value = next;
            next += 1;
            value
        });
    }
    labels
}

/// Audit one rasterised page at the resolution it was rasterised for.
///
/// The overlap check runs per texel across every triangle on the page, so it
/// sees cross-model pairs and copies of one mesh placed at one atlas position.
/// The texture coordinate set audit runs while the scene loads, because the
/// glTF material records are read there.
pub fn audit_size(scene: &Scene, raster: &Rasterised, size: u32, margin: f32) -> SizeAudit {
    let (charts, labels, representatives) = chart_labels(raster);
    let groups: Vec<u32> = scene.meshes.iter().map(|mesh| mesh.group).collect();
    let (margin_conflicts, model_margins, worst_margin_texels) =
        margin_conflicts(raster, &labels, &representatives, &groups, margin);

    let mut sub_texel_shares: Option<SubTexelShares> = None;
    let mut overlaps = Vec::new();
    for overlap in &raster.overlaps {
        let first = overlap.first as usize;
        let second = overlap.second as usize;
        let same_island = raster.islands.get(first).copied().unwrap_or(u32::MAX) != u32::MAX
            && raster.islands.get(first) == raster.islands.get(second);
        let first_triangle = &raster.triangles[first];
        let second_triangle = &raster.triangles[second];
        match classify_overlap(first_triangle, second_triangle, same_island, size) {
            OverlapVerdict::Fault => overlaps.push(*overlap),
            OverlapVerdict::SubTexelShare => {
                let first_area = uv_area_texels(first_triangle, size);
                let second_area = uv_area_texels(second_triangle, size);
                let smaller = first_area.min(second_area) as f32;
                let larger = first_area.max(second_area) as f32;
                let gap = uv_gap_texels(first_triangle, second_triangle, size) as f32;
                let record = sub_texel_shares.get_or_insert(SubTexelShares {
                    count: 0,
                    worst_uv_area: 0.0,
                    worst_uv_area_size: size,
                    worst_larger_area: 0.0,
                    worst_gap: f32::INFINITY,
                    worst_gap_size: size,
                });
                record.count += overlap.texels;
                if smaller > record.worst_uv_area {
                    record.worst_uv_area = smaller;
                    record.worst_uv_area_size = size;
                    record.worst_larger_area = larger;
                }
                if gap < record.worst_gap {
                    record.worst_gap = gap;
                    record.worst_gap_size = size;
                }
            }
            OverlapVerdict::Accepted => {}
        }
    }
    if let Some(record) = &mut sub_texel_shares
        && !record.worst_gap.is_finite()
    {
        record.worst_gap = 0.0;
    }

    let models = models_at(scene, raster, &model_margins);
    SizeAudit {
        size,
        margin_texels: margin,
        charts: u64::from(charts),
        sub_texel_shares,
        overlaps,
        margin_conflicts,
        models,
        worst_margin_texels,
    }
}

/// Record the best shading point for one page texel.
///
/// The shading list keeps one point per page texel. A centre claim is the
/// best point, then a chart's centroid, then a sub-sample fallback. The chart
/// mask is built separately and never takes the sub-sample fallback.
fn shade_texel(
    shading: &mut Vec<Texel>,
    index: &mut [u32],
    priority: &mut [u8],
    page: u32,
    level: u8,
    triangle: u32,
    bary: u32,
) {
    let slot = page as usize;
    if priority[slot] < level {
        priority[slot] = level;
        index[slot] = shading.len() as u32;
        shading.push(Texel {
            page,
            triangle,
            bary,
        });
    }
}

/// Pack two barycentrics for one texel.
fn packed_bary(l1: f32, l2: f32) -> u32 {
    let first = (l1.clamp(0.0, 1.0) * 65535.0).round() as u32;
    let second = (l2.clamp(0.0, 1.0) * 65535.0).round() as u32;
    first | (second << 16)
}

fn models_at(
    scene: &Scene,
    raster: &Rasterised,
    model_margins: &BTreeMap<u32, f32>,
) -> Vec<ModelAudit> {
    let mut world_area = vec![0.0_f64; scene.meshes.len()];
    for triangle in &raster.triangles {
        let area = (Vec3::from_array(triangle.positions[1])
            - Vec3::from_array(triangle.positions[0]))
        .cross(Vec3::from_array(triangle.positions[2]) - Vec3::from_array(triangle.positions[0]))
        .length() as f64
            * 0.5;
        if let Some(total) = world_area.get_mut(triangle.mesh as usize) {
            *total += area;
        }
    }
    // Density is chart texels per square metre: the page's chart mask, the
    // same set `valid_texels` and the footprint use. The shading list also
    // holds sub-sample-only edge texels that the internal fallback shades but
    // that no chart claims; counting those would overstate the density.
    let mut texels = vec![0_u64; scene.meshes.len()];
    for &owner in &raster.owners {
        if owner == u32::MAX {
            continue;
        }
        let mesh = raster.triangles[owner as usize].mesh as usize;
        if let Some(count) = texels.get_mut(mesh) {
            *count += 1;
        }
    }
    let mut models: Vec<ModelAudit> = Vec::new();
    for (mesh, &count) in texels.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let area = world_area.get(mesh).copied().unwrap_or(0.0);
        models.push(ModelAudit {
            mesh: mesh as u32,
            name: scene.meshes[mesh].name.clone(),
            density: if area > 0.0 { count as f64 / area } else { 0.0 },
            worst_margin_texels: model_margins.get(&(mesh as u32)).copied(),
        });
    }
    models.sort_by(|a, b| a.name.cmp(&b.name));
    models
}

fn covered_at(raster: &Rasterised, index: usize) -> bool {
    raster.covered[index / 8] & (1 << (index % 8)) != 0
}

fn for_neighbours(index: usize, width: u32, height: u32, mut visit: impl FnMut(usize)) {
    let width = width as usize;
    let height = height as usize;
    let x = index % width;
    let y = index / width;
    for dy in -1_i64..=1 {
        for dx in -1_i64..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let nx = x as i64 + dx;
            let ny = y as i64 + dy;
            if nx >= 0 && ny >= 0 && nx < width as i64 && ny < height as i64 {
                visit(ny as usize * width + nx as usize);
            }
        }
    }
}

/// Label the lit mask's 8-connected components and keep one triangle and
/// material for each chart.
fn chart_labels(raster: &Rasterised) -> (u32, Vec<u32>, Vec<(u32, u32)>) {
    let cells = raster.width as usize * raster.height as usize;
    let mut labels = vec![u32::MAX; cells];
    let mut representatives = Vec::new();
    let mut queue = VecDeque::new();
    let mut charts = 0_u32;
    for index in 0..cells {
        if !covered_at(raster, index) || labels[index] != u32::MAX {
            continue;
        }
        let chart = charts;
        labels[index] = chart;
        queue.push_back(index);
        let owner = raster.owners[index];
        let representative = if owner == u32::MAX {
            (u32::MAX, u32::MAX)
        } else {
            (owner, raster.triangles[owner as usize].material)
        };
        representatives.push(representative);
        while let Some(cell) = queue.pop_front() {
            for_neighbours(cell, raster.width, raster.height, |neighbour| {
                if covered_at(raster, neighbour) && labels[neighbour] == u32::MAX {
                    labels[neighbour] = chart;
                    queue.push_back(neighbour);
                }
            });
        }
        charts += 1;
    }
    (charts, labels, representatives)
}

/// UV areas at or below this are clipping round-off, not an interior overlap.
/// At the largest page a square of this size is well below one texel.
const UV_OVERLAP_EPSILON: f64 = 1e-9;

/// The audit's verdict on one pair that claims a texel together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlapVerdict {
    /// An established rule accepts the pair: one light-map island, a shared 3D
    /// edge, or a single shared light-map point.
    Accepted,
    /// The pair's smaller triangle is below one square texel, so the share is
    /// resolution rounding. This includes a sub-texel UV-only weld. The share
    /// is allowed and recorded in the manifest.
    SubTexelShare,
    /// A positive-area UV overlap, a cross-mesh share, a weld whose smaller
    /// triangle is at least one square texel, or any other pair that has no
    /// rule in its favour.
    Fault,
}

/// Classify two triangles that claim one texel together.
///
/// A pair may share a texel when the triangles are in one light-map island,
/// when they share a 3D edge, or when their light-map areas touch at a single
/// point without positive-area overlap. A positive-area UV overlap is always a
/// fault.
///
/// The same engine mesh may also split one surface into a coarse chart and a
/// sub-texel sliver that land in one texel without meeting in UV. When the
/// smaller triangle is below one square texel at the sampled size, the share
/// is allowed and recorded, including a sub-texel UV-only weld. A cross-mesh
/// pair never receives this allowance. A weld whose smaller triangle is at
/// least one square texel is a fault.
pub fn classify_overlap(
    first: &Triangle,
    second: &Triangle,
    same_island: bool,
    size: u32,
) -> OverlapVerdict {
    if uv_overlap_area(first, second) > UV_OVERLAP_EPSILON {
        return OverlapVerdict::Fault;
    }
    // A shared texel between different engine meshes is never allowed, even
    // when the triangles touch at one UV point.
    if first.group != second.group {
        return OverlapVerdict::Fault;
    }
    // The allowance is one-sided: only the smaller triangle must be below one
    // square texel. A coarse chart may share a texel with a finer sliver at an
    // edge without becoming a collision.
    let smaller = uv_area_texels(first, size).min(uv_area_texels(second, size));
    // A UV-only weld joins two surfaces in UV space only. A sub-texel weld is
    // the resolution loss of a fine chart at an edge; a larger weld is a
    // fault. The island graph cannot reach either triangle through the edge,
    // so this check runs before the island exemption.
    if uv_only_weld(first, second) {
        return if smaller < 1.0 {
            OverlapVerdict::SubTexelShare
        } else {
            OverlapVerdict::Fault
        };
    }
    if same_island || shared_3d_edge(first, second) || common_uv_vertices(first, second) == 1 {
        return OverlapVerdict::Accepted;
    }
    if smaller < 1.0 {
        OverlapVerdict::SubTexelShare
    } else {
        OverlapVerdict::Fault
    }
}

/// The triangle's light-map area in square texels at a page of `size` texels.
pub fn uv_area_texels(triangle: &Triangle, size: u32) -> f64 {
    let uvs = triangle.uvs.map(|uv| [f64::from(uv[0]), f64::from(uv[1])]);
    signed_area2(&uvs).abs() * 0.5 * f64::from(size) * f64::from(size)
}

/// The least UV distance between two triangles, in texels at one size.
///
/// The pair's interiors are disjoint or touch, so the least distance is a
/// vertex-to-edge distance. A pair that shares a vertex or an edge is zero.
fn uv_gap_texels(first: &Triangle, second: &Triangle, size: u32) -> f64 {
    let a = first.uvs.map(|uv| [f64::from(uv[0]), f64::from(uv[1])]);
    let b = second.uvs.map(|uv| [f64::from(uv[0]), f64::from(uv[1])]);
    let mut best = f64::INFINITY;
    for point in a {
        for index in 0..3 {
            best = best.min(uv_point_segment_distance(
                point,
                b[index],
                b[(index + 1) % 3],
            ));
        }
    }
    for point in b {
        for index in 0..3 {
            best = best.min(uv_point_segment_distance(
                point,
                a[index],
                a[(index + 1) % 3],
            ));
        }
    }
    best * f64::from(size)
}

fn uv_point_segment_distance(point: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let ap = [point[0] - a[0], point[1] - a[1]];
    let length = ab[0] * ab[0] + ab[1] * ab[1];
    if length < 1e-30 {
        return (ap[0] * ap[0] + ap[1] * ap[1]).sqrt();
    }
    let t = ((ap[0] * ab[0] + ap[1] * ab[1]) / length).clamp(0.0, 1.0);
    let nearest = [a[0] + t * ab[0], a[1] + t * ab[1]];
    ((point[0] - nearest[0]).powi(2) + (point[1] - nearest[1]).powi(2)).sqrt()
}

/// True when the pair shares a light-map edge but not the same 3D edge. Such a
/// weld joins two surfaces only in UV space. The classifier allows it when the
/// smaller triangle is below one square texel and records the share; a larger
/// weld is a fault.
///
/// The UV edge uses the island graph's UV weld and the 3D edge uses its
/// position weld, so a seam whose duplicate vertices differ only by float
/// rounding is one edge, not a UV-only weld.
pub fn uv_only_weld(first: &Triangle, second: &Triangle) -> bool {
    const UV_WELD: f64 = 1e-5;
    const POS_WELD: f64 = 1e-6;
    let uv_close = |a: [f32; 2], b: [f32; 2]| {
        (f64::from(a[0]) - f64::from(b[0])).abs() < UV_WELD
            && (f64::from(a[1]) - f64::from(b[1])).abs() < UV_WELD
    };
    let pos_close = |a: [f32; 3], b: [f32; 3]| {
        (f64::from(a[0]) - f64::from(b[0])).abs() < POS_WELD
            && (f64::from(a[1]) - f64::from(b[1])).abs() < POS_WELD
            && (f64::from(a[2]) - f64::from(b[2])).abs() < POS_WELD
    };
    let mut shares_uv = false;
    for index in 0..3 {
        let next = (index + 1) % 3;
        for other in 0..3 {
            let other_next = (other + 1) % 3;
            let forward = uv_close(first.uvs[index], second.uvs[other])
                && uv_close(first.uvs[next], second.uvs[other_next]);
            let reversed = uv_close(first.uvs[index], second.uvs[other_next])
                && uv_close(first.uvs[next], second.uvs[other]);
            if !forward && !reversed {
                continue;
            }
            shares_uv = true;
            let positions_match = (pos_close(first.positions[index], second.positions[other])
                && pos_close(first.positions[next], second.positions[other_next]))
                || (pos_close(first.positions[index], second.positions[other_next])
                    && pos_close(first.positions[next], second.positions[other]));
            if positions_match {
                return false;
            }
        }
    }
    shares_uv && !shared_3d_edge(first, second)
}

pub fn shared_3d_edge(first: &Triangle, second: &Triangle) -> bool {
    if first.group != second.group {
        return false;
    }
    let mut matched = [false; 3];
    let mut count = 0;
    for a in &first.positions {
        for (index, b) in second.positions.iter().enumerate() {
            if matched[index] {
                continue;
            }
            if (a[0] - b[0]).abs() < 1e-6
                && (a[1] - b[1]).abs() < 1e-6
                && (a[2] - b[2]).abs() < 1e-6
            {
                matched[index] = true;
                count += 1;
                break;
            }
        }
    }
    count >= 2
}

pub fn common_uv_vertices(first: &Triangle, second: &Triangle) -> usize {
    let mut matched = [false; 3];
    let mut count = 0;
    for a in &first.uvs {
        for (index, b) in second.uvs.iter().enumerate() {
            if matched[index] {
                continue;
            }
            if (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6 {
                matched[index] = true;
                count += 1;
                break;
            }
        }
    }
    count
}

/// The area shared by two light-map triangles, in UV units.
pub fn uv_overlap_area(first: &Triangle, second: &Triangle) -> f64 {
    let subject: Vec<[f64; 2]> = first
        .uvs
        .iter()
        .map(|uv| [f64::from(uv[0]), f64::from(uv[1])])
        .collect();
    let clip: Vec<[f64; 2]> = second
        .uvs
        .iter()
        .map(|uv| [f64::from(uv[0]), f64::from(uv[1])])
        .collect();
    let area2 = signed_area2(&clip);
    if area2.abs() < f64::from(UV_EPSILON) {
        return 0.0;
    }
    let sign = if area2 > 0.0 { 1.0 } else { -1.0 };
    let mut polygon = subject;
    for index in 0..3 {
        polygon = clip_half_plane(&polygon, clip[index], clip[(index + 1) % 3], sign);
        if polygon.is_empty() {
            break;
        }
    }
    polygon_area(&polygon)
}

fn signed_area2(polygon: &[[f64; 2]]) -> f64 {
    let mut sum = 0.0;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        sum += a[0] * b[1] - a[1] * b[0];
    }
    sum
}

fn polygon_area(polygon: &[[f64; 2]]) -> f64 {
    signed_area2(polygon).abs() * 0.5
}

fn clip_half_plane(polygon: &[[f64; 2]], a: [f64; 2], b: [f64; 2], sign: f64) -> Vec<[f64; 2]> {
    let side = |point: [f64; 2]| {
        sign * ((b[0] - a[0]) * (point[1] - a[1]) - (b[1] - a[1]) * (point[0] - a[0]))
    };
    let mut output = Vec::new();
    for index in 0..polygon.len() {
        let current = polygon[index];
        let previous = polygon[(index + polygon.len() - 1) % polygon.len()];
        let current_inside = side(current) >= 0.0;
        let previous_inside = side(previous) >= 0.0;
        if current_inside {
            if !previous_inside {
                output.push(line_intersection(previous, current, a, b));
            }
            output.push(current);
        } else if previous_inside {
            output.push(line_intersection(previous, current, a, b));
        }
    }
    output
}

fn line_intersection(previous: [f64; 2], current: [f64; 2], a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    let r = [current[0] - previous[0], current[1] - previous[1]];
    let s = [b[0] - a[0], b[1] - a[1]];
    let denominator = r[0] * s[1] - r[1] * s[0];
    if denominator.abs() < f64::from(UV_EPSILON) {
        return current;
    }
    let t = ((a[0] - previous[0]) * s[1] - (a[1] - previous[1]) * s[0]) / denominator;
    [previous[0] + t * r[0], previous[1] + t * r[1]]
}

fn record_conflict(
    conflicts: &mut BTreeMap<(u32, u32), u32>,
    first: u32,
    second: u32,
    distance: u32,
) {
    let key = if first < second {
        (first, second)
    } else {
        (second, first)
    };
    conflicts
        .entry(key)
        .and_modify(|value| *value = (*value).min(distance))
        .or_insert(distance);
}

/// Find chart pairs closer than Tandoor's margin at this sampled size.
///
/// The search grows one texel at a time from every chart into the gutter. A
/// conflict's distance is the number of texel steps between the two charts.
fn margin_conflicts(
    raster: &Rasterised,
    labels: &[u32],
    representatives: &[(u32, u32)],
    groups: &[u32],
    margin: f32,
) -> (Vec<MarginConflict>, BTreeMap<u32, f32>, Option<f32>) {
    let max_distance = margin;
    let cells = raster.width as usize * raster.height as usize;
    let mut labels = labels.to_vec();
    let mut distance = vec![u32::MAX; cells];
    let mut queue = VecDeque::new();
    let mut conflicts: BTreeMap<(u32, u32), u32> = BTreeMap::new();

    for index in 0..cells {
        if !covered_at(raster, index) {
            continue;
        }
        let chart = labels[index];
        distance[index] = 0;
        for_neighbours(index, raster.width, raster.height, |neighbour| {
            if covered_at(raster, neighbour) {
                let other = labels[neighbour];
                if other != chart {
                    record_conflict(&mut conflicts, chart, other, 1);
                }
            } else if distance[neighbour] == u32::MAX {
                distance[neighbour] = 1;
                labels[neighbour] = chart;
                queue.push_back((neighbour, chart, 1_u32));
            } else {
                let other = labels[neighbour];
                if other != chart {
                    record_conflict(&mut conflicts, chart, other, 1 + distance[neighbour]);
                }
            }
        });
    }

    while let Some((cell, chart, d)) = queue.pop_front() {
        if (d + 1) as f32 >= max_distance {
            continue;
        }
        for_neighbours(cell, raster.width, raster.height, |neighbour| {
            if covered_at(raster, neighbour) {
                let other = labels[neighbour];
                if other != chart {
                    record_conflict(&mut conflicts, chart, other, d + 1);
                }
            } else if distance[neighbour] == u32::MAX {
                distance[neighbour] = d + 1;
                labels[neighbour] = chart;
                queue.push_back((neighbour, chart, d + 1));
            } else {
                let other = labels[neighbour];
                if other != chart {
                    record_conflict(&mut conflicts, chart, other, d + 1 + distance[neighbour]);
                }
            }
        });
    }

    let mut results = Vec::new();
    let mut model_margins: BTreeMap<u32, f32> = BTreeMap::new();
    let mut worst: Option<f32> = None;
    for ((first_chart, second_chart), distance) in conflicts {
        let distance_texels = distance as f32;
        let (first_triangle, first_material) = representatives[first_chart as usize];
        let (second_triangle, second_material) = representatives[second_chart as usize];
        let first_mesh = mesh_of(raster, first_triangle);
        let second_mesh = mesh_of(raster, second_triangle);
        // One engine mesh split by material into primitives is one chart; its
        // own parts are not held apart by the margin.
        let same_group = first_mesh != u32::MAX
            && second_mesh != u32::MAX
            && groups.get(first_mesh as usize) == groups.get(second_mesh as usize);
        if same_group {
            continue;
        }
        for mesh in [first_mesh, second_mesh] {
            if mesh != u32::MAX {
                model_margins
                    .entry(mesh)
                    .and_modify(|value| *value = (*value).min(distance_texels))
                    .or_insert(distance_texels);
            }
        }
        worst = Some(worst.map_or(distance_texels, |value| value.min(distance_texels)));
        if distance_texels < margin {
            results.push(MarginConflict {
                first_chart,
                second_chart,
                distance,
                first_triangle,
                first_material,
                second_triangle,
                second_material,
            });
        }
    }
    (results, model_margins, worst)
}

fn mesh_of(raster: &Rasterised, triangle: u32) -> u32 {
    if triangle == u32::MAX {
        u32::MAX
    } else {
        raster.triangles[triangle as usize].mesh
    }
}

/// The unclamped barycentrics of a point in the triangle, or `None` when the
/// triangle's area is too small to define them.
fn raw_weights(point: Vec2, a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> Option<[f32; 3]> {
    let a = Vec2::from_array(a);
    let b = Vec2::from_array(b);
    let c = Vec2::from_array(c);
    let v0 = b - a;
    let v1 = c - a;
    let v2 = point - a;
    let denominator = v0.x * v1.y - v1.x * v0.y;
    if denominator.abs() < UV_EPSILON {
        return None;
    }
    let l1 = (v2.x * v1.y - v1.x * v2.y) / denominator;
    let l2 = (v0.x * v2.y - v2.x * v0.y) / denominator;
    Some([1.0 - l1 - l2, l1, l2])
}

/// Barycentrics of a point inside or on the triangle. A point outside any
/// edge, even by a rounding error, returns `None`.
fn barycentric(point: Vec2, a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> Option<[f32; 3]> {
    let weights = raw_weights(point, a, b, c)?;
    if weights.iter().all(|weight| *weight >= 0.0) {
        Some(weights)
    } else {
        None
    }
}

/// Whether a UV point lies inside or on the triangle. The rasteriser's
/// coverage rule uses this predicate, so a consumer that repeats the rule
/// should call it rather than recompute the weights.
pub fn contains_uv(point: [f32; 2], triangle: [[f32; 2]; 3]) -> bool {
    barycentric(
        Vec2::from_array(point),
        triangle[0],
        triangle[1],
        triangle[2],
    )
    .is_some()
}

/// Barycentrics of the triangle's closest point in UV: the perpendicular
/// foot when the point lies inside, otherwise the closest point on the
/// nearest edge segment (which includes the vertices).
fn closest_barycentric(point: Vec2, a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> Option<[f32; 3]> {
    let weights = raw_weights(point, a, b, c)?;
    if weights.iter().all(|weight| *weight >= 0.0) {
        return Some(weights);
    }
    let a = Vec2::from_array(a);
    let b = Vec2::from_array(b);
    let c = Vec2::from_array(c);
    let mut best: Option<(f32, [f32; 3])> = None;
    for (index, (start, end)) in [(a, b), (b, c), (c, a)].into_iter().enumerate() {
        let edge = end - start;
        let length2 = edge.dot(edge);
        let (t, bary) = if length2 <= UV_EPSILON {
            (
                0.0,
                match index {
                    0 => [1.0, 0.0, 0.0],
                    1 => [0.0, 1.0, 0.0],
                    _ => [0.0, 0.0, 1.0],
                },
            )
        } else {
            let t = ((point - start).dot(edge) / length2).clamp(0.0, 1.0);
            (
                t,
                match index {
                    0 => [1.0 - t, t, 0.0],
                    1 => [0.0, 1.0 - t, t],
                    _ => [t, 0.0, 1.0 - t],
                },
            )
        };
        let closest = start + edge * t;
        let distance2 = (point - closest).length_squared();
        if best.is_none_or(|(best_distance, _)| distance2 < best_distance) {
            best = Some((distance2, bary));
        }
    }
    best.map(|(_, bary)| bary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit_faults::audit_faults;
    use crate::bake::{BakeDescription, Page};
    use crate::scene::{Mesh, Scene};
    use std::path::{Path, PathBuf};

    fn demo_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo")
    }

    #[test]
    fn the_demo_page_rasterises() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
        let mut page = bake.pages[0].clone();
        page.width = 256;
        page.height = 256;
        let raster = rasterise(&scene, &page).expect("raster");

        assert!(!raster.texels.is_empty());
        assert_eq!(raster.covered.len(), 256 * 256 / 8);
        assert_eq!(raster.triangles.len(), scene.triangle_count as usize);
        assert!(raster.valid_texels() > 0);
        for texel in &raster.texels {
            let triangle = raster.triangles[texel.triangle as usize];
            assert!(scene.meshes[triangle.mesh as usize].target);
        }
    }

    fn mesh(name: &str, z: f32, target: bool, light_uvs: Vec<[f32; 2]>) -> Mesh {
        Mesh {
            name: name.to_owned(),
            positions: vec![[0.0, 0.0, z], [1.0, 0.0, z], [0.0, 1.0, z]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            light_uvs,
            material_uvs: Vec::new(),
            indices: vec![0, 1, 2],
            material: 0,
            target,
            blocker: !target,
            casts_shadow: true,
            group: 0,
        }
    }

    #[test]
    fn a_blocker_needs_no_light_map_coordinates() {
        let scene = Scene {
            meshes: vec![
                mesh("panel", 0.0, true, vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]),
                mesh("column", -1.0, false, Vec::new()),
            ],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = Page {
            name: "test".to_owned(),
            width: 8,
            height: 8,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: Default::default(),
            targets: vec!["panel".to_owned()],
            blockers: vec!["column".to_owned()],
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: crate::texture::TextureFilter::Level0EncodedBilinear,
        };

        let raster = rasterise(&scene, &page).expect("a blocker needs no light-map coordinates");
        assert_eq!(raster.triangles.len(), 2);
        assert_eq!(raster.triangles[1].uvs, [[0.0, 0.0]; 3]);
        assert!(!raster.texels.is_empty());
    }

    /// Light-map coordinates beyond any integer cover no texel of the page.
    #[test]
    fn coordinates_far_off_the_page_do_not_overflow() {
        let texels = |uvs: Vec<[f32; 2]>| {
            let scene = Scene {
                meshes: vec![mesh("panel", 0.0, true, uvs)],
                materials: Vec::new(),
                images: Vec::new(),
                triangle_count: 1,
            };
            let raster = rasterise(&scene, &small_page(8, 8, &["panel"])).expect("the page");
            raster.valid_texels()
        };
        assert_eq!(
            texels(vec![[-1e30, -1e30], [-1e20, -1e30], [-1e30, -1e20]]),
            0
        );
        assert_eq!(texels(vec![[1e30, 1e30], [1e20, 1e30], [1e30, 1e20]]), 0);
    }

    #[test]
    fn a_page_rasterises_only_its_own_targets() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let path = demo_dir().join("demo-room.glb");

        let mut first = bake.pages[0].clone();
        first.targets = vec!["floor".to_owned()];
        first.blockers = Vec::new();
        first.no_shadow_cast = Vec::new();
        first.width = 128;
        first.height = 128;
        first.uv_set = 1;

        let mut second = first.clone();
        second.targets = vec!["wall_east".to_owned()];
        second.uv_set = 0;

        let first_scene = Scene::load(&path, &first).expect("first page");
        let second_scene = Scene::load(&path, &second).expect("second page");
        let first_raster = rasterise(&first_scene, &first).expect("first raster");
        let second_raster = rasterise(&second_scene, &second).expect("second raster");

        assert!(!first_raster.texels.is_empty());
        assert!(!second_raster.texels.is_empty());
        for texel in &first_raster.texels {
            let triangle = first_raster.triangles[texel.triangle as usize];
            assert_eq!(first_scene.meshes[triangle.mesh as usize].name, "floor");
        }
        for texel in &second_raster.texels {
            let triangle = second_raster.triangles[texel.triangle as usize];
            assert_eq!(
                second_scene.meshes[triangle.mesh as usize].name,
                "wall_east"
            );
        }

        // The ceiling's material carries no textures, so its light-map set may
        // be 0 without tripping the texture audit.
        let mut ceiling = first.clone();
        ceiling.targets = vec!["ceiling".to_owned()];
        let mut ceiling_uv0 = ceiling.clone();
        ceiling_uv0.uv_set = 0;
        let uv0_scene = Scene::load(&path, &ceiling_uv0).expect("uv set 0");
        let uv1_scene = Scene::load(&path, &ceiling).expect("uv set 1");
        let uv0_raster = rasterise(&uv0_scene, &ceiling_uv0).expect("uv set 0 raster");
        let uv1_raster = rasterise(&uv1_scene, &ceiling).expect("uv set 1 raster");
        let uv_0: Vec<u32> = uv0_raster.texels.iter().map(|texel| texel.page).collect();
        let uv_1: Vec<u32> = uv1_raster.texels.iter().map(|texel| texel.page).collect();
        assert_ne!(uv_0, uv_1, "the UV set must change the raster output");
    }

    #[test]
    fn a_target_outside_the_atlas_has_no_texels() {
        let scene = Scene {
            meshes: vec![mesh(
                "panel",
                0.0,
                true,
                vec![[2.0, 2.0], [3.0, 2.0], [2.0, 3.0]],
            )],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = Page {
            name: "test".to_owned(),
            width: 8,
            height: 8,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: Default::default(),
            targets: vec!["panel".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: crate::texture::TextureFilter::Level0EncodedBilinear,
        };

        let raster = rasterise(&scene, &page).expect("raster");
        assert!(raster.texels.is_empty());
    }

    fn small_page(width: u32, height: u32, targets: &[&str]) -> Page {
        Page {
            name: "test".to_owned(),
            width,
            height,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: Default::default(),
            targets: targets.iter().map(|name| (*name).to_owned()).collect(),
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: crate::texture::TextureFilter::Level0EncodedBilinear,
        }
    }

    fn audit_page_at(scene: &Scene, raster: &Rasterised, size: u32) -> PageAudit {
        PageAudit {
            sizes: vec![audit_size(scene, raster, size, MARGIN_TEXELS)],
            zero_area: raster.zero_area.clone(),
        }
    }

    #[test]
    fn a_texel_whose_centre_is_inside_is_claimed() {
        // All four sub-samples of texel (7, 0) fall outside this triangle, but
        // its centre is inside. The centre claim must keep the texel, and the
        // stored barycentrics must name the centre rather than a sub-sample.
        let uv = [[0.961045, 0.02], [0.02, 0.749911], [0.6845201, 0.6279915]];
        let scene = Scene {
            meshes: vec![mesh("panel", 0.0, true, uv.to_vec())],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = small_page(8, 13, &["panel"]);
        let centre = Vec2::new(7.5 / 8.0, 0.5 / 13.0);
        assert!(barycentric(centre, uv[0], uv[1], uv[2]).is_some());
        for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
            let sample = Vec2::new((7.0 + sx) / 8.0, sy / 13.0);
            assert!(
                barycentric(sample, uv[0], uv[1], uv[2]).is_none(),
                "sub-sample ({sx}, {sy}) unexpectedly lies inside"
            );
        }

        let raster = rasterise(&scene, &page).expect("raster");
        assert!(raster.is_covered(7, 0));
        let texel = raster
            .texels
            .iter()
            .find(|texel| texel.page == 7)
            .expect("the centre claims the texel");
        assert_eq!(texel.triangle, 0);

        let first = (texel.bary & 0xffff) as f32 / 65535.0;
        let second = (texel.bary >> 16) as f32 / 65535.0;
        let third = 1.0 - first - second;
        let reconstructed = Vec2::new(
            third * uv[0][0] + first * uv[1][0] + second * uv[2][0],
            third * uv[0][1] + first * uv[1][1] + second * uv[2][1],
        );
        assert!(
            (reconstructed - centre).length() < 1e-4,
            "the stored barycentrics name {reconstructed:?}, not the centre {centre:?}"
        );
    }

    #[test]
    fn a_sub_texel_triangle_claims_its_centroid_texel() {
        // This triangle's light-map area is tiny but not zero. No texel centre
        // or sub-sample falls inside it, so the centroid fallback must keep it.
        // The sampled point is the triangle's closest point to the texel
        // centre, not the centroid: the centre is far outside the tiny
        // triangle and the clamped barycentrics land on the nearest edge.
        let uv = [[0.50, 0.50], [0.501, 0.50], [0.50, 0.501]];
        let scene = Scene {
            meshes: vec![mesh("panel", 0.0, true, uv.to_vec())],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = small_page(8, 8, &["panel"]);

        let raster = rasterise(&scene, &page).expect("raster");
        assert_eq!(raster.texels.len(), 1);
        let texel = raster.texels[0];
        assert_eq!(texel.triangle, 0);
        assert_eq!(texel.page, 4 * 8 + 4);
        assert!(raster.is_covered(4, 4));

        let first = (texel.bary & 0xffff) as f32 / 65535.0;
        let second = (texel.bary >> 16) as f32 / 65535.0;
        let third = 1.0 - first - second;
        let reconstructed = Vec2::new(
            third * uv[0][0] + first * uv[1][0] + second * uv[2][0],
            third * uv[0][1] + first * uv[1][1] + second * uv[2][1],
        );
        // The closest point is the midpoint of the B-C edge.
        let closest = Vec2::new((uv[1][0] + uv[2][0]) / 2.0, (uv[1][1] + uv[2][1]) / 2.0);
        assert!(
            (reconstructed - closest).length() < 1e-4,
            "the stored barycentrics name {reconstructed:?}, not the closest point {closest:?}"
        );
        assert!(
            third < 1e-3,
            "the clamped point lies on the edge, not at the centroid"
        );
        assert!((first - 0.5).abs() < 1e-3 && (second - 0.5).abs() < 1e-3);

        let audit = audit_page_at(&scene, &raster, 8);
        assert!(
            audit.zero_area.is_empty(),
            "a sub-texel triangle is not a zero-area fault"
        );
        assert_eq!(audit.charts(8), 1);
    }

    #[test]
    fn a_centroid_claim_samples_the_closest_point_to_the_texel_centre() {
        // The triangle's centroid is in texel (4, 4) but the texel centre is
        // just outside across the hypotenuse. The chart claim must stay, and
        // the sampled point must be the closest point on the triangle (the
        // midpoint of the hypotenuse), not the centroid.
        let uv = [[0.50, 0.50], [0.60, 0.50], [0.50, 0.60]];
        let positions = [[0.50, 0.50, 0.0], [0.60, 0.50, 0.0], [0.50, 0.60, 0.0]];
        let scene = Scene {
            meshes: vec![panel("wall", positions, uv, 0)],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = small_page(8, 8, &["wall"]);
        let raster = rasterise(&scene, &page).expect("raster");

        assert!(
            raster.is_covered(4, 4),
            "the centroid keeps the chart texel"
        );
        let texel = raster
            .texels
            .iter()
            .find(|texel| texel.page == 4 * 8 + 4)
            .expect("the centroid claim samples the texel");
        assert_eq!(texel.triangle, 0);

        let first = (texel.bary & 0xffff) as f32 / 65535.0;
        let second = (texel.bary >> 16) as f32 / 65535.0;
        let third = 1.0 - first - second;
        let reconstructed = Vec2::new(
            third * uv[0][0] + first * uv[1][0] + second * uv[2][0],
            third * uv[0][1] + first * uv[1][1] + second * uv[2][1],
        );
        let closest = Vec2::new(0.55, 0.55);
        assert!(
            (reconstructed - closest).length() < 1e-4,
            "the stored barycentrics name {reconstructed:?}, not the closest point {closest:?}"
        );
        assert!(third < 1e-3, "the closest point lies on the hypotenuse");
        assert!((first - 0.5).abs() < 1e-3 && (second - 0.5).abs() < 1e-3);
    }

    #[test]
    fn the_closest_point_is_the_perpendicular_foot_in_a_sliver() {
        // The barycentric clamp gives the cevian foot near the far vertex;
        // the true closest point is the perpendicular foot on the long edge.
        let a = [0.0, 0.0];
        let b = [10.0, 0.0];
        let c = [0.0, 0.001];
        let point = Vec2::new(3.3125, 0.0625);
        let weights = raw_weights(point, a, b, c).expect("the raw weights");
        assert!(weights[0] < 0.0, "the premise: {weights:?}");

        let bary = closest_barycentric(point, a, b, c).expect("the closest point");
        let reconstructed = Vec2::new(
            bary[0] * a[0] + bary[1] * b[0] + bary[2] * c[0],
            bary[0] * a[1] + bary[1] * b[1] + bary[2] * c[1],
        );
        let foot = Vec2::new(3.3125, 0.000_668_75);
        assert!(
            (reconstructed - foot).length() < 1e-4,
            "the closest point is {reconstructed:?}, not the perpendicular foot {foot:?}"
        );
        assert!((bary[0]).abs() < 1e-4);
        assert!((bary[1] - 0.33125).abs() < 1e-4 && (bary[2] - 0.66875).abs() < 1e-4);
        // The clamp lands near the far vertex, about 3.3 UV units away.
        assert!((reconstructed - Vec2::new(0.052_7, 0.000_995)).length() > 3.0);
    }

    #[test]
    fn the_closest_point_is_the_perpendicular_foot_in_a_scalene_triangle() {
        let a = [0.0, 0.0];
        let b = [1.0, 0.0];
        let c = [0.2, 0.8];
        let point = Vec2::new(0.9, 0.5);
        let bary = closest_barycentric(point, a, b, c).expect("the closest point");
        let reconstructed = Vec2::new(
            bary[0] * a[0] + bary[1] * b[0] + bary[2] * c[0],
            bary[0] * a[1] + bary[1] * b[1] + bary[2] * c[1],
        );
        let foot = Vec2::new(0.7, 0.3);
        assert!(
            (reconstructed - foot).length() < 1e-4,
            "the closest point is {reconstructed:?}, not {foot:?}"
        );
        assert!((bary[0]).abs() < 1e-4);
        assert!((bary[1] - 0.625).abs() < 1e-4 && (bary[2] - 0.375).abs() < 1e-4);
        let edge = Vec2::new(c[0] - b[0], c[1] - b[1]);
        assert!(
            (point - reconstructed).dot(edge).abs() < 1e-4,
            "the residual is not perpendicular to the B-C edge"
        );
    }

    #[test]
    fn a_point_just_outside_takes_the_edge_foot_not_the_clamped_point() {
        // The point sits eight tenths of a millionth of a UV unit below the
        // B-C edge, inside the tolerance the old inside test allowed. The
        // true foot is on that edge; clamping the negative A weight alone
        // would move the stored point along the A-C weights instead.
        let a = [2.0, 1.0];
        let b = [0.0, 0.0];
        let c = [2.0, 0.0];
        let point = Vec2::new(1.0, -8.0e-7);
        let raw = raw_weights(point, a, b, c).expect("the raw weights");
        assert!(
            raw[0] < 0.0 && raw[0] > -1e-6,
            "the premise: the point is just outside: {raw:?}"
        );
        assert!(
            barycentric(point, a, b, c).is_none(),
            "the inside test must reject a negative weight"
        );

        let bary = closest_barycentric(point, a, b, c).expect("the closest point");
        assert!(
            bary.iter().all(|weight| *weight >= 0.0),
            "the closest point holds a negative weight: {bary:?}"
        );
        assert!(bary[0].abs() < 1e-7, "the point lies on the edge: {bary:?}");
        let reconstructed = Vec2::new(
            bary[0] * a[0] + bary[1] * b[0] + bary[2] * c[0],
            bary[0] * a[1] + bary[1] * b[1] + bary[2] * c[1],
        );
        assert!(
            (reconstructed - Vec2::new(1.0, 0.0)).length() < 1e-7,
            "the closest point is {reconstructed:?}, not the edge foot"
        );

        let clamped = Vec2::new(raw[1] * b[0] + raw[2] * c[0], raw[1] * b[1] + raw[2] * c[1]);
        assert!(
            (reconstructed - clamped).length() > 5e-7,
            "the stored point is the clamped point {clamped:?}, not the foot"
        );
    }

    #[test]
    fn a_two_negative_point_can_still_closest_an_edge() {
        // Two negative weights do not imply the vertex: the true closest
        // point is on the C-A edge, while the clamp returns vertex A.
        let a = [0.0, 0.0];
        let b = [1.0, 0.0];
        let c = [-0.9, 0.1];
        let point = Vec2::new(-0.2, -0.05);
        let weights = raw_weights(point, a, b, c).expect("the raw weights");
        assert!(
            weights[1] < 0.0 && weights[2] < 0.0,
            "the premise: {weights:?}"
        );

        let bary = closest_barycentric(point, a, b, c).expect("the closest point");
        let reconstructed = Vec2::new(
            bary[0] * a[0] + bary[1] * b[0] + bary[2] * c[0],
            bary[0] * a[1] + bary[1] * b[1] + bary[2] * c[1],
        );
        let foot = Vec2::new(-0.192, 0.021_34);
        assert!(
            (reconstructed - foot).length() < 1e-3,
            "the closest point is {reconstructed:?}, not {foot:?}"
        );
        assert!((bary[1]).abs() < 1e-4, "the point is on the C-A edge");
        assert!((bary[0] - 0.786_585).abs() < 1e-3 && (bary[2] - 0.213_415).abs() < 1e-3);
    }

    #[test]
    fn a_two_negative_point_can_closest_the_vertex() {
        // The right-angle vertex region: both negative weights, and the true
        // closest point is the vertex A.
        let a = [0.0, 0.0];
        let b = [1.0, 0.0];
        let c = [0.0, 1.0];
        let point = Vec2::new(-0.1, -0.1);
        let weights = raw_weights(point, a, b, c).expect("the raw weights");
        assert!(
            weights[1] < 0.0 && weights[2] < 0.0,
            "the premise: {weights:?}"
        );

        let bary = closest_barycentric(point, a, b, c).expect("the closest point");
        let reconstructed = Vec2::new(
            bary[0] * a[0] + bary[1] * b[0] + bary[2] * c[0],
            bary[0] * a[1] + bary[1] * b[1] + bary[2] * c[1],
        );
        assert!((reconstructed - Vec2::ZERO).length() < 1e-4);
        assert!((bary[0] - 1.0).abs() < 1e-4 && bary[1].abs() < 1e-4 && bary[2].abs() < 1e-4);
    }

    #[test]
    fn a_centroid_claim_and_a_centre_claim_overlap_in_both_orders() {
        // The tiny chart's centroid texel is also the large chart's centre
        // texel. Whichever triangle runs first, the pair must be recorded.
        let tiny = vec![[0.50, 0.50], [0.501, 0.50], [0.50, 0.501]];
        let large = vec![[0.4, 0.4], [0.9, 0.4], [0.4, 0.9]];
        for (label, first, second) in [
            ("large first", &large, &tiny),
            ("tiny first", &tiny, &large),
        ] {
            let scene = Scene {
                meshes: vec![
                    mesh("first", 0.0, true, first.clone()),
                    mesh("second", 0.0, true, second.clone()),
                ],
                materials: Vec::new(),
                images: Vec::new(),
                triangle_count: 2,
            };
            let page = small_page(8, 8, &["first", "second"]);
            let raster = rasterise(&scene, &page).expect("raster");
            let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
            assert_eq!(audit.overlaps.len(), 1, "{label}: {:?}", audit.overlaps);
            let overlap = audit.overlaps[0];
            assert_eq!((overlap.first, overlap.second), (0, 1), "{label}");
            assert!(overlap.texels >= 1, "{label}");
        }
    }

    #[test]
    fn a_large_chart_and_a_sliver_share_is_allowed() {
        // The large island claims texel (4, 5). The tiny island is outside its
        // UV area but its centroid falls in that texel. The allowance is
        // one-sided: the large triangle may be well above one square texel as
        // long as the sliver is below it.
        let uvs = vec![
            [0.4, 0.4],
            [0.9, 0.4],
            [0.4, 0.9],
            [0.613, 0.729],
            [0.617, 0.729],
            [0.613, 0.733],
        ];
        let positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.01, 0.0, 1.0],
            [0.0, 0.01, 1.0],
        ];
        let scene = Scene {
            meshes: vec![two_triangle_mesh(positions, uvs)],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(8, 8, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        assert!(audit.overlaps.is_empty(), "{:?}", audit.overlaps);
        let shares = audit.sub_texel_shares.expect("the share is recorded");
        assert_eq!(shares.count, 1);
        assert!(
            (shares.worst_uv_area - 0.000512).abs() < 1e-8,
            "{}",
            shares.worst_uv_area
        );
        assert!(
            (shares.worst_larger_area - 8.0).abs() < 1e-4,
            "{}",
            shares.worst_larger_area
        );
        assert!(shares.worst_gap > 0.0, "{}", shares.worst_gap);
    }

    #[test]
    fn a_sub_texel_same_mesh_share_is_allowed() {
        // Two tiny triangles of one engine mesh, in different UV islands.
        // Neither covers a texel centre, so both centroids fall in texel
        // (4, 4) on an 8 x 8 page. The share is resolution rounding.
        let uvs = vec![
            [0.55, 0.55],
            [0.56, 0.55],
            [0.55, 0.56],
            [0.57, 0.57],
            [0.58, 0.57],
            [0.57, 0.58],
        ];
        let positions = vec![
            [0.0, 0.0, 0.0],
            [0.01, 0.0, 0.0],
            [0.0, 0.01, 0.0],
            [0.0, 0.0, 1.0],
            [0.01, 0.0, 1.0],
            [0.0, 0.01, 1.0],
        ];
        let scene = Scene {
            meshes: vec![two_triangle_mesh(positions, uvs)],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(8, 8, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        assert!(audit.overlaps.is_empty(), "{:?}", audit.overlaps);
        let shares = audit.sub_texel_shares.expect("the share is recorded");
        assert_eq!(shares.count, 1);
        assert!(
            (shares.worst_uv_area - 0.0032).abs() < 1e-6,
            "{}",
            shares.worst_uv_area
        );
        assert!(
            (shares.worst_larger_area - 0.0032).abs() < 1e-6,
            "{}",
            shares.worst_larger_area
        );
        assert!(
            (shares.worst_gap - 0.169706).abs() < 1e-4,
            "{}",
            shares.worst_gap
        );
    }

    #[test]
    fn a_sub_texel_share_between_two_engine_meshes_is_refused() {
        let uvs = [
            [[0.55, 0.55], [0.56, 0.55], [0.55, 0.56]],
            [[0.57, 0.57], [0.58, 0.57], [0.57, 0.58]],
        ];
        let positions = [
            [[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0]],
            [[0.0, 0.0, 1.0], [0.01, 0.0, 1.0], [0.0, 0.01, 1.0]],
        ];
        let scene = Scene {
            meshes: vec![
                panel("first", positions[0], uvs[0], 0),
                panel("second", positions[1], uvs[1], 1),
            ],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(8, 8, &["first", "second"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        assert_eq!(audit.overlaps.len(), 1, "{:?}", audit.overlaps);
        assert!(audit.sub_texel_shares.is_none());
    }

    #[test]
    fn a_large_large_non_weld_share_is_refused() {
        // Two different islands of one engine mesh, both at least one square
        // texel at 8 x 8, disjoint interiors, no shared UV edge or vertex and
        // no shared 3D edge. The classifier must reach its final refusal; a
        // regression that returned the share unconditionally fails here.
        let first = Triangle {
            positions: [[0.05, 0.05, 0.0], [0.45, 0.05, 0.0], [0.05, 0.45, 0.0]],
            normals: [[0.0, 0.0, 1.0]; 3],
            uvs: [[0.05, 0.05], [0.45, 0.05], [0.05, 0.45]],
            material: 0,
            mesh: 0,
            group: 0,
        };
        let second = Triangle {
            positions: [[0.55, 0.55, 1.0], [0.95, 0.55, 1.0], [0.55, 0.95, 1.0]],
            normals: [[0.0, 0.0, 1.0]; 3],
            uvs: [[0.55, 0.55], [0.95, 0.55], [0.55, 0.95]],
            material: 0,
            mesh: 1,
            group: 0,
        };
        assert_eq!(
            classify_overlap(&first, &second, false, 8),
            OverlapVerdict::Fault
        );
        assert_eq!(
            classify_overlap(&second, &first, false, 8),
            OverlapVerdict::Fault
        );
    }

    #[test]
    fn the_page_share_record_aggregates_the_sizes() {
        let size = |size, shares| SizeAudit {
            size,
            margin_texels: MARGIN_TEXELS,
            charts: 1,
            sub_texel_shares: shares,
            overlaps: Vec::new(),
            margin_conflicts: Vec::new(),
            models: Vec::new(),
            worst_margin_texels: None,
        };
        let audit = PageAudit {
            sizes: vec![
                size(
                    1024,
                    Some(SubTexelShares {
                        count: 2,
                        worst_uv_area: 0.2,
                        worst_uv_area_size: 1024,
                        worst_larger_area: 0.6,
                        worst_gap: 0.5,
                        worst_gap_size: 1024,
                    }),
                ),
                size(
                    2048,
                    Some(SubTexelShares {
                        count: 3,
                        worst_uv_area: 0.4,
                        worst_uv_area_size: 2048,
                        worst_larger_area: 0.9,
                        worst_gap: 0.3,
                        worst_gap_size: 2048,
                    }),
                ),
                size(4096, None),
            ],
            zero_area: Vec::new(),
        };
        let shares = audit.sub_texel_shares().expect("the page record");
        assert_eq!(shares.count, 5);
        assert_eq!(shares.worst_uv_area, 0.4);
        assert_eq!(shares.worst_uv_area_size, 2048);
        assert_eq!(shares.worst_larger_area, 0.9);
        assert_eq!(shares.worst_gap, 0.3);
        assert_eq!(shares.worst_gap_size, 2048);
        assert!(PageAudit::default().sub_texel_shares().is_none());
    }

    #[test]
    fn two_charts_one_empty_texel_apart_at_2048_fail_the_margin() {
        let scene = chart_scene();
        // One empty column separates the two chart blocks, so the distance is
        // two texel steps and the pair is well inside the 8-texel margin.
        let raster = chart_raster(2048, 2048, &[(10, 10, 0), (13, 10, 1)]);
        let audit = audit_size(&scene, &raster, 2048, MARGIN_TEXELS);
        assert_eq!(audit.margin_conflicts.len(), 1);
        assert_eq!(audit.margin_conflicts[0].distance, 2);
    }

    #[test]
    fn a_sub_sample_only_texel_is_not_chart() {
        // The large triangle's centre misses texel (6, 2) but a sub-sample
        // reaches it. The sub-sample is the internal shading fallback, not a
        // chart claim.
        let uvs = vec![
            [0.40977886, 0.6265412],
            [0.6703892, 0.68303543],
            [0.8599608, 0.10520345],
        ];
        let scene = Scene {
            meshes: vec![mesh("panel", 0.0, true, uvs.clone())],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = small_page(8, 8, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        assert!(!raster.is_covered(6, 2), "a sub-sample is not chart");
        let texel = raster
            .texels
            .iter()
            .find(|texel| texel.page == 2 * 8 + 6)
            .expect("the shading fallback still emits the point");
        assert_eq!(texel.triangle, 0);

        let first = (texel.bary & 0xffff) as f32 / 65535.0;
        let second = (texel.bary >> 16) as f32 / 65535.0;
        let third = 1.0 - first - second;
        let reconstructed = Vec2::new(
            third * uvs[0][0] + first * uvs[1][0] + second * uvs[2][0],
            third * uvs[0][1] + first * uvs[1][1] + second * uvs[2][1],
        );
        let centre = Vec2::new(6.5 / 8.0, 2.5 / 8.0);
        let expected =
            closest_barycentric(centre, uvs[0], uvs[1], uvs[2]).expect("the closest point");
        let closest = Vec2::new(
            expected[0] * uvs[0][0] + expected[1] * uvs[1][0] + expected[2] * uvs[2][0],
            expected[0] * uvs[0][1] + expected[1] * uvs[1][1] + expected[2] * uvs[2][1],
        );
        assert!(
            (reconstructed - closest).length() < 1e-4,
            "the stored barycentrics name {reconstructed:?}, not the closest point {closest:?}"
        );
        assert!(!raster.is_covered(6, 2), "the chart bit stays false");
    }

    #[test]
    fn a_centre_on_a_shared_edge_counts_once() {
        let uvs = vec![
            [0.2, 0.3125],
            [0.6, 0.3125],
            [0.4, 0.6],
            [0.2, 0.3125],
            [0.4, 0.1],
            [0.6, 0.3125],
        ];
        let positions = vec![
            [0.2, 0.3125, 0.0],
            [0.6, 0.3125, 0.0],
            [0.4, 0.6, 0.0],
            [0.2, 0.3125, 0.0],
            [0.4, 0.1, 0.0],
            [0.6, 0.3125, 0.0],
        ];
        let scene = Scene {
            meshes: vec![two_triangle_mesh(positions, uvs)],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(8, 8, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let texel = 2 * 8 + 2;
        assert!(raster.is_covered(2, 2), "the shared-edge centre is chart");
        assert_eq!(
            raster.overlaps.len(),
            1,
            "the later triangle records one pair"
        );
        assert!(raster.overlaps[0].texels >= 1);
        assert_ne!(raster.owners[texel], u32::MAX);
        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        assert!(audit.overlaps.is_empty(), "a shared 3D edge is exempt");
    }

    #[test]
    fn a_one_texel_chart_gets_its_centroid() {
        let scene = Scene {
            meshes: vec![mesh(
                "panel",
                0.0,
                true,
                vec![[0.55, 0.55], [0.56, 0.55], [0.55, 0.56]],
            )],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = small_page(8, 8, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        assert!(raster.is_covered(4, 4), "the centroid texel is chart");
        assert_eq!(raster.covered_texels(), 1);
        assert!(raster.texels.iter().any(|texel| texel.page == 4 * 8 + 4));
    }

    #[test]
    fn a_large_chart_still_gets_its_centroid() {
        // The chart is 1.68 texels at this page. The engine's chart rule marks
        // every target triangle's centroid, so texel (10, 4) is chart even
        // though no centre falls in it.
        let uv = [
            [0.6287354, 0.02],
            [0.63781863, 0.43624339],
            [0.614059, 0.89402544],
        ];
        let scene = Scene {
            meshes: vec![mesh("panel", 0.0, true, uv.to_vec())],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = small_page(16, 10, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        assert!(
            raster.is_covered(10, 4),
            "every target triangle's centroid is chart"
        );
        assert!(raster.texels.iter().any(|texel| texel.page == 4 * 16 + 10));
    }

    #[test]
    fn same_island_sub_texel_triangles_do_not_fail_the_overlap_audit() {
        // Four triangles in one light-map island. The large triangle claims
        // texel (4, 4). The tiny triangle shares that texel by its centroid,
        // but it connects to the large triangle only through the two middle
        // triangles, so the pair shares no edge or vertex and the interiors do
        // not meet. The island test exempts the pair.
        let uvs = vec![
            [0.5, 0.5],
            [0.625, 0.5],
            [0.5, 0.625],
            [0.625, 0.5],
            [0.5, 0.625],
            [0.55, 0.6],
            [0.55, 0.6],
            [0.625, 0.5],
            [0.56, 0.61],
            [0.55, 0.6],
            [0.56, 0.61],
            [0.552, 0.608],
        ];
        let positions = vec![
            [5.0, 5.0, 0.0],
            [6.25, 5.0, 0.0],
            [5.0, 6.25, 0.0],
            [6.25, 5.0, 0.0],
            [5.0, 6.25, 0.0],
            [5.5, 6.0, 0.0],
            [5.5, 6.0, 0.0],
            [6.25, 5.0, 0.0],
            [5.6, 6.1, 0.0],
            [5.5, 6.0, 0.0],
            [5.6, 6.1, 0.0],
            [5.52, 6.08, 0.0],
        ];
        let scene = Scene {
            meshes: vec![Mesh {
                name: "panel".to_owned(),
                normals: vec![[0.0, 0.0, 1.0]; 12],
                positions,
                light_uvs: uvs,
                material_uvs: Vec::new(),
                indices: (0..12).collect(),
                material: 0,
                target: true,
                blocker: false,
                casts_shadow: true,
                group: 0,
            }],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 4,
        };
        let page = small_page(8, 8, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_page_at(&scene, &raster, 8);
        assert!(
            audit.is_clean(),
            "{:?}",
            audit_faults(&audit, &scene, &raster)
        );
    }

    #[test]
    fn two_primitives_of_one_engine_mesh_pass_the_margin() {
        // Both flattened primitives belong to one glTF node, so the engine sees
        // one mesh; its own parts are not held apart by the margin.
        let mut scene = chart_scene();
        scene.meshes[1].group = scene.meshes[0].group;
        let raster = chart_raster(2048, 2048, &[(10, 10, 0), (13, 10, 1)]);
        let audit = audit_size(&scene, &raster, 2048, MARGIN_TEXELS);
        assert!(
            audit.margin_conflicts.is_empty(),
            "{:?}",
            audit.margin_conflicts
        );
    }

    #[test]
    fn a_declared_margin_is_used_at_its_size() {
        // A 7-texel gap passes a declared 7 and fails the default 8.
        let scene = chart_scene();
        let raster = chart_raster(4096, 4096, &[(10, 10, 0), (18, 10, 1)]);
        let declared = audit_size(&scene, &raster, 4096, 7.0);
        assert!(
            declared.margin_conflicts.is_empty(),
            "{:?}",
            declared.margin_conflicts
        );
        let default = audit_size(&scene, &raster, 4096, MARGIN_TEXELS);
        assert_eq!(default.margin_conflicts.len(), 1);
        assert_eq!(default.margin_texels, MARGIN_TEXELS);
    }

    #[test]
    fn a_per_size_margin_map_passes_each_size() {
        let scene = chart_scene();
        for (size, second, margin) in [(4096, 18, 7.0), (2048, 15, 4.0), (1024, 13, 2.0)] {
            let raster = chart_raster(size, size, &[(10, 10, 0), (second, 10, 1)]);
            let audit = audit_size(&scene, &raster, size, margin);
            assert!(
                audit.margin_conflicts.is_empty(),
                "size {size}: {:?}",
                audit.margin_conflicts
            );
            assert_eq!(audit.margin_texels, margin);
        }
    }

    #[test]
    fn an_overlapping_chart_is_found() {
        let mut first = mesh("first", 0.0, true, vec![[0.1, 0.1], [0.9, 0.1], [0.1, 0.9]]);
        let mut second = mesh(
            "second",
            0.0,
            true,
            vec![[0.11, 0.11], [0.89, 0.11], [0.11, 0.89]],
        );
        first.material = 2;
        second.material = 3;
        second.group = first.group + 1;
        let scene = Scene {
            meshes: vec![first, second],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(64, 64, &["first", "second"]);

        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_page_at(&scene, &raster, 64);
        assert!(!audit.sizes[0].overlaps.is_empty(), "the charts overlap");
        assert_eq!(audit.sizes[0].overlaps[0].first, 0);
        assert_eq!(audit.sizes[0].overlaps[0].second, 1);
        let faults = audit_faults(&audit, &scene, &raster);
        assert_eq!(faults.len(), 1);
        assert_eq!(faults[0].nodes, ["first", "second"]);
        assert!(
            faults[0]
                .message
                .starts_with("at 64 texels: first (material 2) and second (material 3) overlap;"),
            "{}",
            faults[0].message
        );
        assert_eq!(audit.chart_overlaps(), 1);
    }

    #[test]
    fn a_visible_triangle_without_light_map_area_is_found() {
        let scene = Scene {
            meshes: vec![mesh("panel", 0.0, true, vec![[0.5, 0.5]; 3])],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = small_page(8, 8, &["panel"]);

        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_page_at(&scene, &raster, 8);
        assert_eq!(audit.zero_area.len(), 1);
        assert_eq!(audit.zero_area[0].triangle, 0);
        let faults = audit_faults(&audit, &scene, &raster);
        assert_eq!(
            faults[0].message,
            "panel (material 0) has 1 triangle(s) with no light-map area, first triangle 0"
        );
        assert_eq!(faults[0].nodes, ["panel"]);
    }

    #[test]
    fn a_collinear_triangle_is_not_a_chart_fault() {
        let mut panel = mesh("panel", 0.0, true, vec![[0.5, 0.5]; 3]);
        panel.positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        let scene = Scene {
            meshes: vec![panel],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = small_page(8, 8, &["panel"]);

        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_page_at(&scene, &raster, 8);
        assert!(audit.zero_area.is_empty());
        assert_eq!(raster.degenerate_triangles, 1);
    }

    #[test]
    fn a_collapsed_target_still_covers_its_light_map_island() {
        let mut panel = mesh("panel", 0.0, true, vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]);
        panel.positions = vec![[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
        let scene = Scene {
            meshes: vec![panel],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = small_page(8, 8, &["panel"]);

        let raster = rasterise(&scene, &page).expect("raster");
        assert_eq!(raster.degenerate_triangles, 1);
        assert_eq!(raster.texels.len(), 36);
        assert!(raster.texels.iter().all(|texel| texel.triangle == 0));
        assert_eq!(raster.islands[0], u32::MAX);
        for texel in &raster.texels {
            let index = texel.page as usize;
            assert_ne!(raster.covered[index / 8] & (1 << (index % 8)), 0);
            assert_eq!(raster.owners[index], 0);
        }
    }

    /// A raster with two 2 x 2 chart blocks whose owners name triangles 0 and 1.
    fn chart_raster(width: u32, height: u32, blocks: &[(u32, u32, u32)]) -> Rasterised {
        let cells = width as usize * height as usize;
        let mut covered = vec![0_u8; cells.div_ceil(8)];
        let mut owners = vec![u32::MAX; cells];
        let mut texels = Vec::new();
        for &(x0, y0, triangle) in blocks {
            for y in y0..y0 + 2 {
                for x in x0..x0 + 2 {
                    let index = (y * width + x) as usize;
                    covered[index / 8] |= 1 << (index % 8);
                    owners[index] = triangle;
                    texels.push(Texel {
                        page: y * width + x,
                        triangle,
                        bary: 0,
                    });
                }
            }
        }
        let triangle = |material: u32, mesh: u32| Triangle {
            positions: [[0.0; 3]; 3],
            normals: [[0.0; 3]; 3],
            uvs: [[0.0; 2]; 3],
            material,
            mesh,
            group: mesh,
        };
        Rasterised {
            width,
            height,
            triangles: vec![triangle(2, 0), triangle(3, 1)],
            texels,
            covered,
            mesh_triangle_start: vec![0, 1],
            mirrored_triangles: 0,
            degenerate_triangles: 0,
            owners,
            islands: vec![0, 1],
            overlaps: Vec::new(),
            zero_area: Vec::new(),
        }
    }

    fn chart_scene() -> Scene {
        let mut first = mesh("first", 0.0, true, Vec::new());
        let mut second = mesh("second", 1.0, true, Vec::new());
        first.group = 0;
        second.group = 1;
        Scene {
            meshes: vec![first, second],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        }
    }

    #[test]
    fn the_covered_share_counts_the_marked_texels() {
        let raster = chart_raster(1024, 1024, &[(10, 10, 0), (13, 10, 1)]);
        assert_eq!(raster.covered_texels(), 8, "two 2 x 2 blocks");
        let share = raster.covered_share();
        let expected = 8.0 / (1024.0 * 1024.0);
        assert!((share - expected).abs() < 1e-12, "{share}");
        assert_eq!(Rasterised::covered_share(&chart_raster(0, 0, &[])), 0.0);
    }

    #[test]
    fn a_sub_sample_edge_texel_does_not_change_the_model_density() {
        // One chart texel plus one sub-sample-only edge texel: the fallback
        // shades both, but the density counts only the chart texel.
        let scene = Scene {
            meshes: vec![mesh(
                "panel",
                0.0,
                true,
                vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            )],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let mut covered = vec![0_u8; 8];
        covered[0] |= 1;
        let mut owners = vec![u32::MAX; 64];
        owners[0] = 0;
        let raster = Rasterised {
            width: 8,
            height: 8,
            triangles: vec![Triangle {
                positions: [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                normals: [[0.0, 0.0, 1.0]; 3],
                uvs: [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                material: 0,
                mesh: 0,
                group: 0,
            }],
            texels: vec![
                Texel {
                    page: 0,
                    triangle: 0,
                    bary: 0,
                },
                Texel {
                    page: 1,
                    triangle: 0,
                    bary: 0,
                },
            ],
            covered,
            mesh_triangle_start: vec![0],
            mirrored_triangles: 0,
            degenerate_triangles: 0,
            owners,
            islands: vec![0],
            overlaps: Vec::new(),
            zero_area: Vec::new(),
        };
        assert_eq!(raster.covered_texels(), 1, "one chart texel");
        assert_eq!(raster.shading_texels(), 2, "one of them sub-sample only");

        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        let model = audit
            .models
            .iter()
            .find(|model| model.mesh == 0)
            .expect("the panel");
        // One chart texel over the triangle's 0.5 m2, not two shading points.
        assert!((model.density - 2.0).abs() < 1e-9, "{}", model.density);
    }

    #[test]
    fn charts_are_counted_and_a_close_pair_is_found() {
        // The margin is 8 texels at every sampled size. The blocks are two
        // texels apart.
        let scene = chart_scene();
        let raster = chart_raster(1024, 1024, &[(10, 10, 0), (13, 10, 1)]);
        let audit = audit_size(&scene, &raster, 1024, MARGIN_TEXELS);
        assert_eq!(audit.charts, 2);
        assert_eq!(audit.margin_conflicts.len(), 1);
        let conflict = audit.margin_conflicts[0];
        assert_eq!(conflict.distance, 2);
        assert_eq!(conflict.first_triangle, 0);
        assert_eq!(conflict.second_triangle, 1);
        assert_eq!(conflict.first_material, 2);
        assert_eq!(conflict.second_material, 3);
        let page = audit_page_at(&scene, &raster, 1024);
        let faults = audit_faults(&page, &scene, &raster);
        assert_eq!(faults.len(), 1);
        assert!(
            faults[0].message.contains(
                "are 2 texel(s) apart, closer than the 8-texel margin; 1 chart pair(s), first at triangles 0 and 1"
            ),
            "{}",
            faults[0].message
        );
    }

    #[test]
    fn a_pair_that_passes_at_2048_fails_at_1024() {
        // Eight texels apart at 2048 equals the margin; the same layout is four
        // texels apart at 1024 and fails.
        let scene = chart_scene();
        let at_2048 = chart_raster(2048, 2048, &[(10, 10, 0), (19, 10, 1)]);
        let audit_2048 = audit_size(&scene, &at_2048, 2048, MARGIN_TEXELS);
        assert!(audit_2048.margin_conflicts.is_empty());

        let at_1024 = chart_raster(1024, 1024, &[(5, 5, 0), (10, 5, 1)]);
        let audit_1024 = audit_size(&scene, &at_1024, 1024, MARGIN_TEXELS);
        assert_eq!(audit_1024.margin_conflicts.len(), 1);
        assert_eq!(audit_1024.margin_conflicts[0].distance, 4);
        let model = audit_1024
            .models
            .iter()
            .find(|model| model.mesh == 0)
            .expect("the first model");
        assert!((model.worst_margin_texels.expect("a margin") - 4.0).abs() < 1e-6);
    }

    #[test]
    fn the_demo_page_passes_the_shipped_audit() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
        let mut page = bake.pages[0].clone();
        page.width = 2048;
        page.height = 2048;

        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_page_at(&scene, &raster, 2048);
        assert!(
            audit.is_clean(),
            "{:?}",
            audit_faults(&audit, &scene, &raster)
        );
        assert!(audit.charts(2048) > 0);
        let models = audit.models(2048);
        assert!(!models.is_empty());
        assert!(models.iter().any(|model| model.density > 0.0));
    }

    #[test]
    fn charts_farther_than_the_margin_are_clean() {
        let scene = chart_scene();
        let raster = chart_raster(1024, 1024, &[(10, 10, 0), (30, 10, 1)]);
        let audit = audit_size(&scene, &raster, 1024, MARGIN_TEXELS);
        assert_eq!(audit.charts, 2);
        assert!(audit.margin_conflicts.is_empty());
    }

    fn stacked_scene(name: &str) -> Scene {
        let uvs = vec![[0.1, 0.1], [0.9, 0.1], [0.1, 0.9]];
        Scene {
            meshes: vec![
                mesh("first", 0.0, true, uvs.clone()),
                mesh(name, 0.0, true, uvs),
            ],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        }
    }

    #[test]
    fn stacked_meshes_at_one_placement_are_found() {
        let scene = stacked_scene("second");
        let page = small_page(64, 64, &["first", "second"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 64, MARGIN_TEXELS);
        assert_eq!(audit.overlaps.len(), 1);
        assert_eq!(audit.overlaps[0].first, 0);
        assert_eq!(audit.overlaps[0].second, 1);
    }

    #[test]
    fn one_mesh_instanced_twice_at_one_placement_is_found() {
        let scene = stacked_scene("first");
        let page = small_page(64, 64, &["first"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 64, MARGIN_TEXELS);
        assert_eq!(audit.overlaps.len(), 1);
        assert_eq!(audit.overlaps[0].first, 0);
        assert_eq!(audit.overlaps[0].second, 1);
    }

    fn two_triangle_mesh(positions: Vec<[f32; 3]>, uvs: Vec<[f32; 2]>) -> Mesh {
        Mesh {
            name: "panel".to_owned(),
            normals: vec![[0.0, 0.0, 1.0]; positions.len()],
            positions,
            light_uvs: uvs,
            material_uvs: Vec::new(),
            indices: vec![0, 1, 2, 3, 4, 5],
            material: 0,
            target: true,
            blocker: false,
            casts_shadow: true,
            group: 0,
        }
    }

    /// One single-triangle primitive in one engine mesh.
    fn panel(name: &str, positions: [[f32; 3]; 3], uvs: [[f32; 2]; 3], group: u32) -> Mesh {
        Mesh {
            name: name.to_owned(),
            normals: vec![[0.0, 0.0, 1.0]; 3],
            positions: positions.to_vec(),
            light_uvs: uvs.to_vec(),
            material_uvs: Vec::new(),
            indices: vec![0, 1, 2],
            material: 0,
            target: true,
            blocker: false,
            casts_shadow: true,
            group,
        }
    }

    /// One chart split across two primitives of one engine mesh.
    fn seam_scene() -> Scene {
        Scene {
            meshes: vec![
                panel(
                    "first",
                    [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                    [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                    0,
                ),
                panel(
                    "second",
                    [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
                    [[1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                    0,
                ),
            ],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        }
    }

    fn two_triangle_audit(positions: Vec<[f32; 3]>, uvs: Vec<[f32; 2]>) -> (Rasterised, SizeAudit) {
        let scene = Scene {
            meshes: vec![two_triangle_mesh(positions, uvs)],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(64, 64, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 64, MARGIN_TEXELS);
        (raster, audit)
    }

    #[test]
    fn a_uv_weld_across_distinct_3d_positions_is_a_fault() {
        // The triangles share the UV edge (1,0)-(0,1) but lie on different
        // planes. The UV interiors are disjoint; only the shared light-map edge
        // claims texel centres together. The UV-only weld must not make them
        // one island.
        let uvs = vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [1.0, 1.0],
        ];
        let positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0, 1.0],
            [0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
        ];
        let (raster, audit) = two_triangle_audit(positions, uvs);
        assert_ne!(
            raster.islands[0], raster.islands[1],
            "a UV-only weld is not one island"
        );
        assert_eq!(
            audit.overlaps.len(),
            1,
            "the shared texel claims are refused"
        );
    }

    #[test]
    fn a_sub_texel_uv_only_weld_is_allowed_and_recorded() {
        // Both triangles are below one square texel at the sampled size and
        // share a texel, but their shared UV edge is not a shared 3D edge. The
        // one-sided allowance records the sub-texel weld; it is not a fault.
        let uvs = vec![
            [0.5, 0.5],
            [0.56, 0.5],
            [0.5, 0.56],
            [0.56, 0.5],
            [0.5, 0.56],
            [0.56, 0.56],
        ];
        let positions = vec![
            [0.5, 0.5, 0.0],
            [0.56, 0.5, 0.0],
            [0.5, 0.56, 0.0],
            [0.56, 0.5, 1.0],
            [0.5, 0.56, 1.0],
            [0.56, 0.56, 1.0],
        ];
        let scene = Scene {
            meshes: vec![two_triangle_mesh(positions, uvs)],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(8, 8, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        assert!(audit.overlaps.is_empty(), "{:?}", audit.overlaps);
        let shares = audit.sub_texel_shares.expect("the weld is recorded");
        assert_eq!(shares.count, 1);
        assert!((shares.worst_uv_area - 0.1152).abs() < 1e-6);
        assert!((shares.worst_larger_area - 0.1152).abs() < 1e-6);
    }

    #[test]
    fn a_weld_share_is_allowed_at_a_coarse_size_and_refused_at_a_finer_one() {
        // One square split by its diagonal into two UV-only weld triangles.
        // Each triangle is 0.512 square texels at 8 x 8 and 2.048 at 16 x 16,
        // so the smaller triangle crosses the one-texel threshold.
        let side = 0.126_491_1_f32;
        let uvs = vec![
            [0.45, 0.45],
            [0.45 + side, 0.45],
            [0.45 + side, 0.45 + side],
            [0.45, 0.45],
            [0.45 + side, 0.45 + side],
            [0.45, 0.45 + side],
        ];
        let positions = vec![
            [0.45, 0.45, 0.0],
            [0.45 + side, 0.45, 0.0],
            [0.45 + side, 0.45 + side, 0.0],
            [0.45, 0.45, 1.0],
            [0.45 + side, 0.45 + side, 1.0],
            [0.45, 0.45 + side, 1.0],
        ];
        let scene = Scene {
            meshes: vec![two_triangle_mesh(positions, uvs)],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        for (size, allowed) in [(8, true), (16, false)] {
            let page = small_page(size, size, &["panel"]);
            let raster = rasterise(&scene, &page).expect("raster");
            let audit = audit_size(&scene, &raster, size, MARGIN_TEXELS);
            if allowed {
                assert!(audit.overlaps.is_empty(), "{size}: {:?}", audit.overlaps);
                let shares = audit.sub_texel_shares.expect("the weld is recorded");
                assert!(
                    shares.worst_uv_area < 1.0,
                    "{size}: {}",
                    shares.worst_uv_area
                );
            } else {
                assert!(!audit.overlaps.is_empty(), "{size}: no fault");
                assert!(audit.sub_texel_shares.is_none());
            }
        }
    }

    #[test]
    fn two_centroid_claims_in_one_texel_record_the_pair_in_both_orders() {
        // Both texel centres miss the shared texel, and each triangle's
        // centroid falls in it. The first centroid claims the texel and the
        // second records the pair, so the raw pair comes from two centroid
        // claims, not from a sub-sample. The smaller triangle is below one
        // square texel, so the audit allows the pair as a sub-texel share.
        let large_uvs = [[0.45, 0.45], [0.62, 0.45], [0.45, 0.62]];
        let large_positions = [[0.45, 0.45, 0.0], [0.62, 0.45, 0.0], [0.45, 0.62, 0.0]];
        let tiny_uvs = [[0.53, 0.54], [0.55, 0.54], [0.54, 0.55]];
        let tiny_positions = [[0.53, 0.54, 1.0], [0.55, 0.54, 1.0], [0.54, 0.55, 1.0]];
        for (label, (first, second)) in [
            (
                "large first",
                ((large_positions, large_uvs), (tiny_positions, tiny_uvs)),
            ),
            (
                "tiny first",
                ((tiny_positions, tiny_uvs), (large_positions, large_uvs)),
            ),
        ] {
            let scene = Scene {
                meshes: vec![
                    panel("first", first.0, first.1, 0),
                    panel("second", second.0, second.1, 0),
                ],
                materials: Vec::new(),
                images: Vec::new(),
                triangle_count: 2,
            };
            let page = small_page(8, 8, &["first", "second"]);
            let raster = rasterise(&scene, &page).expect("raster");
            assert_eq!(
                raster.overlaps.len(),
                1,
                "{label}: the raw pair is recorded"
            );
            let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
            assert!(audit.overlaps.is_empty(), "{label}: {:?}", audit.overlaps);
            let shares = audit.sub_texel_shares.expect("the share is recorded");
            assert_eq!(shares.count, 1, "{label}");
        }
    }

    #[test]
    fn a_single_common_uv_vertex_is_exempt_in_both_orders() {
        // One common UV point, no shared edge, different 3D positions. The
        // pair is recorded raw and exempted by the one-vertex rule.
        let first_uvs = [[0.5, 0.5], [0.56, 0.5], [0.5, 0.56]];
        let first_positions = [[0.5, 0.5, 0.0], [0.56, 0.5, 0.0], [0.5, 0.56, 0.0]];
        let second_uvs = [[0.56, 0.5], [0.60, 0.54], [0.56, 0.58]];
        let second_positions = [[0.56, 0.5, 1.0], [0.60, 0.54, 1.0], [0.56, 0.58, 1.0]];
        for (label, (first, second)) in [
            (
                "first first",
                ((first_positions, first_uvs), (second_positions, second_uvs)),
            ),
            (
                "second first",
                ((second_positions, second_uvs), (first_positions, first_uvs)),
            ),
        ] {
            let scene = Scene {
                meshes: vec![
                    panel("first", first.0, first.1, 0),
                    panel("second", second.0, second.1, 0),
                ],
                materials: Vec::new(),
                images: Vec::new(),
                triangle_count: 2,
            };
            let page = small_page(8, 8, &["first", "second"]);
            let raster = rasterise(&scene, &page).expect("raster");
            assert_eq!(raster.overlaps.len(), 1, "{label}: raw");
            let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
            assert!(audit.overlaps.is_empty(), "{label}: {:?}", audit.overlaps);
            assert!(audit.sub_texel_shares.is_none(), "{label}: not a share");
        }
    }

    #[test]
    fn a_reversed_sub_texel_uv_only_weld_is_allowed() {
        // The shared UV edge is traversed in the opposite direction. The weld
        // check must match either winding; the sub-texel pair is allowed.
        let uvs = vec![
            [0.5, 0.5],
            [0.56, 0.5],
            [0.5, 0.56],
            [0.5, 0.56],
            [0.56, 0.5],
            [0.56, 0.56],
        ];
        let positions = vec![
            [0.5, 0.5, 0.0],
            [0.56, 0.5, 0.0],
            [0.5, 0.56, 0.0],
            [0.5, 0.56, 1.0],
            [0.56, 0.5, 1.0],
            [0.56, 0.56, 1.0],
        ];
        let scene = Scene {
            meshes: vec![two_triangle_mesh(positions, uvs)],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(8, 8, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        assert!(audit.overlaps.is_empty(), "{:?}", audit.overlaps);
        assert_eq!(
            audit.sub_texel_shares.expect("the weld is recorded").count,
            1
        );
    }

    #[test]
    fn a_reversed_large_uv_only_weld_is_a_fault() {
        // The same reversed winding with triangles above one square texel at
        // the sampled size is a fault.
        let uvs = vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [0.0, 1.0],
            [1.0, 0.0],
            [1.0, 1.0],
        ];
        let positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
        ];
        let (_, audit) = two_triangle_audit(positions, uvs);
        assert_eq!(audit.overlaps.len(), 1, "{:?}", audit.overlaps);
        assert!(audit.sub_texel_shares.is_none());
    }

    #[test]
    fn a_corner_touch_with_overlapping_uv_areas_fails() {
        let uvs = vec![
            [0.1, 0.1],
            [0.9, 0.1],
            [0.1, 0.9],
            [0.1, 0.1],
            [0.9, 0.1],
            [0.1, 0.9],
        ];
        let positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 1.0],
            [0.0, 1.0, 1.0],
        ];
        let (_, audit) = two_triangle_audit(positions, uvs);
        assert_eq!(audit.overlaps.len(), 1, "a shared corner does not exempt");
    }

    #[test]
    fn two_adjacent_triangles_sharing_a_3d_edge_pass() {
        let uvs = vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
        ];
        let positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let (_, audit) = two_triangle_audit(positions, uvs);
        assert!(audit.overlaps.is_empty());
    }

    #[test]
    fn a_chart_split_across_two_primitives_of_one_node_joins_across_the_seam() {
        let scene = seam_scene();
        let page = small_page(64, 64, &["first", "second"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 64, MARGIN_TEXELS);
        assert_eq!(raster.islands[0], raster.islands[1]);
        assert!(audit.overlaps.is_empty(), "{:?}", audit.overlaps);
    }

    /// One usable triangle and one collapsed target triangle that shares a UV
    /// edge with it.
    fn sliver_scene() -> Scene {
        Scene {
            meshes: vec![Mesh {
                name: "panel".to_owned(),
                normals: vec![[0.0, 0.0, 1.0]; 6],
                positions: vec![
                    [0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0],
                    [0.0, 0.0, 0.0],
                    [0.0, 0.0, 0.0],
                ],
                light_uvs: vec![
                    [0.0, 0.0],
                    [0.5, 0.0],
                    [0.0, 0.5],
                    [0.5, 0.0],
                    [0.0, 0.5],
                    [0.75, 0.75],
                ],
                material_uvs: Vec::new(),
                indices: vec![0, 1, 2, 3, 4, 5],
                material: 0,
                target: true,
                blocker: false,
                casts_shadow: true,
                group: 0,
            }],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        }
    }

    #[test]
    fn a_collapsed_sliver_cannot_carry_island_identity() {
        // The first triangle has a UV edge shared with the sliver. The sliver
        // is collapsed in world space, so it is skipped by the rasteriser and
        // must not join the chart through a UV-only edge.
        let scene = sliver_scene();
        let page = small_page(64, 64, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        assert_ne!(raster.islands[0], u32::MAX);
        assert_eq!(
            raster.islands[1],
            u32::MAX,
            "a collapsed sliver carries no island"
        );
        assert_eq!(raster.degenerate_triangles, 1);
    }

    #[test]
    fn reused_islands_must_leave_a_skipped_target_unassigned() {
        let scene = sliver_scene();
        let page = small_page(64, 64, &["panel"]);
        let valid = scene_islands(&scene).expect("islands");
        assert_eq!(valid.labels(), &[0, u32::MAX][..]);
        let labelled = SceneIslands { labels: vec![0, 0] };
        let error = rasterise_with_islands(&scene, &page, &labelled)
            .expect_err("a skipped target must not carry a label");
        assert!(matches!(
            error,
            RasterError::IslandLabel {
                triangle: 1,
                label: 0
            }
        ));
    }

    #[test]
    fn scene_islands_are_page_independent_and_can_be_reused() {
        let scene = seam_scene();
        let page = small_page(64, 64, &["first", "second"]);
        let islands = scene_islands(&scene).expect("islands");
        let raster = rasterise(&scene, &page).expect("raster");
        assert_eq!(raster.islands, islands.labels());
        let reused = rasterise_with_islands(&scene, &page, &islands).expect("reused islands");
        assert_eq!(reused.islands, islands.labels());
        let short = SceneIslands { labels: vec![0] };
        let error = rasterise_with_islands(&scene, &page, &short).expect_err("short labels");
        assert!(matches!(
            error,
            RasterError::IslandCount {
                expected: 2,
                found: 1
            }
        ));
        let out_of_range = SceneIslands { labels: vec![0, 7] };
        let error = rasterise_with_islands(&scene, &page, &out_of_range).expect_err("out of range");
        assert!(matches!(
            error,
            RasterError::IslandLabel {
                triangle: 1,
                label: 7
            }
        ));
    }

    #[test]
    fn reused_islands_must_leave_a_blocker_unassigned() {
        let scene = Scene {
            meshes: vec![
                mesh("panel", 0.0, true, vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]),
                mesh("column", -1.0, false, Vec::new()),
            ],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(64, 64, &["panel"]);
        let labelled = SceneIslands { labels: vec![0, 0] };
        let error = rasterise_with_islands(&scene, &page, &labelled).expect_err("blocker label");
        assert!(matches!(
            error,
            RasterError::IslandLabel {
                triangle: 1,
                label: 0
            }
        ));
        let valid = SceneIslands {
            labels: vec![0, u32::MAX],
        };
        assert!(rasterise_with_islands(&scene, &page, &valid).is_ok());
    }

    #[test]
    fn an_intra_island_fold_across_a_crease_passes() {
        // The triangles share the 3D edge (1,0,0)-(0,1,0) and the UV edge
        // (1,0)-(0,1), so they are one island. The crease leaves the UV
        // interiors disjoint.
        let uvs = vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [1.0, 1.0],
        ];
        let positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.5],
        ];
        let (raster, audit) = two_triangle_audit(positions, uvs);
        assert_eq!(raster.islands[0], raster.islands[1]);
        assert!(audit.overlaps.is_empty());
    }

    #[test]
    fn an_intra_island_fold_with_overlapping_uv_interiors_fails() {
        // The triangles share the 3D edge (0,0,0)-(1,0,0) and its UV edge, so
        // they are one island. The second triangle's third corner falls inside
        // the first, so the UV interiors overlap. The island exemption must not
        // run before the UV-area overlap test.
        let uvs = vec![
            [0.1, 0.1],
            [0.9, 0.1],
            [0.1, 0.9],
            [0.9, 0.1],
            [0.1, 0.1],
            [0.5, 0.5],
        ];
        let positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 1.0],
        ];
        let (raster, audit) = two_triangle_audit(positions, uvs);
        assert_eq!(raster.islands[0], raster.islands[1]);
        assert_eq!(audit.overlaps.len(), 1, "the folded interiors overlap");
    }

    use proptest::prelude::*;

    fn large_triangle() -> impl Strategy<Value = [[f32; 2]; 3]> {
        (
            (0.1_f32..=0.9, 0.1_f32..=0.9),
            (0.1_f32..=0.9, 0.1_f32..=0.9),
            (0.1_f32..=0.9, 0.1_f32..=0.9),
        )
            .prop_map(|(a, b, c)| [[a.0, a.1], [b.0, b.1], [c.0, c.1]])
    }

    fn overlaps_for(first: &[[f32; 2]; 3], second: &[[f32; 2]; 3]) -> Vec<(u32, u32, u64)> {
        let scene = Scene {
            meshes: vec![
                mesh("first", 0.0, true, first.to_vec()),
                mesh("second", 0.0, true, second.to_vec()),
            ],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(8, 8, &["first", "second"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        audit
            .overlaps
            .iter()
            .map(|overlap| (overlap.first, overlap.second, overlap.texels))
            .collect()
    }

    #[test]
    fn a_sub_sample_centroid_case_records_nothing_in_both_orders() {
        // The tiny chart's centroid claims a texel that the large chart
        // reaches only by sub-samples, never by a texel centre. Under the
        // centre rule a sub-sample writes the shading fallback only and
        // never sets the chart bit, so the two charts share no chart texel
        // and the audit records no pair in either triangle order.
        let large: [[f32; 2]; 3] = [
            [0.40977886, 0.6265412],
            [0.6703892, 0.68303543],
            [0.8599608, 0.10520345],
        ];
        let u = 0.14349394_f32;
        let v = 0.12080303_f32;
        let w = 1.0 - u - v;
        let point = [
            u * large[0][0] + v * large[1][0] + w * large[2][0],
            u * large[0][1] + v * large[1][1] + w * large[2][1],
        ];
        let tiny: [[f32; 2]; 3] = std::array::from_fn(|index| {
            [
                point[0] + (large[index][0] - point[0]) * 0.001,
                point[1] + (large[index][1] - point[1]) * 0.001,
            ]
        });
        let forwards = overlaps_for(&large, &tiny);
        let backwards = overlaps_for(&tiny, &large);
        assert_eq!(
            forwards, backwards,
            "forwards {forwards:?} backwards {backwards:?}"
        );
        assert!(
            forwards.is_empty(),
            "the sub-sample centroid case records nothing, got {forwards:?}"
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

        #[test]
        fn a_sub_texel_chart_inside_a_larger_chart_records_the_pair_in_both_orders(
            large in large_triangle(),
            u in 0.1_f32..=0.4,
            v in 0.1_f32..=0.4,
        ) {
            let area = |uv: &[[f32; 2]; 3]| {
                (uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1])
                    - (uv[2][0] - uv[0][0]) * (uv[1][1] - uv[0][1])
            };
            prop_assume!(area(&large).abs() > 0.05);
            let w = 1.0 - u - v;
            prop_assume!(w > 0.1);
            let point = [
                u * large[0][0] + v * large[1][0] + w * large[2][0],
                u * large[0][1] + v * large[1][1] + w * large[2][1],
            ];
            let tiny: [[f32; 2]; 3] = std::array::from_fn(|index| {
                [
                    point[0] + (large[index][0] - point[0]) * 0.001,
                    point[1] + (large[index][1] - point[1]) * 0.001,
                ]
            });
            let texel = (
                (point[0] * 8.0).floor() as i64,
                (point[1] * 8.0).floor() as i64,
            );
            prop_assume!(texel.0 >= 0 && texel.0 < 8 && texel.1 >= 0 && texel.1 < 8);
            let centre = [
                (texel.0 as f32 + 0.5) / 8.0,
                (texel.1 as f32 + 0.5) / 8.0,
            ];
            prop_assume!(
                barycentric(Vec2::from_array(centre), large[0], large[1], large[2]).is_some()
            );

            // The tiny chart must be small enough that no texel centre or
            // sub-sample falls inside it, so only the centroid claim can keep
            // it.
            let inside = |sample: [f32; 2]| {
                barycentric(Vec2::from_array(sample), tiny[0], tiny[1], tiny[2]).is_some()
            };
            let min_u = tiny.iter().map(|p| p[0]).fold(f32::MAX, f32::min);
            let max_u = tiny.iter().map(|p| p[0]).fold(f32::MIN, f32::max);
            let min_v = tiny.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
            let max_v = tiny.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
            for y in (min_v * 8.0).floor() as i64 - 1..=(max_v * 8.0).ceil() as i64 + 1 {
                for x in (min_u * 8.0).floor() as i64 - 1..=(max_u * 8.0).ceil() as i64 + 1 {
                    if !(0..8).contains(&x) || !(0..8).contains(&y) {
                        continue;
                    }
                    prop_assume!(!inside([(x as f32 + 0.5) / 8.0, (y as f32 + 0.5) / 8.0]));
                    for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                        prop_assume!(!inside([(x as f32 + sx) / 8.0, (y as f32 + sy) / 8.0]));
                    }
                }
            }

            // The tiny triangle's own centroid must fall in the same texel as
            // the sampled point; otherwise the two orders keep different
            // texels and the symmetry check is not meaningful.
            let tiny_centroid = [
                (tiny[0][0] + tiny[1][0] + tiny[2][0]) / 3.0,
                (tiny[0][1] + tiny[1][1] + tiny[2][1]) / 3.0,
            ];
            prop_assume!(
                (tiny_centroid[0] * 8.0).floor() as i64 == texel.0
                    && (tiny_centroid[1] * 8.0).floor() as i64 == texel.1
            );

            let forwards = overlaps_for(&large, &tiny);
            let backwards = overlaps_for(&tiny, &large);
            prop_assert_eq!(
                forwards.clone(),
                backwards.clone(),
                "forwards {:?} backwards {:?}",
                forwards,
                backwards
            );
            prop_assert!(!forwards.is_empty(), "the pair must be recorded");
        }
    }
}
