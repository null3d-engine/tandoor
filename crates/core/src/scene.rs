//! The glTF scene, flattened into the triangles that the baker traces.
//!
//! glTF holds the geometry in a node hierarchy, with per-node transforms and
//! per-primitive materials. The tracer wants one triangle list per mesh, in
//! world space, with the light-map coordinates and the material beside it. This
//! module does that flattening once.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use glam::{Mat3, Mat4, Quat, Vec3};
use gltf::scene::Transform;
use thiserror::Error;

use crate::bake::BakeDescription;

/// A material's diffuse response and its fixed colour.
#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    pub base_color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
}

/// One mesh's triangles, in world space.
#[derive(Debug, Clone)]
pub struct Mesh {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub light_uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub material: usize,
    pub target: bool,
    pub blocker: bool,
    pub casts_shadow: bool,
}

/// The flattened scene.
#[derive(Debug, Clone)]
pub struct Scene {
    pub meshes: Vec<Mesh>,
    pub materials: Vec<Material>,
    pub triangle_count: u64,
}

/// A scene that the baker cannot read.
#[derive(Debug, Error)]
pub enum SceneError {
    #[error("could not read {path}: {source}")]
    Gltf { path: String, source: gltf::Error },
    #[error("the glTF has no scene")]
    NoScene,
    #[error("mesh {mesh} has no positions")]
    NoPositions { mesh: String },
    #[error("target {name} is not a node in the glTF")]
    MissingTarget { name: String },
    #[error("target {name} has no TEXCOORD_1 light-map coordinates")]
    MissingLightUv { name: String },
    #[error("the glTF has no material for primitive {mesh}")]
    NoMaterial { mesh: String },
}

impl Scene {
    /// Read a glTF, flatten its nodes, and check it against a bake description.
    pub fn load(path: impl AsRef<Path>, bake: &BakeDescription) -> Result<Self, SceneError> {
        let path = path.as_ref();
        let (document, buffers, _images) =
            gltf::import(path).map_err(|source| SceneError::Gltf {
                path: path.display().to_string(),
                source,
            })?;

        let materials: Vec<Material> = document
            .materials()
            .map(|material| {
                let pbr = material.pbr_metallic_roughness();
                Material {
                    name: material.name().unwrap_or("material").to_owned(),
                    base_color: pbr.base_color_factor()[..3]
                        .try_into()
                        .expect("three channels"),
                    metallic: pbr.metallic_factor(),
                    roughness: pbr.roughness_factor(),
                    emissive: material.emissive_factor(),
                }
            })
            .collect();

        let mut targets = HashSet::new();
        let mut blockers = HashSet::new();
        let mut no_shadow = HashSet::new();
        for page in &bake.pages {
            targets.extend(page.targets.iter().map(String::as_str));
            blockers.extend(page.blockers.iter().map(String::as_str));
            no_shadow.extend(page.no_shadow_cast.iter().map(String::as_str));
        }

        let scene = document
            .default_scene()
            .or_else(|| document.scenes().next())
            .ok_or(SceneError::NoScene)?;

        let mut world: HashMap<usize, Mat4> = HashMap::new();
        for node in scene.nodes() {
            visit(&node, Mat4::IDENTITY, &mut world);
        }

        let mut meshes = Vec::new();
        let mut triangle_count = 0_u64;
        let mut found_targets = HashSet::new();

        for node in document.nodes() {
            let Some(mesh) = node.mesh() else {
                continue;
            };
            let matrix = world.get(&node.index()).copied().unwrap_or(Mat4::IDENTITY);
            let name = node
                .name()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("mesh-{}", node.index()));
            let is_target = targets.contains(name.as_str());
            let is_blocker = blockers.contains(name.as_str());
            if is_target {
                found_targets.insert(name.clone());
            }
            let casts_shadow = !no_shadow.contains(name.as_str());

            for (primitive_index, primitive) in mesh.primitives().enumerate() {
                let reader = primitive.reader(|buffer| Some(&buffers[buffer.index()]));
                let positions: Vec<[f32; 3]> = reader
                    .read_positions()
                    .ok_or_else(|| SceneError::NoPositions { mesh: name.clone() })?
                    .map(|value| {
                        (matrix * Vec3::from_array(value).extend(1.0))
                            .truncate()
                            .to_array()
                    })
                    .collect();

                let indices: Vec<u32> = reader
                    .read_indices()
                    .map(|values| values.into_u32().collect())
                    .unwrap_or_else(|| (0..positions.len() as u32).collect());

                let normals: Vec<[f32; 3]> = match reader.read_normals() {
                    Some(values) => {
                        let normal_matrix = Mat3::from_mat4(matrix.inverse().transpose());
                        values
                            .map(|value| {
                                (normal_matrix * Vec3::from_array(value))
                                    .normalize_or_zero()
                                    .to_array()
                            })
                            .collect()
                    }
                    None => compute_normals(&positions, &indices),
                };

                let light_uvs: Vec<[f32; 2]> = reader
                    .read_tex_coords(1)
                    .map(|values| values.into_f32().collect())
                    .unwrap_or_default();

                if is_target && light_uvs.is_empty() {
                    return Err(SceneError::MissingLightUv { name });
                }

                let material = primitive
                    .material()
                    .index()
                    .ok_or_else(|| SceneError::NoMaterial { mesh: name.clone() })?;

                let mesh_name = if primitive_index == 0 {
                    name.clone()
                } else {
                    format!("{name}-{primitive_index}")
                };
                triangle_count += (indices.len() / 3) as u64;
                meshes.push(Mesh {
                    name: mesh_name,
                    positions,
                    normals,
                    light_uvs,
                    indices,
                    material,
                    target: is_target,
                    blocker: is_blocker,
                    casts_shadow,
                });
            }
        }

        for name in targets {
            if !found_targets.contains(name) {
                return Err(SceneError::MissingTarget {
                    name: name.to_owned(),
                });
            }
        }

        Ok(Self {
            meshes,
            materials,
            triangle_count,
        })
    }

    /// The meshes that take light on any page.
    pub fn targets(&self) -> impl Iterator<Item = &Mesh> {
        self.meshes.iter().filter(|mesh| mesh.target)
    }
}

fn visit(node: &gltf::Node<'_>, parent: Mat4, world: &mut HashMap<usize, Mat4>) {
    let local = local_matrix(node.transform());
    let matrix = parent * local;
    world.insert(node.index(), matrix);
    for child in node.children() {
        visit(&child, matrix, world);
    }
}

fn local_matrix(transform: Transform) -> Mat4 {
    match transform {
        Transform::Matrix { matrix } => Mat4::from_cols_array_2d(&matrix),
        Transform::Decomposed {
            translation,
            rotation,
            scale,
        } => Mat4::from_scale_rotation_translation(
            Vec3::from_array(scale),
            Quat::from_array(rotation),
            Vec3::from_array(translation),
        ),
    }
}

fn compute_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut normals = vec![Vec3::ZERO; positions.len()];
    for triangle in indices.as_chunks::<3>().0 {
        let a = Vec3::from_array(positions[triangle[0] as usize]);
        let b = Vec3::from_array(positions[triangle[1] as usize]);
        let c = Vec3::from_array(positions[triangle[2] as usize]);
        let normal = (b - a).cross(c - a);
        for index in triangle {
            normals[*index as usize] += normal;
        }
    }
    normals
        .into_iter()
        .map(|normal| normal.normalize_or(Vec3::Y).to_array())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bake::BakeDescription;
    use std::path::PathBuf;

    fn demo_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo")
    }

    #[test]
    fn the_demo_scene_flattens() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake).expect("scene");

        assert_eq!(scene.triangle_count, 197_788);
        assert_eq!(scene.meshes.len(), 40);
        assert_eq!(scene.targets().count(), 36);
        assert_eq!(scene.materials.len(), 15);

        let rug = scene
            .meshes
            .iter()
            .find(|mesh| mesh.name == "rug")
            .expect("rug");
        assert!(!rug.casts_shadow);
        assert!(rug.light_uvs.iter().all(|uv| uv[0] >= 0.0 && uv[0] <= 1.0));

        let column = scene
            .meshes
            .iter()
            .find(|mesh| mesh.name == "column")
            .expect("column");
        assert!(column.blocker);
        assert!(!column.target);
    }

    #[test]
    fn every_target_has_second_set_uvs() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake).expect("scene");
        for mesh in scene.targets() {
            assert!(!mesh.light_uvs.is_empty(), "{} has no light UVs", mesh.name);
            assert_eq!(mesh.light_uvs.len(), mesh.positions.len());
        }
    }
}
