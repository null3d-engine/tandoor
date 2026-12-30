//! Conservative texel rasterisation in light-map UV space.
//!
//! The page is an atlas. A texel takes the triangle whose chart covers its
//! centre, or one of its four sub-samples at an edge. A chart no larger than
//! one texel keeps the texel that holds its centroid, so a tiny visible surface
//! still owns a piece of the map. The result is a compact list of valid texels
//! and a coverage mask for the whole page. Blender's bake margin and the
//! encoder's zero fill are not part of this step.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::RangeInclusive;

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

/// Two charts of different engine meshes that are closer than the margin at one
/// sampled size.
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
    /// The least distance over the chart pairs closer than the margin. None
    /// means no pair came within the margin.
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
    /// The number of valid texels, which are the chart texels: a centre inside a target triangle, or a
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

            let area = uv_determinant(flat.uvs);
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
        for y in texel_range(min_v, max_v, height) {
            for x in texel_range(min_u, max_u, width) {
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
                        // Triangles claim in ascending order, so an earlier
                        // one owns every covered texel here.
                        let owner = owners[page_index as usize];
                        let owner_uvs = triangles[owner as usize].uvs;
                        let owner_holds_centre =
                            barycentric(centre, owner_uvs[0], owner_uvs[1], owner_uvs[2]).is_some();
                        if owner_holds_centre || centroid_owners[page_index as usize] {
                            overlap_texels.insert((owner, id, page_index));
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
                if owner != id {
                    overlap_texels.insert((owner, id, page_index));
                }
            } else {
                let centre = Vec2::new(
                    (x as f32 + 0.5) / width as f32,
                    (y as f32 + 0.5) / height as f32,
                );
                let [_, l1, l2] = closest_barycentric(centre, a_uv, b_uv, c_uv)
                    .expect("a usable triangle has a solvable determinant");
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
        if uv_determinant(triangle.uvs).abs() < UV_EPSILON {
            continue;
        }
        let id = id as u32;
        let min_u = a_uv[0].min(b_uv[0]).min(c_uv[0]);
        let max_u = a_uv[0].max(b_uv[0]).max(c_uv[0]);
        let min_v = a_uv[1].min(b_uv[1]).min(c_uv[1]);
        let max_v = a_uv[1].max(b_uv[1]).max(c_uv[1]);
        for y in texel_range(min_v, max_v, height) {
            for x in texel_range(min_u, max_u, width) {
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

/// The texels along one page side that a chart between two coordinates can
/// reach, with one texel to spare for float rounding. The range is empty when
/// the chart is off the page.
fn texel_range(least: f32, most: f32, side: u32) -> RangeInclusive<i64> {
    // A coordinate far off the page takes the largest integer, which one more
    // step must not wrap.
    let first = ((least * side as f32).floor() as i64).saturating_sub(1);
    let last = ((most * side as f32).ceil() as i64).saturating_add(1);
    first.max(0)..=last.min(i64::from(side) - 1)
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
    let groups: Vec<u32> = scene.meshes.iter().map(|mesh| mesh.group).collect();
    let (charts, labels, representatives) = chart_labels(raster, &groups);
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

/// The triangle that owns a texel, unless it is collapsed and has no surface.
fn usable_owner(raster: &Rasterised, index: usize) -> Option<u32> {
    let owner = raster.owners[index];
    let island = raster.islands.get(owner as usize)?;
    (*island != u32::MAX).then_some(owner)
}

/// Label the lit mask's charts and keep the first usable triangle of each.
///
/// A chart is an 8-connected set of texels that one engine mesh owns. Texels of
/// two meshes that touch are two charts with no gutter between them, so the
/// margin audit sees the pair. A chart that only collapsed triangles cover has
/// no triangle here.
fn chart_labels(raster: &Rasterised, groups: &[u32]) -> (u32, Vec<u32>, Vec<Option<u32>>) {
    let cells = raster.width as usize * raster.height as usize;
    let group_of = |index: usize| {
        let triangle = raster.triangles.get(raster.owners[index] as usize)?;
        groups.get(triangle.mesh as usize)
    };
    let mut labels = vec![u32::MAX; cells];
    let mut representatives = Vec::new();
    let mut queue = VecDeque::new();
    let mut charts = 0_u32;
    for index in 0..cells {
        if !covered_at(raster, index) || labels[index] != u32::MAX {
            continue;
        }
        let chart = charts;
        let group = group_of(index);
        let mut representative = None;
        labels[index] = chart;
        queue.push_back(index);
        while let Some(cell) = queue.pop_front() {
            representative = representative.or_else(|| usable_owner(raster, cell));
            for_neighbours(cell, raster.width, raster.height, |neighbour| {
                if covered_at(raster, neighbour)
                    && labels[neighbour] == u32::MAX
                    && group_of(neighbour) == group
                {
                    labels[neighbour] = chart;
                    queue.push_back(neighbour);
                }
            });
        }
        representatives.push(representative);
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
/// The UV edge uses the island graph's UV weld and the 3D edge its position
/// weld, so a seam whose duplicate vertices differ only by float rounding is
/// one edge, not a UV-only weld.
pub fn uv_only_weld(first: &Triangle, second: &Triangle) -> bool {
    const UV_WELD: f64 = 1e-5;
    let close = |a: [f32; 2], b: [f32; 2]| {
        (f64::from(a[0]) - f64::from(b[0])).abs() < UV_WELD
            && (f64::from(a[1]) - f64::from(b[1])).abs() < UV_WELD
    };
    let edges = |triangle: &Triangle| {
        let [a, b, c] = triangle.uvs;
        [[a, b], [b, c], [c, a]]
    };
    let shares_uv = edges(first).iter().any(|[a, b]| {
        edges(second)
            .iter()
            .any(|[c, d]| close(*a, *c) && close(*b, *d) || close(*a, *d) && close(*b, *c))
    });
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

/// The chart of each texel that shows a surface, and what each chart shows. A
/// texel that only a collapsed triangle covers has no surface, so the margin
/// audit treats it as gutter.
struct SurfaceCharts {
    width: u32,
    height: u32,
    /// The chart of each texel, or `u32::MAX`.
    charts: Vec<u32>,
    /// The first usable triangle and the engine mesh of each chart. A chart of
    /// collapsed triangles has none.
    surfaces: Vec<Option<(u32, u32)>>,
}

impl SurfaceCharts {
    fn new(
        raster: &Rasterised,
        labels: &[u32],
        representatives: &[Option<u32>],
        groups: &[u32],
    ) -> Self {
        let charts = labels
            .iter()
            .enumerate()
            .map(|(cell, &chart)| usable_owner(raster, cell).map_or(u32::MAX, |_| chart))
            .collect();
        let surface = |triangle: u32| {
            let mesh = raster.triangles[triangle as usize].mesh;
            (triangle, groups[mesh as usize])
        };
        Self {
            width: raster.width,
            height: raster.height,
            charts,
            surfaces: representatives
                .iter()
                .map(|triangle| triangle.map(surface))
                .collect(),
        }
    }

    /// For each chart, whether another engine mesh is closer than the margin.
    ///
    /// Every mesh grows from its texels at once, one texel per step, and each
    /// texel keeps the two meshes that reach it first. A mesh that is third at
    /// one texel is never the nearest other mesh of a texel behind it, so the
    /// second mesh at a chart's own texel is the nearest other one. The cost is
    /// two passes over the page, whatever the margin is.
    fn near_another_mesh(&self, margin: f32) -> Vec<bool> {
        // A page has at most 4096 by 4096 texels, so four bytes hold a cell. The
        // arrays are the largest that the audit needs.
        const NONE: u32 = u32::MAX;
        let mut meshes = vec![[NONE; 2]; self.charts.len()];
        let mut edge: Vec<(u32, u32)> = Vec::new();
        for (cell, &chart) in self.charts.iter().enumerate() {
            if let Some(&Some((_, mesh))) = self.surfaces.get(chart as usize) {
                meshes[cell][0] = mesh;
                edge.push((cell as u32, mesh));
            }
        }
        let mut near = vec![false; self.surfaces.len()];
        for _ in (1_u32..).take_while(|&step| (step as f32) < margin) {
            let mut next = Vec::new();
            for &(cell, mesh) in &edge {
                for_neighbours(cell as usize, self.width, self.height, |neighbour| {
                    let [first, second] = &mut meshes[neighbour];
                    if *first == NONE {
                        *first = mesh;
                    } else if *second == NONE && *first != mesh {
                        *second = mesh;
                        if let Some(near) = near.get_mut(self.charts[neighbour] as usize) {
                            *near = true;
                        }
                    } else {
                        return;
                    }
                    next.push((neighbour as u32, mesh));
                });
            }
            if next.is_empty() {
                break;
            }
            edge = next;
        }
        near
    }

    /// The least distance from one chart to each later chart that is closer than
    /// the margin.
    ///
    /// The search grows one texel per step and over the other charts too, so a
    /// chart between two others hides neither. `reached` holds the last chart
    /// whose search came to each texel.
    fn later_charts_near(
        &self,
        first: u32,
        mut edge: Vec<usize>,
        margin: f32,
        reached: &mut [u32],
    ) -> BTreeMap<u32, u32> {
        for &cell in &edge {
            reached[cell] = first;
        }
        let mut met = BTreeMap::new();
        for step in (1_u32..).take_while(|&step| (step as f32) < margin) {
            let mut next = Vec::new();
            for &cell in &edge {
                for_neighbours(cell, self.width, self.height, |neighbour| {
                    if reached[neighbour] != first {
                        reached[neighbour] = first;
                        next.push(neighbour);
                        let second = self.charts[neighbour];
                        if second > first && second != u32::MAX {
                            met.entry(second).or_insert(step);
                        }
                    }
                });
            }
            if next.is_empty() {
                break;
            }
            edge = next;
        }
        met
    }
}

/// Find every pair of charts closer than Tandoor's margin at this sampled size.
///
/// One engine mesh split by material into primitives is one chart; its own parts
/// are not held apart by the margin.
fn margin_conflicts(
    raster: &Rasterised,
    labels: &[u32],
    representatives: &[Option<u32>],
    groups: &[u32],
    margin: f32,
) -> (Vec<MarginConflict>, BTreeMap<u32, f32>, Option<f32>) {
    let mut results = Vec::new();
    let mut model_margins: BTreeMap<u32, f32> = BTreeMap::new();
    let mut worst: Option<f32> = None;
    let page = SurfaceCharts::new(raster, labels, representatives, groups);
    // Only a chart near another mesh can be part of a pair.
    let near = page.near_another_mesh(margin);
    let mut cells: Vec<Vec<usize>> = vec![Vec::new(); near.len()];
    for (cell, &chart) in page.charts.iter().enumerate() {
        if near.get(chart as usize) == Some(&true) {
            cells[chart as usize].push(cell);
        }
    }
    let mut reached = vec![u32::MAX; labels.len()];
    for (first_chart, cells) in (0_u32..).zip(cells) {
        let Some((first_triangle, first_mesh)) = page.surfaces[first_chart as usize] else {
            continue;
        };
        for (second_chart, distance) in
            page.later_charts_near(first_chart, cells, margin, &mut reached)
        {
            let Some((second_triangle, _)) =
                page.surfaces[second_chart as usize].filter(|(_, mesh)| *mesh != first_mesh)
            else {
                continue;
            };
            let distance_texels = distance as f32;
            let [first, second] =
                [first_triangle, second_triangle].map(|id| &raster.triangles[id as usize]);
            for mesh in [first.mesh, second.mesh] {
                model_margins
                    .entry(mesh)
                    .and_modify(|value| *value = value.min(distance_texels))
                    .or_insert(distance_texels);
            }
            worst = Some(worst.map_or(distance_texels, |value| value.min(distance_texels)));
            results.push(MarginConflict {
                first_chart,
                second_chart,
                distance,
                first_triangle,
                first_material: first.material,
                second_triangle,
                second_material: second.material,
            });
        }
    }
    (results, model_margins, worst)
}

/// Twice the signed area of a UV triangle, positive when its vertices turn
/// counter-clockwise with v up. The raster skip and the barycentric solvers
/// compare this one value with [`UV_EPSILON`].
fn uv_determinant([a, b, c]: [[f32; 2]; 3]) -> f32 {
    (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])
}

/// The unclamped barycentrics of a point in the triangle, or `None` when the
/// triangle's area is too small to define them.
fn raw_weights(point: Vec2, a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> Option<[f32; 3]> {
    let denominator = uv_determinant([a, b, c]);
    let a = Vec2::from_array(a);
    let b = Vec2::from_array(b);
    let c = Vec2::from_array(c);
    let v0 = b - a;
    let v1 = c - a;
    let v2 = point - a;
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
mod tests;
