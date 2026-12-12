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
use crate::texture::{MaterialTextureRef, TextureImage, TextureTransform, WrapMode};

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

/// A material's diffuse response and its fixed colour.
///
/// A texture slot multiplies its factor; a slot with no texture leaves the
/// factor in charge. Normals stay geometric and emission is not traced, so the
/// bake reads only the base colour and the metallic-roughness images.
#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    pub base_color: [f32; 3],
    /// The base colour factor's alpha; the image's alpha multiplies it.
    pub base_color_alpha: f32,
    pub metallic: f32,
    pub roughness: f32,
    /// The glTF KHR_materials_specular factor. The measured neutral is 1.0,
    /// which is Blender's Specular IOR Level 0.5; zero keeps the whole diffuse
    /// lobe. `specularColorFactor` and the specular texture are not read, so
    /// the model's specular share is achromatic.
    pub specular_factor: f32,
    /// The dielectric index of refraction, which sets the Fresnel F0.
    pub ior: f32,
    pub emissive: [f32; 3],
    pub alpha_mode: AlphaMode,
    /// The coverage cutoff for [`AlphaMode::Mask`].
    pub alpha_cutoff: f32,
    pub base_color_texture: Option<MaterialTextureRef>,
    pub metallic_roughness_texture: Option<MaterialTextureRef>,
}

/// The Schlick Fresnel between the two ends of the curve at one cosine.
///
/// The glTF specular factor scales both ends: F0 is the factor times the
/// IOR's reflectance, and F90 is the factor itself. A factor of zero therefore
/// removes the reflection at every angle.
pub fn dielectric_fresnel(cosine: f32, f0: f32, specular_factor: f32) -> f32 {
    let f90 = specular_factor.clamp(0.0, 1.0);
    f0 + (f90 - f0) * (1.0 - cosine.clamp(0.0, 1.0)).powi(5)
}

/// The Principled diffuse energy share at one roughness.
///
/// The values were measured against uniform panel references: base colour
/// one, metallic zero, IOR 1.5, Specular IOR Level 0.5, no coat, sheen or
/// transmission, at 0.05 roughness steps. The remaining energy goes to the
/// specular lobe, so a bounce's diffuse albedo is base colour times one minus
/// metallic times this share. The table is linear between the measured points.
pub fn specular_energy_weight(roughness: f32) -> f32 {
    const POINTS: [f32; 21] = [
        0.96,
        0.960_000_3,
        0.960_002_7,
        0.960_013_4,
        0.960_043_2,
        0.960_112_2,
        0.960_250_7,
        0.960_500_2,
        0.960_934_1,
        0.961_599_6,
        0.962_614_7,
        0.963_982_8,
        0.965_790_7,
        0.967_964_4,
        0.970_472_8,
        0.973_191_4,
        0.976_009,
        0.978_800_9,
        0.981_480_2,
        0.983_952_8,
        0.986_211_2,
    ];
    let scaled = roughness.clamp(0.0, 1.0) * 20.0;
    let index = scaled.floor() as usize;
    if index >= POINTS.len() - 1 {
        return POINTS[POINTS.len() - 1];
    }
    let fraction = scaled - index as f32;
    POINTS[index] + (POINTS[index + 1] - POINTS[index]) * fraction
}

/// The cosine-weighted average of [`WHITE_ALBEDO`] over the view hemisphere.
pub const WHITE_ALBEDO_AVERAGE: [f32; 21] = [
    0.998698, 0.998668, 0.9982678, 0.9965675, 0.9927811, 0.9857764, 0.974667, 0.9589047, 0.9381856,
    0.9107817, 0.8788066, 0.839847, 0.7958991, 0.7484389, 0.6961488, 0.6419913, 0.5856305,
    0.5316395, 0.4772483, 0.4252207, 0.376062,
];

/// The single-scatter white GGX directional reflectance at 17 view cosines
/// between zero and one, for each roughness step. Row-major.
pub const WHITE_ALBEDO: [f32; 357] = [
    0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0,
    0.9991142, 0.9997728, 0.9999463, 0.9998869, 1.000012, 0.9999479, 1.00002, 0.9999602, 0.9999602,
    0.9999776, 0.9999695, 0.9999812, 0.9999982, 0.9999954, 0.9999885, 0.9999933, 0.0, 0.9842422,
    0.9963156, 0.9982913, 0.9991565, 0.9993911, 0.9993976, 0.9996993, 0.9997712, 0.9997852,
    0.9998035, 0.9998512, 0.9998868, 0.9998129, 0.9998977, 0.999913, 0.9999005, 0.0, 0.9358637,
    0.9800568, 0.9908906, 0.9946366, 0.9967557, 0.9977306, 0.9983218, 0.9988467, 0.9988882,
    0.9989232, 0.9991694, 0.9991723, 0.999321, 0.9993829, 0.999489, 0.9994752, 0.0, 0.8930191,
    0.9460527, 0.9720168, 0.9831482, 0.9892094, 0.9923237, 0.994291, 0.9953058, 0.9965398,
    0.9968069, 0.9973455, 0.9975925, 0.9981555, 0.9979086, 0.9982185, 0.9984094, 0.0, 0.8761524,
    0.907651, 0.9398851, 0.9606886, 0.9730329, 0.9807009, 0.9845718, 0.9886992, 0.9910055,
    0.991437, 0.9933689, 0.9937919, 0.9945401, 0.9949268, 0.9954423, 0.9956073, 0.0, 0.8803935,
    0.8798743, 0.9048196, 0.9299508, 0.9476318, 0.9601908, 0.9690952, 0.9740073, 0.9787116,
    0.9821991, 0.9846554, 0.9864454, 0.988125, 0.9893842, 0.9900501, 0.9907944, 0.0, 0.882209,
    0.8684862, 0.8788419, 0.8975182, 0.9181052, 0.9315902, 0.9439651, 0.9541223, 0.9608733,
    0.9662165, 0.9709791, 0.9738023, 0.9764428, 0.9784105, 0.980817, 0.9820883, 0.0, 0.8777533,
    0.8573632, 0.8634495, 0.8734371, 0.885512, 0.9017167, 0.9144534, 0.9266864, 0.9356026,
    0.9442589, 0.9507158, 0.9548388, 0.9592476, 0.9610735, 0.965127, 0.9673454, 0.0, 0.8818208,
    0.8552154, 0.8429261, 0.8480615, 0.8561133, 0.8688005, 0.8796022, 0.8901528, 0.9013935,
    0.9120509, 0.919822, 0.9277529, 0.9325659, 0.9386448, 0.9420917, 0.9466061, 0.0, 0.8697822,
    0.8464532, 0.8339041, 0.8293565, 0.8300629, 0.8340713, 0.8469253, 0.8574452, 0.8653375,
    0.8747941, 0.8830026, 0.8912684, 0.8994328, 0.9060452, 0.910834, 0.9164211, 0.0, 0.8605306,
    0.8334071, 0.8167223, 0.8085217, 0.8018643, 0.8049117, 0.8092104, 0.8160291, 0.8243757,
    0.8331535, 0.8407326, 0.8485361, 0.8539804, 0.862648, 0.869305, 0.8754265, 0.0, 0.8340334,
    0.818789, 0.7952237, 0.7830184, 0.778146, 0.7729236, 0.7755771, 0.7761513, 0.780968, 0.7846189,
    0.79117, 0.7981929, 0.8045339, 0.8112546, 0.818724, 0.8254138, 0.0, 0.8178115, 0.7927916,
    0.7778843, 0.7610895, 0.7496246, 0.7430306, 0.737697, 0.7370461, 0.7346454, 0.7366962,
    0.7401394, 0.7450901, 0.7486668, 0.7547176, 0.7602245, 0.7645203, 0.0, 0.7932086, 0.7680288,
    0.7459656, 0.7295206, 0.7153153, 0.7071927, 0.6995559, 0.6929786, 0.6881856, 0.685616,
    0.6864035, 0.6872587, 0.6882595, 0.6902179, 0.6955817, 0.6982751, 0.0, 0.7631929, 0.7363774,
    0.7155155, 0.697876, 0.6787761, 0.6676289, 0.656004, 0.6468157, 0.6408713, 0.6336998,
    0.6306537, 0.6292188, 0.6274271, 0.6263931, 0.6266455, 0.6276105, 0.0, 0.7266523, 0.7012973,
    0.6814053, 0.6583202, 0.6403583, 0.6251782, 0.6123233, 0.6006482, 0.5899855, 0.5788494,
    0.5748822, 0.5694229, 0.5628766, 0.5606055, 0.5563611, 0.5544527, 0.0, 0.6930145, 0.668275,
    0.6427459, 0.6191991, 0.6001776, 0.5833005, 0.5672695, 0.5539186, 0.540444, 0.5306367,
    0.5213666, 0.5109298, 0.5044402, 0.497443, 0.4905544, 0.4845365, 0.0, 0.6576055, 0.6290328,
    0.6034156, 0.5809747, 0.5568617, 0.5368784, 0.5209719, 0.5039784, 0.491076, 0.4789994,
    0.4663091, 0.455633, 0.4434003, 0.4342096, 0.4269445, 0.4212469, 0.0, 0.6183801, 0.5877496,
    0.5578598, 0.5352152, 0.5137922, 0.4904091, 0.4733977, 0.4573303, 0.4416077, 0.4268088,
    0.4140588, 0.401169, 0.389487, 0.3792852, 0.3690446, 0.3594719, 0.0, 0.5780674, 0.5449239,
    0.5164681, 0.4887484, 0.465856, 0.4471432, 0.4270735, 0.4094348, 0.394222, 0.3776711,
    0.3632561, 0.3511361, 0.3374298, 0.3277, 0.3183912, 0.3066471,
];

/// The white lobe's hemisphere-average reflectance at one roughness.
pub fn white_albedo_average(roughness: f32) -> f32 {
    let scaled = roughness.clamp(0.0, 1.0) * 20.0;
    let index = scaled.floor() as usize;
    if index >= 20 {
        return WHITE_ALBEDO_AVERAGE[20];
    }
    let fraction = scaled - index as f32;
    WHITE_ALBEDO_AVERAGE[index]
        + (WHITE_ALBEDO_AVERAGE[index + 1] - WHITE_ALBEDO_AVERAGE[index]) * fraction
}

/// The white lobe's directional reflectance at one view cosine and roughness.
pub fn white_albedo(cosine: f32, roughness: f32) -> f32 {
    let scaled = roughness.clamp(0.0, 1.0) * 20.0;
    let row = scaled.floor() as usize;
    let next_row = (row + 1).min(20);
    let fraction_row = scaled - row as f32;
    let scaled_column = cosine.clamp(0.0, 1.0) * 16.0;
    let column = (scaled_column.floor() as usize).min(16);
    let next_column = (column + 1).min(16);
    let fraction_column = scaled_column - column as f32;
    let low = WHITE_ALBEDO[row * 17 + column]
        + (WHITE_ALBEDO[row * 17 + next_column] - WHITE_ALBEDO[row * 17 + column])
            * fraction_column;
    let high = WHITE_ALBEDO[next_row * 17 + column]
        + (WHITE_ALBEDO[next_row * 17 + next_column] - WHITE_ALBEDO[next_row * 17 + column])
            * fraction_column;
    low + (high - low) * fraction_row
}

impl Material {
    /// The scale of the measured neutral specular share.
    ///
    /// The glTF factor is 1.0 at the measured neutral, which is Blender's
    /// Specular IOR Level 0.5; the share is proportional to that factor and to
    /// the Fresnel F0 that the IOR sets. A factor of zero leaves no share.
    pub fn specular_share_scale(&self) -> f32 {
        let f0 = |ior: f32| {
            let ratio = (ior - 1.0) / (ior + 1.0);
            ratio * ratio
        };
        self.specular_factor.max(0.0) * (f0(self.ior) / f0(1.5))
    }

    /// True when the bake samples an image for this material.
    pub fn has_sampled_texture(&self) -> bool {
        self.base_color_texture.is_some() || self.metallic_roughness_texture.is_some()
    }

    /// The surface's alpha at a point.
    ///
    /// An opaque material is always one and reads no image. A mask is one at or
    /// above the cutoff and zero below it. A blend keeps the factor times the
    /// image alpha, so a partly transparent surface carries a proportional
    /// share of the diffuse lobe.
    pub fn alpha_at(&self, uv: [f32; 2], images: &[TextureImage]) -> f32 {
        if self.alpha_mode == AlphaMode::Opaque {
            return 1.0;
        }
        let mut alpha = self.base_color_alpha;
        if let Some(texture) = self.base_color_texture {
            alpha *=
                images[texture.image as usize].sample_alpha(uv, texture.wrap, &texture.transform);
        }
        if self.alpha_mode == AlphaMode::Mask {
            if alpha >= self.alpha_cutoff { 1.0 } else { 0.0 }
        } else {
            alpha.clamp(0.0, 1.0)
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
    #[error(
        "material {material} ({name}) reads texture coordinate set {uv_set} in its {texture} texture; the bake samples material textures at set 0"
    )]
    UnsupportedTextureUvSet {
        material: u32,
        name: String,
        texture: TextureKind,
        uv_set: u32,
    },
    #[error(
        "mesh {mesh} reads texture set 0 through material {material}, but it has no TEXCOORD_0"
    )]
    MissingMaterialUv { mesh: String, material: u32 },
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
}

impl Scene {
    /// Read a glTF, flatten its nodes, and check it against one page.
    ///
    /// Only the selected page's targets, blockers and no-shadow names mark the
    /// flattened meshes, and the page's texture coordinate set supplies the
    /// light-map coordinates.
    pub fn load(path: impl AsRef<Path>, page: &Page) -> Result<Self, SceneError> {
        let path = path.as_ref();
        let (document, buffers, mut image_data) =
            gltf::import(path).map_err(|source| SceneError::Gltf {
                path: path.display().to_string(),
                source,
            })?;

        // Only the images that a sampled slot reads are decoded into the scene.
        // Normal and emissive images stay out: the bake keeps geometric normals
        // and traces no emission, so they would cost memory and nothing else.
        let mut images = Vec::new();
        let mut image_layers: HashMap<usize, u32> = HashMap::new();
        let mut materials = Vec::with_capacity(document.materials().len());
        for material in document.materials() {
            let pbr = material.pbr_metallic_roughness();
            let extensions = material.extensions();
            let specular_factor = extensions
                .and_then(|extensions| extensions.get("KHR_materials_specular"))
                .and_then(|extension| extension.get("specularFactor"))
                .and_then(serde_json::Value::as_f64)
                .map_or(1.0, |factor| factor as f32);
            let ior = extensions
                .and_then(|extensions| extensions.get("KHR_materials_ior"))
                .and_then(|extension| extension.get("ior"))
                .and_then(serde_json::Value::as_f64)
                .map_or(1.5, |ior| ior as f32);
            materials.push(Material {
                name: material.name().unwrap_or("material").to_owned(),
                base_color: pbr.base_color_factor()[..3]
                    .try_into()
                    .expect("three channels"),
                base_color_alpha: pbr.base_color_factor()[3],
                metallic: pbr.metallic_factor(),
                roughness: pbr.roughness_factor(),
                specular_factor,
                ior,
                emissive: material.emissive_factor(),
                alpha_mode: AlphaMode::from_gltf(material.alpha_mode()),
                alpha_cutoff: material.alpha_cutoff().unwrap_or(0.5),
                base_color_texture: load_texture_ref(
                    pbr.base_color_texture(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
                metallic_roughness_texture: load_texture_ref(
                    pbr.metallic_roughness_texture(),
                    &mut image_data,
                    &mut images,
                    &mut image_layers,
                )?,
            });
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

                let material_uvs: Vec<[f32; 2]> = if materials[material].has_sampled_texture() {
                    reader
                        .read_tex_coords(0)
                        .map(|values| values.into_f32().collect())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };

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

        // Every traced surface may be sampled at an indirect hit, so every
        // material texture must read set 0 and every such mesh must carry it.
        for mesh in &meshes {
            let material = &materials[mesh.material];
            for (kind, texture) in [
                (TextureKind::BaseColor, material.base_color_texture),
                (
                    TextureKind::MetallicRoughness,
                    material.metallic_roughness_texture,
                ),
            ] {
                let Some(texture) = texture else { continue };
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
                        material: mesh.material as u32,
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

/// Read one sampled material texture: its image, wrap modes and transform.
///
/// The image is decoded once and shared by every slot that reads it.
fn load_texture_ref(
    info: Option<gltf::texture::Info<'_>>,
    decoded: &mut [gltf::image::Data],
    images: &mut Vec<TextureImage>,
    layers: &mut HashMap<usize, u32>,
) -> Result<Option<MaterialTextureRef>, SceneError> {
    let Some(info) = info else {
        return Ok(None);
    };
    let texture = info.texture();
    let Some(image) = texture.source() else {
        return Err(SceneError::TextureWithoutSource {
            name: texture
                .name()
                .map_or_else(|| format!("texture-{}", texture.index()), str::to_owned),
        });
    };
    let sampler = texture.sampler();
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
    let wrap = [
        WrapMode::from_gltf(sampler.wrap_s()),
        WrapMode::from_gltf(sampler.wrap_t()),
    ];

    let index = image.index();
    let layer = match layers.get(&index) {
        Some(&layer) => layer,
        None => {
            let name = image.name().unwrap_or("image").to_owned();
            let data = decoded
                .get_mut(index)
                .ok_or_else(|| SceneError::MissingImage {
                    name: name.clone(),
                    image: index,
                })?;
            let texture_image = decode_image(&name, data)?;
            let layer = images.len() as u32;
            images.push(texture_image);
            layers.insert(index, layer);
            layer
        }
    };

    Ok(Some(MaterialTextureRef {
        image: layer,
        uv_set,
        wrap,
        transform,
    }))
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
                assert!(error.to_string().contains("first triangle"));
            }
            other => panic!("expected a texture UV set conflict, got {other:?}"),
        }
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
            chart_margin_texels: Default::default(),
            targets: vec!["floor".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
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
    fn the_material_specular_extensions_set_the_share_scale() {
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
        assert_eq!(material.specular_share_scale(), 0.0);
        let _ = std::fs::remove_dir_all(&dir);

        let (dir, result) = texture_scene(1, |_| {});
        let scene = result.expect("scene");
        let material = &scene.materials[0];
        assert_eq!(material.specular_factor, 1.0);
        assert_eq!(material.ior, 1.5);
        assert!((material.specular_share_scale() - 1.0).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(&dir);

        let (dir, result) = texture_scene(1, |value| {
            value["extensionsUsed"] = serde_json::json!(["KHR_materials_specular"]);
            value["materials"][0]["extensions"] = serde_json::json!({
                "KHR_materials_specular": { "specularFactor": 0.5 }
            });
        });
        let scene = result.expect("scene");
        assert_eq!(scene.materials[0].specular_factor, 0.5);
        assert!((scene.materials[0].specular_share_scale() - 0.5).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_measured_specular_weights_interpolate() {
        const MEASURED: [f32; 21] = [
            0.96,
            0.960_000_3,
            0.960_002_7,
            0.960_013_4,
            0.960_043_2,
            0.960_112_2,
            0.960_250_7,
            0.960_500_2,
            0.960_934_1,
            0.961_599_6,
            0.962_614_7,
            0.963_982_8,
            0.965_790_7,
            0.967_964_4,
            0.970_472_8,
            0.973_191_4,
            0.976_009,
            0.978_800_9,
            0.981_480_2,
            0.983_952_8,
            0.986_211_2,
        ];
        for (index, expected) in MEASURED.iter().enumerate() {
            let roughness = index as f32 / 20.0;
            let actual = specular_energy_weight(roughness);
            assert!(
                (actual - expected).abs() <= 1e-6,
                "roughness {roughness}: {actual} against {expected}"
            );
        }
        let middle = (MEASURED[0] + MEASURED[1]) * 0.5;
        assert!((specular_energy_weight(0.025) - middle).abs() <= 1e-6);
        assert_eq!(specular_energy_weight(1.5), MEASURED[20]);
    }

    /// A deterministic uniform draw for the optical tests.
    fn test_uniform(state: &mut u32) -> f32 {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*state >> 8) as f32 / 16_777_216.0
    }

    fn test_smith_g1(cosine: f32, alpha_sq: f32) -> f32 {
        2.0 * cosine / (cosine + (alpha_sq + (1.0 - alpha_sq) * cosine * cosine).sqrt())
    }

    /// The dielectric lobe restores the energy single scattering loses.
    ///
    /// The reference-direction DHR is the single-scatter integral plus the
    /// Kulla-Conty multiple-scatter term: the average Fresnel squared times the
    /// white lobe's lost energy. The term is physical, so the result stays
    /// within the energy bounds rather than being fitted to a measured
    /// complement.
    #[test]
    fn the_dielectric_lobe_restores_its_lost_energy() {
        let mut state = 0x9e37_79b9u32;
        for factor in [1.0_f32, 0.5, 0.0] {
            for index in 0..21 {
                let roughness = index as f32 / 20.0;
                let f0 = (0.04 * factor).clamp(0.0, 1.0);
                let f90 = factor.clamp(0.0, 1.0);
                let alpha = roughness * roughness;
                let alpha_sq = alpha * alpha;
                let samples = 100_000;
                let mut sum = 0.0_f64;
                for _ in 0..samples {
                    let u1 = test_uniform(&mut state);
                    let _ = test_uniform(&mut state);
                    let cos_h = ((1.0 - u1) / (1.0 + (alpha_sq - 1.0) * u1)).max(0.0).sqrt();
                    let incident_cosine = 2.0 * cos_h * cos_h - 1.0;
                    if incident_cosine > 0.0 {
                        let geometry = test_smith_g1(incident_cosine, alpha_sq);
                        let fresnel = f0 + (f90 - f0) * (1.0 - cos_h).powi(5);
                        sum += f64::from(geometry * fresnel);
                    }
                }
                let single = (sum / samples as f64) as f32;
                let average_fresnel = f0 + (f90 - f0) / 21.0;
                let multiple =
                    average_fresnel * average_fresnel * (1.0 - white_albedo(1.0, roughness));
                assert!(multiple >= 0.0, "factor {factor} roughness {roughness}");
                let dhr = single + multiple;
                assert!(
                    dhr >= single && dhr <= 1.0 + 1e-3,
                    "factor {factor} roughness {roughness}: DHR {dhr} from single {single}"
                );
            }
        }
    }

    /// The Fresnel profile stays physical: the reference direction is not
    /// forced to the complement, so grazing reflectance rises with the angle.
    #[test]
    fn the_dielectric_lobe_keeps_its_fresnel_profile() {
        let mut state = 0xdead_beefu32;
        for roughness in [0.3_f32, 0.6, 1.0] {
            let alpha = roughness * roughness;
            let alpha_sq = alpha * alpha;
            let samples = 100_000;
            let mut dhr = [0.0_f32; 2];
            for (slot, view_cosine) in [1.0_f32, 0.01].into_iter().enumerate() {
                let sine = (1.0 - view_cosine * view_cosine).max(0.0).sqrt();
                let mut sum = 0.0_f64;
                for _ in 0..samples {
                    let u1 = test_uniform(&mut state);
                    let u2 = test_uniform(&mut state);
                    let cos_h = ((1.0 - u1) / (1.0 + (alpha_sq - 1.0) * u1)).max(0.0).sqrt();
                    let sin_h = (1.0 - cos_h * cos_h).max(0.0).sqrt();
                    let phi = 2.0 * std::f32::consts::PI * u2;
                    let view_dot_half = sine * sin_h * phi.cos() + view_cosine * cos_h;
                    if view_dot_half <= 0.0 {
                        continue;
                    }
                    let incident_cosine = 2.0 * view_dot_half * cos_h - view_cosine;
                    if incident_cosine > 0.0 {
                        let geometry = test_smith_g1(incident_cosine, alpha_sq)
                            * test_smith_g1(view_cosine, alpha_sq);
                        let fresnel = 0.04 + 0.96 * (1.0 - view_dot_half).powi(5);
                        sum +=
                            f64::from(geometry * fresnel * view_dot_half / (view_cosine * cos_h));
                    }
                }
                dhr[slot] = (sum / samples as f64) as f32;
            }
            assert!(
                dhr[1].is_finite() && dhr[1] > dhr[0],
                "roughness {roughness}: grazing {} must exceed normal {}",
                dhr[1],
                dhr[0]
            );
        }
    }

    /// The white lobe's single and multiple DHR integrals at one roughness.
    ///
    /// The single scatter is integrated with GGX sampling; the multiple term
    /// with cosine sampling against the table.
    fn white_lobe_parts(roughness: f32, state: &mut u32) -> (f32, f32) {
        let alpha = roughness * roughness;
        let alpha_sq = alpha * alpha;
        let samples = 100_000;
        let mut single = 0.0_f64;
        let mut multiple = 0.0_f64;
        for _ in 0..samples {
            let u1 = test_uniform(state);
            let _ = test_uniform(state);
            let cos_h = ((1.0 - u1) / (1.0 + (alpha_sq - 1.0) * u1)).max(0.0).sqrt();
            let incident_cosine = 2.0 * cos_h * cos_h - 1.0;
            if incident_cosine > 0.0 {
                single += f64::from(test_smith_g1(incident_cosine, alpha_sq));
            }
            // A cosine-weighted incident direction for the multiple term.
            let incident = (1.0 - u1).max(0.0).sqrt();
            multiple += f64::from(
                (1.0 - white_albedo(incident, roughness))
                    / (1.0 - white_albedo_average(roughness)).max(1e-4),
            );
        }
        (
            (single / samples as f64) as f32,
            (multiple / samples as f64) as f32,
        )
    }

    /// The specular factor scales both Fresnel ends.
    ///
    /// `KHR_materials_specular` sets the grazing end to the factor itself, so
    /// F90 is 1, 0.5 and 0 at those factors; F0 is the factor times the IOR's
    /// normal-incidence reflectance. The Kulla-Conty average Fresnel follows,
    /// and a zero factor has no reflection at any angle.
    #[test]
    fn the_specular_factor_scales_both_fresnel_ends() {
        for (factor, f0, expected_average) in [
            (1.0_f32, 0.04_f32, 0.085714_f32),
            (0.5, 0.02, 0.042857),
            (0.25, 0.01, 0.021429),
            (0.0, 0.0, 0.0),
        ] {
            assert_eq!(dielectric_fresnel(0.0, f0, factor), factor);
            assert_eq!(dielectric_fresnel(1.0, f0, factor), f0);
            let average = f0 + (factor - f0) / 21.0;
            assert!(
                (average - expected_average).abs() <= 1e-5,
                "factor {factor}: the Kulla-Conty average is {average}"
            );
        }
        assert_eq!(dielectric_fresnel(0.0, 0.0, 0.0), 0.0);
        assert_eq!(dielectric_fresnel(0.5, 0.0, 0.0), 0.0);
        assert_eq!(dielectric_fresnel(1.0, 0.0, 0.0), 0.0);
    }

    /// The multiple-scatter mixture bounds one bounce's weight.
    ///
    /// The continuation samples the multiple lobe by a cosine with half the
    /// draws, so its weight over that mixture is at most pi times the lobe
    /// value over the mix share. The lobe value is at most one over pi times
    /// the energy the single scatter retains, which bounds a bounce and the
    /// eight-bounce product inside the f32 range.
    #[test]
    fn the_multiple_scatter_mixture_weight_is_bounded() {
        const MIX: f32 = 0.5;
        for index in 0..21 {
            let roughness = index as f32 / 20.0;
            let retained = 1.0 - white_albedo_average(roughness);
            let bound = 1.0 / (retained * MIX);
            for cosine in [1.0_f32, 0.5, 0.1, 0.01] {
                let outside = 1.0 - white_albedo(cosine, roughness);
                let multiple = outside * outside / (std::f32::consts::PI * retained);
                let weight = std::f32::consts::PI * multiple / MIX;
                assert!(
                    weight <= bound + 1e-3,
                    "roughness {roughness} cosine {cosine}: weight {weight} above {bound}"
                );
            }
            assert!(
                bound.powi(8) < f32::MAX,
                "roughness {roughness}: eight bounces of {bound} leave the f32 range"
            );
        }
    }

    /// The white-metal lobe returns the unit reflectance.
    #[test]
    fn the_white_metal_lobe_returns_the_base_reflectance() {
        let mut state = 0x1234_5678u32;
        for index in 0..21 {
            let roughness = index as f32 / 20.0;
            let (single, multiple) = white_lobe_parts(roughness, &mut state);
            let outside = white_albedo(1.0, roughness);
            let dhr = single + multiple * (1.0 - outside);
            assert!(
                (dhr - 1.0).abs() <= 0.02,
                "roughness {roughness}: the white metal DHR is {dhr}"
            );
        }
    }

    /// The coloured metal carries the base once on the single scatter and
    /// twice on the multiple scatter.
    ///
    /// The Kulla-Conty multiple lobe reflects at least twice, so its
    /// reflectance is the base squared. The total therefore lies between the
    /// base and its square and is darker than the base at a rough surface.
    #[test]
    fn the_coloured_metal_lobe_carries_the_base_twice_in_the_multiple_scatter() {
        let mut state = 0x8765_4321u32;
        for base in [0.8_f32, 0.5, 0.3] {
            for index in [2_usize, 6, 12, 20] {
                let roughness = index as f32 / 20.0;
                let (single, multiple) = white_lobe_parts(roughness, &mut state);
                let outside = white_albedo(1.0, roughness);
                let metal = base * single + base * base * multiple * (1.0 - outside);
                assert!(
                    metal <= base + 0.02 && metal >= base * base - 0.02,
                    "base {base} roughness {roughness}: the metal DHR is {metal}"
                );
                assert!(
                    metal < base,
                    "base {base} roughness {roughness}: a coloured rough metal \
                     must be darker than its base, got {metal}"
                );
                // One Cycles Principled point: a full metal of base 0.5 at
                // roughness 0.5 under a uniform world reflects 0.47882 at
                // normal incidence. The Kulla-Conty integral gives 0.47885.
                if (base - 0.5).abs() < 1e-6 && (roughness - 0.5).abs() < 1e-6 {
                    assert!(
                        (metal - 0.47882).abs() / 0.47882 <= 0.01,
                        "the Cycles Principled point: {metal} against 0.47882"
                    );
                }
            }
        }
    }
}
