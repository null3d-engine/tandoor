//! The glTF scene, flattened into the triangles that the baker traces.
//!
//! glTF holds the geometry in a node hierarchy, with per-node transforms and
//! per-primitive materials. The tracer wants one triangle list per mesh, in
//! world space, with the light-map coordinates and the material beside it. This
//! module does that flattening once.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use glam::{Mat3, Mat4, Quat, Vec3};
use gltf::scene::Transform;
use serde_json::{Map, Value};
use thiserror::Error;

use crate::bake::Page;
use crate::gltf_check;
use crate::names;
use crate::parallel::{for_each_chunk_mut, worker_count};
use crate::texture::{
    MaterialTextureRef, TextureFilter, TextureImage, TextureTransform, UvDerivatives, WrapMode,
};

/// The most workers that decode scene images at once.
const IMAGE_DECODE_WORKERS: usize = 8;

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

/// How a material's base-colour alpha decides coverage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    /// The surface is fully opaque.
    Opaque,
    /// The surface is opaque where alpha reaches the cutoff and absent below
    /// it.
    Mask,
    /// The surface's diffuse response is weighted by its alpha.
    Blend,
}

impl AlphaMode {
    /// The glTF material's mode.
    pub fn from_gltf(mode: gltf::material::AlphaMode) -> Self {
        match mode {
            gltf::material::AlphaMode::Opaque => Self::Opaque,
            gltf::material::AlphaMode::Mask => Self::Mask,
            gltf::material::AlphaMode::Blend => Self::Blend,
        }
    }

    /// The code the kernel reads.
    pub fn code(self) -> u32 {
        match self {
            Self::Opaque => 0,
            Self::Mask => 1,
            Self::Blend => 2,
        }
    }
}

/// A material texture and the coordinate set it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialTexture {
    pub kind: TextureKind,
    pub uv_set: u32,
}

/// A material's Principled inputs, factors and sampled texture slots.
///
/// A texture slot multiplies its factor; a slot with no texture leaves the
/// factor in charge. The normal inputs stay geometric until a description
/// supplies a normal override; the bake's reference path detaches material
/// normal maps.
#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    pub base_color: [f32; 3],
    /// The base colour factor's alpha; the image's alpha multiplies it.
    pub base_color_alpha: f32,
    pub metallic: f32,
    pub roughness: f32,
    /// The glTF KHR_materials_specular factor. The neutral value is 1.0,
    /// which maps to Blender's Specular IOR Level 0.5; a zero value removes
    /// the dielectric specular closure.
    pub specular_factor: f32,
    /// The specular tint, KHR_materials_specular.specularColorFactor.
    pub specular_tint: [f32; 3],
    /// The dielectric index of refraction, which sets the Fresnel F0.
    pub ior: f32,
    pub emissive: [f32; 3],
    /// The emissive strength, from KHR_materials_emissive_strength.
    pub emission_strength: f32,
    pub alpha_mode: AlphaMode,
    /// The coverage cutoff for [`AlphaMode::Mask`].
    pub alpha_cutoff: f32,
    pub diffuse_roughness: f32,
    pub anisotropic: f32,
    /// The Blender Principled anisotropic rotation, in turns. glTF's radians
    /// are converted by the importer.
    pub anisotropic_rotation: f32,
    pub transmission_weight: f32,
    pub transmission_dispersion_scale: f32,
    pub transmission_dispersion_abbe: f32,
    pub thin_wall: bool,
    pub subsurface_weight: f32,
    pub subsurface_radius: [f32; 3],
    pub subsurface_scale: f32,
    pub subsurface_anisotropy: f32,
    pub subsurface_ior: f32,
    pub subsurface_method: crate::closure::SubsurfaceMethod,
    pub coat_weight: f32,
    pub coat_roughness: f32,
    pub coat_ior: f32,
    pub coat_tint: [f32; 3],
    pub sheen_weight: f32,
    pub sheen_roughness: f32,
    pub sheen_tint: [f32; 3],
    pub thin_film_thickness: f32,
    pub thin_film_ior: f32,
    /// An optional description-supplied shading normal override.
    pub normal: Option<[f32; 3]>,
    /// An optional description-supplied coat normal override.
    pub coat_normal: Option<[f32; 3]>,
    pub base_color_texture: Option<MaterialTextureRef>,
    pub metallic_roughness_texture: Option<MaterialTextureRef>,
    pub emissive_texture: Option<MaterialTextureRef>,
    pub specular_texture: Option<MaterialTextureRef>,
    pub specular_color_texture: Option<MaterialTextureRef>,
    pub transmission_texture: Option<MaterialTextureRef>,
    pub coat_weight_texture: Option<MaterialTextureRef>,
    pub coat_roughness_texture: Option<MaterialTextureRef>,
    pub sheen_color_texture: Option<MaterialTextureRef>,
    pub sheen_roughness_texture: Option<MaterialTextureRef>,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            name: String::new(),
            base_color: [1.0; 3],
            base_color_alpha: 1.0,
            metallic: 1.0,
            roughness: 1.0,
            specular_factor: 1.0,
            specular_tint: [1.0; 3],
            ior: 1.5,
            emissive: [0.0; 3],
            emission_strength: 1.0,
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            diffuse_roughness: 0.0,
            anisotropic: 0.0,
            anisotropic_rotation: 0.0,
            transmission_weight: 0.0,
            transmission_dispersion_scale: 0.0,
            transmission_dispersion_abbe: 20.0,
            thin_wall: false,
            subsurface_weight: 0.0,
            subsurface_radius: [1.0, 0.2, 0.1],
            subsurface_scale: 0.005,
            subsurface_anisotropy: 0.0,
            subsurface_ior: 1.4,
            subsurface_method: crate::closure::SubsurfaceMethod::RandomWalk,
            coat_weight: 0.0,
            coat_roughness: 0.03,
            coat_ior: 1.5,
            coat_tint: [1.0; 3],
            sheen_weight: 0.0,
            sheen_roughness: 0.5,
            sheen_tint: [1.0; 3],
            thin_film_thickness: 0.0,
            thin_film_ior: 1.33,
            normal: None,
            coat_normal: None,
            base_color_texture: None,
            metallic_roughness_texture: None,
            emissive_texture: None,
            specular_texture: None,
            specular_color_texture: None,
            transmission_texture: None,
            coat_weight_texture: None,
            coat_roughness_texture: None,
            sheen_color_texture: None,
            sheen_roughness_texture: None,
        }
    }
}

impl Material {
    /// Every sampled texture slot this material reads, with its kind.
    pub fn sampled_textures(&self) -> Vec<(TextureKind, MaterialTextureRef)> {
        let mut slots = Vec::new();
        let mut push = |kind: TextureKind, texture: Option<MaterialTextureRef>| {
            if let Some(texture) = texture {
                slots.push((kind, texture));
            }
        };
        push(TextureKind::BaseColor, self.base_color_texture);
        push(
            TextureKind::MetallicRoughness,
            self.metallic_roughness_texture,
        );
        push(TextureKind::Emissive, self.emissive_texture);
        push(
            TextureKind::Extension("KHR_materials_specular.specularTexture".to_owned()),
            self.specular_texture,
        );
        push(
            TextureKind::Extension("KHR_materials_specular.specularColorTexture".to_owned()),
            self.specular_color_texture,
        );
        push(
            TextureKind::Extension("KHR_materials_transmission.transmissionTexture".to_owned()),
            self.transmission_texture,
        );
        push(
            TextureKind::Extension("KHR_materials_clearcoat.clearcoatTexture".to_owned()),
            self.coat_weight_texture,
        );
        push(
            TextureKind::Extension("KHR_materials_clearcoat.clearcoatRoughnessTexture".to_owned()),
            self.coat_roughness_texture,
        );
        push(
            TextureKind::Extension("KHR_materials_sheen.sheenColorTexture".to_owned()),
            self.sheen_color_texture,
        );
        push(
            TextureKind::Extension("KHR_materials_sheen.sheenRoughnessTexture".to_owned()),
            self.sheen_roughness_texture,
        );
        slots
    }

    /// True when the bake samples an image for this material.
    pub fn has_sampled_texture(&self) -> bool {
        !self.sampled_textures().is_empty()
    }

    /// The surface's alpha at a point.
    ///
    /// An opaque material is always one and reads no image. A mask is one at or
    /// above the cutoff and zero below it. A blend keeps the factor times the
    /// image alpha, so a partly transparent surface carries a proportional
    /// share of the diffuse lobe.
    pub fn alpha_at(&self, uv: [f32; 2], images: &[TextureImage]) -> f32 {
        self.alpha_at_with(uv, images, &UvDerivatives::ZERO)
    }

    /// The surface's alpha at a point with UV derivatives for mip selection.
    pub fn alpha_at_with(
        &self,
        uv: [f32; 2],
        images: &[TextureImage],
        derivatives: &UvDerivatives,
    ) -> f32 {
        if self.alpha_mode == AlphaMode::Opaque {
            return 1.0;
        }
        let mut alpha = self.base_color_alpha;
        if let Some(texture) = self.base_color_texture {
            alpha *= images[texture.image as usize].sample_alpha_filtered(
                uv,
                texture.wrap,
                &texture.transform,
                derivatives,
                texture.filter,
                0.0,
            );
        }
        if self.alpha_mode == AlphaMode::Mask {
            if alpha >= self.alpha_cutoff { 1.0 } else { 0.0 }
        } else {
            alpha.clamp(0.0, 1.0)
        }
    }

    /// Sample the material's Principled inputs at a texture coordinate.
    pub fn principled_at(
        &self,
        uv: [f32; 2],
        images: &[TextureImage],
    ) -> crate::closure::PrincipledMaterial {
        self.principled_at_with(uv, images, &UvDerivatives::ZERO)
    }

    /// Sample the material's Principled inputs at a texture coordinate with UV
    /// derivatives for mip selection.
    ///
    /// Each slot uses its own resolved filter mode, so the sampled values
    /// match the GPU's surface shading.
    pub fn principled_at_with(
        &self,
        uv: [f32; 2],
        images: &[TextureImage],
        derivatives: &UvDerivatives,
    ) -> crate::closure::PrincipledMaterial {
        use crate::closure::{PrincipledMaterial, SubsurfaceMethod};
        let sample_base_filtered = |texture: MaterialTextureRef| {
            images[texture.image as usize].sample_base_filtered(
                uv,
                texture.wrap,
                &texture.transform,
                derivatives,
                texture.filter,
                0.0,
            )
        };
        let sample_linear_filtered = |texture: MaterialTextureRef| {
            images[texture.image as usize].sample_linear_filtered(
                uv,
                texture.wrap,
                &texture.transform,
                derivatives,
                texture.filter,
                0.0,
            )
        };
        let sample_channel_filtered = |texture: MaterialTextureRef, channel: usize| {
            images[texture.image as usize].sample_encoded_filtered(
                uv,
                texture.wrap,
                &texture.transform,
                derivatives,
                texture.filter,
                0.0,
            )[channel]
        };
        let mut base_color = self.base_color;
        if let Some(texture) = self.base_color_texture {
            let sample = sample_base_filtered(texture);
            base_color = std::array::from_fn(|channel| base_color[channel] * sample[channel]);
        }
        let mut metallic = self.metallic;
        let mut roughness = self.roughness;
        if let Some(texture) = self.metallic_roughness_texture {
            let sample = sample_linear_filtered(texture);
            roughness *= sample[0];
            metallic *= sample[1];
        }
        let alpha = self.alpha_at_with(uv, images, derivatives);
        let mut specular_factor = self.specular_factor;
        if let Some(texture) = self.specular_texture {
            specular_factor *= sample_channel_filtered(texture, 3);
        }
        let mut specular_tint = self.specular_tint;
        if let Some(texture) = self.specular_color_texture {
            let sample = sample_base_filtered(texture);
            specular_tint = std::array::from_fn(|channel| specular_tint[channel] * sample[channel]);
        }
        let mut emissive = self.emissive;
        if let Some(texture) = self.emissive_texture {
            let sample = sample_base_filtered(texture);
            emissive = std::array::from_fn(|channel| emissive[channel] * sample[channel]);
        }
        let mut transmission_weight = self.transmission_weight;
        if let Some(texture) = self.transmission_texture {
            transmission_weight *= sample_channel_filtered(texture, 0);
        }
        let mut coat_weight = self.coat_weight;
        if let Some(texture) = self.coat_weight_texture {
            coat_weight *= sample_channel_filtered(texture, 0);
        }
        let mut coat_roughness = self.coat_roughness;
        if let Some(texture) = self.coat_roughness_texture {
            coat_roughness *= sample_channel_filtered(texture, 1);
        }
        let mut sheen_tint = self.sheen_tint;
        if let Some(texture) = self.sheen_color_texture {
            let sample = sample_base_filtered(texture);
            sheen_tint = std::array::from_fn(|channel| sheen_tint[channel] * sample[channel]);
        }
        let mut sheen_roughness = self.sheen_roughness;
        if let Some(texture) = self.sheen_roughness_texture {
            sheen_roughness *= sample_channel_filtered(texture, 3);
        }
        PrincipledMaterial {
            base_color,
            alpha,
            metallic,
            roughness,
            ior: self.ior,
            specular_factor,
            specular_tint,
            diffuse_roughness: self.diffuse_roughness,
            anisotropic: self.anisotropic,
            anisotropic_rotation: self.anisotropic_rotation,
            transmission_weight,
            dispersion_scale: self.transmission_dispersion_scale,
            dispersion_abbe: self.transmission_dispersion_abbe,
            thin_wall: self.thin_wall,
            subsurface_weight: self.subsurface_weight,
            subsurface_radius: self.subsurface_radius,
            subsurface_scale: self.subsurface_scale,
            subsurface_anisotropy: self.subsurface_anisotropy,
            subsurface_ior: self.subsurface_ior,
            subsurface_method: match self.subsurface_method {
                SubsurfaceMethod::Burley => SubsurfaceMethod::Burley,
                SubsurfaceMethod::RandomWalk => SubsurfaceMethod::RandomWalk,
                SubsurfaceMethod::RandomWalkLegacy => SubsurfaceMethod::RandomWalkLegacy,
                SubsurfaceMethod::RandomWalkSkin => SubsurfaceMethod::RandomWalkSkin,
            },
            coat_weight,
            coat_roughness,
            coat_ior: self.coat_ior,
            coat_tint: self.coat_tint,
            sheen_weight: self.sheen_weight,
            sheen_roughness,
            sheen_tint,
            thin_film_thickness: self.thin_film_thickness,
            thin_film_ior: self.thin_film_ior,
            emission_color: emissive,
            emission_strength: self.emission_strength,
        }
    }
}

/// One mesh's triangles, in world space.
#[derive(Debug, Clone)]
pub struct Mesh {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub light_uvs: Vec<[f32; 2]>,
    /// The texture coordinate set that material images read, when the material
    /// samples one. Empty for a factors-only material.
    pub material_uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub material: usize,
    pub target: bool,
    pub blocker: bool,
    pub casts_shadow: bool,
    /// The glTF node instance that owns this primitive. Primitives of one node
    /// share a group and are one engine mesh; two nodes that reference one glTF
    /// mesh are separate instances. The chart margin does not separate
    /// primitives of one group.
    pub group: u32,
}

/// The flattened scene.
#[derive(Debug, Clone)]
pub struct Scene {
    pub meshes: Vec<Mesh>,
    pub materials: Vec<Material>,
    /// The images that the sampled material slots read.
    pub images: Vec<TextureImage>,
    pub triangle_count: u64,
}

/// A scene that the baker cannot read.
#[derive(Debug, Error)]
pub enum SceneError {
    #[error("could not read {path}: {source}")]
    Gltf { path: String, source: gltf::Error },
    #[error("could not read {resource} of {path}: {source}")]
    Resource {
        path: String,
        /// The buffer or image, with its file when it has one.
        resource: String,
        source: gltf::Error,
    },
    #[error("could not read {resource} of {path}: {fault}")]
    ResourceAddress {
        path: String,
        resource: String,
        fault: &'static str,
    },
    #[error("the glTF has no scene")]
    NoScene,
    #[error("the glTF's nodes are not a tree: {fault}")]
    Hierarchy { fault: String, node: String },
    #[error("node {node} cannot be read: primitive {primitive} of mesh {mesh} is broken: {fault}")]
    MeshData {
        node: String,
        mesh: String,
        primitive: usize,
        fault: String,
    },
    #[error("mesh {mesh} has no positions")]
    NoPositions { mesh: String },
    #[error("target {name} is not a node in the glTF")]
    MissingTarget { name: String },
    #[error("{}", join_problems(names))]
    UnknownNames { names: Vec<UnknownName> },
    #[error("target {name} has no TEXCOORD_{uv_set} light-map coordinates")]
    MissingLightUv { name: String, uv_set: u32 },
    #[error("the glTF has no material for primitive {mesh}")]
    NoMaterial { mesh: String },
    #[error(
        "material {material} ({name}) reads texture coordinate set {uv_set} in its {texture} texture, which the light map of {} uses",
        names::list(nodes)
    )]
    TextureUvSet {
        material: u32,
        name: String,
        texture: TextureKind,
        uv_set: u32,
        /// The target nodes that use the material.
        nodes: Vec<String>,
    },
    #[error(
        "material {material} ({name}) reads texture coordinate set {uv_set} in its {texture} texture; the bake samples material textures at set 0"
    )]
    UnsupportedTextureUvSet {
        material: u32,
        name: String,
        texture: TextureKind,
        uv_set: u32,
    },
    #[error("mesh {mesh} reads texture set 0 through material {name}, but it has no TEXCOORD_0")]
    MissingMaterialUv {
        mesh: String,
        /// The node that holds the mesh.
        node: String,
        name: String,
    },
    #[error("image {name} has a zero dimension: {width} by {height}")]
    ZeroSizeImage {
        name: String,
        width: u32,
        height: u32,
    },
    #[error("image {name} has {pixels} bytes, but its {width} by {height} size needs {expected}")]
    TextureSize {
        name: String,
        width: u32,
        height: u32,
        pixels: usize,
        expected: usize,
    },
    #[error("material {name} reads image {image}, which the glTF did not decode")]
    MissingImage { name: String, image: usize },
    #[error("texture {name} has no image source; the bake samples core glTF textures only")]
    TextureWithoutSource { name: String },
    #[error("material override {name} does not name a material in the glTF")]
    UnknownMaterialOverride { name: String },
    #[error("texture index {index} in material {name} is not in the glTF")]
    MissingTexture { name: String, index: usize },
}

/// What a bake description uses a name for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameRole {
    Target,
    Blocker,
    NoShadowCast,
    Material,
}

impl NameRole {
    /// The description's own words for the entry that holds the name.
    fn label(self) -> &'static str {
        match self {
            Self::Target => "target",
            Self::Blocker => "blocker",
            Self::NoShadowCast => "noShadowCast entry",
            Self::Material => "material override",
        }
    }

    /// The role whose list this role's names belong to. A page's targets and
    /// blockers are one list: a node is one or the other.
    fn list(self) -> Self {
        match self {
            Self::Blocker => Self::Target,
            other => other,
        }
    }
}

fn as_strs(names: &[String]) -> Vec<&str> {
    names.iter().map(String::as_str).collect()
}

/// A name in a bake description that the glTF does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownName {
    pub role: NameRole,
    pub name: String,
    /// The page that uses the name. A material override belongs to no page.
    pub page: Option<String>,
    /// The closest name in the glTF, when the unknown one looks like a typo.
    pub nearest: Option<String>,
}

impl std::fmt::Display for UnknownName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} {}", self.role.label(), self.name)?;
        if let Some(page) = &self.page {
            write!(formatter, " of page {page}")?;
        }
        write!(
            formatter,
            " is not a {} in the glTF",
            if self.role == NameRole::Material {
                "material"
            } else {
                "mesh node"
            }
        )
    }
}

fn join_problems(names: &[UnknownName]) -> String {
    names
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

/// A parsed glTF file and its buffers, before any page flattens it.
///
/// One source serves every page of a description, so the file is read once.
pub struct SceneSource {
    path: PathBuf,
    pub(crate) document: gltf::Document,
    pub(crate) buffers: Vec<gltf::buffer::Data>,
}

impl SceneSource {
    /// Parse a glTF or GLB file and read its buffers.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, SceneError> {
        let path = path.as_ref();
        let gltf::Gltf { document, blob } = gltf_check::open(path)?;
        let buffers = read_buffers(path, &document, blob)?;
        if document.scenes().next().is_none() {
            return Err(SceneError::NoScene);
        }
        gltf_check::check_hierarchy(&document)?;
        let source = Self {
            path: path.to_path_buf(),
            document,
            buffers,
        };
        let mut checked = HashSet::new();
        for (node, _) in source.placements() {
            if let Some(mesh) = node.mesh()
                && checked.insert(mesh.index())
            {
                gltf_check::check_mesh(&node_name(&node), &mesh, &source.buffers)?;
            }
        }
        Ok(source)
    }

    /// Each node of the default scene with its world matrix, in file order.
    ///
    /// A glTF can hold nodes that no scene, or only another scene, places.
    /// They have no position in the baked world and are left out.
    pub(crate) fn placements(&self) -> impl Iterator<Item = (gltf::Node<'_>, Mat4)> {
        let mut world: HashMap<usize, Mat4> = HashMap::new();
        let scene = self
            .document
            .default_scene()
            .or_else(|| self.document.scenes().next());
        let mut waiting: Vec<(gltf::Node<'_>, Mat4)> = scene
            .iter()
            .flat_map(|scene| scene.nodes())
            .map(|node| (node, Mat4::IDENTITY))
            .collect();
        // A list in place of recursion: a deep hierarchy must not exhaust the
        // stack. The last node goes first, so the order is reversed.
        waiting.reverse();
        while let Some((node, parent)) = waiting.pop() {
            let matrix = parent * local_matrix(node.transform());
            world.insert(node.index(), matrix);
            waiting.extend(node.children().map(|child| (child, matrix)));
        }
        self.document
            .nodes()
            .filter_map(move |node| world.get(&node.index()).map(|matrix| (node, *matrix)))
    }

    /// Refuse the names that a description uses and the glTF does not hold.
    ///
    /// Every unknown name of the given pages and of the material overrides is
    /// in one error, so one run reports every typo.
    pub fn check_names(
        &self,
        pages: &[Page],
        material_overrides: &BTreeMap<String, crate::bake::MaterialOverride>,
    ) -> Result<(), SceneError> {
        let nodes: Vec<String> = self
            .placements()
            .filter(|(node, _)| node.mesh().is_some())
            .map(|(node, _)| node_name(&node))
            .collect();
        let materials: Vec<&str> = self
            .document
            .materials()
            .map(|material| material_name(&material))
            .collect();
        // A name that the list already holds is not the one that was meant.
        let unknown = |role, name: &str, page: Option<&Page>, known: &[&str], listed: &[&str]| {
            (!known.contains(&name)).then(|| UnknownName {
                role,
                name: name.to_owned(),
                page: page.map(|page| page.name.clone()),
                nearest: names::nearest(
                    name,
                    known
                        .iter()
                        .copied()
                        .filter(|known| !listed.contains(known)),
                )
                .map(str::to_owned),
            })
        };
        let nodes: Vec<&str> = nodes.iter().map(String::as_str).collect();
        let mut problems = Vec::new();
        for page in pages {
            // A node is a target or a blocker, so the two lists share names.
            let placed = [as_strs(&page.targets), as_strs(&page.blockers)].concat();
            let shadowless = as_strs(&page.no_shadow_cast);
            for (role, listed, taken) in [
                (NameRole::Target, &page.targets, &placed),
                (NameRole::Blocker, &page.blockers, &placed),
                (NameRole::NoShadowCast, &page.no_shadow_cast, &shadowless),
            ] {
                problems.extend(
                    listed
                        .iter()
                        .filter_map(|name| unknown(role, name, Some(page), &nodes, taken)),
                );
            }
        }
        let overridden: Vec<&str> = material_overrides.keys().map(String::as_str).collect();
        problems.extend(
            overridden.iter().filter_map(|name| {
                unknown(NameRole::Material, name, None, &materials, &overridden)
            }),
        );
        // Two unknown names cannot both stand for one node of a page.
        let contested: Vec<bool> = problems
            .iter()
            .map(|problem| {
                problem.nearest.is_some()
                    && problems
                        .iter()
                        .filter(|other| {
                            other.nearest == problem.nearest
                                && other.page == problem.page
                                && other.role.list() == problem.role.list()
                        })
                        .count()
                        > 1
            })
            .collect();
        for (problem, contested) in problems.iter_mut().zip(contested) {
            if contested {
                problem.nearest = None;
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(SceneError::UnknownNames { names: problems })
        }
    }
}

/// The name a description uses for a glTF node.
pub(crate) fn node_name(node: &gltf::Node<'_>) -> String {
    node.name()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("mesh-{}", node.index()))
}

/// The name a description uses for a glTF material.
fn material_name<'a>(material: &gltf::Material<'a>) -> &'a str {
    material.name().unwrap_or("material")
}

impl Scene {
    /// True when a surface of the scene emits light: its material's emissive
    /// colour factor and strength are both nonzero. An emissive texture
    /// multiplies the factor, so a zero factor stays dark.
    pub fn emits_light(&self) -> bool {
        self.meshes.iter().any(|mesh| {
            self.materials.get(mesh.material).is_some_and(|material| {
                material.emission_strength != 0.0
                    && material.emissive.iter().any(|channel| *channel != 0.0)
            })
        })
    }

    /// Read a glTF, flatten its nodes, and check it against one page.
    ///
    /// Only the selected page's targets, blockers and no-shadow names mark the
    /// flattened meshes, and the page's texture coordinate set supplies the
    /// light-map coordinates.
    pub fn load(path: impl AsRef<Path>, page: &Page) -> Result<Self, SceneError> {
        Self::load_with_materials(path, page, &BTreeMap::new())
    }

    /// Read a glTF and apply optional per-material Principled input overrides.
    pub fn load_with_materials(
        path: impl AsRef<Path>,
        page: &Page,
        material_overrides: &BTreeMap<String, crate::bake::MaterialOverride>,
    ) -> Result<Self, SceneError> {
        Self::from_source(&SceneSource::open(path)?, page, material_overrides)
    }

    /// Flatten a parsed glTF for one page and apply the material overrides.
    pub fn from_source(
        source: &SceneSource,
        page: &Page,
        material_overrides: &BTreeMap<String, crate::bake::MaterialOverride>,
    ) -> Result<Self, SceneError> {
        let workers = worker_count().min(IMAGE_DECODE_WORKERS);
        Self::from_source_workers(source, page, material_overrides, workers)
    }

    /// Flatten a parsed glTF, decoding referenced images with the given pool
    /// size.
    fn from_source_workers(
        source: &SceneSource,
        page: &Page,
        material_overrides: &BTreeMap<String, crate::bake::MaterialOverride>,
        workers: usize,
    ) -> Result<Self, SceneError> {
        let SceneSource {
            path,
            document,
            buffers,
        } = source;
        let base = gltf_base(path);

        // Only the images that a sampled slot reads are decoded into the scene.
        // Normal and occlusion images stay out: the bake keeps geometric
        // normals and never samples an occlusion slot, so they would cost
        // memory and nothing else.
        let referenced = referenced_image_indices(document, page.filter)?;
        let mut image_data =
            decode_referenced_images(path, base, document, buffers, &referenced, workers);
        let mut images = Vec::new();
        let mut image_layers: HashMap<usize, u32> = HashMap::new();
        let mut materials = Vec::with_capacity(document.materials().len());
        for material in document.materials() {
            let pbr = material.pbr_metallic_roughness();
            let extensions = material.extensions();
            let extension_obj = |key: &str| -> Option<&Map<String, Value>> {
                extensions
                    .and_then(|extensions| extensions.get(key))
                    .and_then(Value::as_object)
            };
            let field_f32 =
                |value: Option<&Map<String, Value>>, field: &str, default: f32| -> f32 {
                    value
                        .and_then(|value| value.get(field))
                        .and_then(Value::as_f64)
                        .map_or(default, |value| value as f32)
                };
            let field_vec3 =
                |value: Option<&Map<String, Value>>, field: &str, default: [f32; 3]| -> [f32; 3] {
                    value
                        .and_then(|value| value.get(field))
                        .and_then(Value::as_array)
                        .and_then(|array| {
                            if array.len() == 3 {
                                Some([
                                    array[0].as_f64()? as f32,
                                    array[1].as_f64()? as f32,
                                    array[2].as_f64()? as f32,
                                ])
                            } else {
                                None
                            }
                        })
                        .unwrap_or(default)
                };
            let material_name = material_name(&material);

            let specular_ext = extension_obj("KHR_materials_specular");
            let specular_factor = field_f32(specular_ext, "specularFactor", 1.0);
            let specular_tint = field_vec3(specular_ext, "specularColorFactor", [1.0; 3]);
            let ior = field_f32(extension_obj("KHR_materials_ior"), "ior", 1.5);
            let clearcoat_ext = extension_obj("KHR_materials_clearcoat");
            let coat_roughness_texture_present = clearcoat_ext
                .and_then(|value| value.get("clearcoatRoughnessTexture"))
                .is_some();
            let coat_weight = field_f32(clearcoat_ext, "clearcoatFactor", 0.0);
            let coat_roughness = if clearcoat_ext.is_some() {
                field_f32(
                    clearcoat_ext,
                    "clearcoatRoughnessFactor",
                    if coat_roughness_texture_present {
                        0.0
                    } else {
                        0.03
                    },
                )
            } else {
                0.03
            };
            let sheen_ext = extension_obj("KHR_materials_sheen");
            let (sheen_weight, sheen_tint, sheen_roughness) = if sheen_ext.is_some() {
                (
                    1.0,
                    field_vec3(sheen_ext, "sheenColorFactor", [0.0; 3]),
                    field_f32(sheen_ext, "sheenRoughnessFactor", 0.0),
                )
            } else {
                (0.0, [1.0; 3], 0.5)
            };
            let transmission_ext = extension_obj("KHR_materials_transmission");
            let transmission_weight = field_f32(transmission_ext, "transmissionFactor", 0.0);
            let dispersion_ext = extension_obj("KHR_materials_dispersion");
            let transmission_dispersion_scale =
                field_f32(dispersion_ext, "dispersion", 0.0).clamp(0.0, 1.0);
            let anisotropy_ext = extension_obj("KHR_materials_anisotropy");
            let anisotropic = field_f32(anisotropy_ext, "anisotropyStrength", 0.0);
            let anisotropic_rotation =
                field_f32(anisotropy_ext, "anisotropyRotation", 0.0) / (2.0 * std::f32::consts::PI);
            let iridescence_ext = extension_obj("KHR_materials_iridescence");
            let (thin_film_thickness, thin_film_ior) = if let Some(ext) = iridescence_ext {
                let factor = field_f32(Some(ext), "iridescenceFactor", 0.0);
                let thickness = field_f32(Some(ext), "iridescenceThicknessMaximum", 400.0);
                (
                    if factor > 1e-5 { thickness } else { 0.0 },
                    field_f32(Some(ext), "iridescenceIor", 1.3),
                )
            } else {
                (0.0, 1.33)
            };
            let emission_strength = field_f32(
                extension_obj("KHR_materials_emissive_strength"),
                "emissiveStrength",
                1.0,
            );
            let mut resolved_textures =
                resolve_material_textures(&material, document, material_name, page.filter)?;
            materials.push(Material {
                name: material_name.to_owned(),
                base_color: pbr.base_color_factor()[..3]
                    .try_into()
                    .expect("three channels"),
                base_color_alpha: pbr.base_color_factor()[3],
                metallic: pbr.metallic_factor(),
                roughness: pbr.roughness_factor(),
                specular_factor,
                specular_tint,
                ior,
                emissive: material.emissive_factor(),
                emission_strength,
                alpha_mode: AlphaMode::from_gltf(material.alpha_mode()),
                alpha_cutoff: material.alpha_cutoff().unwrap_or(0.5),
                diffuse_roughness: 0.0,
                anisotropic,
                anisotropic_rotation,
                transmission_weight,
                transmission_dispersion_scale,
                transmission_dispersion_abbe: 20.0,
                thin_wall: false,
                subsurface_weight: 0.0,
                subsurface_radius: [1.0, 0.2, 0.1],
                subsurface_scale: 0.005,
                subsurface_anisotropy: 0.0,
                subsurface_ior: 1.4,
                subsurface_method: crate::closure::SubsurfaceMethod::RandomWalk,
                coat_weight,
                coat_roughness,
                coat_ior: 1.5,
                coat_tint: [1.0; 3],
                sheen_weight,
                sheen_roughness,
                sheen_tint,
                thin_film_thickness,
                thin_film_ior,
                normal: None,
                coat_normal: None,
                base_color_texture: texture_ref_slot(
                    resolved_textures.base_color.take(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
                metallic_roughness_texture: texture_ref_slot(
                    resolved_textures.metallic_roughness.take(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
                emissive_texture: texture_ref_slot(
                    resolved_textures.emissive.take(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
                specular_texture: texture_ref_slot(
                    resolved_textures.specular.take(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
                specular_color_texture: texture_ref_slot(
                    resolved_textures.specular_color.take(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
                transmission_texture: texture_ref_slot(
                    resolved_textures.transmission.take(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
                coat_weight_texture: texture_ref_slot(
                    resolved_textures.coat_weight.take(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
                coat_roughness_texture: texture_ref_slot(
                    resolved_textures.coat_roughness.take(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
                sheen_color_texture: texture_ref_slot(
                    resolved_textures.sheen_color.take(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
                sheen_roughness_texture: texture_ref_slot(
                    resolved_textures.sheen_roughness.take(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
            });
        }
        for (name, material_override) in material_overrides {
            let mut found = false;
            // Two materials can share a name; the description means both.
            for material in materials
                .iter_mut()
                .filter(|material| &material.name == name)
            {
                apply_material_override(material, material_override);
                found = true;
            }
            if !found {
                return Err(SceneError::UnknownMaterialOverride { name: name.clone() });
            }
        }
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

        let mut meshes = Vec::new();
        let mut triangle_count = 0_u64;
        let mut found_targets = HashSet::new();
        let mut target_materials: BTreeMap<usize, Vec<String>> = BTreeMap::new();

        for (node, matrix) in source.placements() {
            let Some(mesh) = node.mesh() else {
                continue;
            };
            let name = node_name(&node);
            let is_target = targets.contains(name.as_str());
            let is_blocker = blockers.contains(name.as_str());
            if is_target {
                found_targets.insert(name.clone());
            }
            let casts_shadow = !no_shadow.contains(name.as_str());

            // A primitive without a surface is left out and takes no number.
            let mut surfaces = 0;
            for primitive in mesh.primitives() {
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
                let Some(indices) = triangle_list(primitive.mode(), indices) else {
                    continue;
                };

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

                let material_uvs: Vec<[f32; 2]> = if materials[material].has_sampled_texture() {
                    reader
                        .read_tex_coords(0)
                        .map(|values| values.into_f32().collect())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };

                if is_target {
                    let nodes = target_materials.entry(material).or_default();
                    if nodes.last() != Some(&name) {
                        nodes.push(name.clone());
                    }
                }

                let mesh_name = if surfaces == 0 {
                    name.clone()
                } else {
                    format!("{name}-{surfaces}")
                };
                surfaces += 1;
                triangle_count += (indices.len() / 3) as u64;
                meshes.push(Mesh {
                    name: mesh_name,
                    positions,
                    normals,
                    light_uvs,
                    material_uvs,
                    indices,
                    material,
                    target: is_target,
                    blocker: is_blocker,
                    casts_shadow,
                    group: node.index() as u32,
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

        for (material, nodes) in target_materials {
            for texture in &material_textures[material] {
                if texture.uv_set == page.uv_set {
                    return Err(SceneError::TextureUvSet {
                        material: material as u32,
                        name: materials[material].name.clone(),
                        texture: texture.kind.clone(),
                        uv_set: texture.uv_set,
                        nodes,
                    });
                }
            }
        }

        // Every traced surface may be sampled at an indirect hit, so every
        // material texture must read set 0 and every such mesh must carry it.
        for mesh in &meshes {
            let material = &materials[mesh.material];
            for (kind, texture) in material.sampled_textures() {
                if texture.uv_set != 0 {
                    return Err(SceneError::UnsupportedTextureUvSet {
                        material: mesh.material as u32,
                        name: material.name.clone(),
                        texture: kind,
                        uv_set: texture.uv_set,
                    });
                }
                if mesh.material_uvs.is_empty() {
                    return Err(SceneError::MissingMaterialUv {
                        mesh: mesh.name.clone(),
                        node: owner_name(&meshes, mesh.group).to_owned(),
                        name: material.name.clone(),
                    });
                }
            }
        }

        Ok(Self {
            meshes,
            materials,
            images,
            triangle_count,
        })
    }

    /// The name of the glTF node that owns a mesh.
    ///
    /// A mesh's own name differs from it for each surface of a node after the
    /// first.
    pub fn node_name(&self, mesh: &Mesh) -> &str {
        owner_name(&self.meshes, mesh.group)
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

/// The name of a node, which its first mesh carries.
fn owner_name(meshes: &[Mesh], group: u32) -> &str {
    meshes
        .iter()
        .find(|mesh| mesh.group == group)
        .map_or("", |mesh| &mesh.name)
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

/// The primitive's triangles as one list, or None for points and lines, which
/// have no surface.
fn triangle_list(mode: gltf::mesh::Mode, indices: Vec<u32>) -> Option<Vec<u32>> {
    use gltf::mesh::Mode;
    Some(match mode {
        Mode::Triangles => indices,
        // Every second triangle of a strip has the opposite winding.
        Mode::TriangleStrip => indices
            .windows(3)
            .enumerate()
            .flat_map(|(index, corner)| {
                if index % 2 == 0 {
                    [corner[0], corner[1], corner[2]]
                } else {
                    [corner[0], corner[2], corner[1]]
                }
            })
            .collect(),
        Mode::TriangleFan => indices
            .get(1..)
            .unwrap_or_default()
            .windows(2)
            .flat_map(|edge| [edge[0], edge[1], indices[0]])
            .collect(),
        Mode::Points | Mode::Lines | Mode::LineLoop | Mode::LineStrip => return None,
    })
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

/// The base path a glTF image source resolves against.
fn gltf_base(path: &Path) -> &Path {
    path.parent().unwrap_or_else(|| Path::new("./"))
}

/// Read each buffer of a glTF, and name the one that cannot be read.
fn read_buffers(
    path: &Path,
    document: &gltf::Document,
    mut blob: Option<Vec<u8>>,
) -> Result<Vec<gltf::buffer::Data>, SceneError> {
    document
        .buffers()
        .map(|buffer| {
            let uri = match buffer.source() {
                gltf::buffer::Source::Uri(uri) => Some(uri),
                gltf::buffer::Source::Bin => None,
            };
            let resource = resource("buffer", buffer.index(), uri);
            check_uri(path, &resource, uri)?;
            gltf::buffer::Data::from_source_and_blob(
                buffer.source(),
                Some(gltf_base(path)),
                &mut blob,
            )
            .and_then(|data| {
                if data.len() < buffer.length() {
                    return Err(gltf::Error::BufferLength {
                        buffer: buffer.index(),
                        expected: buffer.length(),
                        actual: data.len(),
                    });
                }
                Ok(data)
            })
            .map_err(|source| SceneError::Resource {
                path: path.display().to_string(),
                resource,
                source,
            })
        })
        .collect()
}

/// A buffer or an image in words, with its file unless the glTF embeds it.
pub(crate) fn resource(kind: &str, index: usize, uri: Option<&str>) -> String {
    match uri.filter(|uri| !uri.starts_with("data:")) {
        Some(uri) => format!("{kind} {index} ({uri})"),
        None => format!("{kind} {index}"),
    }
}

/// Refuse an address whose percent escapes are not UTF-8 text, which the glTF
/// reader takes for granted.
fn check_uri(path: &Path, resource: &str, uri: Option<&str>) -> Result<(), SceneError> {
    let Some(uri) = uri.filter(|uri| uri.contains('%') && !uri.contains(':')) else {
        return Ok(());
    };
    let mut bytes = Vec::with_capacity(uri.len());
    let mut rest = uri.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let escaped = after
            .get(..2)
            .filter(|_| byte == b'%')
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        bytes.push(escaped.unwrap_or(byte));
        rest = if escaped.is_some() {
            &after[2..]
        } else {
            after
        };
    }
    match std::str::from_utf8(&bytes) {
        Ok(_) => Ok(()),
        Err(_) => Err(SceneError::ResourceAddress {
            path: path.display().to_string(),
            resource: resource.to_owned(),
            fault: "the percent escapes of its address are not UTF-8 text",
        }),
    }
}

/// The glTF image indices that sampled material slots read, in first-reference
/// order without repeats.
fn referenced_image_indices(
    document: &gltf::Document,
    page_filter: TextureFilter,
) -> Result<Vec<usize>, SceneError> {
    let mut seen = HashSet::new();
    let mut indices = Vec::new();
    for material in document.materials() {
        let material_name = material_name(&material);
        let slots = resolve_material_textures(&material, document, material_name, page_filter)?;
        for texture in slots.slots().into_iter().flatten() {
            let index = texture.image.index();
            if seen.insert(index) {
                indices.push(index);
            }
        }
    }
    Ok(indices)
}

/// Decode the referenced images on a bounded pool, indexed by glTF image
/// number. The RGBA conversion runs on the worker that decoded the image.
fn decode_referenced_images(
    path: &Path,
    base: &Path,
    document: &gltf::Document,
    buffers: &[gltf::buffer::Data],
    referenced: &[usize],
    workers: usize,
) -> Vec<Option<Result<TextureImage, SceneError>>> {
    let images: Vec<gltf::Image<'_>> = document.images().collect();
    let mut decoded: Vec<Option<Result<TextureImage, SceneError>>> =
        referenced.iter().map(|_| None).collect();
    for_each_chunk_mut(
        &mut decoded,
        1,
        workers,
        || (),
        |_, slot_index, slot| {
            let image = &images[referenced[slot_index]];
            slot[0] = Some(decode_gltf_image(path, image, Some(base), buffers));
        },
    );
    let mut image_data: Vec<Option<Result<TextureImage, SceneError>>> =
        (0..images.len()).map(|_| None).collect();
    for (slot, &index) in decoded.into_iter().zip(referenced) {
        image_data[index] = slot;
    }
    image_data
}

/// Decode one glTF image and convert it to straight eight-bit RGBA.
fn decode_gltf_image(
    path: &Path,
    image: &gltf::Image<'_>,
    base: Option<&Path>,
    buffers: &[gltf::buffer::Data],
) -> Result<TextureImage, SceneError> {
    let name = image.name().unwrap_or("image");
    let source = image.source();
    let uri = match &source {
        gltf::image::Source::Uri { uri, .. } => Some(*uri),
        gltf::image::Source::View { .. } => None,
    };
    let resource = resource("image", image.index(), uri);
    check_uri(path, &resource, uri)?;
    if let gltf::image::Source::View { view, .. } = &source
        && gltf_check::view_bytes(view, buffers).is_none()
    {
        return Err(SceneError::ResourceAddress {
            path: path.display().to_string(),
            resource,
            fault: "its buffer view reaches past the end of its buffer",
        });
    }
    let mut data = gltf::image::Data::from_source(source, base, buffers).map_err(|source| {
        SceneError::Resource {
            path: path.display().to_string(),
            resource,
            source,
        }
    })?;
    decode_image(name, &mut data)
}

/// One material texture slot, resolved from the glTF but not decoded yet.
struct ResolvedTexture<'a> {
    image: gltf::Image<'a>,
    uv_set: u32,
    transform: TextureTransform,
    wrap: [WrapMode; 2],
    filter: TextureFilter,
}

/// The sampled texture slots of one material, in slot order.
struct MaterialTextures<'a> {
    base_color: Option<ResolvedTexture<'a>>,
    metallic_roughness: Option<ResolvedTexture<'a>>,
    emissive: Option<ResolvedTexture<'a>>,
    specular: Option<ResolvedTexture<'a>>,
    specular_color: Option<ResolvedTexture<'a>>,
    transmission: Option<ResolvedTexture<'a>>,
    coat_weight: Option<ResolvedTexture<'a>>,
    coat_roughness: Option<ResolvedTexture<'a>>,
    sheen_color: Option<ResolvedTexture<'a>>,
    sheen_roughness: Option<ResolvedTexture<'a>>,
}

impl<'a> MaterialTextures<'a> {
    /// The slots that the glTF material carries, in first-reference order.
    fn slots(&self) -> [Option<&ResolvedTexture<'a>>; 10] {
        [
            self.base_color.as_ref(),
            self.metallic_roughness.as_ref(),
            self.emissive.as_ref(),
            self.specular.as_ref(),
            self.specular_color.as_ref(),
            self.transmission.as_ref(),
            self.coat_weight.as_ref(),
            self.coat_roughness.as_ref(),
            self.sheen_color.as_ref(),
            self.sheen_roughness.as_ref(),
        ]
    }
}

/// Resolve one texture and its coordinate settings into a slot.
fn resolve_texture<'a>(
    texture: gltf::Texture<'a>,
    uv_set: u32,
    transform: TextureTransform,
    page_filter: TextureFilter,
) -> Result<ResolvedTexture<'a>, SceneError> {
    let Some(image) = texture.source() else {
        return Err(SceneError::TextureWithoutSource {
            name: texture
                .name()
                .map_or_else(|| format!("texture-{}", texture.index()), str::to_owned),
        });
    };
    let sampler = texture.sampler();
    Ok(ResolvedTexture {
        image,
        uv_set,
        transform,
        wrap: [
            WrapMode::from_gltf(sampler.wrap_s()),
            WrapMode::from_gltf(sampler.wrap_t()),
        ],
        filter: sampled_filter(&sampler, page_filter),
    })
}

/// Resolve a glTF texture info and its coordinate transform.
fn resolve_texture_info<'a>(
    info: Option<gltf::texture::Info<'a>>,
    page_filter: TextureFilter,
) -> Result<Option<ResolvedTexture<'a>>, SceneError> {
    let Some(info) = info else {
        return Ok(None);
    };
    let mut uv_set = info.tex_coord();
    let mut transform = TextureTransform::default();
    if let Some(extension) = info.texture_transform() {
        transform = TextureTransform {
            offset: extension.offset(),
            rotation: extension.rotation(),
            scale: extension.scale(),
        };
        if let Some(set) = extension.tex_coord() {
            uv_set = set;
        }
    }
    resolve_texture(info.texture(), uv_set, transform, page_filter).map(Some)
}

/// One named texture slot from a material extension's JSON object.
fn extension_slot<'a>(extension: Option<&'a Map<String, Value>>, slot: &str) -> Option<&'a Value> {
    extension.and_then(|extension| extension.get(slot))
}

/// Resolve one material-extension texture slot from its glTF JSON object.
fn resolve_json_texture<'a>(
    value: Option<&Value>,
    material_name: &str,
    document: &'a gltf::Document,
    page_filter: TextureFilter,
) -> Result<Option<ResolvedTexture<'a>>, SceneError> {
    let Some(Value::Object(map)) = value else {
        return Ok(None);
    };
    let Some(index) = map.get("index").and_then(Value::as_u64) else {
        return Ok(None);
    };
    let index = index as usize;
    let Some(texture) = document.textures().nth(index) else {
        return Err(SceneError::MissingTexture {
            name: material_name.to_owned(),
            index,
        });
    };
    let mut uv_set = map.get("texCoord").and_then(Value::as_u64).unwrap_or(0) as u32;
    let mut transform = TextureTransform::default();
    if let Some(tf) = map
        .get("extensions")
        .and_then(Value::as_object)
        .and_then(|extensions| extensions.get("KHR_texture_transform"))
        .and_then(Value::as_object)
    {
        let pair = |key: &str| -> Option<[f32; 2]> {
            let array = tf.get(key)?.as_array()?;
            if array.len() == 2 {
                Some([array[0].as_f64()? as f32, array[1].as_f64()? as f32])
            } else {
                None
            }
        };
        if let Some(offset) = pair("offset") {
            transform.offset = offset;
        }
        if let Some(rotation) = tf.get("rotation").and_then(Value::as_f64) {
            transform.rotation = rotation as f32;
        }
        if let Some(scale) = pair("scale") {
            transform.scale = scale;
        }
        if let Some(set) = tf.get("texCoord").and_then(Value::as_u64) {
            uv_set = set as u32;
        }
    }
    resolve_texture(texture, uv_set, transform, page_filter).map(Some)
}

/// Resolve every sampled texture slot of one material in slot order.
fn resolve_material_textures<'a>(
    material: &gltf::Material<'a>,
    document: &'a gltf::Document,
    material_name: &str,
    page_filter: TextureFilter,
) -> Result<MaterialTextures<'a>, SceneError> {
    let pbr = material.pbr_metallic_roughness();
    let extensions = material.extensions();
    let extension_obj = |key: &str| -> Option<&Map<String, Value>> {
        extensions
            .and_then(|extensions| extensions.get(key))
            .and_then(Value::as_object)
    };
    let specular = extension_obj("KHR_materials_specular");
    let transmission = extension_obj("KHR_materials_transmission");
    let clearcoat = extension_obj("KHR_materials_clearcoat");
    let sheen = extension_obj("KHR_materials_sheen");
    Ok(MaterialTextures {
        base_color: resolve_texture_info(pbr.base_color_texture(), page_filter)?,
        metallic_roughness: resolve_texture_info(pbr.metallic_roughness_texture(), page_filter)?,
        emissive: resolve_texture_info(material.emissive_texture(), page_filter)?,
        specular: resolve_json_texture(
            extension_slot(specular, "specularTexture"),
            material_name,
            document,
            page_filter,
        )?,
        specular_color: resolve_json_texture(
            extension_slot(specular, "specularColorTexture"),
            material_name,
            document,
            page_filter,
        )?,
        transmission: resolve_json_texture(
            extension_slot(transmission, "transmissionTexture"),
            material_name,
            document,
            page_filter,
        )?,
        coat_weight: resolve_json_texture(
            extension_slot(clearcoat, "clearcoatTexture"),
            material_name,
            document,
            page_filter,
        )?,
        coat_roughness: resolve_json_texture(
            extension_slot(clearcoat, "clearcoatRoughnessTexture"),
            material_name,
            document,
            page_filter,
        )?,
        sheen_color: resolve_json_texture(
            extension_slot(sheen, "sheenColorTexture"),
            material_name,
            document,
            page_filter,
        )?,
        sheen_roughness: resolve_json_texture(
            extension_slot(sheen, "sheenRoughnessTexture"),
            material_name,
            document,
            page_filter,
        )?,
    })
}

/// Assign a decoded image its layer and build the material texture reference.
fn texture_ref_for(
    resolved: ResolvedTexture<'_>,
    decoded: &mut [Option<Result<TextureImage, SceneError>>],
    images: &mut Vec<TextureImage>,
    layers: &mut HashMap<usize, u32>,
) -> Result<MaterialTextureRef, SceneError> {
    let index = resolved.image.index();
    let layer = match layers.get(&index) {
        Some(&layer) => layer,
        None => {
            let name = resolved.image.name().unwrap_or("image").to_owned();
            let result = decoded
                .get_mut(index)
                .ok_or_else(|| SceneError::MissingImage {
                    name: name.clone(),
                    image: index,
                })?
                .take()
                .ok_or_else(|| SceneError::MissingImage { name, image: index })?;
            let texture_image = result?;
            let layer = images.len() as u32;
            images.push(texture_image);
            layers.insert(index, layer);
            layer
        }
    };
    Ok(MaterialTextureRef {
        image: layer,
        uv_set: resolved.uv_set,
        wrap: resolved.wrap,
        transform: resolved.transform,
        filter: resolved.filter,
    })
}

/// Assign one optional material texture slot when the glTF carries it.
fn texture_ref_slot(
    resolved: Option<ResolvedTexture<'_>>,
    decoded: &mut [Option<Result<TextureImage, SceneError>>],
    images: &mut Vec<TextureImage>,
    layers: &mut HashMap<usize, u32>,
) -> Result<Option<MaterialTextureRef>, SceneError> {
    resolved
        .map(|resolved| texture_ref_for(resolved, decoded, images, layers))
        .transpose()
}

/// Apply one description material override to a loaded material.
fn apply_material_override(material: &mut Material, value: &crate::bake::MaterialOverride) {
    if let Some(field) = value.base_color {
        material.base_color = field;
    }
    if let Some(field) = value.base_color_alpha {
        material.base_color_alpha = field;
    }
    if let Some(field) = value.metallic {
        material.metallic = field;
    }
    if let Some(field) = value.roughness {
        material.roughness = field;
    }
    if let Some(field) = value.ior {
        material.ior = field;
    }
    if let Some(field) = value.specular_factor {
        material.specular_factor = field;
    }
    if let Some(field) = value.specular_tint {
        material.specular_tint = field;
    }
    if let Some(field) = value.emissive {
        material.emissive = field;
    }
    if let Some(field) = value.emission_strength {
        material.emission_strength = field;
    }
    if let Some(field) = value.diffuse_roughness {
        material.diffuse_roughness = field;
    }
    if let Some(field) = value.anisotropic {
        material.anisotropic = field;
    }
    if let Some(field) = value.anisotropic_rotation {
        material.anisotropic_rotation = field;
    }
    if let Some(field) = value.transmission_weight {
        material.transmission_weight = field;
    }
    if let Some(field) = value.transmission_dispersion_scale {
        material.transmission_dispersion_scale = field;
    }
    if let Some(field) = value.transmission_dispersion_abbe {
        material.transmission_dispersion_abbe = field;
    }
    if let Some(field) = value.thin_wall {
        material.thin_wall = field;
    }
    if let Some(field) = value.subsurface_weight {
        material.subsurface_weight = field;
    }
    if let Some(field) = value.subsurface_radius {
        material.subsurface_radius = field;
    }
    if let Some(field) = value.subsurface_scale {
        material.subsurface_scale = field;
    }
    if let Some(field) = value.subsurface_anisotropy {
        material.subsurface_anisotropy = field;
    }
    if let Some(field) = value.subsurface_ior {
        material.subsurface_ior = field;
    }
    if let Some(field) = value.subsurface_method {
        material.subsurface_method = field;
    }
    if let Some(field) = value.coat_weight {
        material.coat_weight = field;
    }
    if let Some(field) = value.coat_roughness {
        material.coat_roughness = field;
    }
    if let Some(field) = value.coat_ior {
        material.coat_ior = field;
    }
    if let Some(field) = value.coat_tint {
        material.coat_tint = field;
    }
    if let Some(field) = value.coat_normal {
        material.coat_normal = Some(field);
    }
    if let Some(field) = value.sheen_weight {
        material.sheen_weight = field;
    }
    if let Some(field) = value.sheen_roughness {
        material.sheen_roughness = field;
    }
    if let Some(field) = value.sheen_tint {
        material.sheen_tint = field;
    }
    if let Some(field) = value.thin_film_thickness {
        material.thin_film_thickness = field;
    }
    if let Some(field) = value.thin_film_ior {
        material.thin_film_ior = field;
    }
    if let Some(field) = value.normal {
        material.normal = Some(field);
    }
}

/// Resolve a slot's filter mode: the page default, or nearest when the glTF
/// sampler explicitly asks for point sampling.
///
/// A linear sampler does not override the page default, so the reference
/// scene's `LINEAR` / `LINEAR_MIPMAP_LINEAR` samplers stay on the reference
/// mode and a page that opts into mips controls them.
fn sampled_filter(
    sampler: &gltf::texture::Sampler<'_>,
    page_filter: TextureFilter,
) -> TextureFilter {
    use gltf::texture::{MagFilter, MinFilter};
    let nearest_mag = sampler.mag_filter() == Some(MagFilter::Nearest);
    let nearest_min = matches!(
        sampler.min_filter(),
        Some(MinFilter::Nearest | MinFilter::NearestMipmapNearest | MinFilter::NearestMipmapLinear)
    );
    if nearest_mag || nearest_min {
        TextureFilter::Nearest
    } else {
        page_filter
    }
}

/// Decode one glTF image into straight eight-bit RGBA.
///
/// The store is eight bits a channel. A 16-bit sample converts by
/// `value / 257`, rounded, which is the sixteen-to-eight-bit UNORM mapping; a
/// sample stored as two identical bytes returns that byte exactly, which is
/// how the reference assets store their 16-bit images. A float sample is
/// clamped to the unit interval and scaled by 255 with rounding. A
/// higher-precision source generally loses precision in this store; the public
/// docs record the limit.
fn decode_image(name: &str, data: &mut gltf::image::Data) -> Result<TextureImage, SceneError> {
    use gltf::image::Format;

    // The decoded buffer moves into the scene, so the load holds one copy.
    let pixels = std::mem::take(&mut data.pixels);
    let (width, height, format) = (data.width, data.height, data.format);
    // A zero-size image has no texel a sampler can read, and its wrap and
    // bilinear arithmetic divide by a zero extent.
    if width == 0 || height == 0 {
        return Err(SceneError::ZeroSizeImage {
            name: name.to_owned(),
            width,
            height,
        });
    }
    let texels = width as usize * height as usize;
    // Components per texel and bytes per texel are different measures for the
    // wider formats: a two-channel 16-bit texel holds two components in four
    // bytes. The size check counts bytes; the decode loop counts components.
    let (components, bytes_per_texel) = match format {
        Format::R8 => (1, 1),
        Format::R8G8 => (2, 2),
        Format::R8G8B8 => (3, 3),
        Format::R8G8B8A8 => (4, 4),
        Format::R16 => (1, 2),
        Format::R16G16 => (2, 4),
        Format::R16G16B16 => (3, 6),
        Format::R16G16B16A16 => (4, 8),
        Format::R32G32B32FLOAT => (3, 12),
        Format::R32G32B32A32FLOAT => (4, 16),
    };
    let expected = texels * bytes_per_texel;
    if pixels.len() != expected {
        return Err(SceneError::TextureSize {
            name: name.to_owned(),
            width,
            height,
            pixels: pixels.len(),
            expected,
        });
    }

    // The common case keeps the stored bytes exactly, so a base colour image's
    // sRGB values reach the sampler untouched.
    let rgba = if format == Format::R8G8B8A8 {
        pixels
    } else {
        let mut rgba = vec![0_u8; texels * 4];
        for texel in 0..texels {
            for channel in 0..4 {
                rgba[texel * 4 + channel] = if channel < components {
                    channel_byte(format, &pixels, texel, channel, bytes_per_texel)
                } else if channel == 3 {
                    255
                } else {
                    0
                };
            }
        }
        rgba
    };

    Ok(TextureImage {
        name: name.to_owned(),
        width,
        height,
        rgba,
    })
}

/// One channel of one texel, as an eight-bit sample.
///
/// `bytes_per_texel` locates the texel's first byte; the component's own width
/// locates its value within the texel. The decoded buffer is native endian, as
/// the image crate produces it.
fn channel_byte(
    format: gltf::image::Format,
    pixels: &[u8],
    texel: usize,
    channel: usize,
    bytes_per_texel: usize,
) -> u8 {
    use gltf::image::Format;

    let texel_at = texel * bytes_per_texel;
    match format {
        Format::R8 | Format::R8G8 | Format::R8G8B8 | Format::R8G8B8A8 => pixels[texel_at + channel],
        Format::R16 | Format::R16G16 | Format::R16G16B16 | Format::R16G16B16A16 => {
            let at = texel_at + channel * 2;
            let sample = u16::from_ne_bytes([pixels[at], pixels[at + 1]]);
            // Sixteen-bit UNORM to eight-bit: value / 257, rounded. A sample
            // duplicated into both bytes returns that byte exactly.
            (f32::from(sample) / 257.0).round() as u8
        }
        Format::R32G32B32FLOAT | Format::R32G32B32A32FLOAT => {
            let at = texel_at + channel * 4;
            let sample =
                f32::from_ne_bytes([pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]);
            (sample.clamp(0.0, 1.0) * 255.0).round() as u8
        }
    }
}

/// The coordinate set a texture info reads, including the override that
/// `KHR_texture_transform` can carry.
fn info_uv(info: &gltf::texture::Info<'_>) -> u32 {
    // The crate parses `KHR_texture_transform` into its own field, so its
    // override is read there; the JSON walk covers an extension the crate left
    // opaque.
    info.texture_transform()
        .and_then(|transform| transform.tex_coord())
        .unwrap_or_else(|| wrapper_uv(info.tex_coord(), info.extensions()))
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
    fn a_sixteen_bit_rgba_image_decodes_its_channels() {
        use gltf::image::Format;

        // A 2 x 2 RGBA16 image. The byte count is four times the component
        // count here, which the decode once mistook for the channel count and
        // read past the buffer.
        let values = [
            0_u16, 65_535, 32_768, 65_535, // texel 0
            65_535, 0, 0, 65_535, // texel 1
            1_000, 2_000, 3_000, 4_000, // texel 2
            65_535, 65_535, 65_535, 65_535, // texel 3
        ];
        let pixels = values
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        let mut data = gltf::image::Data {
            pixels,
            format: Format::R16G16B16A16,
            width: 2,
            height: 2,
        };
        let image = decode_image("rgba16", &mut data).expect("decode");
        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(&image.rgba[0..4], &[0, 255, 128, 255]);
        assert_eq!(&image.rgba[4..8], &[255, 0, 0, 255]);
        assert_eq!(&image.rgba[8..12], &[4, 8, 12, 16]);
        assert_eq!(&image.rgba[12..16], &[255, 255, 255, 255]);
    }

    #[test]
    fn a_byte_duplicated_sixteen_bit_image_matches_its_eight_bit_store() {
        use gltf::image::Format;

        // The reference assets store 16-bit samples as two identical bytes.
        // The sixteen-to-eight-bit conversion must return that byte exactly.
        let duplicated = [
            0x0000_u16, 0x8080, 0x0101, 0xFFFF, 0x7F7F, 0x0000, 0xFFFF, 0x8080,
        ];
        let expected = [0x00_u8, 0x80, 0x01, 0xFF, 0x7F, 0x00, 0xFF, 0x80];

        let sixteen_pixels = duplicated
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        let mut sixteen = gltf::image::Data {
            pixels: sixteen_pixels,
            format: Format::R16G16B16A16,
            width: 2,
            height: 1,
        };
        let sixteen_image = decode_image("duplicated16", &mut sixteen).expect("decode");
        assert_eq!(sixteen_image.rgba, expected.to_vec());

        // The same texels stored as eight-bit RGBA decode to the same store, so
        // the sampler reads the same bytes for both sources.
        let mut eight = gltf::image::Data {
            pixels: expected.to_vec(),
            format: Format::R8G8B8A8,
            width: 2,
            height: 1,
        };
        let eight_image = decode_image("duplicated8", &mut eight).expect("decode");
        assert_eq!(sixteen_image.rgba, eight_image.rgba);

        // A textured sample is a function of the store, so the two sources
        // sample identically at texel centres and between them.
        let wrap = [WrapMode::Repeat; 2];
        let identity = TextureTransform::default();
        for uv in [[0.25, 0.5], [0.75, 0.5], [0.5, 0.5], [0.13, 0.62]] {
            assert_eq!(
                sixteen_image.sample_base(uv, wrap, &identity),
                eight_image.sample_base(uv, wrap, &identity),
                "sample at {uv:?}"
            );
        }
    }

    #[test]
    fn a_sixteen_bit_luma_image_fills_the_missing_channels() {
        use gltf::image::Format;

        let values = [0_u16, 65_535];
        let pixels = values
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        let mut data = gltf::image::Data {
            pixels,
            format: Format::R16,
            width: 2,
            height: 1,
        };
        let image = decode_image("luma16", &mut data).expect("decode");
        assert_eq!(&image.rgba[0..4], &[0, 0, 0, 255]);
        assert_eq!(&image.rgba[4..8], &[255, 0, 0, 255]);
    }

    #[test]
    fn a_float_image_decodes_to_eight_bit() {
        use gltf::image::Format;

        let values = [0.0_f32, 0.5, 1.0, 1.0];
        let pixels = values
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        let mut data = gltf::image::Data {
            pixels,
            format: Format::R32G32B32A32FLOAT,
            width: 1,
            height: 1,
        };
        let image = decode_image("float", &mut data).expect("decode");
        assert_eq!(image.rgba, vec![0, 128, 255, 255]);
    }

    #[test]
    fn the_eight_bit_luma_and_packed_formats_decode_their_channels() {
        use gltf::image::Format;

        // Two texels per format, so a one-byte stride error shows on the
        // second texel as well as the first.
        type Case = (Format, &'static [u8], [[u8; 4]; 2]);
        let cases: [Case; 3] = [
            (Format::R8, &[0, 255], [[0, 0, 0, 255], [255, 0, 0, 255]]),
            (
                Format::R8G8,
                &[0, 1, 2, 3],
                [[0, 1, 0, 255], [2, 3, 0, 255]],
            ),
            (
                Format::R8G8B8,
                &[0, 1, 2, 3, 4, 5],
                [[0, 1, 2, 255], [3, 4, 5, 255]],
            ),
        ];
        for (format, pixels, expected) in cases {
            let mut data = gltf::image::Data {
                pixels: pixels.to_vec(),
                format,
                width: 2,
                height: 1,
            };
            let image = decode_image("packed", &mut data).expect("decode");
            assert_eq!(image.rgba, expected.concat(), "{format:?}");
        }
    }

    #[test]
    fn the_two_and_three_channel_sixteen_bit_formats_decode_their_channels() {
        use gltf::image::Format;

        // RG16 and RGB16 have two and three components in twice as many bytes.
        // The second texel pins the texel stride against the component count.
        let rg = [0x0101_u16, 0x0202, 0x0303, 0x0404];
        let pixels = rg.iter().flat_map(|value| value.to_ne_bytes()).collect();
        let mut data = gltf::image::Data {
            pixels,
            format: Format::R16G16,
            width: 2,
            height: 1,
        };
        let image = decode_image("rg16", &mut data).expect("decode");
        assert_eq!(image.rgba, vec![1, 2, 0, 255, 3, 4, 0, 255]);

        let rgb = [0x0101_u16, 0x0202, 0x0303, 0x0404, 0x0505, 0x0606];
        let pixels = rgb.iter().flat_map(|value| value.to_ne_bytes()).collect();
        let mut data = gltf::image::Data {
            pixels,
            format: Format::R16G16B16,
            width: 2,
            height: 1,
        };
        let image = decode_image("rgb16", &mut data).expect("decode");
        assert_eq!(image.rgba, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn the_three_channel_float_format_decodes_and_clamps() {
        use gltf::image::Format;

        // The first texel maps the unit interval; the second pins the
        // twelve-byte stride and the clamp at both ends.
        let values = [0.0_f32, 0.5, 1.0, 2.0, -1.0, 0.5];
        let pixels = values
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        let mut data = gltf::image::Data {
            pixels,
            format: Format::R32G32B32FLOAT,
            width: 2,
            height: 1,
        };
        let image = decode_image("rgb32f", &mut data).expect("decode");
        assert_eq!(image.rgba, vec![0, 128, 255, 255, 255, 0, 128, 255]);
    }

    #[test]
    fn an_image_with_the_wrong_byte_count_is_refused() {
        use gltf::image::Format;

        let mut data = gltf::image::Data {
            pixels: vec![0; 4],
            format: Format::R16G16B16A16,
            width: 2,
            height: 2,
        };
        let error = decode_image("short", &mut data).expect_err("too short");
        assert!(error.to_string().contains("needs 32"), "{error}");
    }

    #[test]
    fn an_image_with_a_zero_dimension_is_refused() {
        use gltf::image::Format;

        for (width, height) in [(0, 4), (4, 0), (0, 0)] {
            let mut data = gltf::image::Data {
                pixels: Vec::new(),
                format: Format::R8G8B8A8,
                width,
                height,
            };
            let error = decode_image("empty", &mut data).expect_err("zero size");
            assert!(
                matches!(
                    error,
                    SceneError::ZeroSizeImage {
                        width: fault_width,
                        height: fault_height,
                        ..
                    } if fault_width == width && fault_height == height
                ),
                "{width} by {height}: {error}"
            );
        }
    }

    #[test]
    fn the_demo_materials_load_their_textures() {
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");

        let oak = scene
            .materials
            .iter()
            .find(|material| material.name == "oak")
            .expect("oak");
        let texture = oak
            .base_color_texture
            .expect("oak reads a base colour image");
        assert_eq!(texture.uv_set, 0);
        assert_eq!(texture.wrap, [WrapMode::Repeat; 2]);
        assert_eq!(texture.transform, TextureTransform::default());
        let image = &scene.images[texture.image as usize];
        assert_eq!(image.name, "wood");
        assert_eq!((image.width, image.height), (256, 256));
        assert_eq!(image.rgba.len(), 256 * 256 * 4);

        // Two materials may share one image; the shared slot holds one layer.
        let varnish = scene
            .materials
            .iter()
            .find(|material| material.name == "varnish")
            .expect("varnish");
        assert_eq!(
            varnish.base_color_texture.expect("varnish texture").image,
            texture.image
        );

        let steel = scene
            .materials
            .iter()
            .find(|material| material.name == "steel")
            .expect("steel");
        assert!(steel.base_color_texture.is_none());
        let metallic = steel
            .metallic_roughness_texture
            .expect("steel reads the packed metallic-roughness image");
        assert_eq!(scene.images[metallic.image as usize].name, "metal_orm");

        let ceiling = scene
            .materials
            .iter()
            .find(|material| material.name == "ceiling")
            .expect("ceiling");
        assert!(!ceiling.has_sampled_texture());

        // Normal maps and emissive images cost no layer.
        assert_eq!(scene.images.len(), 5);

        for mesh in &scene.meshes {
            if scene.materials[mesh.material].has_sampled_texture() {
                assert_eq!(
                    mesh.material_uvs.len(),
                    mesh.positions.len(),
                    "{} has no texture coordinates",
                    mesh.name
                );
            }
        }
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
                assert!(error.to_string().ends_with("the light map of floor uses"));
            }
            other => panic!("expected a texture UV set conflict, got {other:?}"),
        }
    }

    /// The first page of the analytic description, with its names replaced.
    fn named_page(targets: &[&str], blockers: &[&str], no_shadow: &[&str]) -> Page {
        let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        let bake =
            BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("the bake");
        let mut page = bake.pages[0].clone();
        page.targets = owned(targets);
        page.blockers = owned(blockers);
        page.no_shadow_cast = owned(no_shadow);
        page
    }

    #[test]
    fn every_unknown_name_is_in_one_error() {
        let source = SceneSource::open(analytic_dir().join("analytic.gltf")).expect("the source");
        source
            .check_names(
                &[named_page(&["floor"], &[], &["floor"])],
                &BTreeMap::from([("white".to_owned(), Default::default())]),
            )
            .expect("every name is in the glTF");

        let error = source
            .check_names(
                &[named_page(&["flor"], &["pillar"], &["Floor"])],
                &BTreeMap::from([("whit".to_owned(), Default::default())]),
            )
            .expect_err("no name is in the glTF");
        assert_eq!(
            error.to_string(),
            "target flor of page analytic is not a mesh node in the glTF; \
             blocker pillar of page analytic is not a mesh node in the glTF; \
             noShadowCast entry Floor of page analytic is not a mesh node in the glTF; \
             material override whit is not a material in the glTF"
        );
        let SceneError::UnknownNames { names } = error else {
            panic!("expected the unknown names, got {error:?}");
        };
        let nearest: Vec<_> = names.iter().map(|name| name.nearest.as_deref()).collect();
        assert_eq!(nearest, [Some("floor"), None, Some("floor"), Some("white")]);
    }

    #[test]
    fn a_suggestion_is_never_a_name_that_the_page_already_uses() {
        let (dir, result) = texture_scene(1, |value| {
            value["nodes"] = serde_json::json!([
                { "name": "floor", "mesh": 0 },
                { "name": "wall_left", "mesh": 0 }
            ]);
            value["scenes"][0]["nodes"] = serde_json::json!([0, 1]);
        });
        result.expect("the scene");
        let source = SceneSource::open(dir.join("scene.gltf")).expect("the source");
        let nearest = |targets: &[&str], blockers: &[&str], no_shadow: &[&str]| {
            let error = source
                .check_names(
                    &[named_page(targets, blockers, no_shadow)],
                    &BTreeMap::new(),
                )
                .expect_err("an unknown name");
            let SceneError::UnknownNames { names } = error else {
                panic!("expected the unknown names, got {error:?}");
            };
            names
                .into_iter()
                .map(|name| name.nearest)
                .collect::<Vec<_>>()
        };
        assert_eq!(nearest(&["flor"], &[], &[]), [Some("floor".to_owned())]);
        assert_eq!(nearest(&["floor", "flor"], &[], &[]), [None]);
        assert_eq!(
            nearest(&["floor"], &["flor"], &[]),
            [None],
            "a target is not a blocker as well"
        );
        assert_eq!(
            nearest(&["flor", "flooor"], &[], &[]),
            [None, None],
            "one name cannot stand for both"
        );
        assert_eq!(
            nearest(&["floor"], &[], &["flor"]),
            [Some("floor".to_owned())],
            "a target may cast no shadow"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The error of the analytic scene after an edit of its JSON.
    fn broken_scene(edit: impl FnOnce(&mut serde_json::Value)) -> String {
        let (dir, result) = texture_scene(1, edit);
        let _ = std::fs::remove_dir_all(&dir);
        result.expect_err("a broken glTF").to_string()
    }

    #[test]
    fn a_node_hierarchy_that_is_no_tree_is_refused() {
        let itself = broken_scene(|value| value["nodes"][0]["children"] = serde_json::json!([0]));
        assert!(itself.ends_with("floor is its own ancestor"), "{itself}");
        let nodes = |children: [serde_json::Value; 3]| {
            let [first, second, third] = children;
            serde_json::json!([
                { "name": "floor", "mesh": 0, "children": first },
                { "name": "arm", "children": second },
                { "children": third }
            ])
        };
        let ring = broken_scene(|value| {
            value["nodes"] = nodes([[1].into(), [2].into(), [0].into()]);
        });
        assert!(ring.contains("is its own ancestor"), "{ring}");
        let shared = broken_scene(|value| {
            value["nodes"] = nodes([[2].into(), [2].into(), serde_json::json!([])]);
            for node in value["nodes"].as_array_mut().expect("the nodes") {
                if node["children"] == serde_json::json!([]) {
                    node.as_object_mut().expect("a node").remove("children");
                }
            }
        });
        assert!(
            shared.ends_with("node-2 is a child of both floor and arm"),
            "{shared}"
        );
    }

    #[test]
    fn a_deep_hierarchy_does_not_exhaust_the_stack() {
        const DEPTH: usize = 100_000;
        let (dir, result) = texture_scene(1, |value| {
            let mut nodes: Vec<serde_json::Value> = (0..DEPTH)
                .map(|index| serde_json::json!({ "children": [index + 1] }))
                .collect();
            nodes.push(serde_json::json!({ "name": "floor", "mesh": 0 }));
            value["nodes"] = nodes.into();
        });
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(result.expect("a deep scene").meshes.len(), 1);
    }

    #[test]
    fn broken_mesh_data_names_its_node_and_mesh() {
        type Edit = fn(&mut serde_json::Value);
        let cases: [(Edit, &str); 10] = [
            (
                |value| {
                    for accessor in 0..4 {
                        value["accessors"][accessor]["count"] = serde_json::json!(3);
                    }
                },
                "the index list names vertex 3, but there are 3 vertices",
            ),
            (
                |value| value["accessors"][3]["count"] = serde_json::json!(2),
                "TEXCOORD_1 has 2 value(s) for 4 vertices",
            ),
            (
                |value| value["accessors"][1]["count"] = serde_json::json!(2),
                "NORMAL has 2 value(s) for 4 vertices",
            ),
            (
                |value| value["accessors"][0]["count"] = serde_json::json!(40),
                "POSITION reaches past the end of its buffer view",
            ),
            (
                |value| value["accessors"][0]["count"] = serde_json::json!(u64::MAX),
                "POSITION reaches past the end of its buffer view",
            ),
            (
                |value| value["accessors"][0]["count"] = serde_json::json!(0),
                "POSITION is empty",
            ),
            (
                |value| value["bufferViews"][0]["byteOffset"] = serde_json::json!(4000),
                "POSITION reaches past the end of its buffer view",
            ),
            (
                |value| value["bufferViews"][0]["byteStride"] = serde_json::json!(4),
                "POSITION has a stride of 4 byte(s) for values of 12",
            ),
            (
                |value| value["accessors"][3]["type"] = serde_json::json!("VEC3"),
                "TEXCOORD_1 holds Vec3 F32 values, which glTF does not allow there",
            ),
            (
                |value| {
                    value["accessors"][0]["sparse"] = serde_json::json!({
                        "count": 9,
                        "indices": { "bufferView": 4, "componentType": 5123 },
                        "values": { "bufferView": 0 }
                    });
                },
                "the sparse index list of POSITION reaches past the end of its buffer view",
            ),
        ];
        for (edit, fault) in cases {
            let error = broken_scene(edit);
            assert!(
                error.starts_with(
                    "node floor cannot be read: primitive 0 of mesh floor is broken: "
                ) && error.contains(fault),
                "{fault}: {error}"
            );
        }
        let absent = broken_scene(|value| {
            value["meshes"][0]["primitives"][0]["attributes"]["POSITION"] = 99.into();
        });
        assert!(
            absent.ends_with("there is no accessor 99 for POSITION"),
            "{absent}"
        );
        let missing = broken_scene(|value| {
            let accessor = value["accessors"][0].as_object_mut().expect("the accessor");
            accessor.remove("bufferView");
        });
        assert!(
            missing.contains("accessors[0].bufferView: Missing data"),
            "{missing}"
        );
        let past = broken_scene(|value| {
            sparse_positions(value);
            value["bufferViews"][6]["byteLength"] = 12.into();
        });
        assert!(
            past.contains("the sparse values of POSITION reaches past the end of its buffer view"),
            "{past}"
        );
    }

    /// Replace vertices 1 and 3 of the floor with a sparse list.
    fn sparse_positions(value: &mut serde_json::Value) {
        // Two 16-bit indices, 1 and 3, then the values (1, 2, 3) and (4, 5, 6).
        let list = "AQADAAAAgD8AAABAAABAQAAAgEAAAKBAAADAQA==";
        let mut append = |list: &str, item: serde_json::Value| {
            value[list].as_array_mut().expect("the list").push(item);
        };
        append(
            "buffers",
            serde_json::json!({
                "uri": format!("data:application/octet-stream;base64,{list}"),
                "byteLength": 28
            }),
        );
        append(
            "bufferViews",
            serde_json::json!({ "buffer": 1, "byteLength": 4 }),
        );
        append(
            "bufferViews",
            serde_json::json!({ "buffer": 1, "byteOffset": 4, "byteLength": 24 }),
        );
        value["accessors"][0]["sparse"] = serde_json::json!({
            "count": 2,
            "indices": { "bufferView": 5, "componentType": 5123 },
            "values": { "bufferView": 6 }
        });
    }

    #[test]
    fn a_sparse_list_replaces_values_of_its_base_or_of_zeros() {
        let positions = |edit: fn(&mut serde_json::Value)| {
            let (dir, result) = texture_scene(1, edit);
            let _ = std::fs::remove_dir_all(&dir);
            result.expect("the scene").meshes[0].positions.clone()
        };
        let base = positions(|_| {});
        let (second, fourth) = ([1.0, 2.0, 3.0], [4.0, 5.0, 6.0]);
        assert_eq!(
            positions(sparse_positions),
            [base[0], second, base[2], fourth]
        );
        let zeros = positions(|value| {
            sparse_positions(value);
            let accessor = value["accessors"][0].as_object_mut().expect("the accessor");
            accessor.remove("bufferView");
        });
        assert_eq!(zeros, [[0.0; 3], second, [0.0; 3], fourth]);
    }

    #[test]
    fn a_missing_or_unreadable_file_of_the_scene_is_named() {
        let missing = broken_scene(|value| value["buffers"][0]["uri"] = "none.bin".into());
        assert!(
            missing.starts_with("could not read buffer 0 (none.bin) of "),
            "{missing}"
        );
        let short = broken_scene(|value| value["buffers"][0]["byteLength"] = 4000.into());
        assert!(
            short.starts_with("could not read buffer 0 (analytic.bin) of "),
            "{short}"
        );
        let escaped = broken_scene(|value| value["buffers"][0]["uri"] = "%FF.bin".into());
        assert!(escaped.contains("buffer 0 (%FF.bin)"), "{escaped}");
        assert!(escaped.ends_with("are not UTF-8 text"), "{escaped}");
        let embedded = broken_scene(|value| {
            value["buffers"][0]["uri"] = "data:application/octet-stream;base64,!".into();
        });
        assert!(
            embedded.starts_with("could not read buffer 0 of "),
            "{embedded}"
        );

        let image = |edit: fn(&mut serde_json::Value)| {
            broken_scene(move |value| {
                value["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] =
                    serde_json::json!({ "index": 0 });
                edit(value);
            })
        };
        let missing = image(|value| value["images"][0]["uri"] = "none.png".into());
        assert!(
            missing.starts_with("could not read image 0 (none.png) of "),
            "{missing}"
        );
        let nameless = image(|value| value["images"][0] = serde_json::json!({ "name": "cloth" }));
        assert!(
            nameless.starts_with("could not read image 0 of ")
                && nameless.ends_with("it names no file and no buffer view"),
            "{nameless}"
        );
        let untyped = image(|value| value["images"][0] = serde_json::json!({ "bufferView": 0 }));
        assert!(untyped.ends_with("gives no mimeType"), "{untyped}");
        let past = image(|value| {
            value["images"][0] = serde_json::json!({ "bufferView": 0, "mimeType": "image/png" });
            value["bufferViews"][0]["byteLength"] = 4000.into();
            value["accessors"][0]["bufferView"] = 1.into();
        });
        assert!(
            past.starts_with("could not read image 0 of ")
                && past.ends_with("its buffer view reaches past the end of its buffer"),
            "{past}"
        );
    }

    #[test]
    fn an_address_with_escapes_is_read() {
        let (dir, result) = texture_scene(1, |value| {
            value["buffers"][0]["uri"] = "%61nalytic.bin".into();
        });
        let _ = std::fs::remove_dir_all(&dir);
        result.expect("an escaped letter");
    }

    #[test]
    fn an_override_applies_to_every_material_with_its_name() {
        let (dir, _) = texture_scene(1, |value| {
            let white = value["materials"][0].clone();
            value["materials"] = serde_json::json!([white, white]);
            value["meshes"][0]["primitives"][0]["material"] = 1.into();
        });
        let page = named_page(&["floor"], &[], &[]);
        let overrides = BTreeMap::from([(
            "white".to_owned(),
            crate::bake::MaterialOverride {
                roughness: Some(0.25),
                ..Default::default()
            },
        )]);
        let scene = Scene::load_with_materials(dir.join("scene.gltf"), &page, &overrides)
            .expect("the scene");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(scene.materials[0].roughness, 0.25);
        assert_eq!(scene.materials[1].roughness, 0.25);
    }

    #[test]
    fn a_nodes_first_surface_carries_its_name() {
        let (dir, result) = texture_scene(1, |value| {
            let surface = value["meshes"][0]["primitives"][0].clone();
            let mut lines = surface.clone();
            lines["mode"] = 1.into();
            value["meshes"][0]["primitives"] = serde_json::json!([lines, surface, surface]);
        });
        let _ = std::fs::remove_dir_all(&dir);
        let scene = result.expect("the scene");
        let names: Vec<&str> = scene.meshes.iter().map(|mesh| mesh.name.as_str()).collect();
        assert_eq!(names, ["floor", "floor-1"]);
        assert_eq!(scene.node_name(&scene.meshes[1]), "floor");
    }

    #[test]
    fn a_node_outside_the_default_scene_is_not_traced() {
        let (dir, result) = texture_scene(1, |value| {
            value["nodes"] = serde_json::json!([
                { "name": "floor", "mesh": 0 },
                { "name": "spare", "mesh": 0 }
            ]);
        });
        let scene = result.expect("scene");
        assert_eq!(scene.meshes.len(), 1);
        assert_eq!(scene.meshes[0].name, "floor");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_and_fans_become_triangles_and_lines_have_no_surface() {
        use gltf::mesh::Mode;
        let indices = vec![0, 1, 2, 3, 4];
        assert_eq!(
            triangle_list(Mode::TriangleStrip, indices.clone()),
            Some(vec![0, 1, 2, 1, 3, 2, 2, 3, 4])
        );
        assert_eq!(
            triangle_list(Mode::TriangleFan, indices.clone()),
            Some(vec![1, 2, 0, 2, 3, 0, 3, 4, 0])
        );
        assert_eq!(
            triangle_list(Mode::TriangleFan, Vec::new()),
            Some(Vec::new())
        );
        assert_eq!(
            triangle_list(Mode::Triangles, indices.clone()),
            Some(indices.clone())
        );
        for mode in [Mode::Points, Mode::Lines, Mode::LineLoop, Mode::LineStrip] {
            assert_eq!(triangle_list(mode, indices.clone()), None);
        }

        let (dir, result) = texture_scene(1, |value| {
            value["meshes"][0]["primitives"][0]["mode"] = serde_json::json!(5);
        });
        let scene = result.expect("scene");
        assert_eq!(
            scene.triangle_count, 4,
            "six strip indices hold four triangles"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_material_texture_loads_its_transform_and_wrap() {
        let (dir, result) = texture_scene(1, |value| {
            value["samplers"] = serde_json::json!([{ "wrapS": 33071, "wrapT": 33648 }]);
            value["textures"] = serde_json::json!([{ "source": 0, "sampler": 0 }]);
            value["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] = serde_json::json!({
                "index": 0,
                "extensions": {
                    "KHR_texture_transform": {
                        "offset": [0.1, 0.2],
                        "rotation": 0.3,
                        "scale": [2.0, 3.0]
                    }
                }
            });
        });
        let scene = result.expect("the material texture loads");
        let texture = scene.materials[0]
            .base_color_texture
            .expect("the base colour slot");
        assert_eq!(texture.uv_set, 0);
        assert_eq!(
            texture.wrap,
            [WrapMode::ClampToEdge, WrapMode::MirroredRepeat]
        );
        assert!((texture.transform.offset[0] - 0.1).abs() < 1e-6);
        assert!((texture.transform.offset[1] - 0.2).abs() < 1e-6);
        assert!((texture.transform.rotation - 0.3).abs() < 1e-6);
        assert_eq!(texture.transform.scale, [2.0, 3.0]);
        let image = &scene.images[texture.image as usize];
        assert_eq!((image.width, image.height), (256, 256));
        assert_eq!(image.rgba.len(), 256 * 256 * 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn referenced_images_decode_in_first_reference_order_on_a_pool() {
        static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("tandoor-decode-{}-{count}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp folder");

        let text = std::fs::read_to_string(analytic_dir().join("analytic.gltf")).expect("gltf");
        let mut value: serde_json::Value = serde_json::from_str(&text).expect("json");
        value["images"] = serde_json::json!([
            { "uri": "wood.png", "name": "wood-image" },
            { "uri": "cloth.png", "name": "cloth-image" },
            { "uri": "marble.png", "name": "unused-image" }
        ]);
        value["textures"] = serde_json::json!([
            { "source": 0 },
            { "source": 1 },
            { "source": 2 }
        ]);
        value["materials"] = serde_json::json!([
            {
                "name": "first",
                "pbrMetallicRoughness": {
                    "baseColorTexture": { "index": 1 },
                    "metallicRoughnessTexture": { "index": 0 }
                }
            },
            {
                "name": "second",
                "pbrMetallicRoughness": {
                    "baseColorTexture": { "index": 1 }
                },
                "normalTexture": { "index": 2 }
            }
        ]);
        for file in ["cloth.png", "wood.png", "marble.png"] {
            std::fs::write(
                dir.join(file),
                std::fs::read(demo_dir().join("textures").join(file)).expect("texture"),
            )
            .expect("write texture");
        }
        std::fs::write(
            dir.join("analytic.bin"),
            std::fs::read(analytic_dir().join("analytic.bin")).expect("bin"),
        )
        .expect("write bin");
        std::fs::write(
            dir.join("scene.gltf"),
            serde_json::to_string(&value).expect("json"),
        )
        .expect("write gltf");

        let page = Page {
            name: "test".to_owned(),
            width: 32,
            height: 32,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: Default::default(),
            targets: vec!["floor".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: TextureFilter::Level0EncodedBilinear,
        };

        let (_document, _buffers, mut imported) =
            gltf::import(dir.join("scene.gltf")).expect("reference import");
        let expected = [1_usize, 0]
            .into_iter()
            .map(|index| {
                let name = value["images"][index]["name"].as_str().expect("name");
                decode_image(name, &mut imported[index]).expect("reference decode")
            })
            .collect::<Vec<_>>();

        for workers in [1, 4] {
            let scene = Scene::from_source_workers(
                &SceneSource::open(dir.join("scene.gltf")).expect("the source"),
                &page,
                &BTreeMap::new(),
                workers,
            )
            .expect("scene loads");
            assert_eq!(scene.images.len(), 2, "only referenced images load");
            for (image, expected) in scene.images.iter().zip(&expected) {
                assert_eq!(image.name, expected.name);
                assert_eq!(
                    (image.width, image.height),
                    (expected.width, expected.height)
                );
                assert_eq!(image.rgba, expected.rgba);
            }
            let first = &scene.materials[0];
            assert_eq!(
                first.base_color_texture.expect("base").image,
                0,
                "the first material reference takes layer zero"
            );
            assert_eq!(
                first.metallic_roughness_texture.expect("metal").image,
                1,
                "the second image takes the next layer"
            );
            assert_eq!(
                scene.materials[1].base_color_texture.expect("base").image,
                0,
                "a shared image keeps its first layer"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreferenced_image_errors_are_skipped_while_referenced_errors_fail() {
        static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("tandoor-images-{}-{count}", std::process::id()));
        std::fs::create_dir_all(&root).expect("temp folder");
        let base_text =
            std::fs::read_to_string(analytic_dir().join("analytic.gltf")).expect("gltf");
        let page = Page {
            name: "test".to_owned(),
            width: 32,
            height: 32,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: Default::default(),
            targets: vec!["floor".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: TextureFilter::Level0EncodedBilinear,
        };
        let write_case =
            |name: &str, files: &[(&str, Option<Vec<u8>>)], edit: &dyn Fn(&mut Value)| {
                let dir = root.join(name);
                std::fs::create_dir_all(&dir).expect("case folder");
                let mut value: Value = serde_json::from_str(&base_text).expect("json");
                edit(&mut value);
                std::fs::write(
                    dir.join("analytic.bin"),
                    std::fs::read(analytic_dir().join("analytic.bin")).expect("bin"),
                )
                .expect("write bin");
                for (file, bytes) in files {
                    if let Some(bytes) = bytes {
                        std::fs::write(dir.join(file), bytes).expect("write image");
                    }
                }
                std::fs::write(
                    dir.join("scene.gltf"),
                    serde_json::to_string(&value).expect("json"),
                )
                .expect("write gltf");
                dir
            };

        let cloth = std::fs::read(demo_dir().join("textures/cloth.png")).expect("cloth");
        let corrupt = b"not an image".to_vec();
        let skipped_dir = write_case(
            "skipped",
            &[
                ("cloth.png", Some(cloth.clone())),
                ("corrupt.png", Some(corrupt.clone())),
            ],
            &|value| {
                value["images"] = serde_json::json!([
                    { "uri": "cloth.png", "name": "cloth-image" },
                    { "uri": "missing.png", "name": "missing-image" },
                    { "uri": "corrupt.png", "name": "corrupt-image" }
                ]);
                value["textures"] = serde_json::json!([
                    { "source": 0 },
                    { "source": 1 },
                    { "source": 2 }
                ]);
                value["materials"] = serde_json::json!([{
                    "name": "first",
                    "pbrMetallicRoughness": {
                        "baseColorTexture": { "index": 0 }
                    }
                }]);
            },
        );
        let skipped = Scene::load(skipped_dir.join("scene.gltf"), &page)
            .expect("unreferenced missing and corrupt images are skipped");
        assert_eq!(skipped.images.len(), 1);
        assert_eq!(skipped.images[0].name, "cloth-image");
        let import_error = gltf::import(skipped_dir.join("scene.gltf"))
            .expect_err("the raw importer decodes every image");
        assert!(
            matches!(import_error, gltf::Error::Io(_) | gltf::Error::Image(_)),
            "{import_error}"
        );
        let reference_dir = write_case(
            "reference",
            &[("cloth.png", Some(cloth.clone()))],
            &|value| {
                value["images"] = serde_json::json!([
                    { "uri": "cloth.png", "name": "cloth-image" }
                ]);
                value["textures"] = serde_json::json!([{ "source": 0 }]);
                value["materials"] = serde_json::json!([{
                    "name": "first",
                    "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } }
                }]);
            },
        );
        let (_document, _buffers, mut data) =
            gltf::import(reference_dir.join("scene.gltf")).expect("reference import");
        let reference_cloth = decode_image("cloth-image", &mut data[0]).expect("reference decode");
        assert_eq!(skipped.images[0].rgba, reference_cloth.rgba);

        let missing_dir = write_case("referenced-missing", &[], &|value| {
            value["images"] = serde_json::json!([{ "uri": "missing.png", "name": "missing" }]);
            value["textures"] = serde_json::json!([{ "source": 0 }]);
            value["materials"] = serde_json::json!([{
                "name": "first",
                "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } }
            }]);
        });
        let error = Scene::load(missing_dir.join("scene.gltf"), &page)
            .expect_err("a referenced missing image fails the load");
        assert!(
            matches!(
                error,
                SceneError::Resource {
                    source: gltf::Error::Io(_),
                    ..
                }
            ),
            "{error}"
        );

        let corrupt_dir = write_case(
            "referenced-corrupt",
            &[("corrupt.png", Some(corrupt.clone()))],
            &|value| {
                value["images"] = serde_json::json!([{ "uri": "corrupt.png", "name": "corrupt" }]);
                value["textures"] = serde_json::json!([{ "source": 0 }]);
                value["materials"] = serde_json::json!([{
                    "name": "first",
                    "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } }
                }]);
            },
        );
        let error = Scene::load(corrupt_dir.join("scene.gltf"), &page)
            .expect_err("a referenced corrupt image fails the load");
        assert!(
            matches!(
                error,
                SceneError::Resource {
                    source: gltf::Error::Image(_),
                    ..
                }
            ),
            "{error}"
        );

        let order_dir = write_case(
            "reference-order",
            &[("corrupt.png", Some(corrupt))],
            &|value| {
                value["images"] = serde_json::json!([
                    { "uri": "missing.png", "name": "missing" },
                    { "uri": "corrupt.png", "name": "corrupt" }
                ]);
                value["textures"] = serde_json::json!([
                    { "source": 0 },
                    { "source": 1 }
                ]);
                value["materials"] = serde_json::json!([{
                    "name": "first",
                    "pbrMetallicRoughness": {
                        "baseColorTexture": { "index": 1 },
                        "metallicRoughnessTexture": { "index": 0 }
                    }
                }]);
            },
        );
        let error = Scene::load(order_dir.join("scene.gltf"), &page)
            .expect_err("two referenced image errors fail on the first slot");
        assert!(
            matches!(
                error,
                SceneError::Resource {
                    source: gltf::Error::Image(_),
                    ..
                }
            ),
            "the corrupt image in the first slot is reported before the missing lower-numbered image: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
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
        texture_scene_filtered(
            uv_set,
            crate::texture::TextureFilter::Level0EncodedBilinear,
            edit,
        )
    }

    /// The same scene loaded against a page with an explicit filter mode.
    fn texture_scene_filtered(
        uv_set: u32,
        filter: crate::texture::TextureFilter,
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
            chart_margin_texels: Default::default(),
            targets: vec!["floor".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter,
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
        assert!(
            matches!(error, SceneError::TextureUvSet { uv_set: 1, .. }),
            "{error:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn primitives_of_one_node_share_a_group_and_another_node_does_not() {
        let (dir, result) = texture_scene(1, |value| {
            let primitive = value["meshes"][0]["primitives"][0].clone();
            value["meshes"][0]["primitives"] =
                serde_json::json!([primitive.clone(), primitive.clone()]);
            value["meshes"]
                .as_array_mut()
                .expect("meshes")
                .push(serde_json::json!({ "name": "other", "primitives": [primitive] }));
            value["nodes"]
                .as_array_mut()
                .expect("nodes")
                .push(serde_json::json!({ "name": "other", "mesh": 1 }));
            // A second node references the first mesh. Its primitives are a
            // separate engine mesh instance, not the same group as node 0.
            value["nodes"]
                .as_array_mut()
                .expect("nodes")
                .push(serde_json::json!({ "name": "instance", "mesh": 0 }));
            value["scenes"][0]["nodes"] = serde_json::json!([0, 1, 2]);
        });
        let scene = result.expect("scene");
        assert_eq!(scene.meshes.len(), 5);
        assert_eq!(scene.meshes[0].group, 0);
        assert_eq!(scene.meshes[1].group, 0);
        assert_eq!(scene.meshes[2].group, 1);
        assert_eq!(scene.meshes[3].group, 2);
        assert_eq!(scene.meshes[4].group, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_general_principled_extensions_and_overrides_apply() {
        let (dir, result) = texture_scene(1, |value| {
            value["extensionsUsed"] = serde_json::json!([
                "KHR_materials_specular",
                "KHR_materials_clearcoat",
                "KHR_materials_sheen",
                "KHR_materials_transmission",
                "KHR_materials_dispersion",
                "KHR_materials_anisotropy",
                "KHR_materials_iridescence",
                "KHR_materials_emissive_strength"
            ]);
            value["materials"][0]["extensions"] = serde_json::json!({
                "KHR_materials_specular": {
                    "specularFactor": 0.7,
                    "specularColorFactor": [0.8, 0.9, 1.0]
                },
                "KHR_materials_clearcoat": {
                    "clearcoatFactor": 0.6,
                    "clearcoatRoughnessFactor": 0.15
                },
                "KHR_materials_sheen": {
                    "sheenColorFactor": [0.9, 0.8, 0.7],
                    "sheenRoughnessFactor": 0.4
                },
                "KHR_materials_transmission": { "transmissionFactor": 0.8 },
                "KHR_materials_dispersion": { "dispersion": 0.5 },
                "KHR_materials_anisotropy": {
                    "anisotropyStrength": 0.3,
                    "anisotropyRotation": 0.5
                },
                "KHR_materials_iridescence": {
                    "iridescenceFactor": 1.0,
                    "iridescenceThicknessMaximum": 350.0,
                    "iridescenceIor": 1.4
                },
                "KHR_materials_emissive_strength": { "emissiveStrength": 3.0 }
            });
        });
        let scene = result.expect("scene");
        let material = &scene.materials[0];
        assert!((material.specular_factor - 0.7).abs() < 1e-6);
        assert!((material.specular_tint[0] - 0.8).abs() < 1e-6);
        assert!((material.coat_weight - 0.6).abs() < 1e-6);
        assert!((material.coat_roughness - 0.15).abs() < 1e-6);
        assert!((material.sheen_weight - 1.0).abs() < 1e-6);
        assert!((material.sheen_tint[2] - 0.7).abs() < 1e-6);
        assert!((material.sheen_roughness - 0.4).abs() < 1e-6);
        assert!((material.transmission_weight - 0.8).abs() < 1e-6);
        assert!((material.transmission_dispersion_scale - 0.5).abs() < 1e-6);
        assert!((material.anisotropic - 0.3).abs() < 1e-6);
        assert!((material.anisotropic_rotation - 0.5 / (2.0 * std::f32::consts::PI)).abs() < 1e-6);
        assert!((material.thin_film_thickness - 350.0).abs() < 1e-6);
        assert!((material.thin_film_ior - 1.4).abs() < 1e-6);
        assert!((material.emission_strength - 3.0).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(&dir);

        let mut material = Material::default();
        let override_value: crate::bake::MaterialOverride =
            serde_json::from_value(serde_json::json!({
                "diffuseRoughness": 0.7,
                "subsurfaceWeight": 0.8,
                "subsurfaceScale": 0.5,
                "thinWall": true,
                "coatWeight": 0.6,
                "sheenWeight": 0.4,
                "thinFilmThickness": 350.0,
                "thinFilmIor": 1.4,
                "normal": [0.0, 0.0, 1.0]
            }))
            .expect("overrides parse");
        apply_material_override(&mut material, &override_value);
        assert!((material.diffuse_roughness - 0.7).abs() < 1e-6);
        assert!((material.subsurface_weight - 0.8).abs() < 1e-6);
        assert!((material.subsurface_scale - 0.5).abs() < 1e-6);
        assert!(material.thin_wall);
        assert!((material.coat_weight - 0.6).abs() < 1e-6);
        assert!((material.sheen_weight - 0.4).abs() < 1e-6);
        assert!((material.thin_film_thickness - 350.0).abs() < 1e-6);
        assert_eq!(material.normal, Some([0.0, 0.0, 1.0]));
    }

    #[test]
    fn the_material_specular_extensions_set_the_closure_parameters() {
        let (dir, result) = texture_scene(1, |value| {
            value["extensionsUsed"] =
                serde_json::json!(["KHR_materials_specular", "KHR_materials_ior"]);
            value["materials"][0]["extensions"] = serde_json::json!({
                "KHR_materials_specular": { "specularFactor": 0.0 },
                "KHR_materials_ior": { "ior": 1.33 }
            });
        });
        let scene = result.expect("scene");
        let material = &scene.materials[0];
        assert_eq!(material.specular_factor, 0.0);
        assert!((material.ior - 1.33).abs() < 1e-6);
        let specular = crate::closure::dielectric_specular(material.ior, material.specular_factor);
        assert!(!specular.present, "a zero specular factor removes the lobe");
        assert_eq!(specular.f0, 0.0);
        let _ = std::fs::remove_dir_all(&dir);

        let (dir, result) = texture_scene(1, |_| {});
        let scene = result.expect("scene");
        let material = &scene.materials[0];
        assert_eq!(material.specular_factor, 1.0);
        assert_eq!(material.ior, 1.5);
        let specular = crate::closure::dielectric_specular(material.ior, material.specular_factor);
        assert!(specular.present);
        assert!((specular.eta - 1.5).abs() < 1e-6);
        assert!((specular.f0 - 0.04).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(&dir);

        let (dir, result) = texture_scene(1, |value| {
            value["extensionsUsed"] = serde_json::json!(["KHR_materials_specular"]);
            value["materials"][0]["extensions"] = serde_json::json!({
                "KHR_materials_specular": { "specularFactor": 0.5 }
            });
        });
        let scene = result.expect("scene");
        assert_eq!(scene.materials[0].specular_factor, 0.5);
        let specular = crate::closure::dielectric_specular(1.5, 0.5);
        assert!((specular.f0 - 0.02).abs() < 1e-6);
        assert!(specular.present);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn the_page_filter_resolves_into_each_material_texture_slot() {
        use crate::texture::TextureFilter;
        let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
        let mut page = bake.pages[0].clone();
        for filter in [
            TextureFilter::Level0EncodedBilinear,
            TextureFilter::Trilinear,
            TextureFilter::Anisotropic,
        ] {
            page.filter = filter;
            let scene = Scene::load(demo_dir().join("demo-room.glb"), &page).expect("scene");
            for material in &scene.materials {
                for texture in [
                    material.base_color_texture,
                    material.metallic_roughness_texture,
                    material.emissive_texture,
                    material.specular_texture,
                    material.specular_color_texture,
                    material.transmission_texture,
                    material.coat_weight_texture,
                    material.coat_roughness_texture,
                    material.sheen_color_texture,
                    material.sheen_roughness_texture,
                ]
                .into_iter()
                .flatten()
                {
                    assert_eq!(
                        texture.filter, filter,
                        "material {} slot resolved to {:?}",
                        material.name, texture.filter
                    );
                }
            }

            // A material with every extension texture slot present resolves
            // the page filter into each one.
            let (dir, result) = texture_scene_filtered(1, filter, |value| {
                value["extensionsUsed"] = serde_json::json!([
                    "KHR_materials_specular",
                    "KHR_materials_transmission",
                    "KHR_materials_clearcoat",
                    "KHR_materials_sheen"
                ]);
                value["materials"][0]["emissiveTexture"] = serde_json::json!({ "index": 0 });
                value["materials"][0]["extensions"] = serde_json::json!({
                    "KHR_materials_specular": {
                        "specularTexture": { "index": 0 },
                        "specularColorTexture": { "index": 0 }
                    },
                    "KHR_materials_transmission": {
                        "transmissionTexture": { "index": 0 }
                    },
                    "KHR_materials_clearcoat": {
                        "clearcoatTexture": { "index": 0 },
                        "clearcoatRoughnessTexture": { "index": 0 }
                    },
                    "KHR_materials_sheen": {
                        "sheenColorTexture": { "index": 0 },
                        "sheenRoughnessTexture": { "index": 0 }
                    }
                });
            });
            let scene = result.expect("the extension texture scene loads");
            let material = &scene.materials[0];
            for (name, texture) in [
                ("emissive", material.emissive_texture),
                ("specular", material.specular_texture),
                ("specular color", material.specular_color_texture),
                ("transmission", material.transmission_texture),
                ("coat weight", material.coat_weight_texture),
                ("coat roughness", material.coat_roughness_texture),
                ("sheen color", material.sheen_color_texture),
                ("sheen roughness", material.sheen_roughness_texture),
            ] {
                assert_eq!(
                    texture.expect("the extension slot is present").filter,
                    filter,
                    "the {name} slot resolved to a different filter"
                );
            }
            let _ = std::fs::remove_dir_all(&dir);
        }

        // An explicit glTF nearest sampler overrides the page default; the
        // linear reference samplers leave it alone.
        let (dir, result) = texture_scene(1, |value| {
            value["samplers"] = serde_json::json!([
                { "magFilter": 9728, "minFilter": 9728 }
            ]);
            value["textures"] = serde_json::json!([{ "source": 0, "sampler": 0 }]);
            value["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] =
                serde_json::json!({ "index": 0 });
        });
        let scene = result.expect("the nearest sampler loads");
        assert_eq!(
            scene.materials[0]
                .base_color_texture
                .expect("base colour slot")
                .filter,
            TextureFilter::Nearest
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn principled_at_with_uses_each_slots_filter_mode() {
        use crate::texture::TextureFilter;
        // One white corner texel on black, so nearest reads one, level-zero
        // bilinear reads the corner weight and trilinear reads the mip average.
        let mut rgba = vec![0_u8; 2 * 2 * 4];
        rgba[0..4].copy_from_slice(&[255, 255, 255, 255]);
        let image = TextureImage {
            name: "corner".to_owned(),
            width: 2,
            height: 2,
            rgba,
        };
        // Distinct green and alpha channels exercise the scalar extension
        // slots, whose channel mappings differ from the base colour slots.
        let mut channels = vec![0_u8; 2 * 2 * 4];
        channels[0..4].copy_from_slice(&[10, 120, 200, 64]);
        let channel_image = TextureImage {
            name: "channels".to_owned(),
            width: 2,
            height: 2,
            rgba: channels,
        };
        let images = [image.clone(), channel_image.clone()];
        let texture_for = |image: u32, filter| MaterialTextureRef {
            image,
            uv_set: 0,
            wrap: [WrapMode::Repeat; 2],
            transform: TextureTransform::default(),
            filter,
        };
        let texture = |filter| texture_for(0, filter);
        let material_with = |filter| Material {
            metallic: 0.0,
            roughness: 1.0,
            specular_factor: 1.0,
            emissive: [1.0; 3],
            alpha_mode: AlphaMode::Blend,
            base_color_texture: Some(texture(filter)),
            metallic_roughness_texture: Some(texture(filter)),
            specular_texture: Some(texture(filter)),
            emissive_texture: Some(texture(filter)),
            ..Material::default()
        };
        let uv = [0.3, 0.3];
        let derivatives = UvDerivatives {
            du: [1.0, 0.0],
            dv: [0.0, 1.0],
        };

        // Nearest selects the corner texel itself.
        let nearest =
            material_with(TextureFilter::Nearest).principled_at_with(uv, &images, &derivatives);
        assert!((nearest.base_color[0] - 1.0).abs() < 1e-6);
        assert!((nearest.emission_color[0] - 1.0).abs() < 1e-6);
        assert!((nearest.alpha - 1.0).abs() < 1e-6);
        assert!((nearest.specular_factor - 1.0).abs() < 1e-6);
        assert!((nearest.roughness - 1.0).abs() < 1e-6);

        // Trilinear with pixel-sized derivatives reads the mip average, which
        // differs from the level-zero bilinear sample.
        let trilinear_material = material_with(TextureFilter::Trilinear);
        let trilinear = trilinear_material.principled_at_with(uv, &images, &derivatives);
        let level_zero = trilinear_material.principled_at(uv, &images);
        let transform = TextureTransform::default();
        let wrap = [WrapMode::Repeat; 2];
        let expected_base = image.sample_base_filtered(
            uv,
            wrap,
            &transform,
            &derivatives,
            TextureFilter::Trilinear,
            0.0,
        );
        let expected_scalar = image.sample_encoded_filtered(
            uv,
            wrap,
            &transform,
            &derivatives,
            TextureFilter::Trilinear,
            0.0,
        )[3];
        assert!((trilinear.base_color[0] - expected_base[0]).abs() < 1e-6);
        assert!((trilinear.emission_color[0] - expected_base[0]).abs() < 1e-6);
        assert!((trilinear.specular_factor - expected_scalar).abs() < 1e-6);
        assert!((trilinear.alpha - expected_scalar).abs() < 1e-6);
        assert!((trilinear.roughness - expected_scalar).abs() < 1e-6);
        assert!(
            (trilinear.base_color[0] - level_zero.base_color[0]).abs() > 0.01,
            "trilinear must differ from the level-zero bilinear sample"
        );
        assert!(
            (trilinear.alpha - level_zero.alpha).abs() > 0.1,
            "the filtered alpha must differ from the level-zero sample"
        );

        // Scalar extension slots: coat roughness reads green and sheen
        // roughness reads alpha.
        let scalar_material = |filter| Material {
            metallic: 0.0,
            roughness: 1.0,
            coat_weight: 1.0,
            coat_roughness: 1.0,
            sheen_weight: 1.0,
            sheen_roughness: 1.0,
            coat_roughness_texture: Some(texture_for(1, filter)),
            sheen_roughness_texture: Some(texture_for(1, filter)),
            ..Material::default()
        };
        let nearest_scalar =
            scalar_material(TextureFilter::Nearest).principled_at_with(uv, &images, &derivatives);
        assert!((nearest_scalar.coat_roughness - 120.0 / 255.0).abs() < 1e-6);
        assert!((nearest_scalar.sheen_roughness - 64.0 / 255.0).abs() < 1e-6);
        let trilinear_material = scalar_material(TextureFilter::Trilinear);
        let trilinear_scalar = trilinear_material.principled_at_with(uv, &images, &derivatives);
        let transform = TextureTransform::default();
        let wrap = [WrapMode::Repeat; 2];
        let expected_channels = channel_image.sample_encoded_filtered(
            uv,
            wrap,
            &transform,
            &derivatives,
            TextureFilter::Trilinear,
            0.0,
        );
        assert!(
            (trilinear_scalar.coat_roughness - expected_channels[1]).abs() < 1e-6,
            "coat roughness must use the filtered green channel"
        );
        assert!(
            (trilinear_scalar.sheen_roughness - expected_channels[3]).abs() < 1e-6,
            "sheen roughness must use the filtered alpha channel"
        );
        assert!(
            (trilinear_scalar.coat_roughness - nearest_scalar.coat_roughness).abs() > 0.01,
            "the coat roughness slot must honor its filter"
        );
    }
}
