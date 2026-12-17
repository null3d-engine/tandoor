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
    /// The glTF KHR_materials_specular factor. The neutral value is 1.0,
    /// which is Blender's Specular IOR Level 0.5; zero keeps the whole diffuse
    /// lobe. The factor scales the normal-incidence F0 while the grazing F90
    /// stays one, matching Cycles Principled. `specularColorFactor` and the
    /// specular texture are not read, so the model's specular share is
    /// achromatic.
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

/// The Principled diffuse energy share at one roughness and view cosine.
///
/// The values are the diffuse remainder after the specular lobe's directional
/// reflectance at the outgoing direction: base colour one, metallic zero, IOR
/// 1.5, Specular IOR Level 0.5, no coat, sheen or transmission. The reflectance
/// integrates the exact-Fresnel, height-correlated masking-shadowing and
/// multiple-scatter lobe over the incident hemisphere, so the diffuse and
/// specular shares together return the incoming energy at that view. Rows are
/// roughness 0 to 1 and columns are the view cosine 0 to 1, both in 0.05
/// steps; the table is bilinear between the points.
pub const SPECULAR_ENERGY_WEIGHTS: [[f32; 21]; 21] = [
    [
        0.0005812, 0.2478695, 0.4284075, 0.5616944, 0.6611056, 0.7358096, 0.7922437, 0.8350183,
        0.8674908, 0.8921393, 0.9108133, 0.9249061, 0.935475, 0.9433275, 0.9490831, 0.9532193,
        0.9561053, 0.9580274, 0.9592081, 0.9598206, 0.96,
    ],
    [
        0.0687821, 0.2507441, 0.4292166, 0.5620233, 0.661256, 0.7358765, 0.7922724, 0.8350257,
        0.86749, 0.8921343, 0.9108057, 0.9248982, 0.9354683, 0.9433219, 0.9490787, 0.953216,
        0.9561029, 0.9580258, 0.9592072, 0.9598201, 0.9599995,
    ],
    [
        0.1699718, 0.285718, 0.4388945, 0.5660421, 0.6631196, 0.7367696, 0.7926828, 0.8351905,
        0.8675288, 0.8921112, 0.9107561, 0.9248401, 0.9354137, 0.9432718, 0.9490383, 0.9531844,
        0.9560792, 0.9580106, 0.9591986, 0.959817, 0.9600046,
    ],
    [
        0.2814443, 0.3759929, 0.4731655, 0.5809342, 0.6702752, 0.7403468, 0.7944562, 0.8360159,
        0.8678498, 0.8921667, 0.9106832, 0.9247103, 0.9352686, 0.9431375, 0.9489234, 0.9530922,
        0.956011, 0.9579658, 0.9591752, 0.9598129, 0.9600167,
    ],
    [
        0.3876335, 0.4722904, 0.5353371, 0.6132924, 0.6871812, 0.7493196, 0.7992076, 0.8384645,
        0.8690203, 0.8926339, 0.910768, 0.9246064, 0.9350824, 0.9429337, 0.9487331, 0.9529343,
        0.9558942, 0.9578908, 0.9591372, 0.9598113, 0.9600512,
    ],
    [
        0.4836372, 0.5533012, 0.6050419, 0.6596293, 0.7152165, 0.7657522, 0.8086657, 0.8437853,
        0.8718994, 0.8940835, 0.9113936, 0.9247734, 0.9350148, 0.9427601, 0.9485346, 0.9527566,
        0.9557567, 0.9578043, 0.9591075, 0.9598331, 0.9601082,
    ],
    [
        0.5663297, 0.6223444, 0.6671951, 0.7087441, 0.7498717, 0.7886461, 0.823207, 0.8527486,
        0.8772549, 0.8971586, 0.9130554, 0.9255858, 0.9353321, 0.9428158, 0.9484676, 0.9526549,
        0.955673, 0.957764, 0.959125, 0.9599131, 0.9602575,
    ],
    [
        0.6352337, 0.681047, 0.7192631, 0.753047, 0.784678, 0.8142647, 0.8411647, 0.8648705,
        0.885181, 0.9021798, 0.9161332, 0.9273913, 0.9363398, 0.9433408, 0.948724, 0.9527795,
        0.9557547, 0.9578579, 0.9592622, 0.9601089, 0.9605135,
    ],
    [
        0.691594, 0.7300399, 0.7623265, 0.7904517, 0.8158352, 0.8389765, 0.859938, 0.8786062,
        0.8949169, 0.9088882, 0.9206369, 0.9303445, 0.938235, 0.9445411, 0.9494899, 0.9532931,
        0.9561398, 0.9581976, 0.9596086, 0.9604947, 0.9609574,
    ],
    [
        0.7372279, 0.7703276, 0.7977014, 0.821352, 0.8422501, 0.8608844, 0.8775389, 0.8923181,
        0.905304, 0.9165668, 0.9261941, 0.9342987, 0.9410162, 0.9464935, 0.9508795, 0.9543191,
        0.9569489, 0.9588932, 0.9602634, 0.9611572, 0.9616614,
    ],
    [
        0.7739542, 0.8031284, 0.826607, 0.8466671, 0.8641582, 0.8795102, 0.8930447, 0.9049471,
        0.9153729, 0.9244397, 0.9322501, 0.9389008, 0.9444898, 0.9491187, 0.9528897, 0.9559021,
        0.9582506, 0.9600254, 0.9613089, 0.9621752, 0.9626898,
    ],
    [
        0.803424, 0.8297087, 0.8501535, 0.8673653, 0.8822011, 0.8950707, 0.9062898, 0.9160634,
        0.9245715, 0.9319506, 0.9383146, 0.9437601, 0.9483721, 0.9522314, 0.9554152, 0.9579963,
        0.9600431, 0.9616199, 0.9627875, 0.9636008, 0.9641092,
    ],
    [
        0.8270436, 0.8512206, 0.8693147, 0.8842996, 0.8970553, 0.9080098, 0.9174702, 0.9256467,
        0.9327167, 0.9388215, 0.9440759, 0.9485764, 0.9524005, 0.9556198, 0.9582982, 0.9604938,
        0.9622594, 0.9636434, 0.9646906, 0.9654425, 0.9659369,
    ],
    [
        0.8459834, 0.8686528, 0.8849562, 0.8981966, 0.909328, 0.9187915, 0.9268984, 0.9338557,
        0.9398372, 0.94498, 0.9493944, 0.9531734, 0.9563888, 0.9591061, 0.9613809, 0.9632624,
        0.9647946, 0.9660154, 0.96696, 0.9676601, 0.9681441,
    ],
    [
        0.8611935, 0.8828478, 0.8977765, 0.9096674, 0.9195307, 0.9278321, 0.9348873, 0.9409046,
        0.946053, 0.9504638, 0.9542424, 0.9574759, 0.9602314, 0.962568, 0.964536, 0.9661784,
        0.967533, 0.9686315, 0.9695023, 0.9701711, 0.9706605,
    ],
    [
        0.8734388, 0.8944724, 0.9083614, 0.9192062, 0.9280811, 0.9354753, 0.9417111, 0.9469994,
        0.9515049, 0.9553548, 0.9586489, 0.9614696, 0.963879, 0.9659313, 0.967672, 0.9691395,
        0.9703674, 0.9713823, 0.9722086, 0.9728677, 0.9733793,
    ],
    [
        0.8833288, 0.904052, 0.9171688, 0.9272084, 0.9353137, 0.9419992, 0.9475955, 0.9523153,
        0.9563221, 0.9597387, 0.962661, 0.9651671, 0.9673149, 0.9691544, 0.9707273, 0.9720681,
        0.9732073, 0.9741678, 0.9749712, 0.9756355, 0.9761765,
    ],
    [
        0.891346, 0.9120123, 0.9245647, 0.933987, 0.9414922, 0.9476233, 0.952719, 0.9569943,
        0.9606115, 0.9636909, 0.966325, 0.9685883, 0.9705353, 0.9722127, 0.973659, 0.9749058,
        0.9759806, 0.9769042, 0.9776953, 0.9783701, 0.9789418,
    ],
    [
        0.897872, 0.9186904, 0.9308383, 0.9397874, 0.946825, 0.9525199, 0.957221, 0.961146,
        0.9644564, 0.9672706, 0.9696783, 0.9717509, 0.9735403, 0.9750904, 0.976437, 0.9776091,
        0.9786325, 0.9795255, 0.9803054, 0.9809864, 0.9815803,
    ],
    [
        0.9032077, 0.9243396, 0.9362129, 0.9448013, 0.9514718, 0.9568217, 0.9612092, 0.9648552,
        0.9679211, 0.9705234, 0.9727495, 0.9746687, 0.9763301, 0.9777756, 0.9790385, 0.9801463,
        0.9811226, 0.9819842, 0.9827469, 0.9834237, 0.9840255,
    ],
    [
        0.9075905, 0.9291697, 0.9408639, 0.9491784, 0.955559, 0.9606321, 0.9647665, 0.9681867,
        0.9710539, 0.973483, 0.9755598, 0.9773514, 0.9789048, 0.9802597, 0.9814482, 0.9824954,
        0.9834239, 0.9842491, 0.9849855, 0.9856448, 0.9862369,
    ],
];

/// Bilinear interpolation of [`SPECULAR_ENERGY_WEIGHTS`] at one roughness and
/// view cosine, both clamped to the unit interval.
pub fn specular_energy_weight(roughness: f32, cosine: f32) -> f32 {
    let r = roughness.clamp(0.0, 1.0) * 20.0;
    let c = cosine.clamp(0.0, 1.0) * 20.0;
    let row = (r.floor() as usize).min(19);
    let column = (c.floor() as usize).min(19);
    let row_fraction = r - row as f32;
    let column_fraction = c - column as f32;
    let low = SPECULAR_ENERGY_WEIGHTS[row][column]
        + (SPECULAR_ENERGY_WEIGHTS[row][column + 1] - SPECULAR_ENERGY_WEIGHTS[row][column])
            * column_fraction;
    let high = SPECULAR_ENERGY_WEIGHTS[row + 1][column]
        + (SPECULAR_ENERGY_WEIGHTS[row + 1][column + 1] - SPECULAR_ENERGY_WEIGHTS[row + 1][column])
            * column_fraction;
    low + (high - low) * row_fraction
}

/// The cosine-weighted average of [`WHITE_ALBEDO`] over the view hemisphere.
pub const WHITE_ALBEDO_AVERAGE: [f32; 21] = [
    1.0, 0.99997383, 0.9995591, 0.99783474, 0.9939623, 0.9871228, 0.97638774, 0.960991, 0.94035757,
    0.9141585, 0.88232917, 0.8451044, 0.80300343, 0.75681484, 0.70753783, 0.65631187, 0.60432035,
    0.552702, 0.5024662, 0.4544415, 0.40924674,
];

/// The single-scatter white GGX directional reflectance at 17 view cosines
/// between zero and one, for each roughness step. Row-major.
pub const WHITE_ALBEDO: [f32; 357] = [
    0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0,
    0.99912274, 0.99978155, 0.9999036, 0.99994415, 0.9999624, 0.9999733, 0.99998116, 0.99998385,
    0.9999888, 0.99998957, 0.9999905, 0.9999925, 0.99999434, 0.9999941, 0.99999344, 0.9999859, 0.0,
    0.9845426, 0.9963065, 0.9984021, 0.99910474, 0.99941945, 0.9995824, 0.99966806, 0.999734,
    0.9997853, 0.9998182, 0.99984276, 0.999861, 0.99987215, 0.9998816, 0.9998974, 0.9999011, 0.0,
    0.93829536, 0.980329, 0.99116015, 0.9950289, 0.9968094, 0.9977474, 0.9982788, 0.99863446,
    0.9988814, 0.99904764, 0.9991667, 0.9992679, 0.99932814, 0.99939865, 0.9994435, 0.99949825,
    0.0, 0.8979218, 0.946322, 0.9721213, 0.9835736, 0.989277, 0.9923917, 0.99425775, 0.99546087,
    0.9962698, 0.99684125, 0.9972681, 0.9975764, 0.997819, 0.99801105, 0.99817306, 0.99829316, 0.0,
    0.88859606, 0.9101177, 0.9413623, 0.96155477, 0.97353077, 0.98074394, 0.98529416, 0.9883248,
    0.9904093, 0.9918945, 0.9929873, 0.9938141, 0.99445117, 0.9949572, 0.99536216, 0.9957121, 0.0,
    0.89637285, 0.88747823, 0.9091763, 0.9317316, 0.94883215, 0.96084726, 0.9692029, 0.9750887,
    0.9793181, 0.98242265, 0.9847498, 0.98654264, 0.98793805, 0.9890455, 0.9899364, 0.9906829, 0.0,
    0.9071818, 0.8789281, 0.8847254, 0.9014901, 0.91887826, 0.9336466, 0.94533855, 0.95434606,
    0.96127206, 0.9666117, 0.97076863, 0.9740443, 0.97665286, 0.9787575, 0.98047423, 0.9818692,
    0.0, 0.9154105, 0.8776295, 0.8692681, 0.87610227, 0.8888413, 0.9026423, 0.9154084, 0.9264388,
    0.9356668, 0.9432734, 0.949512, 0.9546338, 0.95885164, 0.9623448, 0.9652568, 0.96768045, 0.0,
    0.9201089, 0.87784725, 0.8594246, 0.85633457, 0.8618363, 0.87142384, 0.8823978, 0.8932898,
    0.9033975, 0.9124318, 0.9203416, 0.9271878, 0.93308216, 0.9381447, 0.9424949, 0.9462473, 0.0,
    0.9211355, 0.8764873, 0.85135615, 0.8400826, 0.83805865, 0.8417708, 0.84872776, 0.85726315,
    0.8663177, 0.8752528, 0.8837174, 0.89153224, 0.8986336, 0.9050206, 0.9107297, 0.9158108, 0.0,
    0.9191414, 0.8722672, 0.8424008, 0.8247572, 0.8160171, 0.81357193, 0.8154004, 0.819999,
    0.82626593, 0.8334256, 0.8409472, 0.8484735, 0.8557784, 0.86272454, 0.8692381, 0.87528145, 0.0,
    0.91448575, 0.86487, 0.83108956, 0.80837274, 0.79393846, 0.78575367, 0.7822317, 0.7821232,
    0.78445727, 0.7884821, 0.7936265, 0.7994619, 0.80566996, 0.8120191, 0.818343, 0.8245183, 0.0,
    0.90770876, 0.8544293, 0.81686026, 0.78976, 0.7704473, 0.75713706, 0.74851555, 0.74355346,
    0.7414317, 0.74149317, 0.74321204, 0.7461679, 0.7500249, 0.75451714, 0.7594348, 0.76461494,
    0.0, 0.89908993, 0.8412735, 0.79967636, 0.7684551, 0.7447694, 0.7268833, 0.71358454, 0.7039731,
    0.697342, 0.69312453, 0.69086224, 0.6901772, 0.6907587, 0.69235027, 0.6947397, 0.69774735, 0.0,
    0.8889305, 0.8257538, 0.77978134, 0.7444568, 0.7166775, 0.6946192, 0.6770746, 0.66317576,
    0.6522712, 0.6438485, 0.6374986, 0.63288546, 0.6297315, 0.62780553, 0.62691176, 0.6268883, 0.0,
    0.8775123, 0.8082677, 0.75755614, 0.7180525, 0.68632436, 0.66039556, 0.6389897, 0.62121886,
    0.606431, 0.5941305, 0.5839271, 0.5755085, 0.56861895, 0.5630464, 0.55861294, 0.55516326, 0.0,
    0.86503077, 0.78916264, 0.7334364, 0.6896786, 0.6541057, 0.62455547, 0.5996462, 0.57843083,
    0.56022644, 0.54452205, 0.53092295, 0.5191182, 0.508857, 0.49993438, 0.49218035, 0.4854539,
    0.0, 0.8516675, 0.76878047, 0.70785207, 0.6598271, 0.620539, 0.58761686, 0.5595572, 0.53533494,
    0.5142177, 0.49566087, 0.47924826, 0.46465504, 0.45162195, 0.4399394, 0.4294348, 0.41996673,
    0.0, 0.83758533, 0.74741995, 0.6812167, 0.62899405, 0.58617234, 0.5501622, 0.5193256,
    0.4925495, 0.46904108, 0.44821388, 0.42962104, 0.41291577, 0.3978216, 0.38411683, 0.37161976,
    0.36018, 0.0, 0.8229265, 0.7253467, 0.65390706, 0.5976408, 0.5515361, 0.5127686, 0.479557,
    0.45069385, 0.42532113, 0.40280545, 0.38266504, 0.36452663, 0.3480934, 0.33312744, 0.3194341,
    0.3068544,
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
///
/// The lowest sampled cosine bounds a grazing view: the table's zero-cosine
/// cell is a boundary convention and the energy compensation cannot divide by
/// it.
pub fn white_albedo(cosine: f32, roughness: f32) -> f32 {
    let scaled = roughness.clamp(0.0, 1.0) * 20.0;
    let row = scaled.floor() as usize;
    let next_row = (row + 1).min(20);
    let fraction_row = scaled - row as f32;
    let scaled_column = cosine.clamp(1.0 / 16.0, 1.0) * 16.0;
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
    /// The scale of the tabled neutral specular share.
    ///
    /// The glTF factor is 1.0 at the neutral level, which is Blender's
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
    fn the_view_resolved_specular_weights_interpolate() {
        // Bilinear interpolation at a cell centre is the corner average.
        let corners = [
            specular_energy_weight(0.30, 0.55),
            specular_energy_weight(0.30, 0.60),
            specular_energy_weight(0.35, 0.55),
            specular_energy_weight(0.35, 0.60),
        ];
        let middle = corners.iter().sum::<f32>() / 4.0;
        assert!((specular_energy_weight(0.325, 0.575) - middle).abs() <= 1e-5);
        // Clamping and the normal-incidence smooth limit.
        assert_eq!(
            specular_energy_weight(1.5, 2.0),
            specular_energy_weight(1.0, 1.0)
        );
        assert!((specular_energy_weight(0.0, 1.0) - 0.96).abs() <= 1e-6);
        // Ten Cycles panel pairs: the specular lobe reflectance is the
        // complement of the diffuse retention at roughness and view cosine
        // 1.0 (normal) and 0.5 (60 degrees).
        let measured = [
            (0.0, 1.0, 0.040_000),
            (0.25, 1.0, 0.039_891),
            (0.5, 1.0, 0.037_261),
            (0.75, 1.0, 0.026_637),
            (1.0, 1.0, 0.013_805),
            (0.0, 0.5, 0.089_187),
            (0.25, 0.5, 0.088_537),
            (0.5, 0.5, 0.067_726),
            (0.75, 0.5, 0.041_448),
            (1.0, 0.5, 0.024_436),
        ];
        for (roughness, cosine, lobe) in measured {
            let actual = 1.0 - specular_energy_weight(roughness, cosine);
            assert!(
                (actual - lobe).abs() <= 1.5e-4,
                "roughness {roughness} cosine {cosine}: {actual} against {lobe}"
            );
        }
    }

    /// A deterministic uniform draw for the optical tests.
    fn test_uniform(state: &mut u32) -> f32 {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*state >> 8) as f32 / 16_777_216.0
    }

    /// The height-correlated Smith masking-shadowing term for a direction pair.
    fn test_smith_g2(n_dot_i: f32, n_dot_o: f32, alpha_sq: f32) -> f32 {
        let lambda = |cosine: f32| {
            let c = cosine.max(1.0e-6);
            0.5 * ((1.0 + alpha_sq * (1.0 - c * c) / (c * c)).sqrt() - 1.0)
        };
        1.0 / (1.0 + lambda(n_dot_i) + lambda(n_dot_o))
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
        for factor in [1.0_f32, 0.5, 0.35] {
            for index in 0..21 {
                let roughness = index as f32 / 20.0;
                let f0 = (0.04 * factor).clamp(0.0, 1.0);
                let f90 = 1.0_f32;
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
                        let geometry = test_smith_g2(1.0, incident_cosine, alpha_sq);
                        let fresnel = f0 + (f90 - f0) * (1.0 - cos_h).powi(5);
                        sum += f64::from(geometry * fresnel);
                    }
                }
                let single = (sum / samples as f64) as f32;
                let average_fresnel = f0 + (f90 - f0) / 21.0;
                let average_energy = white_albedo_average(roughness);
                let energy = white_albedo(1.0, roughness);
                let multiple_fresnel = average_fresnel * average_energy
                    / (1.0 - average_fresnel * (1.0 - average_energy)).max(1e-4);
                let multiple = single * multiple_fresnel * (1.0 - energy) / energy.max(1e-4);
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
                        let geometry = test_smith_g2(view_cosine, incident_cosine, alpha_sq);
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
                single += f64::from(test_smith_g2(1.0, incident_cosine, alpha_sq));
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

    /// The multiple-scatter mixture bounds one bounce's weight.
    ///
    /// The energy compensation's scale stays finite and bounded.
    ///
    /// The scale multiplies the single scatter by the reciprocal of the white
    /// directional energy and adds the average-Fresnel share. The lookup's
    /// lowest sampled cosine bounds the energy away from zero, so the scale and
    /// its eight-bounce product stay inside the f32 range.
    #[test]
    fn the_energy_compensation_scale_is_bounded() {
        for index in 0..21 {
            let roughness = index as f32 / 20.0;
            let average_energy = white_albedo_average(roughness);
            let average_fresnel = 0.04 + 0.96 / 21.0;
            let multiple_fresnel = average_fresnel * average_energy
                / (1.0 - average_fresnel * (1.0 - average_energy)).max(1e-4);
            for cosine in [1.0_f32, 0.5, 0.1, 0.01] {
                let energy = white_albedo(cosine, roughness);
                assert!(
                    energy > 0.3,
                    "roughness {roughness} cosine {cosine}: energy {energy}"
                );
                let scale = 1.0 + multiple_fresnel * (1.0 - energy) / energy;
                assert!(
                    scale.is_finite() && scale >= 1.0,
                    "roughness {roughness} cosine {cosine}: scale {scale}"
                );
                assert!(
                    scale.powi(8) < f32::MAX,
                    "roughness {roughness} cosine {cosine}: eight bounces of {scale}"
                );
            }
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
    /// again through the multiple-scatter share.
    ///
    /// The multiple-scatter Fresnel is the base colour, so a rough coloured
    /// metal reflects less than its base and more than its single scatter
    /// alone.
    #[test]
    fn the_coloured_metal_lobe_carries_the_base_twice_in_the_multiple_scatter() {
        let mut state = 0x8765_4321u32;
        for base in [0.8_f32, 0.5, 0.3] {
            for index in [2_usize, 6, 10, 12, 20] {
                let roughness = index as f32 / 20.0;
                let (single, _) = white_lobe_parts(roughness, &mut state);
                let outside = white_albedo(1.0, roughness);
                let average_energy = white_albedo_average(roughness);
                let average = base + (1.0 - base) / 21.0;
                let metal_fresnel =
                    average * average_energy / (1.0 - average * (1.0 - average_energy)).max(1e-4);
                let metal = base * single + base * metal_fresnel * (1.0 - outside);
                assert!(
                    metal < base,
                    "base {base} roughness {roughness}: a coloured rough metal \
                     must be darker than its base, got {metal}"
                );
                assert!(
                    metal > base * single,
                    "base {base} roughness {roughness}: the multiple share is \
                     missing, got {metal} at single {}",
                    base * single
                );
            }
        }
    }
}
