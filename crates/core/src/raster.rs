//! Conservative texel rasterisation in light-map UV space.
//!
//! The page is an atlas. A texel takes the triangle whose chart covers its
//! centre, or one of its four sub-samples at an edge. The result is a compact
//! list of valid texels and a coverage mask for the whole page. Blender's bake
//! margin and the encoder's zero fill are not part of this step.

use glam::Vec2;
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
    let mut mirrored_triangles = 0_u64;
    let mut degenerate_triangles = 0_u64;

    for (mesh_index, mesh) in scene.meshes.iter().enumerate() {
        mesh_triangle_start.push(triangles.len() as u32);
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let a = triangle[0] as usize;
            let b = triangle[1] as usize;
            let c = triangle[2] as usize;
            let flat = Triangle {
                positions: [mesh.positions[a], mesh.positions[b], mesh.positions[c]],
                normals: [mesh.normals[a], mesh.normals[b], mesh.normals[c]],
                uvs: [mesh.light_uvs[a], mesh.light_uvs[b], mesh.light_uvs[c]],
                material: mesh.material as u32,
                mesh: mesh_index as u32,
            };
            let id = triangles.len() as u32;
            triangles.push(flat);
            if !mesh.target {
                continue;
            }
            if mesh.light_uvs.is_empty() {
                return Err(RasterError::MissingLightUv {
                    name: mesh.name.clone(),
                });
            }

            let [a_uv, b_uv, c_uv] = flat.uvs;
            let area = (b_uv[0] - a_uv[0]) * (c_uv[1] - a_uv[1])
                - (c_uv[0] - a_uv[0]) * (b_uv[1] - a_uv[1]);
            if area.abs() < 1e-20 {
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

            for y in y0..=y1 {
                for x in x0..=x1 {
                    let page_index = y as u32 * width + x as u32;
                    let byte = page_index as usize / 8;
                    let bit = 1_u8 << (page_index % 8);
                    if covered[byte] & bit != 0 {
                        continue;
                    }
                    let mut found = None;
                    for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                        let u = (x as f32 + sx) / width as f32;
                        let v = (y as f32 + sy) / height as f32;
                        if let Some(bary) = barycentric(Vec2::new(u, v), a_uv, b_uv, c_uv) {
                            found = Some(bary);
                            break;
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
                    }
                }
            }
        }
    }

    texels.sort_by_key(|texel| texel.page);

    Ok(Rasterised {
        width,
        height,
        triangles,
        texels,
        covered,
        mesh_triangle_start,
        mirrored_triangles,
        degenerate_triangles,
    })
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
    use crate::bake::BakeDescription;
    use crate::scene::Scene;
    use std::path::{Path, PathBuf};

    fn demo_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo")
    }

    #[test]
    fn the_demo_page_rasterises() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake).expect("scene");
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
}
