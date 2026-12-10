//! Conservative texel rasterisation in light-map UV space.
//!
//! The page is an atlas. A texel takes the triangle whose chart covers its
//! centre, or one of its four sub-samples at an edge. A chart no larger than
//! one texel keeps the texel that holds its centroid, so a tiny visible surface
//! still owns a piece of the map. The result is a compact list of valid texels
//! and a coverage mask for the whole page. Blender's bake margin and the
//! encoder's zero fill are not part of this step.

use std::collections::{BTreeMap, VecDeque};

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

/// Tandoor's chart-margin requirement at every sampled page size.
///
/// The loader pads the page it loads with its own ring. Tandoor audits each
/// sampled size with this margin as a deliberately conservative choice: the
/// same texel count covers a wider world-space gap at a coarse size.
pub const MARGIN_TEXELS: f32 = 8.0;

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
    pub charts: u64,
    pub overlaps: Vec<TriangleOverlap>,
    pub margin_conflicts: Vec<MarginConflict>,
    pub models: Vec<ModelAudit>,
    /// The least margin over all chart pairs that came within the ring.
    pub worst_margin_texels: Option<f32>,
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

    /// The faults, as one message for the caller.
    pub fn message(&self) -> String {
        let mut parts = Vec::new();
        for size in &self.sizes {
            for overlap in &size.overlaps {
                parts.push(format!(
                    "at {} texels: triangles {} (material {}) and {} (material {}) claim {} texel(s) together",
                    size.size,
                    overlap.first,
                    overlap.first_material,
                    overlap.second,
                    overlap.second_material,
                    overlap.texels
                ));
            }
            for margin in &size.margin_conflicts {
                parts.push(format!(
                    "at {} texels: charts {} and {} are {} texels apart, closer than the {:.0}-texel margin (triangles {}/material {} and {}/material {})",
                    size.size,
                    margin.first_chart,
                    margin.second_chart,
                    margin.distance,
                    MARGIN_TEXELS,
                    margin.first_triangle,
                    margin.first_material,
                    margin.second_triangle,
                    margin.second_material
                ));
            }
        }
        for zero in &self.zero_area {
            parts.push(format!(
                "triangle {} (material {}) has no light-map area",
                zero.triangle, zero.material
            ));
        }
        const LIMIT: usize = 12;
        if parts.len() > LIMIT {
            let hidden = parts.len() - LIMIT;
            parts.truncate(LIMIT);
            parts.push(format!("{hidden} more fault(s)"));
        }
        parts.join("; ")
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
    /// Triangle pairs that cover the same texel centre.
    pub overlaps: Vec<TriangleOverlap>,
    /// Target triangles with no light-map area.
    pub zero_area: Vec<ZeroAreaTriangle>,
}

impl Rasterised {
    /// The number of valid texels.
    pub fn valid_texels(&self) -> u64 {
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
}

/// Rasterise every target mesh's light-map charts into the page.
pub fn rasterise(scene: &Scene, page: &Page) -> Result<Rasterised, RasterError> {
    if page.width == 0 || page.height == 0 {
        return Err(RasterError::ZeroSide {
            name: page.name.clone(),
        });
    }

    let width = page.width;
    let height = page.height;
    let mut triangles = Vec::with_capacity(scene.triangle_count as usize);
    let mut mesh_triangle_start = Vec::with_capacity(scene.meshes.len());
    let mut texels = Vec::new();
    let mut covered = vec![0_u8; (width as usize * height as usize).div_ceil(8)];
    let mut owners = vec![u32::MAX; width as usize * height as usize];
    let mut centroid_owners = vec![false; width as usize * height as usize];
    let mut overlap_texels: BTreeMap<(u32, u32), u64> = BTreeMap::new();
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
            };
            let id = triangles.len() as u32;
            triangles.push(flat);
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
            if area.abs() < 1e-20 {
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
                // claims no texel and cannot collide with a chart.
                degenerate_triangles += 1;
                continue;
            }
            if area < 0.0 {
                mirrored_triangles += 1;
            }

            let min_u = a_uv[0].min(b_uv[0]).min(c_uv[0]);
            let max_u = a_uv[0].max(b_uv[0]).max(c_uv[0]);
            let min_v = a_uv[1].min(b_uv[1]).min(c_uv[1]);
            let max_v = a_uv[1].max(b_uv[1]).max(c_uv[1]);
            let x0 = ((min_u * width as f32).floor() as i64 - 1).max(0);
            let y0 = ((min_v * height as f32).floor() as i64 - 1).max(0);
            let x1 = ((max_u * width as f32).ceil() as i64 + 1).min(width as i64 - 1);
            let y1 = ((max_v * height as f32).ceil() as i64 + 1).min(height as i64 - 1);
            if x0 > x1 || y0 > y1 {
                continue;
            }

            let mut claimed = false;
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let page_index = y as u32 * width + x as u32;
                    let byte = page_index as usize / 8;
                    let bit = 1_u8 << (page_index % 8);
                    if covered[byte] & bit != 0 {
                        // A centre claim competes for the texel. An owner that
                        // covers the centre is a real overlap; an owner that
                        // holds the texel by a sub-texel centroid claim also
                        // competes, even though the centre lies outside it. An
                        // owner that only reaches the texel through a sub-sample
                        // is the conservative edge coverage of one chart.
                        let owner = owners[page_index as usize];
                        if owner != u32::MAX && owner != id {
                            let centre = Vec2::new(
                                (x as f32 + 0.5) / width as f32,
                                (y as f32 + 0.5) / height as f32,
                            );
                            let owner_uvs = triangles[owner as usize].uvs;
                            let owner_holds_centre =
                                barycentric(centre, owner_uvs[0], owner_uvs[1], owner_uvs[2])
                                    .is_some();
                            if barycentric(centre, a_uv, b_uv, c_uv).is_some()
                                && (owner_holds_centre || centroid_owners[page_index as usize])
                            {
                                let key = if owner < id { (owner, id) } else { (id, owner) };
                                *overlap_texels.entry(key).or_insert(0) += 1;
                            }
                        }
                        continue;
                    }
                    // The centre is the shading point. Test it first so a texel
                    // whose centre is inside is claimed even when all four
                    // sub-samples fall outside. Sub-samples only extend
                    // coverage to a chart's edge texels.
                    let centre = Vec2::new(
                        (x as f32 + 0.5) / width as f32,
                        (y as f32 + 0.5) / height as f32,
                    );
                    let mut found = barycentric(centre, a_uv, b_uv, c_uv);
                    if found.is_none() {
                        for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                            let u = (x as f32 + sx) / width as f32;
                            let v = (y as f32 + sy) / height as f32;
                            if let Some(bary) = barycentric(Vec2::new(u, v), a_uv, b_uv, c_uv) {
                                found = Some(bary);
                                break;
                            }
                        }
                    }
                    if let Some([l0, l1, l2]) = found {
                        let first = (l1.clamp(0.0, 1.0) * 65535.0).round() as u32;
                        let second = (l2.clamp(0.0, 1.0) * 65535.0).round() as u32;
                        let _ = l0;
                        texels.push(Texel {
                            page: page_index,
                            triangle: id,
                            bary: first | (second << 16),
                        });
                        covered[byte] |= bit;
                        owners[page_index as usize] = id;
                        claimed = true;
                    }
                }
            }

            // The fallback only serves a chart no larger than one texel. A
            // larger chart that misses every centre and sub-sample is not given
            // a texel, because the centre rule is the chart's claim.
            let chart_texels = area.abs() * 0.5 * width as f32 * height as f32;
            if !claimed && chart_texels <= 1.0 {
                // A chart at most one texel across can miss every centre and
                // sub-sample. Claim the texel that holds its centroid so a tiny
                // visible surface still owns a piece of the map.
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
                    if covered[byte] & bit == 0
                        && let Some([l0, l1, l2]) = barycentric(centroid, a_uv, b_uv, c_uv)
                    {
                        let first = (l1.clamp(0.0, 1.0) * 65535.0).round() as u32;
                        let second = (l2.clamp(0.0, 1.0) * 65535.0).round() as u32;
                        let _ = l0;
                        texels.push(Texel {
                            page: page_index,
                            triangle: id,
                            bary: first | (second << 16),
                        });
                        covered[byte] |= bit;
                        owners[page_index as usize] = id;
                        centroid_owners[page_index as usize] = true;
                    } else if covered[byte] & bit != 0 {
                        // The centroid texel already belongs to another chart.
                        // Record the pair so the audit can refuse it when the
                        // UV areas overlap.
                        let owner = owners[page_index as usize];
                        if owner != u32::MAX && owner != id {
                            let key = if owner < id { (owner, id) } else { (id, owner) };
                            *overlap_texels.entry(key).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
    }

    texels.sort_by_key(|texel| texel.page);
    let overlaps: Vec<TriangleOverlap> = overlap_texels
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
        overlaps,
        zero_area,
    })
}

/// Audit one rasterised page at the resolution it was rasterised for.
///
/// The overlap check runs per texel across every triangle on the page, so it
/// sees cross-model pairs and copies of one mesh placed at one atlas position.
/// The texture coordinate set audit runs while the scene loads, because the
/// glTF material records are read there.
pub fn audit_size(scene: &Scene, raster: &Rasterised, size: u32) -> SizeAudit {
    let (charts, labels, representatives) = chart_labels(raster);
    let (margin_conflicts, model_margins, worst_margin_texels) =
        margin_conflicts(raster, &labels, &representatives);

    let overlaps: Vec<TriangleOverlap> = raster
        .overlaps
        .iter()
        .filter(|overlap| {
            !acceptable_overlap(
                &raster.triangles[overlap.first as usize],
                &raster.triangles[overlap.second as usize],
            )
        })
        .copied()
        .collect();

    let models = models_at(scene, raster, &model_margins);
    SizeAudit {
        size,
        charts: u64::from(charts),
        overlaps,
        margin_conflicts,
        models,
        worst_margin_texels,
    }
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
    let mut texels = vec![0_u64; scene.meshes.len()];
    for texel in &raster.texels {
        let mesh = raster.triangles[texel.triangle as usize].mesh as usize;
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

/// Two triangles may share a texel only when they share a 3D edge, or when
/// their light-map areas touch at a single point without positive-area overlap.
///
/// A UV-only weld, a single shared 3D vertex, or a fold whose UV interiors
/// overlap is a fault.
///
/// An overlap smaller than [`UV_OVERLAP_EPSILON`] is clipping round-off on a
/// shared edge, not an interior overlap.
fn acceptable_overlap(first: &Triangle, second: &Triangle) -> bool {
    if uv_overlap_area(first, second) > UV_OVERLAP_EPSILON {
        return false;
    }
    if shared_3d_edge(first, second) {
        return true;
    }
    common_uv_vertices(first, second) == 1
}

fn shared_3d_edge(first: &Triangle, second: &Triangle) -> bool {
    if first.mesh != second.mesh {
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

fn common_uv_vertices(first: &Triangle, second: &Triangle) -> usize {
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
fn uv_overlap_area(first: &Triangle, second: &Triangle) -> f64 {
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
    if area2.abs() < 1e-20 {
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
    if denominator.abs() < 1e-20 {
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
) -> (Vec<MarginConflict>, BTreeMap<u32, f32>, Option<f32>) {
    let max_distance = MARGIN_TEXELS;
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
        for mesh in [
            mesh_of(raster, first_triangle),
            mesh_of(raster, second_triangle),
        ] {
            if mesh != u32::MAX {
                model_margins
                    .entry(mesh)
                    .and_modify(|value| *value = (*value).min(distance_texels))
                    .or_insert(distance_texels);
            }
        }
        worst = Some(worst.map_or(distance_texels, |value| value.min(distance_texels)));
        if distance_texels < MARGIN_TEXELS {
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

fn barycentric(point: Vec2, a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> Option<[f32; 3]> {
    let a = Vec2::from_array(a);
    let b = Vec2::from_array(b);
    let c = Vec2::from_array(c);
    let v0 = b - a;
    let v1 = c - a;
    let v2 = point - a;
    let denominator = v0.x * v1.y - v1.x * v0.y;
    if denominator.abs() < 1e-20 {
        return None;
    }
    let l1 = (v2.x * v1.y - v1.x * v2.y) / denominator;
    let l2 = (v0.x * v2.y - v2.x * v0.y) / denominator;
    let l0 = 1.0 - l1 - l2;
    let epsilon = -1e-6;
    if l0 >= epsilon && l1 >= epsilon && l2 >= epsilon {
        Some([l0, l1, l2])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
            targets: vec!["panel".to_owned()],
            blockers: vec!["column".to_owned()],
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
        };

        let raster = rasterise(&scene, &page).expect("a blocker needs no light-map coordinates");
        assert_eq!(raster.triangles.len(), 2);
        assert_eq!(raster.triangles[1].uvs, [[0.0, 0.0]; 3]);
        assert!(!raster.texels.is_empty());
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
            targets: vec!["panel".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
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
            targets: targets.iter().map(|name| (*name).to_owned()).collect(),
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
        }
    }

    fn audit_page_at(scene: &Scene, raster: &Rasterised, size: u32) -> PageAudit {
        PageAudit {
            sizes: vec![audit_size(scene, raster, size)],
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
        let uv = [[0.50, 0.50], [0.501, 0.50], [0.50, 0.501]];
        let scene = Scene {
            meshes: vec![mesh("panel", 0.0, true, uv.to_vec())],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = small_page(8, 8, &["panel"]);
        let centroid = Vec2::new(
            (uv[0][0] + uv[1][0] + uv[2][0]) / 3.0,
            (uv[0][1] + uv[1][1] + uv[2][1]) / 3.0,
        );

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
        assert!(
            (reconstructed - centroid).length() < 1e-4,
            "the stored barycentrics name {reconstructed:?}, not the centroid {centroid:?}"
        );

        let audit = audit_page_at(&scene, &raster, 8);
        assert!(
            audit.zero_area.is_empty(),
            "a sub-texel triangle is not a zero-area fault"
        );
        assert_eq!(audit.charts(8), 1);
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
            let audit = audit_size(&scene, &raster, 8);
            assert_eq!(audit.overlaps.len(), 1, "{label}: {:?}", audit.overlaps);
            let overlap = audit.overlaps[0];
            assert_eq!((overlap.first, overlap.second), (0, 1), "{label}");
            assert!(overlap.texels >= 1, "{label}");
        }
    }

    #[test]
    fn two_disjoint_islands_in_one_mesh_that_share_a_texel_are_refused() {
        // The large island claims texel (4, 5). The tiny island is outside its
        // UV area but its centroid falls in that texel, so the two charts
        // compete for it even though the interiors do not overlap.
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
        let audit = audit_size(&scene, &raster, 8);
        assert_eq!(audit.overlaps.len(), 1, "{:?}", audit.overlaps);
    }

    #[test]
    fn two_charts_one_empty_texel_apart_at_2048_fail_the_margin() {
        let scene = chart_scene();
        // One empty column separates the two chart blocks, so the distance is
        // two texel steps and the pair is well inside the 8-texel margin.
        let raster = chart_raster(2048, 2048, &[(10, 10, 0), (13, 10, 1)]);
        let audit = audit_size(&scene, &raster, 2048);
        assert_eq!(audit.margin_conflicts.len(), 1);
        assert_eq!(audit.margin_conflicts[0].distance, 2);
    }

    #[test]
    fn a_chart_larger_than_one_texel_gets_no_centroid_claim() {
        // The chart is 1.68 texels at this page, so the centroid fallback must
        // not run even though no centre or sub-sample falls in texel (10, 4).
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
            !raster.is_covered(10, 4),
            "the centroid claim must not serve a chart over one texel"
        );
        assert!(raster.texels.iter().all(|texel| texel.page != 4 * 16 + 10));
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
        assert!(audit.message().contains("claim"));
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
        assert!(audit.message().contains("no light-map area"));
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
            overlaps: Vec::new(),
            zero_area: Vec::new(),
        }
    }

    fn chart_scene() -> Scene {
        Scene {
            meshes: vec![
                mesh("first", 0.0, true, Vec::new()),
                mesh("second", 1.0, true, Vec::new()),
            ],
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
    fn charts_are_counted_and_a_close_pair_is_found() {
        // The margin is 8 texels at every sampled size. The blocks are two
        // texels apart.
        let scene = chart_scene();
        let raster = chart_raster(1024, 1024, &[(10, 10, 0), (13, 10, 1)]);
        let audit = audit_size(&scene, &raster, 1024);
        assert_eq!(audit.charts, 2);
        assert_eq!(audit.margin_conflicts.len(), 1);
        let conflict = audit.margin_conflicts[0];
        assert_eq!(conflict.distance, 2);
        assert_eq!(conflict.first_triangle, 0);
        assert_eq!(conflict.second_triangle, 1);
        assert_eq!(conflict.first_material, 2);
        assert_eq!(conflict.second_material, 3);
        let page = audit_page_at(&scene, &raster, 1024);
        assert!(page.message().contains("margin"));
    }

    #[test]
    fn a_pair_that_passes_at_2048_fails_at_1024() {
        // Eight texels apart at 2048 equals the margin; the same layout is four
        // texels apart at 1024 and fails.
        let scene = chart_scene();
        let at_2048 = chart_raster(2048, 2048, &[(10, 10, 0), (19, 10, 1)]);
        let audit_2048 = audit_size(&scene, &at_2048, 2048);
        assert!(audit_2048.margin_conflicts.is_empty());

        let at_1024 = chart_raster(1024, 1024, &[(5, 5, 0), (10, 5, 1)]);
        let audit_1024 = audit_size(&scene, &at_1024, 1024);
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
        assert!(audit.is_clean(), "{}", audit.message());
        assert!(audit.charts(2048) > 0);
        let models = audit.models(2048);
        assert!(!models.is_empty());
        assert!(models.iter().any(|model| model.density > 0.0));
    }

    #[test]
    fn charts_farther_than_the_margin_are_clean() {
        let scene = chart_scene();
        let raster = chart_raster(1024, 1024, &[(10, 10, 0), (30, 10, 1)]);
        let audit = audit_size(&scene, &raster, 1024);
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
        let audit = audit_size(&scene, &raster, 64);
        assert_eq!(audit.overlaps.len(), 1);
        assert_eq!(audit.overlaps[0].first, 0);
        assert_eq!(audit.overlaps[0].second, 1);
    }

    #[test]
    fn one_mesh_instanced_twice_at_one_placement_is_found() {
        let scene = stacked_scene("first");
        let page = small_page(64, 64, &["first"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 64);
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
        }
    }

    fn audit_two_triangles(positions: Vec<[f32; 3]>, uvs: Vec<[f32; 2]>) -> SizeAudit {
        let scene = Scene {
            meshes: vec![two_triangle_mesh(positions, uvs)],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(64, 64, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        audit_size(&scene, &raster, 64)
    }

    #[test]
    fn a_uv_weld_across_distinct_3d_positions_is_a_fault() {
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
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [0.0, 1.0, 1.0],
        ];
        let audit = audit_two_triangles(positions, uvs);
        assert_eq!(audit.overlaps.len(), 1, "the welded UV areas overlap");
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
        let audit = audit_two_triangles(positions, uvs);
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
        let audit = audit_two_triangles(positions, uvs);
        assert!(audit.overlaps.is_empty());
    }

    #[test]
    fn a_fold_across_a_crease_passes() {
        // The triangles share the 3D edge (1,0,0)-(0,1,0) and meet only along
        // their UV edge; the crease leaves the UV interiors disjoint.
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
        let audit = audit_two_triangles(positions, uvs);
        assert!(audit.overlaps.is_empty());
    }

    #[test]
    fn a_fold_whose_uv_interiors_overlap_fails() {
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
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
        ];
        let audit = audit_two_triangles(positions, uvs);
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
        let audit = audit_size(&scene, &raster, 8);
        audit
            .overlaps
            .iter()
            .map(|overlap| (overlap.first, overlap.second, overlap.texels))
            .collect()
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
