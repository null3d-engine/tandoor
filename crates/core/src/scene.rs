//! The glTF scene, flattened into the triangles that the baker traces.
//!
//! glTF holds the geometry in a node hierarchy, with per-node transforms and
//! per-primitive materials. The tracer wants one triangle list per mesh, in
//! world space, with the light-map coordinates and the material beside it. This
//! module does that flattening once.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use glam::{Mat3, Mat4, Quat, Vec3};
use gltf::scene::Transform;
use serde_json::{Map, Value};
use thiserror::Error;

use crate::bake::Page;

/// One texture slot that a material reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextureKind {
    BaseColor,
    MetallicRoughness,
    Normal,
    Occlusion,
    Emissive,
    /// A texture slot inside a glTF material extension, named as that
    /// extension and slot.
    Extension(String),
}

impl TextureKind {
    /// The slot's name in a message.
    pub fn label(&self) -> &str {
        match self {
            Self::BaseColor => "base colour",
            Self::MetallicRoughness => "metallic-roughness",
            Self::Normal => "normal",
            Self::Occlusion => "occlusion",
            Self::Emissive => "emissive",
            Self::Extension(name) => name,
        }
    }
}

impl std::fmt::Display for TextureKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.label())
    }
}

/// A material texture and the coordinate set it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialTexture {
    pub kind: TextureKind,
    pub uv_set: u32,
}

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
    #[error("target {name} has no TEXCOORD_{uv_set} light-map coordinates")]
    MissingLightUv { name: String, uv_set: u32 },
    #[error("the glTF has no material for primitive {mesh}")]
    NoMaterial { mesh: String },
    #[error(
        "material {material} ({name}) reads texture coordinate set {uv_set} in its {texture} texture, which the light map uses; first triangle {triangle}"
    )]
    TextureUvSet {
        material: u32,
        name: String,
        texture: TextureKind,
        uv_set: u32,
        triangle: u32,
    },
}

impl Scene {
    /// Read a glTF, flatten its nodes, and check it against one page.
    ///
    /// Only the selected page's targets, blockers and no-shadow names mark the
    /// flattened meshes, and the page's texture coordinate set supplies the
    /// light-map coordinates.
    pub fn load(path: impl AsRef<Path>, page: &Page) -> Result<Self, SceneError> {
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
        let material_textures: Vec<Vec<MaterialTexture>> = document
            .materials()
            .map(|material| {
                let pbr = material.pbr_metallic_roughness();
                let mut textures = Vec::new();
                if let Some(texture) = pbr.base_color_texture() {
                    textures.push(MaterialTexture {
                        kind: TextureKind::BaseColor,
                        uv_set: info_uv(&texture),
                    });
                }
                if let Some(texture) = pbr.metallic_roughness_texture() {
                    textures.push(MaterialTexture {
                        kind: TextureKind::MetallicRoughness,
                        uv_set: info_uv(&texture),
                    });
                }
                if let Some(texture) = material.normal_texture() {
                    textures.push(MaterialTexture {
                        kind: TextureKind::Normal,
                        uv_set: wrapper_uv(texture.tex_coord(), texture.extensions()),
                    });
                }
                if let Some(texture) = material.occlusion_texture() {
                    textures.push(MaterialTexture {
                        kind: TextureKind::Occlusion,
                        uv_set: wrapper_uv(texture.tex_coord(), texture.extensions()),
                    });
                }
                if let Some(texture) = material.emissive_texture() {
                    textures.push(MaterialTexture {
                        kind: TextureKind::Emissive,
                        uv_set: info_uv(&texture),
                    });
                }
                textures.extend(extension_textures(pbr.extensions()));
                textures.extend(extension_textures(material.extensions()));
                textures
            })
            .collect();

        let targets: HashSet<&str> = page.targets.iter().map(String::as_str).collect();
        let blockers: HashSet<&str> = page.blockers.iter().map(String::as_str).collect();
        let no_shadow: HashSet<&str> = page.no_shadow_cast.iter().map(String::as_str).collect();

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
        let mut target_material_triangle: BTreeMap<usize, u32> = BTreeMap::new();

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
                    .read_tex_coords(page.uv_set)
                    .map(|values| values.into_f32().collect())
                    .unwrap_or_default();

                if is_target && light_uvs.is_empty() {
                    return Err(SceneError::MissingLightUv {
                        name,
                        uv_set: page.uv_set,
                    });
                }

                let material = primitive
                    .material()
                    .index()
                    .ok_or_else(|| SceneError::NoMaterial { mesh: name.clone() })?;

                if is_target {
                    target_material_triangle
                        .entry(material)
                        .or_insert(triangle_count as u32);
                }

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

        for (material, triangle) in target_material_triangle {
            for texture in &material_textures[material] {
                if texture.uv_set == page.uv_set {
                    return Err(SceneError::TextureUvSet {
                        material: material as u32,
                        name: materials[material].name.clone(),
                        texture: texture.kind.clone(),
                        uv_set: texture.uv_set,
                        triangle,
                    });
                }
            }
        }

        Ok(Self {
            meshes,
            materials,
            triangle_count,
        })
    }

    /// The meshes that take light on the selected page.
    pub fn targets(&self) -> impl Iterator<Item = &Mesh> {
        self.meshes.iter().filter(|mesh| mesh.target)
    }

    /// Scale every mesh position by the scene's unit scale.
    ///
    /// Light positions and distances scale by the same factor; normals stay
    /// unit length.
    pub fn scale(&mut self, factor: f32) {
        if factor == 1.0 {
            return;
        }
        for mesh in &mut self.meshes {
            for position in &mut mesh.positions {
                position[0] *= factor;
                position[1] *= factor;
                position[2] *= factor;
            }
        }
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

/// The coordinate set a texture info reads, including the override that
/// `KHR_texture_transform` can carry.
fn info_uv(info: &gltf::texture::Info<'_>) -> u32 {
    wrapper_uv(info.tex_coord(), info.extensions())
}

fn wrapper_uv(base: u32, extensions: Option<&Map<String, Value>>) -> u32 {
    extensions
        .and_then(|extensions| extensions.get("KHR_texture_transform"))
        .and_then(Value::as_object)
        .and_then(|transform| transform.get("texCoord"))
        .and_then(Value::as_u64)
        .map_or(base, |value| value as u32)
}

/// Every texture slot named by a material extension's JSON.
fn extension_textures(extensions: Option<&Map<String, Value>>) -> Vec<MaterialTexture> {
    let mut textures = Vec::new();
    if let Some(extensions) = extensions {
        for (extension, value) in extensions {
            collect_texture_infos(extension, value, &mut textures);
        }
    }
    textures
}

/// Walk one extension value, treating every object with a texture index as a
/// texture slot and reading its effective coordinate set.
fn collect_texture_infos(path: &str, value: &Value, textures: &mut Vec<MaterialTexture>) {
    match value {
        Value::Object(map) => {
            if map.get("index").is_some_and(Value::is_u64) {
                let base = map.get("texCoord").and_then(Value::as_u64).unwrap_or(0) as u32;
                let uv_set = map
                    .get("extensions")
                    .and_then(Value::as_object)
                    .and_then(|extensions| extensions.get("KHR_texture_transform"))
                    .and_then(Value::as_object)
                    .and_then(|transform| transform.get("texCoord"))
                    .and_then(Value::as_u64)
                    .map_or(base, |value| value as u32);
                textures.push(MaterialTexture {
                    kind: TextureKind::Extension(path.to_owned()),
                    uv_set,
                });
            } else {
                for (key, value) in map {
                    collect_texture_infos(&format!("{path}.{key}"), value, textures);
                }
            }
        }
        Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                collect_texture_infos(&format!("{path}.{index}"), value, textures);
            }
        }
        _ => {}
    }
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
        let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");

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
    fn scaling_moves_the_geometry_and_leaves_the_normals() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let mut scene =
            Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
        let positions: Vec<_> = scene
            .meshes
            .iter()
            .map(|mesh| mesh.positions.clone())
            .collect();
        let normals: Vec<_> = scene
            .meshes
            .iter()
            .map(|mesh| mesh.normals.clone())
            .collect();

        scene.scale(2.0);

        assert_eq!(scene.triangle_count, 197_788);
        for (mesh, before) in scene.meshes.iter().zip(&positions) {
            for (after, before) in mesh.positions.iter().zip(before) {
                assert_eq!(*after, [before[0] * 2.0, before[1] * 2.0, before[2] * 2.0]);
            }
        }
        for (mesh, before) in scene.meshes.iter().zip(&normals) {
            assert_eq!(mesh.normals, *before);
        }
    }

    #[test]
    fn every_target_has_second_set_uvs() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
        for mesh in scene.targets() {
            assert!(!mesh.light_uvs.is_empty(), "{} has no light UVs", mesh.name);
            assert_eq!(mesh.light_uvs.len(), mesh.positions.len());
        }
    }

    #[test]
    fn a_page_selects_its_own_targets_and_uv_set() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let mut first = bake.pages[0].clone();
        first.targets = vec!["floor".to_owned()];
        first.blockers = Vec::new();
        first.no_shadow_cast = Vec::new();
        first.uv_set = 1;

        let mut second = first.clone();
        second.targets = vec!["wall_east".to_owned()];
        second.uv_set = 0;

        let path = demo_dir().join("demo-room.glb");
        let first_scene = Scene::load(&path, &first).expect("first page");
        assert_eq!(
            first_scene
                .targets()
                .map(|mesh| mesh.name.as_str())
                .collect::<Vec<_>>(),
            vec!["floor"]
        );

        let second_scene = Scene::load(&path, &second).expect("second page");
        assert_eq!(
            second_scene
                .targets()
                .map(|mesh| mesh.name.as_str())
                .collect::<Vec<_>>(),
            vec!["wall_east"]
        );

        // The ceiling's material carries no textures, so its light-map set may
        // be 0 without tripping the texture audit.
        let mut untextured = first.clone();
        untextured.targets = vec!["ceiling".to_owned()];
        let mut untextured_uv0 = untextured.clone();
        untextured_uv0.uv_set = 0;
        let uv0_scene = Scene::load(&path, &untextured_uv0).expect("uv set 0");
        let uv1_scene = Scene::load(&path, &untextured).expect("uv set 1");
        let ceiling_uv0 = uv0_scene
            .meshes
            .iter()
            .find(|mesh| mesh.name == "ceiling" && mesh.target)
            .expect("ceiling at uv set 0");
        let ceiling_uv1 = uv1_scene
            .meshes
            .iter()
            .find(|mesh| mesh.name == "ceiling" && mesh.target)
            .expect("ceiling at uv set 1");
        assert_ne!(
            ceiling_uv0.light_uvs, ceiling_uv1.light_uvs,
            "the two texture coordinate sets must differ"
        );
    }

    #[test]
    fn a_texture_on_the_light_map_set_is_refused() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let mut page = bake.pages[0].clone();
        page.targets = vec!["floor".to_owned()];
        page.uv_set = 0;

        let error = Scene::load(demo_dir().join("demo-room.glb"), &page)
            .expect_err("the floor's base colour texture reads set 0");
        match &error {
            SceneError::TextureUvSet {
                texture, uv_set, ..
            } => {
                assert_eq!(*uv_set, 0);
                assert_eq!(texture, &TextureKind::BaseColor);
                assert!(error.to_string().contains("first triangle"));
            }
            other => panic!("expected a texture UV set conflict, got {other:?}"),
        }
    }

    fn analytic_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/analytic")
    }

    /// A copy of the analytic scene with a texture and one JSON edit, loaded
    /// against a page that uses `uv_set`.
    fn texture_scene(
        uv_set: u32,
        edit: impl FnOnce(&mut serde_json::Value),
    ) -> (PathBuf, Result<Scene, SceneError>) {
        static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("tandoor-texture-{}-{count}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp folder");

        let text = std::fs::read_to_string(analytic_dir().join("analytic.gltf")).expect("gltf");
        let mut value: serde_json::Value = serde_json::from_str(&text).expect("json");
        value["images"] = serde_json::json!([{ "uri": "cloth.png" }]);
        value["textures"] = serde_json::json!([{ "source": 0 }]);
        edit(&mut value);

        std::fs::write(
            dir.join("analytic.bin"),
            std::fs::read(analytic_dir().join("analytic.bin")).expect("bin"),
        )
        .expect("write bin");
        std::fs::write(
            dir.join("cloth.png"),
            std::fs::read(demo_dir().join("textures/cloth.png")).expect("texture"),
        )
        .expect("write texture");
        std::fs::write(
            dir.join("scene.gltf"),
            serde_json::to_string(&value).expect("json"),
        )
        .expect("write gltf");

        let page = Page {
            name: "test".to_owned(),
            width: 32,
            height: 32,
            uv_set,
            sampled_sizes: Vec::new(),
            targets: vec!["floor".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
        };
        let result = Scene::load(dir.join("scene.gltf"), &page);
        (dir, result)
    }

    #[test]
    fn an_extension_texture_on_the_light_map_set_is_refused() {
        let (dir, result) = texture_scene(1, |value| {
            value["materials"][0]["extensions"] = serde_json::json!({
                "KHR_materials_pbrSpecularGlossiness": {
                    "diffuseTexture": { "index": 0, "texCoord": 1 }
                }
            });
        });
        let error = result.expect_err("the extension's diffuse texture reads set 1");
        match &error {
            SceneError::TextureUvSet {
                texture, uv_set, ..
            } => {
                assert_eq!(*uv_set, 1);
                assert!(
                    matches!(texture, TextureKind::Extension(name) if name.contains("diffuseTexture")),
                    "the message must name the extension slot: {texture}"
                );
            }
            other => panic!("expected a texture UV set conflict, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_texture_transform_override_is_audited() {
        let (dir, result) = texture_scene(1, |value| {
            value["materials"][0]["extensions"] = serde_json::json!({
                "KHR_materials_pbrSpecularGlossiness": {
                    "diffuseTexture": {
                        "index": 0,
                        "texCoord": 0,
                        "extensions": { "KHR_texture_transform": { "texCoord": 1 } }
                    }
                }
            });
        });
        let error = result.expect_err("the transform override points at set 1");
        assert!(matches!(error, SceneError::TextureUvSet { uv_set: 1, .. }));
        let _ = std::fs::remove_dir_all(&dir);

        let (dir, result) = texture_scene(1, |value| {
            value["materials"][0]["extensions"] = serde_json::json!({
                "KHR_materials_pbrSpecularGlossiness": {
                    "diffuseTexture": {
                        "index": 0,
                        "texCoord": 1,
                        "extensions": { "KHR_texture_transform": { "texCoord": 0 } }
                    }
                }
            });
        });
        result.expect("the transform override moves the read to set 0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_core_texture_transform_override_is_audited() {
        let (dir, result) = texture_scene(1, |value| {
            value["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] = serde_json::json!({
                "index": 0,
                "texCoord": 0,
                "extensions": { "KHR_texture_transform": { "texCoord": 1 } }
            });
        });
        let error = result.expect_err("the base colour transform points at set 1");
        assert!(matches!(error, SceneError::TextureUvSet { uv_set: 1, .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
