// Shared declarations, shading and light sampling.
//
// The hardware and software modules insert their own trace_ray at the marker
// below. Everything else is one copy: the texel decode, the light model, the
// direct and indirect estimators and the two entry points.
//
// A contribution is the light that leaves a white diffuse surface, which is the
// irradiance divided by pi. The formulas mirror `tandoor_core::light`; the
// analytic tests there pin them.

struct Texel {
    page: u32,
    triangle: u32,
    bary: u32,
};

struct Triangle {
    p0: vec4f,
    p1: vec4f,
    p2: vec4f,
    n0: vec4f,
    n1: vec4f,
    n2: vec4f,
    uv0: vec4f,
    uv1: vec4f,
    uv2: vec4f,
    info: vec4u,
};

struct Material {
    // rgb base colour factor, a metallic factor.
    base: vec4f,
    // x roughness factor, yzw emissive factor.
    params: vec4f,
    // x base colour layer, y metallic-roughness layer, z/w their packed wrap
    // modes. NO_TEXTURE marks a slot that reads its factor alone.
    texture: vec4u,
    // Base colour transform: offset x, offset y, rotation cosine, sine.
    base_transform: vec4f,
    // Base colour transform: scale x, scale y.
    base_scale: vec4f,
    // Metallic-roughness transform: offset and rotation.
    metallic_transform: vec4f,
    // Metallic-roughness transform: scale.
    metallic_scale: vec4f,
    // Base colour image rectangle: origin x and y, size x and y in layer
    // fractions. A full-size image reads (0, 0, 1, 1).
    base_rect: vec4f,
    // Metallic-roughness image rectangle.
    metallic_rect: vec4f,
    // x alpha mode (0 opaque, 1 mask, 2 blend), y mask cutoff, z base colour
    // factor alpha, w the material IOR.
    alpha: vec4f,
    // x base colour bucket, y metallic-roughness bucket. Each selects one of
    // the role's per-side texture arrays. z is the glTF specular factor's bits.
    buckets: vec4u,
    // x base colour filter_mode code, y metallic-roughness filter_mode code, z/w spare.
    filter_mode: vec4u,
    // rgb specular tint, w diffuse roughness.
    spec: vec4f,
    // x anisotropy, y anisotropic rotation in turns, z transmission weight,
    // w thin-wall flag.
    general: vec4f,
    // x dispersion scale, y Abbe number, z subsurface weight, w subsurface
    // scale.
    dispersion: vec4f,
    // rgb subsurface radius, w subsurface anisotropy.
    subsurface: vec4f,
    // x subsurface IOR, y subsurface method code, z coat weight, w coat
    // roughness.
    subsurface_params: vec4f,
    // x coat IOR, rgb coat tint.
    coat: vec4f,
    // x sheen weight, y sheen roughness, z/w sheen tint red and green.
    sheen: vec4f,
    // x sheen tint blue, y thin-film thickness, z thin-film IOR, w emission
    // strength.
    sheen2: vec4f,
    // xyz shading normal override, w valid flag.
    normal: vec4f,
    // xyz coat normal override, w valid flag.
    coat_normal: vec4f,
    // Extra texture slots: x layer, y bucket, z packed wrap, w filter mode code.
    emissive_meta: vec4u,
    // Emissive map transform.
    emissive_xform: vec4f,
    // Emissive map scale x and y, rectangle size x and y.
    emissive_scale: vec4f,
    specular_meta: vec4u,
    specular_xform: vec4f,
    specular_scale: vec4f,
    specular_color_meta: vec4u,
    specular_color_xform: vec4f,
    specular_color_scale: vec4f,
    transmission_meta: vec4u,
    transmission_xform: vec4f,
    transmission_scale: vec4f,
    coat_weight_meta: vec4u,
    coat_weight_xform: vec4f,
    coat_weight_scale: vec4f,
    coat_roughness_meta: vec4u,
    coat_roughness_xform: vec4f,
    coat_roughness_scale: vec4f,
    sheen_color_meta: vec4u,
    sheen_color_xform: vec4f,
    sheen_color_scale: vec4f,
    sheen_roughness_meta: vec4u,
    sheen_roughness_xform: vec4f,
    sheen_roughness_scale: vec4f,
};

struct Light {
    // xyz position, w radius.
    position: vec4f,
    // rgb colour.
    color: vec4f,
    // Toward a sun, the axis of a spot, or the emitting normal of an area.
    direction: vec4f,
    // x kind, y outer cone cosine, z spot blend width, w power in watts.
    params: vec4f,
    // x casts shadows, y range, z area width, w area height.
    params2: vec4f,
    // x indirect tree emitter index, y spare, z extent (0 delta, 1 sphere,
    // 2 rect), w spare.
    params3: vec4f,
    // xyz the unit direction of an area light's width side.
    width_axis: vec4f,
};

struct LightTreeNode {
    // xyz bounding minimum, w energy.
    bbox_min: vec4f,
    // xyz bounding maximum, w theta_o.
    bbox_max: vec4f,
    // xyz cone axis, w theta_e.
    bcone_axis: vec4f,
    // x node type (0 inner, 1 leaf, 2 distant), y left or first emitter,
    // z right or emitter count, w bit trail.
    link: vec4u,
};

struct LightTreeEmitter {
    // x energy, y theta_o, z theta_e.
    cone_energy: vec4f,
    // x light index, y bit trail.
    info: vec4u,
};

struct Uniforms {
    width: u32,
    height: u32,
    samples: u32,
    seed: u32,
    page_start: u32,
    page_end: u32,
    light_count: u32,
    bounces: u32,
    // The depth a path may follow the diffuse lobe.
    diffuse_bounces: u32,
    // The depth a path may follow the specular lobe.
    glossy_bounces: u32,
    cull_mask: u32,
    direct_count: u32,
    direction_count: u32,
    footprint_distance: u32,
    clamp: f32,
    direction_offset: f32,
    // The squared radius of the loader's padding ring, in bake-page texels.
    band_squared: f32,
    // The first sample index of this batch and the page's total sample count.
    // A batch covers `samples` direct samples and paths from `sample_start`.
    sample_start: u32,
    total_samples: u32,
    // One when the page accumulates its sample batches in the batch buffers.
    batched: u32,
    // One when the batch writes the chunk's accumulated radiance.
    finalize: f32,
    // The per-path diagnostic: one when it runs, the listed texels, the path
    // and record caps.
    debug_dump: u32,
    debug_texel_count: u32,
    debug_path_limit: u32,
    debug_record_limit: u32,
    // One when a path may carry specular transport.
    specular_transport: u32,
    light_tree_root: u32,
    direct_tree_root: u32,
    finite_light_count: u32,
    // One when any material slot selects a mip-filtering mode.
    texture_mip_filtering: u32,
    // One when any scene material has a nonzero emissive colour and strength.
    has_emissive: u32,
    // The probe entry's trace function (0 primary, 1 shadow, 2 path) and the
    // triangle that its shadow or path query skips.
    probe_kind: u32,
    probe_excluded_triangle: u32,
    // One when a texel stores its light times its own alpha.
    premultiply_alpha: u32,
};

/// The running sum of one texel's samples of one light pass.
struct SampleSum {
    sum: vec3f,
    count: u32,
};

/// The per-texel sample-batch accumulators: the direct light's running sum,
/// then the indirect light's.
///
/// A batch starts from the stored sum, adds its own samples in global sample
/// order and stores the result; the chunk's last batch also divides and writes
/// the radiance. The addition order is the same as a single dispatch, so the
/// two agree bit for bit.
@group(0) @binding(45) var<storage, read_write> batch_sums: array<SampleSum>;
// The per-path diagnostic: the listed page texels, the records and their
// append counter. The bake binds placeholders and never writes to them.
@group(0) @binding(48) var<storage, read> debug_texels: array<u32>;
@group(0) @binding(49) var<storage, read_write> debug_records: array<f32>;
@group(0) @binding(50) var<storage, read_write> debug_counter: atomic<u32>;

/// One light of the direction map.
///
/// The kind is the reference tool's order: zero for a sun, then a point, a
/// spot and an area light. The intensity is the light's power, the range its
/// cut-off (zero for none) and the cosines bound the spot's cone.
struct DirectionLight {
    // xyz place, w casts shadows (1) or not (0).
    position: vec4f,
    // A sun's travel direction, a spot's axis toward the surface, or an area
    // light's emitting normal.
    direction: vec4f,
    // rgb colour.
    color: vec4f,
    // x kind, y intensity, z range, w inner cone cosine.
    params: vec4f,
    // x outer cone cosine, y area width, z area height, w samples a side.
    params2: vec4f,
    // xyz the unit direction of an area light's width side.
    width_axis: vec4f,
};

struct Surface {
    point: vec3f,
    normal: vec3f,
    weights: vec3f,
};

struct ProbeRay {
    origin: vec4f,
    direction: vec4f,
};

struct ProbeHit {
    triangle: u32,
    front_face: u32,
    bary: vec2f,
    // The material coordinate at the hit and its owning material.
    uv: vec2f,
    material: u32,
    pad: u32,
    // The sampled base colour with alpha in w.
    base: vec4f,
    // Roughness, metalness, the material IOR, alpha.
    factors: vec4f,
};

@group(0) @binding(0) var<storage, read> texels: array<Texel>;
@group(0) @binding(1) var<storage, read> triangles: array<Triangle>;
@group(0) @binding(2) var<storage, read> materials: array<Material>;
@group(0) @binding(3) var<storage, read> lights: array<Light>;
@group(0) @binding(4) var<storage, read_write> out: array<vec4f>;
@group(0) @binding(5) var<uniform> uniforms: Uniforms;
/// The dispatch's ray counts.
struct RayCounts {
    traced: atomic<u32>,
    // The paths and shadow rays that `TRANSPARENT_HIT_LIMIT` ended while they
    // still carried light.
    capped: atomic<u32>,
};
@group(0) @binding(6) var<storage, read_write> rays: RayCounts;
@group(0) @binding(9) var<storage, read> probe_rays: array<ProbeRay>;
@group(0) @binding(10) var<storage, read_write> probe_hits: array<ProbeHit>;
// The flattened Cycles light tree nodes for the indirect and direct trees.
@group(0) @binding(13) var<storage, read> light_tree_nodes: array<LightTreeNode>;
// The flattened light tree emitters for the indirect and direct trees.
@group(0) @binding(14) var<storage, read> light_tree_emitters: array<LightTreeEmitter>;
// One texture array for each side bucket of each colour role. A material's
// bucket index selects the array; a slot that no bucket fills binds a white
// one-layer stand-in.
@group(0) @binding(26) var base_bucket_0: texture_2d_array<f32>;
@group(0) @binding(27) var base_bucket_1: texture_2d_array<f32>;
@group(0) @binding(28) var base_bucket_2: texture_2d_array<f32>;
@group(0) @binding(29) var base_bucket_3: texture_2d_array<f32>;
@group(0) @binding(30) var base_bucket_4: texture_2d_array<f32>;
@group(0) @binding(31) var base_bucket_5: texture_2d_array<f32>;
@group(0) @binding(32) var base_bucket_6: texture_2d_array<f32>;
@group(0) @binding(33) var base_bucket_7: texture_2d_array<f32>;
@group(0) @binding(34) var metallic_bucket_0: texture_2d_array<f32>;
@group(0) @binding(35) var metallic_bucket_1: texture_2d_array<f32>;
@group(0) @binding(36) var metallic_bucket_2: texture_2d_array<f32>;
@group(0) @binding(37) var metallic_bucket_3: texture_2d_array<f32>;
@group(0) @binding(38) var metallic_bucket_4: texture_2d_array<f32>;
@group(0) @binding(39) var metallic_bucket_5: texture_2d_array<f32>;
@group(0) @binding(40) var metallic_bucket_6: texture_2d_array<f32>;
@group(0) @binding(41) var metallic_bucket_7: texture_2d_array<f32>;
@group(0) @binding(42) var material_sampler: sampler;
// One bit for each page texel, set where a packed chart covers the texel.
@group(0) @binding(20) var<storage, read> chart_mask: array<u32>;
// Two counters for each target, in target order: the checked secondary hits,
// then the checked hits that landed outside the chart mask. The host reads and
// clears the pairs between dispatches, so a pair never holds more than one
// dispatch's hits.
@group(0) @binding(21) var<storage, read_write> footprint_counts: array<atomic<u32>>;
// The squared distance from each page texel to the nearest chart texel, in
// square texels. The diagnostic reads it when it is enabled; off, the host
// binds one placeholder word.
@group(0) @binding(43) var<storage, read> chart_distance: array<u32>;
// Six buckets and one beyond-band counter for each target, in target order,
// then the same seven for the page. Off, the host binds one placeholder word
// and the kernel does not touch it.
@group(0) @binding(44) var<storage, read_write> footprint_distance_buckets: array<atomic<u32>>;
// The distance histogram's bucket count: below 1, 2, 3, 8 and 16 texels, then
// 16 or more.
const DISTANCE_BUCKETS: u32 = 6u;
// The bucket words plus the beyond-band counter for one target or the page.
const DISTANCE_WORDS: u32 = 7u;
// The beyond-band counter sits after the six buckets.
const BEYOND_WORD: u32 = 6u;
// The direction page's valid texels.
@group(0) @binding(22) var<storage, read> direction_texels: array<Texel>;
// The direction lights, in the request's order.
@group(0) @binding(23) var<storage, read> direction_lights: array<DirectionLight>;
// The direction page, one vector for each texel.
@group(0) @binding(24) var<storage, read_write> direction_out: array<vec4f>;
// One for each valid texel whose invocation reached the shading code. The host
// compares it with the dispatched count, so a dropped command is named.
@group(0) @binding(25) var<storage, read_write> shaded_texels: atomic<u32>;
// The Cycles Principled closure tables: GGX E, GGX Eavg, the dielectric
// Generalized-Schlick interpolation table and the fixed-exponent planes.
@group(0) @binding(51) var<storage, read> closure_tables: array<f32>;
const PI: f32 = 3.141592653589793;
const SHADOW_CULL: u32 = 0xFEu;
const GATHER_CULL: u32 = 0xFFu;
const T_MIN: f32 = 1e-4;
/// The minimum distance for a gather ray: a small positive guard that rejects
/// coplanar zero-distance hits on overlapping triangles, as the hardware ray
/// queries do.
const PATH_T_MIN: f32 = 1e-5;
const NO_TRIANGLE: u32 = 0xFFFFFFFFu;
const NO_LIGHT: u32 = 0xFFFFFFFFu;
const NO_TEXTURE: u32 = 0xFFFFFFFFu;
const NO_TARGET: u32 = 0xFFFFFFFFu;
const WRAP_REPEAT: u32 = 0u;
const WRAP_MIRROR: u32 = 1u;
const FILTER_LEVEL0: u32 = 0u;
const FILTER_TRILINEAR: u32 = 1u;
const FILTER_ANISOTROPIC: u32 = 2u;
const FILTER_NEAREST: u32 = 3u;
const ANISOTROPIC_RATIO: f32 = 16.0;
// The most transparent surfaces one ray crosses before it is terminated.
const TRANSPARENT_HIT_LIMIT: u32 = 16u;
// A transmission below this share is treated as blocked.
const TRANSMISSION_EPSILON: f32 = 1e-4;
// A coordinate within this distance of the page's edge is the edge itself.
// Interpolating a vertex coordinate of 0 or 1 can move it by a few units in the
// last place, and a clamping sampler reads the edge texel there.
const PAGE_EPSILON: f32 = 1e-6;

struct Hit {
    hit: u32,
    triangle: u32,
    bary: vec2f,
    front_face: u32,
};

fn miss() -> Hit {
    return Hit(0u, 0u, vec2f(0.0), 0u);
}

// Cycles' path dimension block. The primary receiver uses the first block;
// every surface continuation and transparent pass advances by one block.
const PRNG_BOUNCE_NUM: u32 = 16u;
const PRNG_TERMINATE: u32 = 0u;
const PRNG_LIGHT: u32 = 1u;
const PRNG_SURFACE_BSDF: u32 = 3u;
// Engine-only slots inside a bounce block for the transparent pre-branch and
// the legacy multiple-scatter mixture.
const PRNG_SURFACE_ALPHA: u32 = 4u;
const PRNG_SURFACE_MIX: u32 = 5u;
const PRNG_WAVELENGTH: u32 = 12u;
const PRNG_SUBSURFACE_BSDF: u32 = 0u;
const PRNG_SUBSURFACE_DISK: u32 = 0u;
const PRNG_SUBSURFACE_DISK_RESAMPLE: u32 = 1u;
const PRNG_SUBSURFACE_COLOR_CHANNEL: u32 = 1u;
const PRNG_SUBSURFACE_SCATTER_DISTANCE: u32 = 2u;
const PRNG_SUBSURFACE_GUIDE_STRATEGY: u32 = 3u;
const PRNG_SUBSURFACE_GUIDE_DIRECTION: u32 = 4u;
const MAX_SAMPLES: u32 = 16777216u;

/// The path sampler state: the per-texel key, global sample index,
/// Sobol-Burley sequence index and current bounce dimension offset.
struct PathRng {
    pixel: u32,
    sample: u32,
    index: u32,
    offset: u32,
}

/// Cycles `uint_to_float_excl`.
fn uint_to_float_excl(n: u32) -> f32 {
    let scale = bitcast<f32>(0x2f7ffffeu);
    return f32(n) * scale;
}

/// Cycles `uint_to_float_incl`.
fn uint_to_float_incl(n: u32) -> f32 {
    let scale = bitcast<f32>(0x2f800000u);
    return f32(n) * scale;
}

fn hash_hp_uint(i_in: u32) -> u32 {
    var i = i_in;
    i = i ^ (i >> 16u);
    i = i * 0x21f0aaadu;
    i = i ^ (i >> 15u);
    i = i * 0xd35a2d97u;
    i = i ^ (i >> 15u);
    return i ^ 0xe6fe3bebu;
}

fn hash_hp_seeded_uint(i: u32, seed_in: u32) -> u32 {
    let seed = seed_in ^ (seed_in << 19u);
    return hash_hp_uint(i ^ seed);
}

/// Cycles' Jenkins lookup3 finaliser.
fn jenkins_final(a_in: u32, b_in: u32, c_in: u32) -> u32 {
    var a = a_in;
    var b = b_in;
    var c = c_in;
    c = c ^ b;
    c = c - ((b << 14u) | (b >> 18u));
    a = a ^ c;
    a = a - ((c << 11u) | (c >> 21u));
    b = b ^ a;
    b = b - ((a << 25u) | (a >> 7u));
    c = c ^ b;
    c = c - ((b << 16u) | (b >> 16u));
    a = a ^ c;
    a = a - ((c << 4u) | (c >> 28u));
    b = b ^ a;
    b = b - ((a << 14u) | (a >> 18u));
    c = c ^ b;
    c = c - ((b << 24u) | (b >> 8u));
    return c;
}

/// Cycles' Jenkins lookup3 one-word hash, used to hash the scene seed for the
/// blue-noise pattern.
fn hash_uint(kx: u32) -> u32 {
    let start = 0xdeadbeefu + ((1u << 2u) + 13u);
    return jenkins_final(start + kx, start, start);
}

/// Cycles' Jenkins lookup3 two-word hash.
fn hash_uint2(kx: u32, ky: u32) -> u32 {
    let start = 0xdeadbeefu + ((2u << 2u) + 13u);
    return jenkins_final(start + kx, start + ky, start);
}

/// Cycles' Jenkins lookup3 three-word hash.
fn hash_uint3(kx: u32, ky: u32, kz: u32) -> u32 {
    let start = 0xdeadbeefu + ((3u << 2u) + 13u);
    return jenkins_final(start + kx, start + ky, start + kz);
}

/// Cycles' `hash_float2_to_float2`.
fn hash_float2_to_float2(value: vec2f) -> vec2f {
    let x = bitcast<u32>(value.x);
    let y = bitcast<u32>(value.y);
    return vec2f(
        uint_to_float_incl(hash_uint2(x, y)),
        uint_to_float_incl(hash_uint3(x, y, bitcast<u32>(1.0))),
    );
}

fn reverse_integer_bits(value: u32) -> u32 {
    var v = value;
    v = ((v & 0x55555555u) << 1u) | ((v & 0xaaaaaaaau) >> 1u);
    v = ((v & 0x33333333u) << 2u) | ((v & 0xccccccccu) >> 2u);
    v = ((v & 0x0f0f0f0fu) << 4u) | ((v & 0xf0f0f0f0u) >> 4u);
    v = ((v & 0x00ff00ffu) << 8u) | ((v & 0xff00ff00u) >> 8u);
    return (v << 16u) | (v >> 16u);
}

fn reversed_bit_owen(n_in: u32, seed: u32) -> u32 {
    var n = n_in;
    n = n ^ (n * 0x3d20adeau);
    n = n + seed;
    n = n * ((seed >> 16u) | 1u);
    n = n ^ (n * 0x05526c56u);
    n = n ^ (n * 0x53a22864u);
    return n;
}

fn reversed_bit_owen_base4(n_in: u32, seed: u32) -> u32 {
    var n = n_in;
    n = n ^ (n * 0x3d20adeau);
    n = n ^ ((n >> 1u) & (n << 1u) & 0x55555555u);
    n = n + seed;
    n = n * ((seed >> 16u) | 1u);
    n = n ^ ((n >> 1u) & (n << 1u) & 0x55555555u);
    n = n ^ (n * 0x05526c56u);
    n = n ^ (n * 0x53a22864u);
    return n;
}

fn nested_uniform_scramble_base4(i: u32, seed: u32) -> u32 {
    return reverse_integer_bits(
        reversed_bit_owen_base4(reverse_integer_bits(i), seed),
    );
}

fn expand_bits(x_in: u32) -> u32 {
    var x = x_in & 0x0000ffffu;
    x = (x ^ (x << 8u)) & 0x00ff00ffu;
    x = (x ^ (x << 4u)) & 0x0f0f0f0fu;
    x = (x ^ (x << 2u)) & 0x33333333u;
    x = (x ^ (x << 1u)) & 0x55555555u;
    return x;
}

fn morton2d(x: u32, y: u32) -> u32 {
    return (expand_bits(x) << 1u) | expand_bits(y);
}

fn blue_noise_sequence_length(samples: u32) -> u32 {
    var clamped = samples;
    if (clamped > MAX_SAMPLES) {
        clamped = MAX_SAMPLES;
    }
    return clamped;
}

fn blue_noise_index(pixel: u32, sample: u32, sequence_length: u32) -> u32 {
    return sample + pixel * sequence_length;
}

fn page_rng_pixel(page_x: u32, page_y: u32, height: u32, scene_seed: u32) -> u32 {
    // Engine page row zero is the top row; Cycles film row zero is the bottom.
    let film_y = height - 1u - page_y;
    return nested_uniform_scramble_base4(
        morton2d(page_x, film_y),
        hash_uint(scene_seed),
    );
}

fn per_texel_rng_pixel(texel: Texel) -> u32 {
    let page_x = texel.page % uniforms.width;
    let page_y = texel.page / uniforms.width;
    return page_rng_pixel(page_x, page_y, uniforms.height, uniforms.seed);
}

/// The four reversed-direction-vector rows of Cycles' Sobol-Burley table.
const SOBOL_BURLEY_TABLE: array<u32, 128> = array<u32, 128>(
    0x00000001u, 0x00000002u, 0x00000004u, 0x00000008u,
    0x00000010u, 0x00000020u, 0x00000040u, 0x00000080u,
    0x00000100u, 0x00000200u, 0x00000400u, 0x00000800u,
    0x00001000u, 0x00002000u, 0x00004000u, 0x00008000u,
    0x00010000u, 0x00020000u, 0x00040000u, 0x00080000u,
    0x00100000u, 0x00200000u, 0x00400000u, 0x00800000u,
    0x01000000u, 0x02000000u, 0x04000000u, 0x08000000u,
    0x10000000u, 0x20000000u, 0x40000000u, 0x80000000u,
    0x00000001u, 0x00000003u, 0x00000005u, 0x0000000fu,
    0x00000011u, 0x00000033u, 0x00000055u, 0x000000ffu,
    0x00000101u, 0x00000303u, 0x00000505u, 0x00000f0fu,
    0x00001111u, 0x00003333u, 0x00005555u, 0x0000ffffu,
    0x00010001u, 0x00030003u, 0x00050005u, 0x000f000fu,
    0x00110011u, 0x00330033u, 0x00550055u, 0x00ff00ffu,
    0x01010101u, 0x03030303u, 0x05050505u, 0x0f0f0f0fu,
    0x11111111u, 0x33333333u, 0x55555555u, 0xffffffffu,
    0x00000001u, 0x00000003u, 0x00000006u, 0x00000009u,
    0x00000017u, 0x0000003au, 0x00000071u, 0x000000a3u,
    0x00000116u, 0x00000339u, 0x00000677u, 0x000009aau,
    0x00001601u, 0x00003903u, 0x00007706u, 0x0000aa09u,
    0x00010117u, 0x0003033au, 0x00060671u, 0x000909a3u,
    0x00171616u, 0x003a3939u, 0x00717777u, 0x00a3aaaau,
    0x01170001u, 0x033a0003u, 0x06710006u, 0x09a30009u,
    0x16160017u, 0x3939003au, 0x77770071u, 0xaaaa00a3u,
    0x00000001u, 0x00000003u, 0x00000004u, 0x0000000au,
    0x0000001fu, 0x0000002eu, 0x00000045u, 0x000000c9u,
    0x0000011bu, 0x000002a4u, 0x0000079au, 0x00000b67u,
    0x0000101eu, 0x0000302du, 0x00004041u, 0x0000a0c3u,
    0x0001f104u, 0x0002e28au, 0x000457dfu, 0x000c9baeu,
    0x0011a105u, 0x002a7289u, 0x0079e7dbu, 0x00b6dba4u,
    0x0100011au, 0x030002a7u, 0x0400079eu, 0x0a000b6du,
    0x1f001001u, 0x2e003003u, 0x45004004u, 0xc900a00au,
);

fn count_leading_zeros(value: u32) -> u32 {
    if (value == 0u) {
        return 32u;
    }
    var v = value;
    var n = 0u;
    if ((v & 0xffff0000u) == 0u) {
        n = n + 16u;
        v = v << 16u;
    }
    if ((v & 0xff000000u) == 0u) {
        n = n + 8u;
        v = v << 8u;
    }
    if ((v & 0xf0000000u) == 0u) {
        n = n + 4u;
        v = v << 4u;
    }
    if ((v & 0xc0000000u) == 0u) {
        n = n + 2u;
        v = v << 2u;
    }
    if ((v & 0x80000000u) == 0u) {
        n = n + 1u;
    }
    return n;
}

fn sobol_burley(rev_bit_index_in: u32, dimension: u32, scramble_seed: u32) -> f32 {
    var result = 0u;
    if (dimension == 0u) {
        result = reverse_integer_bits(rev_bit_index_in);
    } else {
        var i = 0u;
        var index = rev_bit_index_in;
        loop {
            if (index == 0u) {
                break;
            }
            let j = count_leading_zeros(index);
            result = result ^ SOBOL_BURLEY_TABLE[dimension * 32u + (i + j)];
            i = i + j + 1u;
            index = index << j;
            index = index << 1u;
        }
    }
    let scrambled = reverse_integer_bits(reversed_bit_owen(result, scramble_seed));
    return uint_to_float_excl(scrambled);
}

fn path_rng_1d(index: u32, dimension: u32) -> f32 {
    let seed = hash_hp_uint(dimension);
    let shuffled = reversed_bit_owen(reverse_integer_bits(index), seed ^ 0xbff95bfeu);
    return sobol_burley(shuffled, 0u, seed ^ 0x635c77bdu);
}

fn path_rng_nd(
    index: u32,
    dimension: u32,
    count: u32,
    shuffle_seed: u32,
    seed0: u32,
    seed1: u32,
    seed2: u32,
    seed3: u32,
) -> vec4f {
    let seed = hash_hp_uint(dimension);
    let shuffled = reversed_bit_owen(reverse_integer_bits(index), seed ^ shuffle_seed);
    var output = vec4f(0.0);
    for (var step = 0u; step < count; step = step + 1u) {
        var scramble = select(seed ^ seed1, seed ^ seed0, step == 0u);
        scramble = select(scramble, seed ^ seed2, step == 2u);
        scramble = select(scramble, seed ^ seed3, step == 3u);
        output[step] = sobol_burley(shuffled, step, scramble);
    }
    return output;
}

fn path_rng_2d(index: u32, dimension: u32) -> vec2f {
    return path_rng_nd(
        index,
        dimension,
        2u,
        0xf8ade99au,
        0xe0aaaf76u,
        0x94964d4eu,
        0u,
        0u,
    ).xy;
}

fn path_rng_3d(index: u32, dimension: u32) -> vec3f {
    return path_rng_nd(
        index,
        dimension,
        3u,
        0xcaa726acu,
        0x9e78e391u,
        0x67c33241u,
        0x78c395c5u,
        0u,
    ).xyz;
}

fn path_rng_4d(index: u32, dimension: u32) -> vec4f {
    return path_rng_nd(
        index,
        dimension,
        4u,
        0xc2c1a055u,
        0x39468210u,
        0xe9d8a845u,
        0x5f32b482u,
        0x1524cc56u,
    );
}

// #if SUBSURFACE
/// The dimension offset Cycles uses for a subsurface random walk.
fn subsurface_walk_offset(offset: u32) -> u32 {
    return hash_hp_seeded_uint(offset, 0xdeadbeefu) & ~3u;
}
// #endif


/// The spot cone's attenuation, as Cycles computes it. A zero width is a hard
/// edge at the outer cosine.
fn spot_attenuation(cos_cone: f32, cos_outer: f32, blend_width: f32) -> f32 {
    if blend_width <= 0.0 {
        return select(0.0, 1.0, cos_cone >= cos_outer);
    }
    let x = clamp((cos_cone - cos_outer) * blend_width, 0.0, 1.0);
    return x * x * (3.0 - 2.0 * x);
}

// The watertight ray-triangle test. The software path walks the hierarchy
// with it, and the hardware path recomputes its committed hit.
struct TriangleHit {
    hit: u32,
    t: f32,
    bary: vec2f,
    front: u32,
};

fn empty_triangle_hit() -> TriangleHit {
    return TriangleHit(0u, 0.0, vec2f(0.0), 0u);
}

fn intersect_triangle_from(
    origin: vec3f,
    direction: vec3f,
    triangle: Triangle,
    t_min: f32,
) -> TriangleHit {
    let absolute = abs(direction);
    var kz = 0u;
    if absolute.y > absolute.x {
        kz = 1u;
    }
    if absolute.z > absolute[kz] {
        kz = 2u;
    }
    var kx = kz + 1u;
    if kx == 3u {
        kx = 0u;
    }
    var ky = kx + 1u;
    if ky == 3u {
        ky = 0u;
    }
    if direction[kz] < 0.0 {
        let swap_axis = kx;
        kx = ky;
        ky = swap_axis;
    }
    let shear_x = direction[kx] / direction[kz];
    let shear_y = direction[ky] / direction[kz];

    let a = triangle.p0.xyz - origin;
    let b = triangle.p1.xyz - origin;
    let c = triangle.p2.xyz - origin;
    let ax = a[kx] - shear_x * a[kz];
    let ay = a[ky] - shear_y * a[kz];
    let bx = b[kx] - shear_x * b[kz];
    let by = b[ky] - shear_y * b[kz];
    let cx = c[kx] - shear_x * c[kz];
    let cy = c[ky] - shear_y * c[kz];

    let u = cx * by - cy * bx;
    let v = ax * cy - ay * cx;
    let w = bx * ay - by * ax;
    let determinant = u + v + w;
    if determinant == 0.0 {
        return empty_triangle_hit();
    }
    // The ray distance comes from the plane normal, as in Cycles
    // `ray_triangle_intersect`, so a point on the triangle plane gives a
    // stable zero distance instead of canceling in the sheared coefficients.
    let geometric = cross(triangle.p1.xyz - triangle.p0.xyz, triangle.p2.xyz - triangle.p0.xyz);
    let denominator = dot(geometric, direction);
    if denominator == 0.0 {
        return empty_triangle_hit();
    }
    let t = dot(a, geometric) / denominator;
    if t < t_min {
        return empty_triangle_hit();
    }

    var weights = vec3f(u, v, w);
    var scale = determinant;
    if scale < 0.0 {
        weights = -weights;
        scale = -scale;
    }
    // A shared edge may evaluate a weight a few float32 steps below zero, as
    // the core hierarchy allows; accept that much so the ray still hits.
    let tolerance = 1e-6 * scale;
    if weights.x < -tolerance || weights.y < -tolerance || weights.z < -tolerance {
        return empty_triangle_hit();
    }

    let front = select(0u, 1u, denominator < 0.0);
    return TriangleHit(1u, t, vec2f(weights.y / scale, weights.z / scale), front);
}

fn intersect_triangle(origin: vec3f, direction: vec3f, triangle: Triangle) -> TriangleHit {
    return intersect_triangle_from(origin, direction, triangle, T_MIN);
}


/// The deterministic hierarchy over the flat triangle list.
///
/// The upload stores one word with the node count, then each node as eight
/// words, then the leaf triangle order. A ray that meets an ambiguous
/// triangle is traced here, so every process picks the same surface.
@group(0) @binding(7) var<storage, read> bvh: array<u32>;

const LEAF_FLAG: u32 = 0x80000000u;
const STACK_SIZE: u32 = 64u;
/// The high bit of a triangle's mask marks a surface that can tie with
/// another surface at the same hit distance.
const AMBIGUOUS_FLAG: u32 = 0x80000000u;
/// The high bit below the ambiguity flag marks a triangle in a coplanar
/// overlap. Its rays use the deterministic hierarchy so coincident sheets
/// resolve to one triangle in every structure build.
const COPLANAR_OVERLAP_FLAG: u32 = 0x40000000u;
/// Marks a repeated triangle that the hardware structure collapses.
const DUPLICATE_FLAG: u32 = 0x20000000u;

struct BvhNode {
    min: vec3f,
    left: u32,
    max: vec3f,
    right: u32,
};

fn bvh_node(index: u32) -> BvhNode {
    let at = 1u + index * 8u;
    return BvhNode(
        vec3f(
            bitcast<f32>(bvh[at]),
            bitcast<f32>(bvh[at + 1u]),
            bitcast<f32>(bvh[at + 2u]),
        ),
        bvh[at + 3u],
        vec3f(
            bitcast<f32>(bvh[at + 4u]),
            bitcast<f32>(bvh[at + 5u]),
            bitcast<f32>(bvh[at + 6u]),
        ),
        bvh[at + 7u],
    );
}

/// A direction component below this moves a ray by nothing that matters, so the
/// ray runs parallel to that slab.
const PARALLEL_DIRECTION: f32 = 1e-30;
/// How far outside a parallel slab a ray may run and still count as inside.
const SLAB_EPSILON: f32 = 1e-6;

/// Four times the relative rounding of a box distance and a triangle distance
/// together, for a triangle square to an axis: 16 times the spacing of f32 at
/// one, as in the core hierarchy.
const SLAB_ROUNDING: f32 = 1.9073486328125e-6;

/// What the box test needs of one ray.
struct SlabRay {
    origin: vec3f,
    inverse: vec3f,
    slack: vec3f,
};

/// A zero direction component would divide to infinity, and a ray that runs in
/// the face of a box would then multiply it by zero. The inverse stays finite
/// here, and the slack keeps such a ray inside the box, as the core hierarchy
/// does.
fn slab_ray(origin: vec3f, direction: vec3f) -> SlabRay {
    let parallel = abs(direction) < vec3f(PARALLEL_DIRECTION);
    return SlabRay(
        origin,
        1.0 / select(direction, vec3f(PARALLEL_DIRECTION), parallel),
        select(vec3f(0.0), vec3f(SLAB_EPSILON), parallel),
    );
}

fn box_hit_from(node: BvhNode, ray: SlabRay, t_max: f32, t_min: f32) -> bool {
    let first = (node.min - ray.origin - ray.slack) * ray.inverse;
    let second = (node.max - ray.origin + ray.slack) * ray.inverse;
    let low = min(first, second);
    let high = max(first, second);
    let near = max(max(low.x, low.y), max(low.z, t_min));
    let far = min(min(high.x, high.y), min(high.z, t_max));
    // The triangle's distance comes from other arithmetic. Without this margin,
    // rounding could cull the box of a triangle that the ray hits.
    return near * (1.0 - SLAB_ROUNDING) <= far * (1.0 + SLAB_ROUNDING);
}

/// How far rounding can move the distance to a triangle's plane, as in the core
/// hierarchy. A walk searches the boxes that far beyond its nearest hit.
fn distance_rounding(origin: vec3f, direction: vec3f, triangle: Triangle, distance: f32) -> f32 {
    let first = triangle.p1.xyz - triangle.p0.xyz;
    let second = triangle.p2.xyz - triangle.p0.xyz;
    let products = abs(first.yzx * second.zxy) + abs(first.zxy * second.yzx);
    let terms = dot(abs(triangle.p0.xyz - origin) + distance * abs(direction), products);
    return SLAB_ROUNDING * terms / abs(dot(cross(first, second), direction));
}

fn software_trace(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    cull_mask: u32,
    excluded_triangle: u32,
    t_min: f32,
    reject_zero_distance: bool,
) -> Hit {
    if bvh[0] == 0u {
        return miss();
    }
    let slabs = slab_ray(origin, direction);
    let order_base = 1u + bvh[0] * 8u;
    var best = miss();
    var best_t = t_max;
    var reach = t_max;
    var stack: array<u32, STACK_SIZE>;
    var top = 0u;
    stack[0] = 0u;
    top = 1u;
    loop {
        if top == 0u {
            break;
        }
        top = top - 1u;
        let node = bvh_node(stack[top]);
        if !box_hit_from(node, slabs, reach, t_min) {
            continue;
        }
        if (node.left & LEAF_FLAG) != 0u {
            let first = node.left & ~LEAF_FLAG;
            let count = node.right;
            for (var index = 0u; index < count; index = index + 1u) {
                let triangle_id = bvh[order_base + first + index];
                if triangle_id == excluded_triangle {
                    continue;
                }
                let triangle = triangles[triangle_id];
                if (triangle.info.z & cull_mask) == 0u
                    || (triangle.info.z & DUPLICATE_FLAG) != 0u
                {
                    continue;
                }
                let result = intersect_triangle_from(origin, direction, triangle, t_min);
                if result.hit == 0u {
                    continue;
                }
                // A shadow hit at exactly zero distance is a coincident sheet
                // at the ray origin; the hardware ray query ignores it, even
                // when the sheet is not the excluded source. Keep every
                // positive distance, however small.
                if reject_zero_distance && result.t <= 0.0 {
                    continue;
                }
                // An exact distance tie takes the lowest flat triangle id, as
                // the hardware tie window chooses, so a software fallback
                // returns the same surface.
                if result.t < best_t
                    || (result.t == best_t && best.hit != 0u && triangle_id < best.triangle)
                {
                    best_t = result.t;
                    reach = best_t + distance_rounding(origin, direction, triangle, best_t);
                    best = Hit(1u, triangle_id, result.bary, result.front);
                }
            }
        } else {
            stack[top] = node.left;
            top = top + 1u;
            stack[top] = node.right;
            top = top + 1u;
        }
    }
    return best;
}

fn software_trace_ray(origin: vec3f, direction: vec3f, t_max: f32, cull_mask: u32) -> Hit {
    return software_trace(origin, direction, t_max, cull_mask, NO_TRIANGLE, T_MIN, false);
}

fn software_trace_shadow(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    cull_mask: u32,
    excluded_triangle: u32,
) -> Hit {
    return software_trace(origin, direction, t_max, cull_mask, excluded_triangle, 0.0, true);
}

fn software_trace_path(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    cull_mask: u32,
    excluded_triangle: u32,
) -> Hit {
    return software_trace(
        origin,
        direction,
        t_max,
        cull_mask,
        excluded_triangle,
        PATH_T_MIN,
        false,
    );
}

// INSERT: trace_ray

fn trace(origin: vec3f, direction: vec3f, t_max: f32, mask: u32) -> Hit {
    atomicAdd(&rays.traced, 1u);
    return trace_ray(origin, direction, t_max, mask);
}

fn trace_shadow(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    mask: u32,
    excluded_triangle: u32,
) -> Hit {
    atomicAdd(&rays.traced, 1u);
    if excluded_triangle != NO_TRIANGLE
        && (triangles[excluded_triangle].info.z
            & (AMBIGUOUS_FLAG | COPLANAR_OVERLAP_FLAG)) != 0u
    {
        return software_trace_shadow(origin, direction, t_max, mask, excluded_triangle);
    }
    return trace_shadow_ray(origin, direction, t_max, mask, excluded_triangle);
}

fn trace_path(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    mask: u32,
    excluded_triangle: u32,
) -> Hit {
    atomicAdd(&rays.traced, 1u);
    return trace_path_ray(origin, direction, t_max, mask, excluded_triangle);
}

const NO_TREE_ROOT: u32 = 0xFFFFFFFFu;

/// A vector shorter than this has no direction. A lamp sample that is nearer
/// than this, in metres, is at the shading point itself and gives it no light.
const SHORTEST_LENGTH: f32 = 1e-12;

fn safe_normalize_or(value: vec3f, fallback: vec3f) -> vec3f {
    let magnitude = length(value);
    if magnitude < SHORTEST_LENGTH {
        return fallback;
    }
    return value * (1.0 / magnitude);
}

fn sin_from_cos(cosine: f32) -> f32 {
    return sqrt(max(0.0, 1.0 - cosine * cosine));
}

fn cos_from_sin(sine: f32) -> f32 {
    return sqrt(max(0.0, 1.0 - sine * sine));
}

fn sin_sqr_to_one_minus_cos(sine_sq: f32) -> f32 {
    let value = clamp(sine_sq, 0.0, 1.0);
    return value / (1.0 + sqrt(max(0.0, 1.0 - value)));
}

struct OrthoBasis {
    tangent: vec3f,
    bitangent: vec3f,
};

fn orthonormals_normalized(normal: vec3f) -> OrthoBasis {
    let helper = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 1.0, 0.0), abs(normal.x) > 0.9);
    let tangent = safe_normalize_or(cross(helper, normal), vec3f(1.0, 0.0, 0.0));
    let bitangent = cross(normal, tangent);
    return OrthoBasis(tangent, bitangent);
}

/// The unit directions of an area light's width and height sides.
fn area_basis(light: Light) -> OrthoBasis {
    let normal = safe_normalize_or(light.direction.xyz, vec3f(0.0, -1.0, 0.0));
    let width = light.width_axis.xyz;
    return OrthoBasis(width, cross(normal, width));
}

struct UnitLen {
    direction: vec3f,
    distance: f32,
};

fn unit_len(value: vec3f) -> UnitLen {
    let magnitude = length(value);
    if magnitude > 0.0 {
        return UnitLen(value / magnitude, magnitude);
    }
    return UnitLen(vec3f(0.0), 0.0);
}

struct DirectionPdf {
    direction: vec3f,
    pdf: f32,
};

struct ConeSample {
    direction: vec3f,
    cos_theta: f32,
    pdf: f32,
};

fn sample_uniform_cone(
    axis: vec3f,
    one_minus_cos_angle: f32,
    u1: f32,
    u2: f32,
) -> ConeSample {
    if one_minus_cos_angle > 0.0 {
        let radius = sqrt(clamp(u1, 0.0, 1.0));
        let phi = 2.0 * PI * clamp(u2, 0.0, 1.0);
        let x = radius * cos(phi);
        let y = radius * sin(phi);
        let r2 = x * x + y * y;
        let cos_theta = 1.0 - r2 * one_minus_cos_angle;
        let scale_factor = sqrt(max(0.0, one_minus_cos_angle * (2.0 - one_minus_cos_angle * r2)));
        let basis = orthonormals_normalized(axis);
        let direction = safe_normalize_or(
            basis.tangent * (x * scale_factor)
                + basis.bitangent * (y * scale_factor)
                + axis * cos_theta,
            axis,
        );
        return ConeSample(direction, cos_theta, 1.0 / (2.0 * PI * one_minus_cos_angle));
    }
    return ConeSample(axis, 1.0, 1.0);
}

fn sample_uniform_sphere(u1: f32, u2: f32) -> vec3f {
    let z = 1.0 - 2.0 * clamp(u1, 0.0, 1.0);
    let radius = sqrt(max(0.0, 1.0 - z * z));
    let phi = 2.0 * PI * clamp(u2, 0.0, 1.0);
    return vec3f(radius * cos(phi), radius * sin(phi), z);
}

fn sample_cosine_hemisphere(normal: vec3f, u1: f32, u2: f32) -> DirectionPdf {
    let u = clamp(u1, 0.0, 1.0);
    let radius = sqrt(u);
    let phi = 2.0 * PI * clamp(u2, 0.0, 1.0);
    let x = radius * cos(phi);
    let y = radius * sin(phi);
    let z = sqrt(max(0.0, 1.0 - u));
    let basis = orthonormals_normalized(normal);
    let direction = safe_normalize_or(
        basis.tangent * x + basis.bitangent * y + normal * z,
        normal,
    );
    return DirectionPdf(direction, z / PI);
}

fn gis_nan(value: f32) -> bool {
    return (bitcast<u32>(value) & 0x7fffffffu) > 0x7f800000u;
}

fn gis_inf(value: f32) -> bool {
    return (bitcast<u32>(value) & 0x7fffffffu) == 0x7f800000u;
}

fn power_heuristic(primary: f32, secondary: f32) -> f32 {
    let primary_sq = primary * primary;
    let secondary_sq = secondary * secondary;
    let total = primary_sq + secondary_sq;
    let finite_squares = !gis_nan(primary_sq)
        && !gis_inf(primary_sq)
        && !gis_nan(secondary_sq)
        && !gis_inf(secondary_sq)
        && !gis_inf(total);
    if finite_squares {
        if total > 0.0 {
            return primary_sq / total;
        }
        return 0.0;
    }
    // A square overflowed or an input is not finite. Treat NaN as zero and
    // let an infinite input dominate; two infinities share the weight.
    if gis_nan(primary) || gis_nan(secondary) {
        return 0.0;
    }
    let primary_inf = gis_inf(primary);
    let secondary_inf = gis_inf(secondary);
    if primary_inf && secondary_inf {
        return 0.5;
    }
    if primary_inf {
        return 1.0;
    }
    if secondary_inf {
        return 0.0;
    }
    let scale = max(abs(primary), abs(secondary));
    if scale > 0.0 {
        let p = primary / scale;
        let s = secondary / scale;
        let p_sq = p * p;
        let s_sq = s * s;
        let sum = p_sq + s_sq;
        if sum > 0.0 {
            return p_sq / sum;
        }
    }
    return 0.0;
}

fn light_tree_importance(
    normal: vec3f,
    has_transmission: bool,
    point_to_centroid: vec3f,
    cos_theta_u: f32,
    bcone_axis: vec3f,
    theta_o: f32,
    theta_e: f32,
    max_distance: f32,
    min_distance: f32,
    energy: f32,
) -> vec2f {
    let sin_theta_u = sin_from_cos(cos_theta_u);
    let raw_cosine = dot(point_to_centroid, normal);
    let cos_theta_i = select(raw_cosine, abs(raw_cosine), has_transmission);
    let sin_theta_i = sin_from_cos(cos_theta_i);
    let cos_min_incidence_angle = select(
        cos_theta_i * cos_theta_u + sin_theta_i * sin_theta_u,
        1.0,
        cos_theta_i >= cos_theta_u,
    );
    if !has_transmission && cos_min_incidence_angle < 0.0 {
        return vec2f(0.0);
    }
    let cos_max_incidence_angle = max(
        cos_theta_i * cos_theta_u - sin_theta_i * sin_theta_u,
        0.0,
    );
    let opposite = -point_to_centroid;
    var cos_theta = 1.0;
    var sin_theta = 0.0;
    if !all(bcone_axis == opposite) {
        cos_theta = dot(bcone_axis, opposite);
        sin_theta = sin_from_cos(cos_theta);
    }
    let cos_theta_minus_theta_u = cos_theta * cos_theta_u + sin_theta * sin_theta_u;
    let cos_theta_o = cos(theta_o);
    let sin_theta_o = sin(theta_o);
    var cos_min_outgoing_angle = 0.0;
    if cos_theta >= cos_theta_u || cos_theta_minus_theta_u >= cos_theta_o {
        cos_min_outgoing_angle = 1.0;
    } else if theta_o + theta_e > PI || cos_theta_minus_theta_u > cos(theta_o + theta_e) {
        let sin_theta_minus_theta_u = sin_from_cos(cos_theta_minus_theta_u);
        cos_min_outgoing_angle = cos_theta_minus_theta_u * cos_theta_o
            + sin_theta_minus_theta_u * sin_theta_o;
    } else {
        return vec2f(0.0);
    }
    let max_importance = abs(
        cos_min_incidence_angle * energy * cos_min_outgoing_angle
            / (min_distance * min_distance),
    );
    let cos_theta_plus_theta_u = cos_theta * cos_theta_u - sin_theta * sin_theta_u;
    var min_importance = 0.0;
    if !(
        theta_e - theta_o < 0.0
        || cos_theta < 0.0
        || cos_theta_u < 0.0
        || cos_theta_plus_theta_u < cos(theta_e - theta_o)
    ) {
        let sin_theta_plus_theta_u = sin_from_cos(cos_theta_plus_theta_u);
        let cos_max_outgoing_angle = cos_theta_plus_theta_u * cos_theta_o
            - sin_theta_plus_theta_u * sin_theta_o;
        min_importance = abs(
            cos_max_incidence_angle * energy * cos_max_outgoing_angle
                / (max_distance * max_distance),
        );
    }
    return vec2f(max_importance, min_importance);
}

fn light_tree_node_importance(
    node: LightTreeNode,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
) -> vec2f {
    let theta_o = node.bbox_max.w;
    let theta_e = node.bcone_axis.w;
    let energy = node.bbox_min.w;
    let axis = node.bcone_axis.xyz;
    var point_to_centroid = -axis;
    var cos_theta_u = cos(theta_o + theta_e);
    var max_distance = 1.0;
    var min_distance = 1.0;
    if node.link.x != 2u {
        let bbox_min = node.bbox_min.xyz;
        let bbox_max = node.bbox_max.xyz;
        let centroid = 0.5 * (bbox_min + bbox_max);
        // The centroid can round to a corner, so the reach is the larger side.
        let reach = max(bbox_max - centroid, centroid - bbox_min);
        let visible = has_transmission
            || (dot(normal, centroid - point) + dot(abs(normal), reach) > 0.0);
        if !visible {
            return vec2f(0.0);
        }
        let offset = centroid - point;
        let unit = unit_len(offset);
        let distance_sq = dot(offset, offset);
        let radius_sq = dot(reach, reach);
        point_to_centroid = unit.direction;
        cos_theta_u = select(
            sqrt(max(0.0, 1.0 - radius_sq / max(distance_sq, 1e-30))),
            -1.0,
            distance_sq <= radius_sq,
        );
        let half_diagonal = length(reach);
        if unit.distance + half_diagonal < SHORTEST_LENGTH {
            // Every lamp is a point at the shading point itself, where it gives
            // no light.
            return vec2f(0.0);
        }
        let distance = max(unit.distance, 0.5 * half_diagonal);
        max_distance = distance;
        min_distance = distance;
    }
    return light_tree_importance(
        normal,
        has_transmission,
        point_to_centroid,
        cos_theta_u,
        axis,
        theta_o,
        theta_e,
        max_distance,
        min_distance,
        energy,
    );
}

/// How much of the view a lamp's sphere covers from a distance, and the
/// distances that bound its light.
struct SphereSpan {
    cos_theta_u: f32,
    max_distance: f32,
    min_distance: f32,
};

/// The span of a sphere whose centre is `distance` away. A lamp with no size has
/// a zero radius.
fn sphere_span(radius: f32, distance: f32) -> SphereSpan {
    if distance > radius {
        // The sphere looks like a disk of the same angle.
        let cos_theta_u = cos_from_sin(radius / distance);
        return SphereSpan(cos_theta_u, distance / max(cos_theta_u, 1e-30), distance);
    }
    // From the inside the sphere covers every direction. Cycles packs the
    // radiance scale into the distance.
    let scaled = radius / 1.4142135623730951;
    return SphereSpan(-1.0, scaled, scaled);
}

fn light_tree_emitter_importance(
    emitter_index: u32,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
) -> vec2f {
    let emitter = light_tree_emitters[emitter_index];
    let light = lights[emitter.info.x];
    let kind = u32(light.params.x);
    let theta_o = emitter.cone_energy.y;
    let theta_e = emitter.cone_energy.z;
    let energy = emitter.cone_energy.x;
    var point_to_centroid = vec3f(0.0);
    var cos_theta_u = 0.0;
    var axis_for_importance = vec3f(0.0);
    var theta_o_use = theta_o;
    var max_distance = 1.0;
    var min_distance = 1.0;
    var importance_energy = energy;
    if kind == 2u {
        let toward_light = safe_normalize_or(light.direction.xyz, vec3f(0.0, 0.0, 1.0));
        point_to_centroid = toward_light;
        cos_theta_u = cos(theta_o + theta_e);
        axis_for_importance = -toward_light;
    } else {
        let centroid = light.position.xyz;
        let radius = max(light.position.w, 0.0);
        let axis = select(
            safe_normalize_or(light.direction.xyz, vec3f(0.0, -1.0, 0.0)),
            safe_normalize_or(point - centroid, vec3f(0.0, 0.0, 1.0)),
            kind == 0u,
        );
        let unit = unit_len(centroid - point);
        point_to_centroid = unit.direction;
        let min_dist = unit.distance;
        var max_dist = min_dist;
        axis_for_importance = axis;
        if kind == 0u || kind == 1u {
            if max(min_dist, radius) < SHORTEST_LENGTH {
                // A lamp with no size at the point itself gives it no light.
                return vec2f(0.0);
            }
            let span = sphere_span(radius, min_dist);
            cos_theta_u = span.cos_theta_u;
            max_distance = span.max_distance;
            min_distance = span.min_distance;
            if kind == 1u {
                let cos_axis_point = dot(axis, -point_to_centroid);
                let cos_min_outgoing_angle = cos(max(
                    0.0,
                    acos(clamp(cos_axis_point, -1.0, 1.0))
                        - acos(clamp(cos_theta_u, -1.0, 1.0)),
                ));
                importance_energy = energy
                    * spot_attenuation(
                        cos_min_outgoing_angle,
                        cos(theta_e),
                        light.params.z,
                    );
            } else {
                theta_o_use = 0.0;
            }
        } else {
            // Area light.
            let basis = area_basis(light);
            let extent_u = basis.tangent * light.params2.z;
            let extent_v = basis.bitangent * light.params2.w;
            var bound_cos = 3.402823466e+38;
            for (var corner = 0u; corner < 4u; corner = corner + 1u) {
                let su = select(-0.5, 0.5, (corner & 1u) != 0u);
                let sv = select(-0.5, 0.5, (corner & 2u) != 0u);
                let corner_point = centroid + extent_u * su + extent_v * sv;
                let corner_unit = unit_len(corner_point - point);
                bound_cos = min(bound_cos, dot(point_to_centroid, corner_unit.direction));
                max_dist = max(max_dist, corner_unit.distance);
            }
            let front_facing = dot(axis, point_to_centroid) < 0.0;
            let above_surface = dot(normal, centroid - point)
                + abs(dot(normal, extent_u))
                + abs(dot(normal, extent_v))
                > 0.0;
            // A surface that transmits can receive the lamp from either side.
            let visible = has_transmission || (front_facing && above_surface);
            // The lamp gives nothing in its own plane, where its centre is at
            // the point.
            if !visible || min_dist == 0.0 {
                return vec2f(0.0);
            }
            cos_theta_u = bound_cos;
            max_distance = max(max_dist, SHORTEST_LENGTH);
            min_distance = max(min_dist, SHORTEST_LENGTH);
        }
    }
    return light_tree_importance(
        normal,
        has_transmission,
        point_to_centroid,
        cos_theta_u,
        axis_for_importance,
        theta_o_use,
        theta_e,
        max_distance,
        min_distance,
        importance_energy,
    );
}

fn light_tree_child_importance(
    node_index: u32,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
) -> vec2f {
    let node = light_tree_nodes[node_index];
    if node.link.x != 0u {
        let count = node.link.z;
        if count == 1u {
            return light_tree_emitter_importance(node.link.y, point, normal, has_transmission);
        }
        if count == 0u {
            return vec2f(0.0);
        }
    }
    return light_tree_node_importance(node, point, normal, has_transmission);
}

fn light_tree_left_probability(
    left_index: u32,
    right_index: u32,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
) -> f32 {
    let indices = array<u32, 2>(left_index, right_index);
    var importance: array<vec2f, 2>;
    for (var side = 0u; side < 2u; side = side + 1u) {
        importance[side] = light_tree_child_importance(
            indices[side],
            point,
            normal,
            has_transmission,
        );
    }
    let left = importance[0];
    let right = importance[1];
    let total_max = left.x + right.x;
    if total_max == 0.0 {
        return -1.0;
    }
    let probability_max = left.x / total_max;
    let total_min = left.y + right.y;
    var probability_min = 0.0;
    if total_min > 0.0 {
        probability_min = left.y / total_min;
    } else {
        probability_min = 0.5
            * (select(0.0, 1.0, left.x > 0.0) + select(0.0, 1.0, right.x == 0.0));
    }
    return 0.5 * (probability_max + probability_min);
}

fn sample_reservoir(
    current_index: i32,
    current_weight: f32,
    selected_index: ptr<function, i32>,
    selected_weight: ptr<function, f32>,
    total_weight: ptr<function, f32>,
    rand: ptr<function, f32>,
) {
    if !(current_weight > 0.0) {
        return;
    }
    *total_weight = *total_weight + current_weight;
    if *selected_index == -1 {
        *selected_index = current_index;
        *selected_weight = current_weight;
        return;
    }
    let threshold = current_weight / *total_weight;
    if *rand <= threshold {
        *selected_index = current_index;
        *selected_weight = current_weight;
        *rand = *rand / threshold;
    } else {
        *rand = (*rand - threshold) / (1.0 - threshold);
    }
    *rand = clamp(*rand, 0.0, 1.0);
}

fn popcount_bits(value: u32) -> u32 {
    var bits = value;
    var count = 0u;
    loop {
        if bits == 0u {
            break;
        }
        count = count + (bits & 1u);
        bits = bits >> 1u;
    }
    return count;
}

struct EmitterSelection {
    index: i32,
    factor: f32,
};

fn light_tree_cluster_select_emitter(
    first: u32,
    count: u32,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
    rand: ptr<function, f32>,
) -> EmitterSelection {
    var selected_max = 0.0;
    var selected_min = 0.0;
    var total_max = 0.0;
    var total_min = 0.0;
    var selected_index = -1;
    let sample_max = *rand > 0.5;
    *rand = *rand * 2.0 - select(0.0, 1.0, sample_max);
    var has_importance = 0u;
    for (var offset = 0u; offset < count; offset = offset + 1u) {
        let current = first + offset;
        let importance = light_tree_emitter_importance(current, point, normal, has_transmission);
        let current_i = i32(current);
        if sample_max {
            sample_reservoir(
                current_i,
                importance.x,
                &selected_index,
                &selected_max,
                &total_max,
                rand,
            );
        } else {
            sample_reservoir(
                current_i,
                importance.y,
                &selected_index,
                &selected_min,
                &total_min,
                rand,
            );
        }
        if selected_index == current_i {
            if sample_max {
                selected_min = importance.y;
            } else {
                selected_max = importance.x;
            }
        }
        if sample_max {
            total_min = total_min + importance.y;
        } else {
            total_max = total_max + importance.x;
        }
        if importance.x > 0.0 {
            has_importance = has_importance | (1u << offset);
        }
    }
    if has_importance == 0u {
        return EmitterSelection(-1, 0.0);
    }
    if total_min == 0.0 {
        if sample_max {
            selected_min = 1.0;
            total_min = f32(popcount_bits(has_importance));
        } else {
            selected_index = -1;
            var bits = has_importance;
            for (var offset = 0u; offset < count; offset = offset + 1u) {
                let current = first + offset;
                let weight = f32(bits & 1u);
                sample_reservoir(
                    i32(current),
                    weight,
                    &selected_index,
                    &selected_min,
                    &total_min,
                    rand,
                );
                bits = bits >> 1u;
            }
            let importance = light_tree_emitter_importance(
                u32(selected_index),
                point,
                normal,
                has_transmission,
            );
            selected_max = importance.x;
        }
    }
    let factor = 0.5
        * (selected_max / total_max + selected_min / total_min);
    return EmitterSelection(selected_index, factor);
}

struct LightTreeSelection {
    light_index: u32,
    emitter_index: u32,
    pdf: f32,
    valid: u32,
};

fn invalid_tree_selection() -> LightTreeSelection {
    return LightTreeSelection(0u, 0u, 0.0, 0u);
}

// #if SINGLE_LIGHT
/// The emitter index and count of the only leaf under a single-light root.
fn single_light_emitter(root: u32) -> vec2u {
    let node = light_tree_nodes[root];
    if node.link.x != 0u {
        return vec2u(node.link.y, node.link.z);
    }
    let left = light_tree_nodes[node.link.y];
    let right = light_tree_nodes[node.link.z];
    return select(
        vec2u(left.link.y, left.link.z),
        vec2u(right.link.y, right.link.z),
        right.link.z > 0u,
    );
}
// #endif

fn light_tree_sample(
    root: u32,
    rand: f32,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
) -> LightTreeSelection {
    // #if SINGLE_LIGHT
    if root == NO_TREE_ROOT {
        return invalid_tree_selection();
    }
    let found = single_light_emitter(root);
    if found.y != 1u {
        return invalid_tree_selection();
    }
    let importance = light_tree_emitter_importance(found.x, point, normal, has_transmission);
    if !(importance.x > 0.0) {
        return invalid_tree_selection();
    }
    let emitter = light_tree_emitters[found.x];
    return LightTreeSelection(emitter.info.x, found.x, 1.0, 1u);
    // #else
    if root == NO_TREE_ROOT {
        return invalid_tree_selection();
    }
    var node_index = root;
    var rand_selection = rand;
    var pdf_leaf = 1.0;
    var pdf_selection = 1.0;
    loop {
        let node = light_tree_nodes[node_index];
        if node.link.x == 0u {
            let left = node.link.y;
            let right = node.link.z;
            let left_probability = light_tree_left_probability(
                left,
                right,
                point,
                normal,
                has_transmission,
            );
            if left_probability < 0.0 {
                return invalid_tree_selection();
            }
            var selected = i32(left);
            var discarded_weight = 0.0;
            var total = left_probability;
            sample_reservoir(
                i32(right),
                1.0 - left_probability,
                &selected,
                &discarded_weight,
                &total,
                &rand_selection,
            );
            let go_left = selected == i32(left);
            node_index = select(right, left, go_left);
            pdf_leaf = pdf_leaf * select(1.0 - left_probability, left_probability, go_left);
        } else {
            let first = node.link.y;
            let count = node.link.z;
            let choice = light_tree_cluster_select_emitter(
                first,
                count,
                point,
                normal,
                has_transmission,
                &rand_selection,
            );
            if choice.index < 0 {
                return invalid_tree_selection();
            }
            pdf_selection = pdf_selection * choice.factor;
            let emitter = light_tree_emitters[u32(choice.index)];
            return LightTreeSelection(
                emitter.info.x,
                u32(choice.index),
                pdf_selection * pdf_leaf,
                1u,
            );
        }
    }
    return invalid_tree_selection();
    // #endif
}

fn light_tree_pdf(
    root: u32,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
    target_emitter: u32,
) -> f32 {
    // #if SINGLE_LIGHT
    if root == NO_TREE_ROOT {
        return 0.0;
    }
    let found = single_light_emitter(root);
    if found.y != 1u || found.x != target_emitter {
        return 0.0;
    }
    let importance = light_tree_emitter_importance(found.x, point, normal, has_transmission);
    return select(0.0, 1.0, importance.x > 0.0);
    // #else
    if root == NO_TREE_ROOT {
        return 0.0;
    }
    let target_data = light_tree_emitters[target_emitter];
    var bit_trail = target_data.info.y;
    var node_index = root;
    var pdf = 1.0;
    loop {
        let node = light_tree_nodes[node_index];
        if node.link.x == 0u {
            let left = node.link.y;
            let right = node.link.z;
            let left_probability = light_tree_left_probability(
                left,
                right,
                point,
                normal,
                has_transmission,
            );
            if left_probability < 0.0 {
                return 0.0;
            }
            let go_left = (bit_trail & 1u) == 0u;
            bit_trail = bit_trail >> 1u;
            node_index = select(right, left, go_left);
            pdf = pdf * select(1.0 - left_probability, left_probability, go_left);
            if pdf == 0.0 {
                return 0.0;
            }
        } else {
            let first = node.link.y;
            let count = node.link.z;
            var target_max = 0.0;
            var target_min = 0.0;
            var total_max = 0.0;
            var total_min = 0.0;
            var num_has = 0u;
            for (var offset = 0u; offset < count; offset = offset + 1u) {
                let emitter = first + offset;
                let importance = light_tree_emitter_importance(
                    emitter,
                    point,
                    normal,
                    has_transmission,
                );
                if importance.x > 0.0 {
                    num_has = num_has + 1u;
                }
                if emitter == target_emitter {
                    target_max = importance.x;
                    target_min = importance.y;
                }
                total_max = total_max + importance.x;
                total_min = total_min + importance.y;
            }
            if target_max > 0.0 {
                let min_factor = select(
                    1.0 / f32(num_has),
                    target_min / total_min,
                    total_min > 0.0,
                );
                pdf = pdf * 0.5 * (target_max / total_max + min_factor);
            } else {
                return 0.0;
            }
            return pdf;
        }
    }
    return 0.0;
    // #endif
}

struct EmitterSample {
    position: vec3f,
    direction: vec3f,
    distance: f32,
    emitter_normal: vec3f,
    pdf: f32,
    eval_fac: f32,
    attenuation: f32,
    valid: u32,
};

fn invalid_emitter_sample() -> EmitterSample {
    return EmitterSample(
        vec3f(0.0),
        vec3f(0.0),
        0.0,
        vec3f(0.0),
        0.0,
        0.0,
        0.0,
        0u,
    );
}

/// The share of a lamp's light that leaves it toward a point, along a direction
/// from the point to the lamp.
///
/// Only a spot has a cone, and the cone limits what the sphere sends outward: a
/// point inside the sphere sees the whole emission in every direction. The
/// light samples and the lamps that a ray meets both read this share, so the
/// two strategies weigh one integrand.
fn lamp_attenuation(light: Light, point: vec3f, direction: vec3f) -> f32 {
    if u32(light.params.x) != 1u {
        return 1.0;
    }
    let offset = point - light.position.xyz;
    if dot(offset, offset) <= light.position.w * light.position.w {
        return 1.0;
    }
    return spot_attenuation(
        dot(-direction, light.direction.xyz),
        light.params.y,
        light.params.z,
    );
}

fn sample_delta_light(
    light: Light,
    point: vec3f,
) -> EmitterSample {
    let delta = light.position.xyz - point;
    let distance_squared = dot(delta, delta);
    let distance = sqrt(distance_squared);
    if distance < SHORTEST_LENGTH {
        return invalid_emitter_sample();
    }
    let direction = delta / distance;
    let attenuation = lamp_attenuation(light, point, direction);
    if attenuation <= 0.0 {
        return invalid_emitter_sample();
    }
    return EmitterSample(
        light.position.xyz,
        direction,
        distance,
        -direction,
        distance_squared,
        1.0 / (4.0 * PI),
        attenuation,
        1u,
    );
}

fn sample_sphere_light(
    light: Light,
    point: vec3f,
    normal: vec3f,
    u1: f32,
    u2: f32,
    has_transmission: bool,
) -> EmitterSample {
    let radius = light.position.w;
    if radius <= 0.0 {
        return invalid_emitter_sample();
    }
    let r_sq = radius * radius;
    let light_to_point = point - light.position.xyz;
    let d_sq = dot(light_to_point, light_to_point);
    let d = sqrt(d_sq);
    if max(d, radius) < SHORTEST_LENGTH {
        return invalid_emitter_sample();
    }
    // The centre has no direction to the point. It sees the sphere at one
    // distance on every side, which a zero vector gives below.
    let light_n = safe_normalize_or(light_to_point, vec3f(0.0));
    let eval_fac = 1.0 / (4.0 * PI * PI * r_sq);
    if d_sq > r_sq {
        let one_minus_cos = sin_sqr_to_one_minus_cos(r_sq / d_sq);
        let cone = sample_uniform_cone(-light_n, one_minus_cos, u1, u2);
        let inside = max(r_sq - d_sq + d_sq * cone.cos_theta * cone.cos_theta, 0.0);
        let t = d * cone.cos_theta - sqrt(inside);
        if !(t > 0.0) {
            return invalid_emitter_sample();
        }
        let hit = point + cone.direction * t;
        let emitter_normal = safe_normalize_or(hit - light.position.xyz, cone.direction);
        let position = light.position.xyz + emitter_normal * radius;
        let attenuation = lamp_attenuation(light, point, cone.direction);
        if attenuation <= 0.0 {
            return invalid_emitter_sample();
        }
        return EmitterSample(
            position,
            cone.direction,
            t,
            emitter_normal,
            cone.pdf,
            eval_fac,
            attenuation,
            1u,
        );
    }
    var direction: vec3f;
    var pdf: f32;
    if has_transmission {
        direction = sample_uniform_sphere(u1, u2);
        pdf = 1.0 / (4.0 * PI);
    } else {
        let sampled = sample_cosine_hemisphere(normal, u1, u2);
        direction = sampled.direction;
        pdf = sampled.pdf;
    }
    let cos_theta = -dot(direction, light_n);
    let inside = max(r_sq - d_sq + d_sq * cos_theta * cos_theta, 0.0);
    let t = d * cos_theta + sqrt(inside);
    if !(t > 0.0) {
        return invalid_emitter_sample();
    }
    let hit = point + direction * t;
    let emitter_normal = safe_normalize_or(hit - light.position.xyz, direction);
    let position = light.position.xyz + emitter_normal * radius;
    return EmitterSample(
        position,
        direction,
        t,
        emitter_normal,
        pdf,
        eval_fac,
        lamp_attenuation(light, point, direction),
        1u,
    );
}

fn sample_rectangle_light(
    light: Light,
    point: vec3f,
    u1: f32,
    u2: f32,
) -> EmitterSample {
    let area = light.params2.z * light.params2.w;
    if area <= 0.0 {
        return invalid_emitter_sample();
    }
    let basis = area_basis(light);
    let position = light.position.xyz
        + basis.tangent * ((u1 - 0.5) * light.params2.z)
        + basis.bitangent * ((u2 - 0.5) * light.params2.w);
    let delta = position - point;
    let distance_squared = dot(delta, delta);
    let distance = sqrt(distance_squared);
    if distance < SHORTEST_LENGTH {
        return invalid_emitter_sample();
    }
    let direction = delta / distance;
    let emitter_normal = safe_normalize_or(light.direction.xyz, vec3f(0.0, -1.0, 0.0));
    let emitter_cosine = dot(emitter_normal, -direction);
    if emitter_cosine <= 0.0 {
        return invalid_emitter_sample();
    }
    let pdf = distance_squared / (area * emitter_cosine);
    return EmitterSample(
        position,
        direction,
        distance,
        emitter_normal,
        pdf,
        1.0 / (PI * area),
        1.0,
        1u,
    );
}

fn sample_emitter(
    index: u32,
    point: vec3f,
    normal: vec3f,
    u1: f32,
    u2: f32,
    has_transmission: bool,
) -> EmitterSample {
    let light = lights[index];
    let kind = u32(light.params.x);
    let extent = u32(light.params3.z);
    if light.params.w <= 0.0 {
        return invalid_emitter_sample();
    }
    if kind == 3u && extent == 0u {
        return invalid_emitter_sample();
    }
    let clamped_u1 = clamp(u1, 0.0, 1.0);
    let clamped_u2 = clamp(u2, 0.0, 1.0);
    if kind == 2u {
        let direction = safe_normalize_or(light.direction.xyz, vec3f(0.0, 0.0, 1.0));
        return EmitterSample(
            light.position.xyz,
            direction,
            1e30,
            -direction,
            1.0,
            1.0,
            1.0,
            1u,
        );
    }
    // #if LIGHT_SPHERE
    if (kind == 0u || kind == 1u) && extent == 1u {
        return sample_sphere_light(
            light,
            point,
            normal,
            clamped_u1,
            clamped_u2,
            has_transmission,
        );
    }
    // #endif
    // #if LIGHT_RECTANGLE
    if kind == 3u && extent == 2u {
        return sample_rectangle_light(light, point, clamped_u1, clamped_u2);
    }
    // #endif
    // #if LIGHT_DELTA
    if kind == 0u || kind == 1u {
        return sample_delta_light(light, point);
    }
    // #endif
    return invalid_emitter_sample();
}

fn light_emitted(index: u32, sample: EmitterSample) -> vec3f {
    let light = lights[index];
    return light.color.rgb * (light.params.w * sample.eval_fac * sample.attenuation);
}

/// One emitter sample's irradiance over pi at a white receiver.
fn light_contribution(
    point: vec3f,
    normal: vec3f,
    index: u32,
    sample: EmitterSample,
) -> vec3f {
    let light = lights[index];
    let watts = light.params.w;
    if watts <= 0.0 || sample.valid == 0u || sample.pdf <= 0.0 {
        return vec3f(0.0);
    }
    let cosine = max(dot(normal, sample.direction), 0.0);
    if cosine <= 0.0 {
        return vec3f(0.0);
    }
    let value = watts * sample.eval_fac * sample.attenuation * cosine / (PI * sample.pdf);
    return light.color.rgb * value;
}

fn emitter_pdf_solid(
    index: u32,
    point: vec3f,
    normal: vec3f,
    emitter_point: vec3f,
    has_transmission: bool,
) -> f32 {
    let light = lights[index];
    if light.params.w <= 0.0 {
        return 0.0;
    }
    let delta = emitter_point - point;
    let distance_squared = dot(delta, delta);
    let distance = sqrt(distance_squared);
    if distance < SHORTEST_LENGTH {
        return 0.0;
    }
    let direction = delta / distance;
    let kind = u32(light.params.x);
    let extent = u32(light.params3.z);
    if kind == 2u {
        return 1.0;
    }
    if (kind == 0u || kind == 1u) && extent == 1u {
        let radius = light.position.w;
        let r_sq = radius * radius;
        let offset = point - light.position.xyz;
        let d_sq = dot(offset, offset);
        if d_sq > r_sq {
            let one_minus_cos = sin_sqr_to_one_minus_cos(r_sq / d_sq);
            return 1.0 / (2.0 * PI * one_minus_cos);
        }
        if has_transmission {
            return 1.0 / (4.0 * PI);
        }
        return max(dot(normal, direction), 0.0) / PI;
    }
    if kind == 3u && extent == 2u {
        let area = light.params2.z * light.params2.w;
        if area <= 0.0 {
            return 0.0;
        }
        let emitter_normal = safe_normalize_or(light.direction.xyz, vec3f(0.0, -1.0, 0.0));
        let emitter_cosine = dot(emitter_normal, -direction);
        if emitter_cosine <= 0.0 {
            return 0.0;
        }
        return distance_squared / (area * emitter_cosine);
    }
    return distance_squared;
}

/// The distance at which a ray meets a finite lamp's emitting surface, or a
/// negative value when it does not.
///
/// A sphere emits outward from its near side, or toward an origin inside it. A
/// rectangle emits from one face.
fn finite_light_distance(light: Light, origin: vec3f, direction: vec3f) -> f32 {
    let extent = u32(light.params3.z);
    if light.params.w <= 0.0 || all(light.color.rgb == vec3f(0.0)) {
        return -1.0;
    }
    if extent == 1u {
        let radius = light.position.w;
        if radius <= 0.0 {
            return -1.0;
        }
        let oc = origin - light.position.xyz;
        let b = dot(oc, direction);
        let c = dot(oc, oc) - radius * radius;
        let discriminant = b * b - c;
        if discriminant < 0.0 {
            return -1.0;
        }
        let root = sqrt(discriminant);
        var t = -b - root;
        if t <= PATH_T_MIN {
            t = -b + root;
        }
        return select(-1.0, t, t > PATH_T_MIN);
    }
    if extent == 2u {
        let area_u = light.params2.z;
        let area_v = light.params2.w;
        if area_u <= 0.0 || area_v <= 0.0 {
            return -1.0;
        }
        let emitter_normal = safe_normalize_or(light.direction.xyz, vec3f(0.0, -1.0, 0.0));
        let denominator = dot(direction, emitter_normal);
        if denominator >= 0.0 {
            return -1.0;
        }
        let t = dot(light.position.xyz - origin, emitter_normal) / denominator;
        if !(t > PATH_T_MIN) {
            return -1.0;
        }
        let basis = area_basis(light);
        let relative = origin + direction * t - light.position.xyz;
        let u = dot(relative, basis.tangent);
        let v = dot(relative, basis.bitangent);
        return select(-1.0, t, abs(u) <= 0.5 * area_u && abs(v) <= 0.5 * area_v);
    }
    return -1.0;
}

/// The vertex a gather ray leaves, with what the lamp weights read from it.
struct GatherVertex {
    point: vec3f,
    normal: vec3f,
    // The solid-angle density with which the vertex sampled the ray.
    ray_pdf: f32,
    has_transmission: bool,
}

/// The light a gather ray collects from every finite lamp it meets between two
/// distances from its vertex.
///
/// A lamp has no body: it blocks no shadow ray, so it stops no gather ray
/// either, and each lamp on the ray adds its own light. The next-event samples
/// at the vertex reach each of those lamps through the same surfaces, so one
/// lamp's weight does not depend on the others. A pane splits the ray into
/// spans at increasing distances from the same vertex, so each lamp falls in
/// one span and counts once.
fn forward_lamp_light(
    root: u32,
    vertex: GatherVertex,
    throughput: vec3f,
    origin: vec3f,
    direction: vec3f,
    span_start: f32,
    span_end: f32,
) -> vec3f {
    var sum = vec3f(0.0);
    for (var index = 0u; index < uniforms.light_count; index = index + 1u) {
        let light = lights[index];
        let distance = finite_light_distance(light, origin, direction);
        if !(distance >= span_start && distance < span_end) {
            continue;
        }
        var eval_fac = 0.0;
        if u32(light.params3.z) == 1u {
            let radius = light.position.w;
            eval_fac = 1.0 / (4.0 * PI * PI * radius * radius);
        } else {
            let area = light.params2.z * light.params2.w;
            eval_fac = 1.0 / (PI * area);
        }
        let attenuation = lamp_attenuation(light, vertex.point, direction);
        let emitted = light.color.rgb * (light.params.w * eval_fac * attenuation);
        let selection_pdf = light_tree_pdf(
            root,
            vertex.point,
            vertex.normal,
            vertex.has_transmission,
            u32(light.params3.x),
        );
        let emitter_pdf = emitter_pdf_solid(
            index,
            vertex.point,
            vertex.normal,
            origin + direction * distance,
            vertex.has_transmission,
        );
        let mis_weight = power_heuristic(vertex.ray_pdf, selection_pdf * emitter_pdf);
        sum = sum + clamp_contribution(throughput * emitted * mis_weight);
    }
    return sum;
}

/// A shadow ray's starting point and whether it ignores the surface it leaves.
struct ShadowStart {
    origin: vec3f,
    skip_self: bool,
}

/// The smooth-surface lift Cycles uses near the shadow terminator.
///
/// This is the parabolic and linear-envelope height in
/// `light/sample.h:shadow_ray_smooth_surface_offset`. The raw vertex normals
/// and positions define the same surface as Cycles; `geometric` is the
/// geometric normal oriented for the light and the incoming ray.
fn shadow_smooth_surface_offset(
    triangle: Triangle,
    weights: vec3f,
    geometric: vec3f,
) -> vec3f {
    let v0 = triangle.p0.xyz;
    let v1 = triangle.p1.xyz;
    let v2 = triangle.p2.xyz;
    let n0 = triangle.n0.xyz;
    let n1 = triangle.n1.xyz;
    let n2 = triangle.n2.xyz;
    let u = weights.x;
    let v = weights.y;
    let w = weights.z;
    let p = v0 * u + v1 * v + v2 * w;
    let n = n0 * u + n1 * v + n2 * w;
    let a = dot(n2 - n0, v0 - v2);
    let b = dot(n2 - n1, v1 - v2);
    let c = dot(n1 - n0, v1 - v0);
    var h = a * u * (u - 1.0) + (a + b + c) * u * v + b * v * (v - 1.0);
    if dot(n, geometric) > 0.0 {
        let h0_edge = max(max(dot(v1 - v0, n0), dot(v2 - v0, n0)), 0.0);
        let h1_edge = max(max(dot(v0 - v1, n1), dot(v2 - v1, n1)), 0.0);
        let h2_edge = max(max(dot(v0 - v2, n2), dot(v1 - v2, n2)), 0.0);
        let h0 = max(dot(v0 - p, n0) + h0_edge, 0.0);
        let h1 = max(dot(v1 - p, n1) + h1_edge, 0.0);
        let h2 = max(dot(v2 - p, n2) + h2_edge, 0.0);
        h = max(min(min(h0, h1), h2), h * 0.5);
    } else {
        let h0_edge = max(max(dot(v0 - v1, n0), dot(v0 - v2, n0)), 0.0);
        let h1_edge = max(max(dot(v1 - v0, n1), dot(v1 - v2, n1)), 0.0);
        let h2_edge = max(max(dot(v2 - v0, n2), dot(v2 - v1, n2)), 0.0);
        let h0 = max(dot(p - v0, n0) + h0_edge, 0.0);
        let h1 = max(dot(p - v1, n1) + h1_edge, 0.0);
        let h2 = max(dot(p - v2, n2) + h2_edge, 0.0);
        h = min(-min(min(h0, h1), h2), h * 0.5);
    }
    return n * h;
}

/// The starting point of a shadow ray and its self-skip flag, as Cycles
/// computes them in `light/sample.h:shadow_ray_offset`.
fn shadow_ray_start(
    point: vec3f,
    triangle: Triangle,
    weights: vec3f,
    normal: vec3f,
    geometric: vec3f,
    light: Light,
    emitter: vec3f,
) -> ShadowStart {
    let toward_light = select(
        normalize(emitter - point),
        light.direction.xyz,
        u32(light.params.x) == 2u,
    );
    let nl = dot(normal, toward_light);
    let flip_geometric = nl < 0.0;
    let nl_abs = abs(nl);
    let ng = select(geometric, -geometric, flip_geometric);
    let ngl = dot(ng, toward_light);
    let cutoff = 0.1;
    var offset_amount = clamp(1.0 - ngl / cutoff, 0.0, 1.0);
    if nl_abs < cutoff {
        offset_amount = clamp(2.0 - (ngl + nl_abs) / cutoff, 0.0, 1.0);
    }
    var start = ShadowStart(point, true);
    if offset_amount > 0.0 {
        start.origin = point
            + shadow_smooth_surface_offset(triangle, weights, ng) * offset_amount;
        start.skip_self = ngl > 0.0;
    }
    return start;
}

/// Whether a ray leaving a surface point meets its own source triangle, as in
/// Cycles `ray_triangle_intersect_self`. The test uses the triangle's edge
/// half-spaces and ignores the hit distance.
fn ray_triangle_intersect_self(
    origin: vec3f,
    direction: vec3f,
    triangle: Triangle,
) -> bool {
    let v0 = triangle.p0.xyz - origin;
    let v1 = triangle.p1.xyz - origin;
    let v2 = triangle.p2.xyz - origin;
    let e0 = v2 - v0;
    let e1 = v0 - v1;
    let e2 = v1 - v2;
    let u = dot(cross(v2 + v0, e0), direction);
    let v = dot(cross(v0 + v1, e1), direction);
    let w = dot(cross(v1 + v2, e2), direction);
    let eps = 1.1920929e-7 * abs(u + v + w);
    return min(u, min(v, w)) >= eps || max(u, max(v, w)) <= -eps;
}

/// The Cycles integer-bit offset along a geometric normal, from `ray_offset`.
///
/// Each coordinate moves a few hundred float steps in the normal's direction;
/// small coordinates use a tiny linear offset instead so the result stays
/// representable near zero.
fn ray_offset(point: vec3f, geometric: vec3f) -> vec3f {
    let int_scale = 256.0;
    let float_scale = 1.0 / 65536.0;
    let origin_limit = 1.0 / 32.0;
    let of_x = i32(int_scale * geometric.x);
    let of_y = i32(int_scale * geometric.y);
    let of_z = i32(int_scale * geometric.z);
    let shifted_x = bitcast<f32>(
        bitcast<i32>(point.x) + select(of_x, -of_x, point.x < 0.0),
    );
    let shifted_y = bitcast<f32>(
        bitcast<i32>(point.y) + select(of_y, -of_y, point.y < 0.0),
    );
    let shifted_z = bitcast<f32>(
        bitcast<i32>(point.z) + select(of_z, -of_z, point.z < 0.0),
    );
    return vec3f(
        select(shifted_x, point.x + float_scale * geometric.x, abs(point.x) < origin_limit),
        select(shifted_y, point.y + float_scale * geometric.y, abs(point.y) < origin_limit),
        select(shifted_z, point.z + float_scale * geometric.z, abs(point.z) < origin_limit),
    );
}

/// The start of a gather ray leaving a surface, following Cycles
/// `integrate_surface_ray_offset`.
fn path_ray_origin(
    point: vec3f,
    direction: vec3f,
    geometric: vec3f,
    triangle: Triangle,
) -> vec3f {
    if ray_triangle_intersect_self(point, direction, triangle) {
        return point;
    }
    return ray_offset(point, geometric);
}

/// The final origin of a shadow ray leaving a surface.
///
/// Cycles applies `integrate_surface_ray_offset` after the smooth-surface
/// lift and after the direction and length are set from the lifted point. Only
/// a ray that skips its source triangle gets the offset.
fn shadow_ray_origin(
    start: ShadowStart,
    direction: vec3f,
    geometric: vec3f,
    triangle: Triangle,
) -> vec3f {
    if start.skip_self {
        return path_ray_origin(start.origin, direction, geometric, triangle);
    }
    return start.origin;
}

/// The share of a straight ray's light that one surface passes on, by channel.
///
/// Alpha passes its complement. A smooth thin wall also passes the transparent
/// weight of its own closure, evaluated as the path evaluates it, so a shadow
/// ray and a gather ray carry the same light through one pane.
fn surface_transparency(
    triangle: Triangle,
    hit: Hit,
    geometry: HitGeometry,
    direction: vec3f,
) -> vec3f {
    let material = materials[triangle.info.x];
    let alpha = material_alpha_point(material, geometry.uv);
    var transparency = vec3f(1.0 - alpha);
    // #if THIN_WALL
    if alpha > 0.0 && material.general.w > 0.5 {
        let closure = surface_general_closure(
            material,
            material_principled(material, geometry.uv, zero_derivatives()),
            triangle,
            hit,
            geometry.normal,
            geometry.face_normal,
            direction,
            uniforms.specular_transport != 0u,
            0.0,
            false,
        );
        transparency = transparency + alpha * closure.transparent;
    }
    // #endif
    return transparency;
}

/// The share of a light that reaches a point through transparent surfaces.
///
/// The ray marches through transparent hits, multiplying the transmission by
/// each surface's own transparency, and stops at the first opaque hit. This is
/// the shadow rule, not the indirect cap: up to `TRANSPARENT_HIT_LIMIT`
/// transparent hits are crossed, and the 17th transparent hit blocks the light
/// and is counted. This bounds the loop on a deep stack, where the remaining
/// transmission is tiny. `reaim` turns the ray back toward the emitter after each transparent
/// hit, as a point or spot light needs; a sun keeps its direction. A shadow
/// rule segment skips the excluded triangle and ignores hits at exactly zero
/// distance; after a crossing it skips the surface it crossed. The hardware
/// path checks the recomputed hit distance and takes the software walk when it
/// is not positive, so a rounded query hit at the origin is ignored too.
fn march_transmission(
    origin_in: vec3f,
    direction_in: vec3f,
    t_max_in: f32,
    emitter: vec3f,
    reaim: bool,
    shadow_rule: bool,
    excluded_in: u32,
) -> vec3f {
    var origin = origin_in;
    var direction = direction_in;
    var t_max = t_max_in;
    var excluded_triangle = excluded_in;
    var transmission = vec3f(1.0);
    var transparent_hits = 0u;
    loop {
        var hit: Hit;
        if shadow_rule {
            hit = trace_shadow(origin, direction, t_max, SHADOW_CULL, excluded_triangle);
        } else {
            hit = trace(origin, direction, t_max, SHADOW_CULL);
        }
        if hit.hit == 0u {
            return transmission;
        }
        let triangle = triangles[hit.triangle];
        let geometry = hit_geometry(triangle, hit);
        let transparency = surface_transparency(triangle, hit, geometry, direction);
        transmission = transmission * transparency;
        if all(transmission <= vec3f(TRANSMISSION_EPSILON)) {
            return vec3f(0.0);
        }
        if transparent_hits >= TRANSPARENT_HIT_LIMIT {
            atomicAdd(&rays.capped, 1u);
            return vec3f(0.0);
        }
        transparent_hits = transparent_hits + 1u;
        excluded_triangle = hit.triangle;
        origin = geometry.point + direction * 1e-4;
        if reaim {
            let delta = emitter - origin;
            let distance = length(delta);
            if distance <= 1e-4 {
                // The emitter stands at the surface just crossed.
                return transmission;
            }
            direction = delta / distance;
            t_max = distance - 1e-4;
        }
    }
    // The loop only leaves by returning; the value keeps the type checker
    // satisfied.
    return vec3f(0.0);
}

/// The share of a light that reaches a point through transparent surfaces.
///
/// The ray lifts near a smooth-normal shadow terminator, sets its direction
/// and length from the lifted point, then applies the gather-ray origin offset
/// when it skips the source triangle. The source triangle is skipped when the
/// light lies in front of the geometric face (`ray.self.prim`). Other
/// triangles on the same mesh still cast shadows. A lamp's own body is not
/// geometry, so no lamp shadows another.
fn shadow_transmission(
    point: vec3f,
    triangle: Triangle,
    weights: vec3f,
    normal: vec3f,
    geometric: vec3f,
    source_triangle: u32,
    index: u32,
    emitter: vec3f,
) -> vec3f {
    let light = lights[index];
    let start = shadow_ray_start(point, triangle, weights, normal, geometric, light, emitter);
    let excluded_triangle = select(NO_TRIANGLE, source_triangle, start.skip_self);
    let is_distant = u32(light.params.x) == 2u;
    var direction = light.direction.xyz;
    var t_max = 1e30;
    if !is_distant {
        let delta = emitter - start.origin;
        let distance = length(delta);
        if !(distance > 0.0) {
            return vec3f(1.0);
        }
        direction = delta / distance;
        t_max = distance;
    }
    let origin = shadow_ray_origin(start, direction, geometric, triangle);
    // #if TRANSPARENT_SHADOWS
    return march_transmission(
        origin,
        direction,
        t_max,
        emitter,
        !is_distant,
        true,
        excluded_triangle,
    );
    // #else
    let hit = trace_shadow(origin, direction, t_max, SHADOW_CULL, excluded_triangle);
    return select(vec3f(0.0), vec3f(1.0), hit.hit == 0u);
    // #endif
}

/// The share of a direction light that reaches a point.
///
/// A direction light uses the radiance pass's shadow rule: the ray starts one
/// part of the scene's diagonal along the normal, passes each transparent
/// surface with that surface's transparency, and an opaque surface stops it.
/// The first segment also honors the reference tool's minimum: half of that
/// offset along the ray. The shared intersection starts at `T_MIN`, so the
/// origin moves to the tool's minimum and the far end shortens by the same
/// distance.
fn direction_transmission(
    point: vec3f,
    normal: vec3f,
    unit: vec3f,
    distance: f32,
    emitter: vec3f,
    sun: bool,
) -> vec3f {
    let offset = uniforms.direction_offset;
    let shift = max(offset * 0.5 - T_MIN, 0.0);
    let origin = point + normal * offset + unit * shift;
    let t_max = select(distance - offset, 1e30, sun) - shift;
    if !(t_max > T_MIN) {
        // A light closer than the offsets is not stopped by its own surface.
        return vec3f(1.0);
    }
    return march_transmission(origin, unit, t_max, emitter, !sun, false, NO_TRIANGLE);
}

/// The indirect clamp: scale the whole colour when its summed magnitude passes
/// the limit, so the hue stays. The value is one contribution to the incident
/// light over pi, without the receiving surface's colour.
fn clamp_contribution(value: vec3f) -> vec3f {
    if uniforms.clamp <= 0.0 {
        return value;
    }
    let magnitude = abs(value.x) + abs(value.y) + abs(value.z);
    if magnitude > uniforms.clamp {
        return value * (uniforms.clamp / magnitude);
    }
    return value;
}

/// A surface's emission met by a gather ray, under the clamp of its leg.
///
/// The first leg leaves the texel itself, so the emission it meets is light
/// that the texel sees directly and the indirect clamp leaves it whole.
fn clamp_emission(emitted: vec3f, bounce: u32) -> vec3f {
    if bounce == 0u {
        return emitted;
    }
    return clamp_contribution(emitted);
}

/// Fold one texture coordinate into the unit interval by its wrap mode.
fn wrap_coordinate(value: f32, mode: u32) -> f32 {
    if mode == WRAP_REPEAT {
        return value - floor(value);
    }
    if mode == WRAP_MIRROR {
        let folded = value - 2.0 * floor(value * 0.5);
        return select(folded, 2.0 - folded, folded > 1.0);
    }
    return clamp(value, 0.0, 1.0);
}

/// Apply a texture transform to a material coordinate.
fn texture_uv(uv: vec2f, transform: vec4f, scale: vec4f) -> vec2f {
    let scaled = vec2f(uv.x * scale.x, uv.y * scale.y);
    return vec2f(
        transform.z * scaled.x - transform.w * scaled.y + transform.x,
        transform.w * scaled.x + transform.z * scaled.y + transform.y,
    );
}

/// The texel a filter_mode tap reads after the wrap mode acts on it.
fn wrap_tap(index: f32, side: i32, mode: u32) -> i32 {
    if side <= 1 {
        return 0;
    }
    let coordinate = (index + 0.5) / f32(side);
    let wrapped = wrap_coordinate(coordinate, mode);
    return clamp(i32(floor(wrapped * f32(side))), 0, side - 1);
}

/// The dimensions of one texture bucket for the base or metallic role.
fn bucket_dimensions(role: u32, bucket: u32) -> vec2<u32> {
    // #if BUCKET_0
    if bucket == 0u { return select(textureDimensions(metallic_bucket_0), textureDimensions(base_bucket_0), role == 0u); }
    // #endif
    // #if BUCKET_1
    if bucket == 1u { return select(textureDimensions(metallic_bucket_1), textureDimensions(base_bucket_1), role == 0u); }
    // #endif
    // #if BUCKET_2
    if bucket == 2u { return select(textureDimensions(metallic_bucket_2), textureDimensions(base_bucket_2), role == 0u); }
    // #endif
    // #if BUCKET_3
    if bucket == 3u { return select(textureDimensions(metallic_bucket_3), textureDimensions(base_bucket_3), role == 0u); }
    // #endif
    // #if BUCKET_4
    if bucket == 4u { return select(textureDimensions(metallic_bucket_4), textureDimensions(base_bucket_4), role == 0u); }
    // #endif
    // #if BUCKET_5
    if bucket == 5u { return select(textureDimensions(metallic_bucket_5), textureDimensions(base_bucket_5), role == 0u); }
    // #endif
    // #if BUCKET_6
    if bucket == 6u { return select(textureDimensions(metallic_bucket_6), textureDimensions(base_bucket_6), role == 0u); }
    // #endif
    // #if BUCKET_7
    if bucket == 7u { return select(textureDimensions(metallic_bucket_7), textureDimensions(base_bucket_7), role == 0u); }
    // #endif
    return vec2<u32>(1u);
}

/// One texel load from the base or metallic bucket texture.
fn load_bucket_texel(
    role: u32,
    bucket: u32,
    coordinate: vec2<i32>,
    layer: i32,
    level: i32,
) -> vec4f {
    // #if BUCKET_0
    if bucket == 0u {
        if role == 0u { return textureLoad(base_bucket_0, coordinate, layer, level); }
        return textureLoad(metallic_bucket_0, coordinate, layer, level);
    }
    // #endif
    // #if BUCKET_1
    if bucket == 1u {
        if role == 0u { return textureLoad(base_bucket_1, coordinate, layer, level); }
        return textureLoad(metallic_bucket_1, coordinate, layer, level);
    }
    // #endif
    // #if BUCKET_2
    if bucket == 2u {
        if role == 0u { return textureLoad(base_bucket_2, coordinate, layer, level); }
        return textureLoad(metallic_bucket_2, coordinate, layer, level);
    }
    // #endif
    // #if BUCKET_3
    if bucket == 3u {
        if role == 0u { return textureLoad(base_bucket_3, coordinate, layer, level); }
        return textureLoad(metallic_bucket_3, coordinate, layer, level);
    }
    // #endif
    // #if BUCKET_4
    if bucket == 4u {
        if role == 0u { return textureLoad(base_bucket_4, coordinate, layer, level); }
        return textureLoad(metallic_bucket_4, coordinate, layer, level);
    }
    // #endif
    // #if BUCKET_5
    if bucket == 5u {
        if role == 0u { return textureLoad(base_bucket_5, coordinate, layer, level); }
        return textureLoad(metallic_bucket_5, coordinate, layer, level);
    }
    // #endif
    // #if BUCKET_6
    if bucket == 6u {
        if role == 0u { return textureLoad(base_bucket_6, coordinate, layer, level); }
        return textureLoad(metallic_bucket_6, coordinate, layer, level);
    }
    // #endif
    // #if BUCKET_7
    if bucket == 7u {
        if role == 0u { return textureLoad(base_bucket_7, coordinate, layer, level); }
        return textureLoad(metallic_bucket_7, coordinate, layer, level);
    }
    // #endif
    return vec4f(1.0);
}

/// The four bilinear corner texels of one rectangle inside a bucket texture.
struct TexelQuad {
    low_a: vec4f,
    low_b: vec4f,
    high_a: vec4f,
    high_b: vec4f,
}

/// Load the four bilinear corner texels from the base or metallic bucket texture.
fn load_bucket_quad(
    role: u32,
    bucket: u32,
    low_a: vec2<i32>,
    low_b: vec2<i32>,
    high_a: vec2<i32>,
    high_b: vec2<i32>,
    layer: i32,
    level: i32,
) -> TexelQuad {
    return TexelQuad(
        load_bucket_texel(role, bucket, low_a, layer, level),
        load_bucket_texel(role, bucket, low_b, layer, level),
        load_bucket_texel(role, bucket, high_a, layer, level),
        load_bucket_texel(role, bucket, high_b, layer, level),
    );
}

/// The sRGB transfer function, encoded value to linear light.
fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        return value / 12.92;
    }
    return pow((value + 0.055) / 1.055, 2.4);
}

/// The UV derivatives carried by a surface, in the same form as the core
/// differential module.
struct UvDerivatives {
    // d u / d x and d u / d y.
    du: vec2f,
    // d v / d x and d v / d y.
    dv: vec2f,
}

fn zero_derivatives() -> UvDerivatives {
    return UvDerivatives(vec2f(0.0), vec2f(0.0));
}

// #if MIP_FILTERING
/// Apply a texture transform's linear part to UV derivatives.
fn transform_derivatives(transform: vec4f, scale: vec4f, derivatives: UvDerivatives) -> UvDerivatives {
    let cosine = transform.z;
    let sine = transform.w;
    let m00 = cosine * scale.x;
    let m01 = -sine * scale.y;
    let m10 = sine * scale.x;
    let m11 = cosine * scale.y;
    return UvDerivatives(
        vec2f(
            m00 * derivatives.du.x + m01 * derivatives.dv.x,
            m00 * derivatives.du.y + m01 * derivatives.dv.y,
        ),
        vec2f(
            m10 * derivatives.du.x + m11 * derivatives.dv.x,
            m10 * derivatives.du.y + m11 * derivatives.dv.y,
        ),
    );
}
// #endif

/// The last mip level index of an image.
fn image_max_level(width: u32, height: u32) -> u32 {
    var value = max(width, height) - 1u;
    var levels = 0u;
    while value > 0u {
        levels = levels + 1u;
        value = value >> 1u;
    }
    return levels;
}

/// The isotropic trilinear mip level for UV derivatives.
fn isotropic_flevel(du: vec2f, dv: vec2f, width: f32, height: f32, mip_bias: f32) -> f32 {
    let dudxy_sq = dot(du, du) * width * width;
    let dvdxy_sq = dot(dv, dv) * height * height;
    let max_sq = max(dudxy_sq, dvdxy_sq);
    if max_sq <= 0.0 {
        return -1.0e30 + mip_bias;
    }
    return 0.5 * log2(max_sq) + mip_bias;
}

// #if FILTER_ANISOTROPIC
/// The Cycles tiled-image mip level, with the hard sixteen-to-one clamp.
fn cycles_anisotropic_flevel(
    du: vec2f,
    dv: vec2f,
    width: f32,
    height: f32,
    mip_bias: f32,
) -> f32 {
    let dudxy_sq = dot(du, du) * width * width;
    let dvdxy_sq = dot(dv, dv) * height * height;
    let max_sq = max(dudxy_sq, dvdxy_sq);
    let min_sq = min(dudxy_sq, dvdxy_sq);
    let inv_aniso_ratio_sq = 1.0 / (ANISOTROPIC_RATIO * ANISOTROPIC_RATIO);
    let clamped = max(min_sq, max_sq * inv_aniso_ratio_sq);
    if clamped <= 0.0 {
        return -1.0e30 + mip_bias;
    }
    return 0.5 * log2(clamped) + mip_bias;
}
// #endif

/// One bilinear sample of one mip level of an image inside a bucket layer.
fn sample_layer_level(
    role: u32,
    bucket: u32,
    dimensions: vec2<u32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    level: u32,
) -> vec4f {
    let base_width = max(i32(round(rect.z * f32(dimensions.x))), 1);
    let base_height = max(i32(round(rect.w * f32(dimensions.y))), 1);
    let origin = vec2<i32>(
        i32(round(rect.x * f32(dimensions.x))),
        i32(round(rect.y * f32(dimensions.y))),
    );
    let scale = 1u << level;
    let width = max(1u, (u32(base_width) + scale - 1u) >> level);
    let height = max(1u, (u32(base_height) + scale - 1u) >> level);
    let x = uv.x * f32(width) - 0.5;
    let y = uv.y * f32(height) - 0.5;
    let base_x = floor(x);
    let base_y = floor(y);
    let fraction_x = x - base_x;
    let fraction_y = y - base_y;
    let x0 = wrap_tap(base_x, i32(width), packed_wrap & 0xFFu);
    let x1 = wrap_tap(base_x + 1.0, i32(width), packed_wrap & 0xFFu);
    let y0 = wrap_tap(base_y, i32(height), (packed_wrap >> 8u) & 0xFFu);
    let y1 = wrap_tap(base_y + 1.0, i32(height), (packed_wrap >> 8u) & 0xFFu);
    let quad = load_bucket_quad(
        role,
        bucket,
        origin + vec2<i32>(x0, y0),
        origin + vec2<i32>(x1, y0),
        origin + vec2<i32>(x0, y1),
        origin + vec2<i32>(x1, y1),
        layer,
        i32(level),
    );
    let low = mix(quad.low_a, quad.low_b, fraction_x);
    let high = mix(quad.high_a, quad.high_b, fraction_x);
    return mix(low, high, fraction_y);
}

// #if FILTER_NEAREST
/// One point sample of the stored level-zero image inside a bucket layer.
fn sample_nearest_layer(
    role: u32,
    bucket: u32,
    dimensions: vec2<u32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
) -> vec4f {
    let width = max(i32(round(rect.z * f32(dimensions.x))), 1);
    let height = max(i32(round(rect.w * f32(dimensions.y))), 1);
    let origin = vec2<i32>(
        i32(round(rect.x * f32(dimensions.x))),
        i32(round(rect.y * f32(dimensions.y))),
    );
    let x = uv.x * f32(width);
    let y = uv.y * f32(height);
    let ix = wrap_tap(floor(x), width, packed_wrap & 0xFFu);
    let iy = wrap_tap(floor(y), height, (packed_wrap >> 8u) & 0xFFu);
    return load_bucket_texel(role, bucket, origin + vec2<i32>(ix, iy), layer, 0);
}
// #endif

/// Sample a mip chain trilinearly at one continuous level.
fn sample_trilinear_levels(
    role: u32,
    bucket: u32,
    dimensions: vec2<u32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    flevel: f32,
    max_level: u32,
) -> vec4f {
    let level = clamp(flevel, 0.0, f32(max_level));
    let low = min(u32(floor(level)), max_level);
    let high = min(low + 1u, max_level);
    let weight = level - f32(low);
    let second = high != low && weight > 0.0;
    let iterations = select(1u, 2u, second);
    var low_sample = vec4f(0.0);
    var high_sample = vec4f(0.0);
    for (var step = 0u; step < iterations; step = step + 1u) {
        let current = select(high, low, step == 0u);
        let sample = sample_layer_level(role, bucket, dimensions, uv, packed_wrap, rect, layer, current);
        if step == 0u {
            low_sample = sample;
        } else {
            high_sample = sample;
        }
    }
    if !second {
        return low_sample;
    }
    return mix(low_sample, high_sample, weight);
}

// #if FILTER_TRILINEAR
/// Sample one image with trilinear mip filtering.
fn sample_trilinear_layer(
    role: u32,
    bucket: u32,
    dimensions: vec2<u32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    derivatives: UvDerivatives,
) -> vec4f {
    let width = max(i32(round(rect.z * f32(dimensions.x))), 1);
    let height = max(i32(round(rect.w * f32(dimensions.y))), 1);
    let max_level = image_max_level(u32(width), u32(height));
    let flevel = isotropic_flevel(
        derivatives.du,
        derivatives.dv,
        f32(width),
        f32(height),
        0.0,
    );
    return sample_trilinear_levels(
        role,
        bucket,
        dimensions,
        uv,
        packed_wrap,
        rect,
        layer,
        clamp(flevel, 0.0, f32(max_level)),
        max_level,
    );
}
// #endif

// #if FILTER_ANISOTROPIC
/// Sample one image with anisotropic filtering along the major UV axis.
fn sample_anisotropic_layer(
    role: u32,
    bucket: u32,
    dimensions: vec2<u32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    derivatives: UvDerivatives,
) -> vec4f {
    let base_width = max(i32(round(rect.z * f32(dimensions.x))), 1);
    let base_height = max(i32(round(rect.w * f32(dimensions.y))), 1);
    let width = f32(base_width);
    let height = f32(base_height);
    let max_level = image_max_level(u32(base_width), u32(base_height));
    let dudxy_sq = dot(derivatives.du, derivatives.du) * width * width;
    let dvdxy_sq = dot(derivatives.dv, derivatives.dv) * height * height;
    let major_is_u = dudxy_sq >= dvdxy_sq;
    let major_sq = max(dudxy_sq, dvdxy_sq);
    let minor_sq = min(dudxy_sq, dvdxy_sq);
    var ratio = 1.0;
    if major_sq > 0.0 {
        ratio = clamp(sqrt(major_sq) / max(sqrt(minor_sq), 1.0e-20), 1.0, ANISOTROPIC_RATIO);
    }
    let taps = clamp(i32(ceil(ratio)), 1, 16);
    let extent = select(length(derivatives.dv), length(derivatives.du), major_is_u);
    let flevel = clamp(
        cycles_anisotropic_flevel(
            derivatives.du,
            derivatives.dv,
            width,
            height,
            0.0,
        ),
        0.0,
        f32(max_level),
    );
    var total = vec4f(0.0);
    for (var tap = 0; tap < taps; tap = tap + 1) {
        let offset = (f32(tap) + 0.5) / f32(taps) - 0.5;
        var shifted = uv;
        if major_is_u {
            shifted.x = shifted.x + offset * extent;
        } else {
            shifted.y = shifted.y + offset * extent;
        }
        total = total + sample_trilinear_levels(
            role,
            bucket,
            dimensions,
            shifted,
            packed_wrap,
            rect,
            layer,
            flevel,
            max_level,
        );
    }
    return total / f32(taps);
}
// #endif

/// Sample one bucket array with a slot's resolved filter_mode mode.
fn sample_filtered_layer(
    role: u32,
    bucket: u32,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    filter_mode: u32,
    derivatives: UvDerivatives,
) -> vec4f {
    let dimensions = bucket_dimensions(role, bucket);
    // #if FILTER_LEVEL0
    if filter_mode == FILTER_LEVEL0 {
        return sample_layer_level(role, bucket, dimensions, uv, packed_wrap, rect, layer, 0u);
    }
    // #endif
    // #if FILTER_NEAREST
    if filter_mode == FILTER_NEAREST {
        return sample_nearest_layer(role, bucket, dimensions, uv, packed_wrap, rect, layer);
    }
    // #endif
    // #if FILTER_TRILINEAR
    if filter_mode == FILTER_TRILINEAR {
        return sample_trilinear_layer(role, bucket, dimensions, uv, packed_wrap, rect, layer, derivatives);
    }
    // #endif
    // #if FILTER_ANISOTROPIC
    return sample_anisotropic_layer(role, bucket, dimensions, uv, packed_wrap, rect, layer, derivatives);
    // #else
    return vec4f(0.0);
    // #endif
}

/// Sample one texture bucket for the base or metallic role; base colour decodes once.
fn sample_role_filtered(
    role: u32,
    bucket: u32,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    filter_mode: u32,
    derivatives: UvDerivatives,
) -> vec4f {
    let sample = sample_filtered_layer(
        role,
        bucket,
        uv,
        packed_wrap,
        rect,
        layer,
        filter_mode,
        derivatives,
    );
    if role == 0u {
        return vec4f(
            srgb_to_linear(sample.r),
            srgb_to_linear(sample.g),
            srgb_to_linear(sample.b),
            sample.a,
        );
    }
    return sample;
}

// ---- General Principled lobe functions ----
struct GSheenLtc {
    transform_a: f32,
    transform_b: f32,
    albedo: f32,
    normal: vec3f,
    tangent: vec3f,
    bitangent: vec3f,
    valid: bool,
};
// #if SHEEN
fn sheen_eval_local_g(a: f32, b: f32, local: vec3f) -> f32 {
    let proj = a * local.x + b * local.z;
    let len_sq = proj * proj + (a * local.y) * (a * local.y) + local.z * local.z;
    if len_sq <= 0.0 {
        return 0.0;
    }
    let ratio = a / len_sq;
    return (1.0 / PI) * max(local.z, 0.0) * ratio * ratio;
}
// #endif
// #if SHEEN
fn gsheen_setup(normal: vec3f, view: vec3f, roughness: f32) -> GSheenLtc {
    let rough = clamp(roughness, 1.0e-3, 1.0);
    let basis = gmake_orthonormals_tangent(normal, view);
    let cos_ni = dot(normal, view);
    let table = sheen_ltc(cos_ni, rough);
    let valid = abs(table.x) >= 1.0e-5 && table.z >= 1.0e-5;
    return GSheenLtc(table.x, table.y, table.z, normal, basis[0], basis[1], valid);
}
// #endif
struct GOrenParam { roughness: f32, a: f32, b: f32, multiscatter: vec3f }
fn oren_g_g(cos_theta: f32) -> f32 {
    if cos_theta < 1.0e-6 {
        return (0.5 * PI - 2.0 / 3.0) - cos_theta;
    }
    let sin_theta = gsafe_sqrt(1.0 - cos_theta * cos_theta);
    let theta = acos(clamp(cos_theta, -1.0, 1.0));
    return sin_theta * (theta - 2.0 / 3.0 - sin_theta * cos_theta)
        + (2.0 / 3.0) * (sin_theta / cos_theta) * (1.0 - sin_theta * sin_theta * sin_theta);
}
fn goren_param(color: vec3f, nv: f32, roughness: f32) -> GOrenParam {
    let sigma = gsaturate(roughness);
    let a = 1.0 / (PI + sigma * (0.5 * PI - 2.0 / 3.0));
    let b = sigma * a;
    let albedo = clamp(color, vec3f(0.0), vec3f(1.0));
    let eavg = a * PI + ((2.0 * PI - 5.6) / 3.0) * b;
    let e_v = a * PI + b * oren_g_g(max(nv, 0.0));
    var multiscatter = vec3f(0.0);
    for (var c = 0u; c < 3u; c = c + 1u) {
        let denominator = 1.0 - albedo[c] * (1.0 - eavg);
        let e_ms = (1.0 / PI) * albedo[c] * (eavg / (1.0 - eavg)) / denominator;
        multiscatter[c] = e_ms * (1.0 - e_v);
    }
    return GOrenParam(roughness, a, b, multiscatter);
}
fn goren_intensity(param: GOrenParam, normal: vec3f, view: vec3f, light: vec3f) -> vec3f {
    let nl = max(dot(normal, light), 0.0);
    if param.b <= 0.0 {
        return vec3f(nl / PI);
    }
    let nv = max(dot(normal, view), 0.0);
    var t = dot(light, view) - nl * nv;
    if t > 0.0 {
        t = t / (max(nl, nv) + 1.1754944e-38);
    }
    let single = param.a + param.b * t;
    let e_l = param.a * PI + param.b * oren_g_g(nl);
    let multi = param.multiscatter * (1.0 - e_l);
    return nl * (vec3f(single) + multi);
}

struct GMicroBsdf {
    normal: vec3f,
    tangent: vec3f,
    has_tangent: bool,
    alpha_x: f32,
    alpha_y: f32,
    ior: f32,
    energy_scale: f32,
    glass: bool,
    fresnel_model: u32,
    film_thickness: f32,
    film_ior: f32,
    tint_reflect: vec3f,
    tint_trans: vec3f,
    f0: vec3f,
    f90: vec3f,
    b: vec3f,
};
fn micro_make(
    normal: vec3f, tangent: vec3f, has_tangent: bool, alpha_x: f32, alpha_y: f32,
    ior: f32, glass: bool, model: u32
) -> GMicroBsdf {
    return GMicroBsdf(
        normal, tangent, has_tangent, gsaturate(alpha_x), gsaturate(alpha_y), ior, 1.0,
        glass, model, 0.0, 0.0, vec3f(1.0), vec3f(0.0), vec3f(0.0), vec3f(1.0), vec3f(0.0),
    );
}
fn galpha_almost_specular(ax: f32, ay: f32) -> bool { return ax * ay <= 2.0e-10; }
fn micro_roughness_index(bsdf: GMicroBsdf) -> f32 {
    return sqrt(sqrt(max(bsdf.alpha_x * bsdf.alpha_y, 0.0)));
}
struct GMicroFresnel { coeff: GFresnelCoeff, has_cos_t: bool, cos_t: f32 }
fn micro_fresnel(bsdf: GMicroBsdf, cos_i: f32) -> GMicroFresnel {
    let flags = gfresnel_flags(true, bsdf.glass);
    if bsdf.fresnel_model == 0u {
        var coeff = flags;
        let f = gfresnel_dielectric_cos_t(cos_i, bsdf.ior);
        if f.x == 1.0 {
            coeff.transmittance = vec3f(0.0);
        }
        return GMicroFresnel(coeff, bsdf.glass && f.y > 0.5, f.z);
    }
    if bsdf.fresnel_model == 1u {
        let f = gfresnel_dielectric_cos_t(cos_i, bsdf.ior);
        var reflectance = vec3f(f.x);
        // #if THIN_FILM
        let film = GThinFilm(bsdf.film_thickness, bsdf.film_ior);
        if gthin_film_valid(film) {
            // A film changes how much light refracts, not where it goes.
            for (var c = 0u; c < 3u; c = c + 1u) {
                reflectance[c] = gthin_film_dielectric_channel(i32(c), 1.0, film, bsdf.ior, cos_i).value;
            }
        }
        // #endif
        return GMicroFresnel(gfresnel_split(flags, reflectance), bsdf.glass && f.y > 0.5, f.z);
    }
    if bsdf.fresnel_model == 2u {
        let film = GThinFilm(bsdf.film_thickness, bsdf.film_ior);
        let f = ggeneralized_schlick_rgb(cos_i, bsdf.ior, bsdf.f0, bsdf.f90, film);
        let tint = gfresnel_split(GFresnelCoeff(bsdf.tint_reflect, bsdf.tint_trans), f.value);
        return GMicroFresnel(gfresnel_multiply(flags, tint), bsdf.glass && f.has_cos_t, f.cos_t);
    }
    // #if THIN_FILM
    let film = GThinFilm(bsdf.film_thickness, bsdf.film_ior);
    var f = vec3f(0.0);
    if gthin_film_valid(film) {
        let nk = gconductor_nk_from_f0_f82(bsdf.f0, bsdf.b);
        for (var c = 0u; c < 3u; c = c + 1u) {
            f[c] = gthin_film_conductor_channel(i32(c), 1.0, film, nk.n[c], nk.k[c], nk.g[c], cos_i);
        }
    } else {
        f = gconductor_fresnel_f82(cos_i, bsdf.f0, bsdf.b);
    }
    // #else
    let f = gconductor_fresnel_f82(cos_i, bsdf.f0, bsdf.b);
    // #endif
    return GMicroFresnel(gfresnel_split(flags, f), false, 0.0);
}
/// The facet density at a half vector, and the Smith terms of the view and the
/// light.
struct GFacets { distribution: f32, lambda_i: f32, lambda_o: f32 }
fn ggx_facets(alpha2: f32, normal: vec3f, half: vec3f, cos_ni: f32, cos_no: f32) -> GFacets {
    return GFacets(
        ggx_distribution(normal, half, alpha2),
        ggx_lambda_g(alpha2, cos_ni),
        ggx_lambda_g(alpha2, cos_no),
    );
}
/// The same for two roughnesses, from directions in the lobe's own frame.
fn ggx_aniso_facets(ax: f32, ay: f32, half: vec3f, view: vec3f, light: vec3f) -> GFacets {
    return GFacets(
        ggx_aniso_dist_g(ax, ay, half),
        ggx_aniso_lambda_g(ax, ay, view),
        ggx_aniso_lambda_g(ax, ay, light),
    );
}
/// The Smith term of one direction, on either side of the surface: a refracted
/// ray leaves below it, and the squared cosine gives both sides one value.
fn ggx_lambda_g(alpha2: f32, cos_n: f32) -> f32 {
    let tan2 = max(1.0 / (cos_n * cos_n) - 1.0, 0.0);
    return 0.5 * (gsafe_sqrt(1.0 + alpha2 * tan2) - 1.0);
}
/// The Smith term of one direction for two roughnesses, on either side of the
/// surface.
fn ggx_aniso_lambda_g(ax: f32, ay: f32, view: vec3f) -> f32 {
    let sqr = ((ax * view.x) * (ax * view.x) + (ay * view.y) * (ay * view.y)) / (view.z * view.z);
    return 0.5 * (gsafe_sqrt(1.0 + sqr) - 1.0);
}
fn ggx_aniso_dist_g(ax: f32, ay: f32, local_h: vec3f) -> f32 {
    let h = vec3f(local_h.x / ax, local_h.y / ay, local_h.z);
    let len_sq = dot(h, h);
    return (1.0 / PI) / (ax * ay * len_sq * len_sq);
}
fn ggx_sample_vndf_g(wi: vec3f, ax: f32, ay: f32, rand: vec2f) -> vec3f {
    let wi_p = normalize(vec3f(ax * wi.x, ay * wi.y, wi.z));
    let lensq = wi_p.x * wi_p.x + wi_p.y * wi_p.y;
    var t1 = vec3f(1.0, 0.0, 0.0);
    var t2 = vec3f(0.0, 1.0, 0.0);
    if lensq > 1.0e-7 {
        t1 = vec3f(-wi_p.y, wi_p.x, 0.0) * (1.0 / sqrt(lensq));
        t2 = cross(wi_p, t1);
    }
    var t = gsample_uniform_disk(rand);
    let skew = 0.5 * (1.0 + wi_p.z);
    let root = gsafe_sqrt(1.0 - t.x * t.x);
    t.y = root + (t.y - root) * skew;
    let h_local = vec3f(t.x, t.y, gsafe_sqrt(1.0 - (t.x * t.x + t.y * t.y)));
    let h = t1 * h_local.x + t2 * h_local.y + wi_p * h_local.z;
    return normalize(vec3f(ax * h.x, ay * h.y, max(h.z, 0.0)));
}
struct GMicroEval { eval: vec3f, pdf: f32 }
fn micro_eval(bsdf: GMicroBsdf, wi: vec3f, wo: vec3f) -> GMicroEval {
    let n = bsdf.normal;
    let cos_ni = dot(n, wi);
    let cos_no = dot(n, wo);
    let is_trans = cos_no < 0.0;
    if cos_ni <= 0.0 || galpha_almost_specular(bsdf.alpha_x, bsdf.alpha_y) || (is_trans && !bsdf.glass) {
        return GMicroEval(vec3f(0.0), 0.0);
    }
    // A refraction whose IOR is effectively one continues straight through,
    // independent of the microfacets, so it is a delta with no finite density.
    if is_trans && abs(bsdf.ior - 1.0) < 1.0e-4 {
        return GMicroEval(vec3f(0.0), 0.0);
    }
    var h: vec3f;
    if is_trans {
        h = -(wo * bsdf.ior + wi);
    } else {
        h = wi + wo;
    }
    let hlen = length(h);
    let inv_len_h = gsafe_divide(1.0, hlen);
    h = h * inv_len_h;
    let cos_hi = dot(h, wi);
    let cos_ho = dot(h, wo);
    let cos_nh = dot(n, h);
    // A microfacet refracts light only from its front to its back, and only one
    // whose front looks out of the surface is seen. Snell's law gives a half
    // vector for any other pair too, but no sample ever takes it.
    if is_trans && (cos_hi * cos_ho >= 0.0 || cos_hi * cos_nh <= 0.0) {
        return GMicroEval(vec3f(0.0), 0.0);
    }
    let fres = micro_fresnel(bsdf, cos_hi);
    if gfresnel_is_zero(fres.coeff) {
        return GMicroEval(vec3f(0.0), 0.0);
    }
    var facets = ggx_facets(bsdf.alpha_x * bsdf.alpha_y, n, h, cos_ni, cos_no);
    // #if ANISOTROPY
    if bsdf.alpha_x != bsdf.alpha_y {
        let basis = gmake_orthonormals_tangent(n, select(gmake_orthonormals(n)[0], bsdf.tangent, bsdf.has_tangent));
        let local_h = vec3f(dot(basis[0], h), dot(basis[1], h), cos_nh);
        let local_i = vec3f(dot(basis[0], wi), dot(basis[1], wi), cos_ni);
        let local_o = vec3f(dot(basis[0], wo), dot(basis[1], wo), cos_no);
        facets = ggx_aniso_facets(bsdf.alpha_x, bsdf.alpha_y, local_h, local_i, local_o);
    }
    // #endif
    var common_factor: f32;
    if is_trans {
        let eta_factor = bsdf.ior * inv_len_h;
        common_factor = (facets.distribution / cos_ni) * (eta_factor * eta_factor * abs(cos_hi * cos_ho));
    } else {
        common_factor = facets.distribution / cos_ni * 0.25;
    }
    let pdf_reflect = gsafe_divide(average3(fres.coeff.reflectance), average3(gfresnel_sum(fres.coeff)));
    let lobe_pdf = select(pdf_reflect, 1.0 - pdf_reflect, is_trans);
    let pdf = gsafe_divide(common_factor * lobe_pdf, 1.0 + facets.lambda_i);
    let base = select(fres.coeff.reflectance, fres.coeff.transmittance, is_trans);
    let val = common_factor / (1.0 + facets.lambda_o + facets.lambda_i);
    return GMicroEval(base * val * bsdf.energy_scale, pdf);
}
struct GMicroSample {
    wo: vec3f,
    eval: vec3f,
    pdf: f32,
    eta: f32,
    transmitted: bool,
    singular: bool,
    valid: bool,
};
fn micro_sample(bsdf: GMicroBsdf, ng: vec3f, wi: vec3f, rand: vec3f) -> GMicroSample {
    let n = bsdf.normal;
    let cos_ni = dot(n, wi);
    if cos_ni <= 0.0 {
        return GMicroSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false);
    }
    let m_eta = bsdf.ior;
    let inv_eta = gsafe_divide(1.0, m_eta);
    let ax = bsdf.alpha_x;
    let ay = bsdf.alpha_y;
    var singular = galpha_almost_specular(ax, ay);
    var x_axis = vec3f(0.0);
    var y_axis = vec3f(0.0);
    var local_i = vec3f(0.0);
    var local_h = vec3f(0.0);
    var half = n;
    if !singular {
        // #if ANISOTROPY
        var basis: mat3x3f;
        if ax == ay {
            basis = gmake_orthonormals(n);
        } else {
            basis = gmake_orthonormals_tangent(n, select(gmake_orthonormals(n)[0], bsdf.tangent, bsdf.has_tangent));
        }
        // #else
        let basis = gmake_orthonormals(n);
        // #endif
        x_axis = basis[0];
        y_axis = basis[1];
        local_i = vec3f(dot(x_axis, wi), dot(y_axis, wi), cos_ni);
        local_h = ggx_sample_vndf_g(local_i, ax, ay, vec2f(rand.x, rand.y));
        half = x_axis * local_h.x + y_axis * local_h.y + n * local_h.z;
    }
    let cos_hi = dot(half, wi);
    let fres = micro_fresnel(bsdf, cos_hi);
    if gfresnel_is_zero(fres.coeff) {
        return GMicroSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false);
    }
    let pdf_reflect = gsafe_divide(average3(fres.coeff.reflectance), average3(gfresnel_sum(fres.coeff)));
    let do_refract = rand.z >= pdf_reflect;
    var wo: vec3f;
    if do_refract {
        let cos_ho = select(0.0, fres.cos_t, fres.has_cos_t);
        wo = half * (inv_eta * dot(half, wi) + cos_ho) - wi * inv_eta;
    } else {
        wo = half * (2.0 * cos_hi) - wi;
    }
    let cos_no = dot(n, wo);
    let cos_ngo = dot(ng, wo);
    if ((cos_ngo < 0.0) != do_refract) || ((cos_no < 0.0) != do_refract) {
        return GMicroSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false);
    }
    var eval = select(fres.coeff.reflectance, fres.coeff.transmittance, do_refract);
    var pdf = select(pdf_reflect, 1.0 - pdf_reflect, do_refract);
    if do_refract {
        singular = singular || abs(m_eta - 1.0) < 1.0e-4;
    }
    if singular {
        eval = eval * 1.0e6;
        pdf = pdf * 1.0e6;
    } else {
        var facets = ggx_facets(ax * ay, vec3f(0.0, 0.0, 1.0), local_h, cos_ni, cos_no);
        // #if ANISOTROPY
        if ax != ay {
            let local_o = vec3f(dot(x_axis, wo), dot(y_axis, wo), cos_no);
            facets = ggx_aniso_facets(ax, ay, local_h, local_i, local_o);
        }
        // #endif
        var common_factor: f32;
        if do_refract {
            let cos_ho = select(0.0, fres.cos_t, fres.has_cos_t);
            common_factor = (facets.distribution / cos_ni) * abs(cos_hi * cos_ho) / ((cos_ho + cos_hi * inv_eta) * (cos_ho + cos_hi * inv_eta));
        } else {
            common_factor = facets.distribution / cos_ni * 0.25;
        }
        pdf = pdf * gsafe_divide(common_factor, 1.0 + facets.lambda_i);
        eval = eval * (common_factor / (1.0 + facets.lambda_i + facets.lambda_o));
    }
    eval = eval * bsdf.energy_scale;
    return GMicroSample(wo, eval, pdf, select(1.0, m_eta, do_refract), do_refract, singular, true);
}
fn micro_estimate_coat(bsdf: GMicroBsdf, wi: vec3f) -> vec3f {
    let cos_ni = dot(bsdf.normal, wi);
    if bsdf.ior > 1.0 {
        let s = ggx_dielectric_interpolation(micro_roughness_index(bsdf), cos_ni, bsdf.ior);
        let f0 = f0_from_ior(bsdf.ior);
        return vec3f(f0 + (1.0 - f0) * s);
    }
    let f = gfresnel_dielectric_cos_t(cos_ni, bsdf.ior);
    return vec3f(f.x);
}

// #if GENERAL_METAL
fn micro_estimate_metal(bsdf: GMicroBsdf, wi: vec3f) -> vec3f {
    let cos_ni = dot(bsdf.normal, wi);
    // #if THIN_FILM
    if gthin_film_valid(GThinFilm(bsdf.film_thickness, bsdf.film_ior)) {
        return micro_fresnel(bsdf, cos_ni).coeff.reflectance;
    }
    // #endif
    let s = ggx_metal_interpolation(micro_roughness_index(bsdf), cos_ni);
    return bsdf.f0 + (vec3f(1.0) - bsdf.f0) * s;
}
// #endif

fn micro_estimate_film(
    bsdf: GMicroBsdf,
    wi: vec3f,
    eval_reflection: bool,
    eval_transmission: bool,
) -> vec3f {
    let cos_ni = dot(bsdf.normal, wi);
    let coeff = gfresnel_flags(eval_reflection, eval_transmission);
    // #if THIN_FILM
    if !gthin_film_valid(GThinFilm(bsdf.film_thickness, bsdf.film_ior)) {
    // #endif
        let s = ggx_dielectric_interpolation(micro_roughness_index(bsdf), cos_ni, bsdf.ior);
        let f = bsdf.f0 + (bsdf.f90 - bsdf.f0) * s;
        let fres = gfresnel_split(GFresnelCoeff(bsdf.tint_reflect, bsdf.tint_trans), f);
        return gfresnel_sum(gfresnel_multiply(coeff, fres));
    // #if THIN_FILM
    }
    let film = GThinFilm(bsdf.film_thickness, bsdf.film_ior);
    let f = ggeneralized_schlick_rgb(cos_ni, bsdf.ior, bsdf.f0, bsdf.f90, film);
    let tint = gfresnel_split(GFresnelCoeff(bsdf.tint_reflect, bsdf.tint_trans), f.value);
    let flags = gfresnel_flags(true, bsdf.glass);
    return gfresnel_sum(gfresnel_multiply(coeff, gfresnel_multiply(flags, tint)));
    // #endif
}

struct GPreserve { energy_scale: f32, darkening: vec3f, average: f32 }
fn micro_preserve_from_energy(energy: vec2f, fss: vec3f) -> GPreserve {
    let e = energy.x;
    let e_avg = energy.y;
    let missing = select(0.0, (1.0 - e) / e, e > 0.0);
    let energy_scale = 1.0 + missing;
    var darkening = vec3f(1.0);
    if !all(fss == vec3f(1.0)) {
        for (var c = 0u; c < 3u; c = c + 1u) {
            let fms = fss[c] * e_avg / (1.0 - fss[c] * (1.0 - e_avg));
            darkening[c] = (1.0 + fms * missing) / energy_scale;
        }
    }
    return GPreserve(energy_scale, darkening, average3(darkening));
}

fn micro_preserve_dielectric(bsdf: GMicroBsdf, view_cosine: f32, fss: vec3f) -> GPreserve {
    let rough = micro_roughness_index(bsdf);
    let energy = vec2f(
        ggx_directional_reflectance(rough, view_cosine),
        ggx_average_reflectance(rough),
    );
    return micro_preserve_from_energy(energy, fss);
}

fn micro_preserve_glass(bsdf: GMicroBsdf, view_cosine: f32, fss: vec3f) -> GPreserve {
    let rough = micro_roughness_index(bsdf);
    let energy = ggx_glass_energy(rough, view_cosine, bsdf.ior);
    return micro_preserve_from_energy(energy, fss);
}

/// A surface's sampled material inputs at a point.
struct MaterialSample {
    base: vec3f,
    metallic: f32,
    roughness: f32,
    base_alpha: f32,
}

/// The material's sampled base colour, metalness and roughness.
fn material_surface(
    material: Material,
    uv: vec2f,
    derivatives: UvDerivatives,
) -> MaterialSample {
    // #if TEXTURES
    let metas = array<vec4u, 2>(
        vec4u(material.texture.x, material.buckets.x, material.texture.z, material.filter_mode.x),
        vec4u(material.texture.y, material.buckets.y, material.texture.w, material.filter_mode.y),
    );
    let xforms = array<vec4f, 2>(material.base_transform, material.metallic_transform);
    let scales = array<vec4f, 2>(material.base_scale, material.metallic_scale);
    let rects = array<vec4f, 2>(material.base_rect, material.metallic_rect);
    let roles = array<u32, 2>(0u, 1u);
    var slots: array<vec4f, 2>;
    let slot_count = 2u;
    for (var slot = 0u; slot < slot_count; slot = slot + 1u) {
        let slot_meta = metas[slot];
        if slot_meta.x != NO_TEXTURE {
            // #if MIP_FILTERING
            let moved_derivatives = transform_derivatives(xforms[slot], scales[slot], derivatives);
            // #else
            let moved_derivatives = zero_derivatives();
            // #endif
            let coordinate = texture_uv(uv, xforms[slot], scales[slot]);
            slots[slot] = sample_role_filtered(
                roles[slot],
                slot_meta.y,
                coordinate,
                slot_meta.z,
                rects[slot],
                i32(slot_meta.x),
                slot_meta.w,
                moved_derivatives,
            );
        }
    }
    // #endif
    var base = material.base.rgb;
    var base_alpha = 1.0;
    // #if TEXTURES
    if material.texture.x != NO_TEXTURE {
        base = base * slots[0].rgb;
        base_alpha = slots[0].a;
    }
    // #endif
    var metallic = material.base.a;
    var roughness = material.params.x;
    // #if TEXTURES
    if material.texture.y != NO_TEXTURE {
        metallic = metallic * slots[1].b;
        roughness = roughness * slots[1].g;
    }
    // #endif
    return MaterialSample(base, clamp(metallic, 0.0, 1.0), roughness, base_alpha);
}

// ---- General Principled material sampling ----
struct PrincipledSample {
    base: vec3f,
    metallic: f32,
    roughness: f32,
    specular_factor: f32,
    specular_tint: vec3f,
    emission_color: vec3f,
    emission_strength: f32,
    diffuse_roughness: f32,
    anisotropic: f32,
    anisotropic_rotation: f32,
    transmission_weight: f32,
    dispersion_scale: f32,
    dispersion_abbe: f32,
    thin_wall: bool,
    subsurface_weight: f32,
    subsurface_radius: vec3f,
    subsurface_scale: f32,
    subsurface_anisotropy: f32,
    subsurface_ior: f32,
    subsurface_method: u32,
    coat_weight: f32,
    coat_roughness: f32,
    coat_ior: f32,
    coat_tint: vec3f,
    sheen_weight: f32,
    sheen_roughness: f32,
    sheen_tint: vec3f,
    thin_film_thickness: f32,
    thin_film_ior: f32,
    normal_override: vec3f,
    coat_normal_override: vec3f,
    normal_valid: bool,
    coat_normal_valid: bool,
    base_alpha: f32,
};
fn material_principled(material: Material, uv: vec2f, derivatives: UvDerivatives) -> PrincipledSample {
    var base = material.base.rgb;
    var base_alpha = 1.0;
    var metallic = material.base.a;
    var roughness = material.params.x;
    // #if TEXTURES
    // #if EXTRA_SLOTS
    let metas = array<vec4u, 10>(
        vec4u(material.texture.x, material.buckets.x, material.texture.z, material.filter_mode.x),
        vec4u(material.texture.y, material.buckets.y, material.texture.w, material.filter_mode.y),
        material.specular_meta,
        material.specular_color_meta,
        material.emissive_meta,
        material.transmission_meta,
        material.coat_weight_meta,
        material.coat_roughness_meta,
        material.sheen_roughness_meta,
        material.sheen_color_meta,
    );
    let xforms = array<vec4f, 10>(
        material.base_transform,
        material.metallic_transform,
        material.specular_xform,
        material.specular_color_xform,
        material.emissive_xform,
        material.transmission_xform,
        material.coat_weight_xform,
        material.coat_roughness_xform,
        material.sheen_roughness_xform,
        material.sheen_color_xform,
    );
    let scales = array<vec4f, 10>(
        material.base_scale,
        material.metallic_scale,
        material.specular_scale,
        material.specular_color_scale,
        material.emissive_scale,
        material.transmission_scale,
        material.coat_weight_scale,
        material.coat_roughness_scale,
        material.sheen_roughness_scale,
        material.sheen_color_scale,
    );
    let rects = array<vec4f, 10>(
        material.base_rect,
        material.metallic_rect,
        vec4f(0.0, 0.0, material.specular_scale.z, material.specular_scale.w),
        vec4f(0.0, 0.0, material.specular_color_scale.z, material.specular_color_scale.w),
        vec4f(0.0, 0.0, material.emissive_scale.z, material.emissive_scale.w),
        vec4f(0.0, 0.0, material.transmission_scale.z, material.transmission_scale.w),
        vec4f(0.0, 0.0, material.coat_weight_scale.z, material.coat_weight_scale.w),
        vec4f(0.0, 0.0, material.coat_roughness_scale.z, material.coat_roughness_scale.w),
        vec4f(0.0, 0.0, material.sheen_roughness_scale.z, material.sheen_roughness_scale.w),
        vec4f(0.0, 0.0, material.sheen_color_scale.z, material.sheen_color_scale.w),
    );
    let roles = array<u32, 10>(0u, 1u, 1u, 0u, 0u, 1u, 1u, 1u, 1u, 0u);
    var slots: array<vec4f, 10>;
    let slot_count = 10u;
    for (var slot = 0u; slot < slot_count; slot = slot + 1u) {
        let slot_meta = metas[slot];
        if slot_meta.x != NO_TEXTURE {
            // #if MIP_FILTERING
            let moved_derivatives = transform_derivatives(xforms[slot], scales[slot], derivatives);
            // #else
            let moved_derivatives = zero_derivatives();
            // #endif
            let coordinate = texture_uv(uv, xforms[slot], scales[slot]);
            slots[slot] = sample_role_filtered(
                roles[slot],
                slot_meta.y,
                coordinate,
                slot_meta.z,
                rects[slot],
                i32(slot_meta.x),
                slot_meta.w,
                moved_derivatives,
            );
        }
    }
    if material.texture.x != NO_TEXTURE {
        base = base * slots[0].rgb;
        base_alpha = slots[0].a;
    }
    if material.texture.y != NO_TEXTURE {
        metallic = metallic * slots[1].b;
        roughness = roughness * slots[1].g;
    }
    // #else
    if material.texture.x != NO_TEXTURE {
        // #if MIP_FILTERING
        let moved_derivatives = transform_derivatives(material.base_transform, material.base_scale, derivatives);
        // #else
        let moved_derivatives = zero_derivatives();
        // #endif
        let coordinate = texture_uv(uv, material.base_transform, material.base_scale);
        let sampled = sample_role_filtered(
            0u,
            material.buckets.x,
            coordinate,
            material.texture.z,
            material.base_rect,
            i32(material.texture.x),
            material.filter_mode.x,
            moved_derivatives,
        );
        base = base * sampled.rgb;
        base_alpha = sampled.a;
    }
    if material.texture.y != NO_TEXTURE {
        // #if MIP_FILTERING
        let moved_derivatives = transform_derivatives(material.metallic_transform, material.metallic_scale, derivatives);
        // #else
        let moved_derivatives = zero_derivatives();
        // #endif
        let coordinate = texture_uv(uv, material.metallic_transform, material.metallic_scale);
        let sampled = sample_role_filtered(
            1u,
            material.buckets.y,
            coordinate,
            material.texture.w,
            material.metallic_rect,
            i32(material.texture.y),
            material.filter_mode.y,
            moved_derivatives,
        );
        metallic = metallic * sampled.b;
        roughness = roughness * sampled.g;
    }
    // #endif
    // #endif
    var specular_factor = bitcast<f32>(material.buckets.z);
    // #if TEXTURES
    // #if EXTRA_SLOTS
    if material.specular_meta.x != NO_TEXTURE {
        specular_factor = specular_factor * slots[2].a;
    }
    // #endif
    // #endif
    var specular_tint = material.spec.rgb;
    // #if TEXTURES
    // #if EXTRA_SLOTS
    if material.specular_color_meta.x != NO_TEXTURE {
        specular_tint = specular_tint * slots[3].rgb;
    }
    // #endif
    // #endif
    var emission_color = material.params.yzw;
    // #if TEXTURES
    // #if EXTRA_SLOTS
    if material.emissive_meta.x != NO_TEXTURE {
        emission_color = emission_color * slots[4].rgb;
    }
    // #endif
    // #endif
    var transmission_weight = material.general.z;
    // #if TEXTURES
    // #if EXTRA_SLOTS
    if material.transmission_meta.x != NO_TEXTURE {
        transmission_weight = transmission_weight * slots[5].r;
    }
    // #endif
    // #endif
    var coat_weight = material.subsurface_params.z;
    // #if TEXTURES
    // #if EXTRA_SLOTS
    if material.coat_weight_meta.x != NO_TEXTURE {
        coat_weight = coat_weight * slots[6].r;
    }
    // #endif
    // #endif
    var coat_roughness = material.subsurface_params.w;
    // #if TEXTURES
    // #if EXTRA_SLOTS
    if material.coat_roughness_meta.x != NO_TEXTURE {
        coat_roughness = coat_roughness * slots[7].g;
    }
    // #endif
    // #endif
    var sheen_roughness = material.sheen.y;
    // #if TEXTURES
    // #if EXTRA_SLOTS
    if material.sheen_roughness_meta.x != NO_TEXTURE {
        sheen_roughness = sheen_roughness * slots[8].a;
    }
    // #endif
    // #endif
    var sheen_tint = vec3f(material.sheen.z, material.sheen.w, material.sheen2.x);
    // #if TEXTURES
    // #if EXTRA_SLOTS
    if material.sheen_color_meta.x != NO_TEXTURE {
        sheen_tint = sheen_tint * slots[9].rgb;
    }
    // #endif
    // #endif
    return PrincipledSample(
        base,
        metallic,
        roughness,
        specular_factor,
        specular_tint,
        emission_color,
        material.sheen2.w,
        material.spec.w,
        material.general.x,
        material.general.y,
        transmission_weight,
        material.dispersion.x,
        material.dispersion.y,
        material.general.w > 0.5,
        material.dispersion.z,
        material.subsurface.rgb,
        material.dispersion.w,
        material.subsurface.w,
        material.subsurface_params.x,
        u32(round(material.subsurface_params.y)),
        coat_weight,
        coat_roughness,
        material.coat.x,
        material.coat.yzw,
        material.sheen.x,
        sheen_roughness,
        sheen_tint,
        material.sheen2.y,
        material.sheen2.z,
        material.normal.xyz,
        material.coat_normal.xyz,
        material.normal.w > 0.5,
        material.coat_normal.w > 0.5,
        base_alpha,
    );
}

/// The Smith masking term for one direction.
fn smith_g1(cosine: f32, alpha_sq: f32) -> f32 {
    return 2.0 * cosine
        / (cosine + sqrt(alpha_sq + (1.0 - alpha_sq) * cosine * cosine));
}

/// The Smith lambda at one direction cosine.
///
/// The cosine is floored so a grazing sample stays finite; the
/// height-correlated combined term below divides by the sum.
fn smith_lambda(cosine: f32, alpha_sq: f32) -> f32 {
    let c = max(cosine, 1.0e-6);
    return 0.5 * (sqrt(1.0 + alpha_sq * (1.0 - c * c) / (c * c)) - 1.0);
}

/// The height-correlated Smith masking-shadowing term for a direction pair.
///
/// The non-separable 1 / (1 + lambda_i + lambda_o) carries the reference's
/// masking-shadowing term; at normal incidence it equals the two one-direction
/// masking terms and at oblique pairs it is larger.
fn smith_g2(n_dot_i: f32, n_dot_o: f32, alpha_sq: f32) -> f32 {
    return 1.0
        / (1.0 + smith_lambda(n_dot_i, alpha_sq) + smith_lambda(n_dot_o, alpha_sq));
}

/// The luminance weights the light choice reads.
const LIGHT_LUMA: vec3f = vec3f(0.2126, 0.7152, 0.0722);

/// The GGX normal distribution at one half vector.
///
/// The squared sine comes from the cross product. `1 - cosine^2` is the same
/// number, but a unit vector's length rounds by about 1e-7 and a smooth
/// surface's alpha squared is 1e-12, so that difference is all rounding there:
/// a half vector one step short of unit length loses the whole peak.
fn ggx_distribution(normal: vec3f, half: vec3f, alpha_sq: f32) -> f32 {
    let cosine = dot(normal, half);
    let across = cross(normal, half);
    let denominator = cosine * cosine * alpha_sq + dot(across, across);
    return alpha_sq / (PI * denominator * denominator);
}

/// The mirror half vector of two directions, or zero when they cancel.
fn half_vector(incoming: vec3f, outgoing: vec3f) -> vec3f {
    let sum = incoming + outgoing;
    if dot(sum, sum) < 1e-12 {
        return vec3f(0.0);
    }
    return normalize(sum);
}

// The offsets of the closure tables in the closure table buffer. The same
// layout is built by `tandoor_core::closure::closure_table_values`.
const GGX_E_RES: u32 = 32u;
const GGX_GEN_SCHLICK_RES_IOR: u32 = 32u;
const TABLE_GGX_E_OFFSET: u32 = 0u;
const TABLE_GGX_E_AVG_OFFSET: u32 = 1024u;
const TABLE_GGX_GEN_SCHLICK_IOR_S_OFFSET: u32 = 1056u;
const TABLE_GGX_GEN_SCHLICK_S_OFFSET: u32 = 33824u;
const TABLE_GGX_GLASS_E_OFFSET: u32 = 35872u;
const TABLE_GGX_GLASS_E_AVG_OFFSET: u32 = 68640u;
const TABLE_GGX_GLASS_INV_E_OFFSET: u32 = 69664u;
const TABLE_GGX_GLASS_INV_E_AVG_OFFSET: u32 = 102432u;
const TABLE_SHEEN_LTC_OFFSET: u32 = 103456u;
const TABLE_THIN_FILM_CMF_OFFSET: u32 = 106528u;
const TABLE_CIE_COLOR_MATCH_OFFSET: u32 = 109600u;
const TABLE_CIE_D65_SPD_OFFSET: u32 = 109843u;
const SHEEN_RES: u32 = 32u;
const THIN_FILM_TABLE_SIZE: u32 = 512u;
const CLOSURE_WEIGHT_CUTOFF: f32 = 1.0e-5;
// A directional density that dominates any light pdf in the power heuristic.
// The heuristic squares its inputs, so the value stays below the square root
// of the f32 maximum.
const GENERAL_DELTA_MIS_PDF: f32 = 1.0e18;
const THINFILM_THICKNESS_CUTOFF: f32 = 0.1;
const BSSRDF_MIN_RADIUS: f32 = 1.0e-8;

/// A one-dimensional Cycles lookup-table read.
fn closure_lookup_1d(x: f32, offset: u32, size: u32) -> f32 {
    let scaled = clamp(x, 0.0, 1.0) * f32(size - 1u);
    let index = min(u32(floor(scaled)), size - 1u);
    let next = min(index + 1u, size - 1u);
    let fraction = scaled - f32(index);
    let low = closure_tables[offset + index];
    if fraction == 0.0 {
        return low;
    }
    let high = closure_tables[offset + next];
    return (1.0 - fraction) * low + fraction * high;
}

/// A two-dimensional Cycles lookup-table read.
fn closure_lookup_2d(x: f32, y: f32, offset: u32, xsize: u32, ysize: u32) -> f32 {
    let scaled = clamp(y, 0.0, 1.0) * f32(ysize - 1u);
    let index = min(u32(floor(scaled)), ysize - 1u);
    let next = min(index + 1u, ysize - 1u);
    let fraction = scaled - f32(index);
    let low = closure_lookup_1d(x, offset + xsize * index, xsize);
    if fraction == 0.0 {
        return low;
    }
    let high = closure_lookup_1d(x, offset + xsize * next, xsize);
    return (1.0 - fraction) * low + fraction * high;
}

/// A three-dimensional Cycles lookup-table read.
fn closure_lookup_3d(
    x: f32,
    y: f32,
    z: f32,
    offset: u32,
    xsize: u32,
    ysize: u32,
    zsize: u32,
) -> f32 {
    let scaled = clamp(z, 0.0, 1.0) * f32(zsize - 1u);
    let index = min(u32(floor(scaled)), zsize - 1u);
    let next = min(index + 1u, zsize - 1u);
    let fraction = scaled - f32(index);
    let low = closure_lookup_2d(x, y, offset + xsize * ysize * index, xsize, ysize);
    if fraction == 0.0 {
        return low;
    }
    let high = closure_lookup_2d(x, y, offset + xsize * ysize * next, xsize, ysize);
    return (1.0 - fraction) * low + fraction * high;
}

fn ggx_directional_reflectance(roughness: f32, view_cosine: f32) -> f32 {
    let rough = clamp(roughness, 0.0, 1.0);
    let y = sqrt(max(clamp(view_cosine, 0.0, 1.0), 0.0));
    return closure_lookup_2d(rough, y, TABLE_GGX_E_OFFSET, GGX_E_RES, GGX_E_RES);
}

fn ggx_average_reflectance(roughness: f32) -> f32 {
    return closure_lookup_1d(clamp(roughness, 0.0, 1.0), TABLE_GGX_E_AVG_OFFSET, GGX_E_RES);
}

fn ggx_dielectric_interpolation(roughness: f32, view_cosine: f32, eta: f32) -> f32 {
    let rough = clamp(roughness, 0.0, 1.0);
    let y = sqrt(max(clamp(view_cosine, 0.0, 1.0), 0.0));
    let z = sqrt(abs((eta - 1.0) / (eta + 1.0)));
    return closure_lookup_3d(
        rough,
        y,
        z,
        TABLE_GGX_GEN_SCHLICK_IOR_S_OFFSET,
        GGX_E_RES,
        GGX_E_RES,
        GGX_GEN_SCHLICK_RES_IOR,
    );
}

fn ggx_metal_interpolation(roughness: f32, view_cosine: f32) -> f32 {
    let rough = clamp(roughness, 0.0, 1.0);
    let y = sqrt(max(clamp(view_cosine, 0.0, 1.0), 0.0));
    return closure_lookup_3d(
        rough,
        y,
        0.5,
        TABLE_GGX_GEN_SCHLICK_S_OFFSET,
        GGX_E_RES,
        GGX_E_RES,
        2u,
    );
}

fn ggx_energy_terms(roughness: f32, view_cosine: f32) -> vec2f {
    let e = ggx_directional_reflectance(roughness, view_cosine);
    let missing = select(0.0, (1.0 - e) / e, e > 0.0);
    return vec2f(1.0 + missing, missing);
}

fn ggx_glass_energy(roughness: f32, view_cosine: f32, ior: f32) -> vec2f {
    let rough = clamp(roughness, 0.0, 1.0);
    let y = sqrt(max(clamp(view_cosine, 0.0, 1.0), 0.0));
    var eta = ior;
    var inverted = false;
    if ior < 1.0 {
        eta = select(1.0, 1.0 / ior, ior > 0.0);
        inverted = true;
    }
    let z = sqrt(abs((eta - 1.0) / (eta + 1.0)));
    var e: f32;
    var e_avg: f32;
    if inverted {
        e = closure_lookup_3d(rough, y, z, TABLE_GGX_GLASS_INV_E_OFFSET, GGX_E_RES, GGX_E_RES, GGX_GEN_SCHLICK_RES_IOR);
        e_avg = closure_lookup_2d(rough, z, TABLE_GGX_GLASS_INV_E_AVG_OFFSET, GGX_E_RES, GGX_GEN_SCHLICK_RES_IOR);
    } else {
        e = closure_lookup_3d(rough, y, z, TABLE_GGX_GLASS_E_OFFSET, GGX_E_RES, GGX_E_RES, GGX_GEN_SCHLICK_RES_IOR);
        e_avg = closure_lookup_2d(rough, z, TABLE_GGX_GLASS_E_AVG_OFFSET, GGX_E_RES, GGX_GEN_SCHLICK_RES_IOR);
    }
    return vec2f(e, e_avg);
}

// #if SHEEN
fn sheen_ltc(view_cosine: f32, roughness: f32) -> vec3f {
    let cos_ni = clamp(view_cosine, 0.0, 1.0);
    let rough = clamp(roughness, 0.0, 1.0);
    let plane = SHEEN_RES * SHEEN_RES;
    let a = closure_lookup_2d(cos_ni, rough, TABLE_SHEEN_LTC_OFFSET, SHEEN_RES, SHEEN_RES);
    let b = closure_lookup_2d(cos_ni, rough, TABLE_SHEEN_LTC_OFFSET + plane, SHEEN_RES, SHEEN_RES);
    let albedo = closure_lookup_2d(cos_ni, rough, TABLE_SHEEN_LTC_OFFSET + 2u * plane, SHEEN_RES, SHEEN_RES);
    return vec3f(a, b, albedo);
}
// #endif

// #if THIN_FILM
fn thin_film_sensitivity(channel: i32, opd: f32) -> vec2f {
    let x = 2.0 * PI * opd / 60000.0;
    let c = u32(channel);
    let re = closure_lookup_1d(x, TABLE_THIN_FILM_CMF_OFFSET + c * THIN_FILM_TABLE_SIZE, THIN_FILM_TABLE_SIZE);
    let im = closure_lookup_1d(x, TABLE_THIN_FILM_CMF_OFFSET + (c + 3u) * THIN_FILM_TABLE_SIZE, THIN_FILM_TABLE_SIZE);
    return vec2f(re, im);
}
// #endif

struct GWavelengthSample { wavelength: f32, probability: f32 }
// #if DISPERSION
fn gsample_wavelength(rand: f32) -> GWavelengthSample {
    let a = 21.71348444564851;
    let x0 = 0.5554867905834258;
    let y0 = 0.021659159132699574;
    let n = 0.9707633294863183;
    let r = clamp(n * clamp(rand, 0.0, 0.999999) + y0, 1.0e-7, 1.0 - 1.0e-7);
    var probability = a * r * (1.0 - r);
    probability *= (0.78 - 0.38) / n;
    let wavelength = -log(1.0 / r - 1.0) / a + x0;
    return GWavelengthSample(clamp(wavelength, 0.38, 0.78), probability);
}
// #endif
// #if DISPERSION
fn gwavelength_to_rgb_d65(wavelength: f32) -> vec3f {
    let raw = (wavelength - 0.38) / 0.005;
    let index = floor(raw);
    let fraction = raw - index;
    let i = i32(index);
    if i < 0 || i >= 80 {
        return vec3f(0.0);
    }
    let base = u32(i) * 3u;
    let xyz0 = vec3f(
        closure_tables[TABLE_CIE_COLOR_MATCH_OFFSET + base],
        closure_tables[TABLE_CIE_COLOR_MATCH_OFFSET + base + 1u],
        closure_tables[TABLE_CIE_COLOR_MATCH_OFFSET + base + 2u],
    );
    let xyz1 = vec3f(
        closure_tables[TABLE_CIE_COLOR_MATCH_OFFSET + base + 3u],
        closure_tables[TABLE_CIE_COLOR_MATCH_OFFSET + base + 4u],
        closure_tables[TABLE_CIE_COLOR_MATCH_OFFSET + base + 5u],
    );
    let spd0 = closure_tables[TABLE_CIE_D65_SPD_OFFSET + u32(i)];
    let spd1 = closure_tables[TABLE_CIE_D65_SPD_OFFSET + u32(i) + 1u];
    let spd = spd0 + (spd1 - spd0) * fraction;
    let xyz = mix(xyz0, xyz1, fraction) * (spd * 0.03785528242588043);
    return vec3f(
        dot(vec3f(3.2409699, -1.5373832, -0.4986108), xyz),
        dot(vec3f(-0.9692436, 1.8759675, 0.0415551), xyz),
        dot(vec3f(0.0556301, -0.2039770, 1.0569715), xyz),
    );
}
// #endif
// #if DISPERSION
fn gdispersion_weight(wavelength: f32, probability: f32) -> vec3f {
    let rgb = gwavelength_to_rgb_d65(wavelength);
    return rgb * select(0.0, 1.0 / probability, probability > 0.0);
}
// #endif
// #if DISPERSION
fn gglass_ior_at_wavelength(ior: f32, inv_abbe: f32, wavelength: f32, backfacing: bool) -> f32 {
    let effective = select(ior, 1.0 / ior, backfacing);
    if inv_abbe == 0.0 {
        return effective;
    }
    let eta = select(effective, 1.0 / effective, backfacing);
    let ld = 0.5876;
    let lc = 0.6563;
    let lf = 0.4861;
    let fac = 1.0 / (1.0 / (lf * lf) - 1.0 / (lc * lc));
    let b = (eta - 1.0) * inv_abbe * fac;
    let a = eta - b / (ld * ld);
    let value = a + b / (wavelength * wavelength);
    return select(value, 1.0 / value, backfacing);
}
// #endif
fn gsaturate(x: f32) -> f32 { return clamp(x, 0.0, 1.0); }
fn gsafe_sqrt(x: f32) -> f32 { return sqrt(max(x, 0.0)); }
fn gsafe_normalize(v: vec3f) -> vec3f {
    let l = length(v);
    return select(vec3f(0.0), v / l, l > 0.0 && l < 1.0e30);
}
fn gsafe_normalize_fallback(v: vec3f, fallback: vec3f) -> vec3f {
    let l2 = dot(v, v);
    return select(fallback, v / sqrt(l2), l2 > 1.0e-20 && l2 < 1.0e30);
}
fn gmake_orthonormals(n: vec3f) -> mat3x3f {
    let a = select(
        vec3f(n.z - n.y, n.x + n.z, -n.y - n.x),
        vec3f(n.z - n.y, n.x - n.z, n.y - n.x),
        n.x != n.y || n.x != n.z,
    );
    let ta = normalize(a);
    let tb = cross(n, ta);
    return mat3x3f(ta, tb, n);
}
fn gmake_orthonormals_tangent(n: vec3f, tangent: vec3f) -> mat3x3f {
    let b = gsafe_normalize(cross(n, tangent));
    if dot(b, b) < 0.99 {
        return gmake_orthonormals(n);
    }
    let a = cross(b, n);
    return mat3x3f(a, b, n);
}
fn gsmoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = gsaturate((x - edge0) / (edge1 - edge0));
    return t * t * (3.0 - 2.0 * t);
}
fn gsample_uniform_disk(rand: vec2f) -> vec2f {
    let a = 2.0 * rand.x - 1.0;
    let b = 2.0 * rand.y - 1.0;
    if a == 0.0 && b == 0.0 {
        return vec2f(0.0);
    }
    var r: f32;
    var phi: f32;
    if a * a > b * b {
        r = a;
        phi = 0.25 * PI * (b / a);
    } else {
        r = b;
        phi = 0.5 * PI - 0.25 * PI * (a / b);
    }
    return vec2f(r * cos(phi), r * sin(phi));
}
fn gsample_cos_hemisphere(normal: vec3f, rand: vec2f) -> vec3f {
    let disk = gsample_uniform_disk(rand);
    let costheta = gsafe_sqrt(1.0 - dot(disk, disk));
    let basis = gmake_orthonormals(normal);
    return normalize(basis[0] * disk.x + basis[1] * disk.y + normal * costheta);
}
fn greflect(incident: vec3f, normal: vec3f) -> vec3f {
    return incident - 2.0 * dot(incident, normal) * normal;
}
fn grafsafe(x: f32) -> f32 { return select(x, 0.0, x != x); }
fn gsafe_divide(a: f32, b: f32) -> f32 {
    return select(a / b, 0.0, b == 0.0);
}
fn gpow_color(base: vec3f, exponent: f32) -> vec3f {
    return vec3f(
        select(0.0, pow(base.x, exponent), base.x > 0.0),
        select(0.0, pow(base.y, exponent), base.y > 0.0),
        select(0.0, pow(base.z, exponent), base.z > 0.0),
    );
}

struct GThinFilm { thickness: f32, ior: f32 }
// #if THIN_FILM
fn gthin_film_valid(film: GThinFilm) -> bool { return film.thickness > THINFILM_THICKNESS_CUTOFF; }
// #endif
struct GFresnelCoeff { reflectance: vec3f, transmittance: vec3f }
fn gfresnel_coeff(reflectance: vec3f, transmittance: vec3f) -> GFresnelCoeff {
    return GFresnelCoeff(reflectance, transmittance);
}
fn gfresnel_flags(reflect: bool, transmit: bool) -> GFresnelCoeff {
    return GFresnelCoeff(select(vec3f(0.0), vec3f(1.0), reflect), select(vec3f(0.0), vec3f(1.0), transmit));
}
fn gfresnel_split(coeff: GFresnelCoeff, f: vec3f) -> GFresnelCoeff {
    return GFresnelCoeff(coeff.reflectance * f, coeff.transmittance * (vec3f(1.0) - f));
}
fn gfresnel_multiply(a: GFresnelCoeff, b: GFresnelCoeff) -> GFresnelCoeff {
    return GFresnelCoeff(a.reflectance * b.reflectance, a.transmittance * b.transmittance);
}
fn gfresnel_sum(a: GFresnelCoeff) -> vec3f { return a.reflectance + a.transmittance; }
fn gfresnel_is_zero(a: GFresnelCoeff) -> bool {
    return dot(a.reflectance, vec3f(1.0)) == 0.0 && dot(a.transmittance, vec3f(1.0)) == 0.0;
}

struct GPolarized { r_s: f32, r_p: f32, has_cos_t: bool, cos_t: f32, phasor_s: f32, phasor_p: f32, tir: bool }
fn gfresnel_dielectric_polarized(cos_i: f32, eta: f32) -> GPolarized {
    let eta_sq = eta * eta - (1.0 - cos_i * cos_i);
    if eta_sq <= 0.0 {
        return GPolarized(1.0, 1.0, false, 0.0, 1.0, 1.0, true);
    }
    let cosine = abs(cos_i);
    let cos_t = -gsafe_sqrt(eta_sq) / eta;
    let rs = (cosine + eta * cos_t) / (cosine - eta * cos_t);
    let rp = (cos_t + eta * cosine) / (eta * cosine - cos_t);
    return GPolarized(rs * rs, rp * rp, true, cos_t, select(-1.0, 1.0, rs >= 0.0), select(-1.0, 1.0, rp >= 0.0), false);
}
fn gfresnel_dielectric_cos_t(cosine: f32, eta: f32) -> vec3f {
    let p = gfresnel_dielectric_polarized(cosine, eta);
    return vec3f(0.5 * (p.r_s + p.r_p), select(0.0, 1.0, p.has_cos_t), p.cos_t);
}
fn gfresnel_dielectric_fss(eta: f32) -> f32 {
    if eta < 1.0 {
        return 0.997118 + eta * (0.1014 - eta * (0.965241 + eta * 0.130607));
    }
    return (eta - 1.0) / (4.08567 + 1.00071 * eta);
}

fn gconductor_fresnel_f82(cosine: f32, f0: vec3f, b: vec3f) -> vec3f {
    let s = clamp(1.0 - clamp(cosine, 0.0, 1.0), 0.0, 1.0);
    let s2 = s * s;
    let s5 = s2 * s2 * s;
    let cosi = clamp(cosine, 0.0, 1.0);
    let base = clamp(f0, vec3f(0.0), vec3f(1.0));
    return clamp(base + (vec3f(1.0) - base) * s5 - b * cosi * s5 * s, vec3f(0.0), vec3f(1.0));
}
// #if GENERAL_METAL
fn gfresnel_f82tint_b(f0: vec3f, tint: vec3f) -> vec3f {
    let f = 6.0 / 7.0;
    let f5 = f * f * f * f * f;
    let factor = 7.0 / (f5 * f);
    let base = clamp(f0, vec3f(0.0), vec3f(1.0));
    let schlick = base + (vec3f(1.0) - base) * f5;
    let result = schlick * factor * (vec3f(1.0) - clamp(tint, vec3f(0.0), vec3f(1.0)));
    return select(vec3f(0.0), result, any(tint != vec3f(1.0)));
}
// #endif
// #if GENERAL_METAL
fn gfresnel_f82_fss(f0: vec3f, b: vec3f) -> vec3f {
    let base = clamp(f0, vec3f(0.0), vec3f(1.0));
    return base + (vec3f(1.0) - base) * (1.0 / 21.0) - b * (1.0 / 126.0);
}
// #endif

// #if THIN_FILM
fn gcmul(a: vec2f, b: vec2f) -> vec2f {
    return vec2f(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}
// #endif
// #if THIN_FILM
fn gairy_summation(channel: i32, r12: f32, r23: f32, opd: f32, phasor: vec2f) -> f32 {
    let t121 = 1.0 - r12;
    let r123 = r12 * r23;
    let r123_sqrt = gsafe_sqrt(r123);
    let rs = t121 * t121 * r23 / (1.0 - r123);
    var accumulator = phasor;
    var result = rs + r12;
    var cm = rs - t121;
    for (var m = 1; m < 4; m = m + 1) {
        cm = cm * r123_sqrt;
        let sensitivity = thin_film_sensitivity(channel, f32(m) * opd);
        result = result + cm * 2.0 * dot(accumulator, sensitivity);
        accumulator = gcmul(accumulator, phasor);
    }
    return result;
}
// #endif
struct GDielectricChannel { value: f32, has_cos_t: bool, cos_t: f32 }
// #if THIN_FILM
fn gthin_film_dielectric_channel(
    channel: i32, ambient_ior: f32, film: GThinFilm, substrate_n: f32, cos_i: f32
) -> GDielectricChannel {
    let film_ior = select(film.ior, ambient_ior + (film.ior - ambient_ior) * gsmoothstep(0.0, 1.0, film.thickness), film.thickness < 1.0);
    let top = gfresnel_dielectric_polarized(cos_i, film_ior / ambient_ior);
    if top.tir {
        return GDielectricChannel(1.0, false, 0.0);
    }
    let bottom = gfresnel_dielectric_polarized(-top.cos_t, substrate_n / film_ior);
    if bottom.tir {
        return GDielectricChannel(1.0, false, 0.0);
    }
    let opd = -2.0 * film_ior * film.thickness * top.cos_t;
    let phasor_s = vec2f(bottom.phasor_s * -top.phasor_s, 0.0);
    let phasor_p = vec2f(bottom.phasor_p * -top.phasor_p, 0.0);
    let r_s = gairy_summation(channel, top.r_s, bottom.r_s, opd, phasor_s);
    let r_p = gairy_summation(channel, top.r_p, bottom.r_p, opd, phasor_p);
    return GDielectricChannel(gsaturate(0.5 * (r_s + r_p)), true, bottom.cos_t);
}
// #endif
// #if THIN_FILM
fn gfresnel_f82_b_scalar(f0: f32, f82: f32) -> f32 {
    let f = 6.0 / 7.0;
    let f5 = f * f * f * f * f;
    let schlick = f0 + (1.0 - f0) * f5;
    return (7.0 / (f5 * f)) * (schlick - f82);
}
// #endif
// #if THIN_FILM
fn gfresnel_f82_scalar(cosi: f32, f0: f32, b: f32) -> f32 {
    let s = gsaturate(1.0 - cosi);
    let s5 = s * s * s * s * s;
    let schlick = f0 + (1.0 - f0) * s5;
    return clamp(schlick - b * cosi * s5 * s, 0.0, 1.0);
}
// #endif
struct GConductorPolarized { r_s: f32, r_p: f32, phasor_s: vec2f, phasor_p: vec2f }
// #if THIN_FILM
fn gfresnel_conductor_polarized(cosi: f32, ambient_ior: f32, eta2: f32, k2: f32, f82: f32) -> GConductorPolarized {
    let eta1 = ambient_ior;
    let eta1_sq = eta1 * eta1;
    let eta2_sq = eta2 * eta2;
    let k2_sq = k2 * k2;
    let two_eta2_k2 = 2.0 * eta2 * k2;
    let t1 = eta2_sq - k2_sq - eta1_sq * (1.0 - cosi * cosi);
    let t2 = sqrt(t1 * t1 + two_eta2_k2 * two_eta2_k2);
    let u_sq = max(0.5 * (t2 + t1), 0.0);
    let v_sq = max(0.5 * (t2 - t1), 0.0);
    let u = sqrt(u_sq);
    let v = sqrt(v_sq);
    var r_s: f32;
    var r_p: f32;
    if f82 >= 0.0 {
        let n = eta2 / eta1;
        let k_sq = (k2 / eta1) * (k2 / eta1);
        let f0 = ((n - 1.0) * (n - 1.0) + k_sq) / ((n + 1.0) * (n + 1.0) + k_sq);
        let b = gfresnel_f82_b_scalar(f0, f82);
        let r = gfresnel_f82_scalar(cosi, f0, b);
        r_s = r;
        r_p = r;
    } else {
        r_s = gsafe_divide((eta1 * cosi - u) * (eta1 * cosi - u) + v_sq, (eta1 * cosi + u) * (eta1 * cosi + u) + v_sq);
        let t3 = (eta2_sq - k2_sq) * cosi;
        let t4 = two_eta2_k2 * cosi;
        r_p = gsafe_divide((t3 - eta1 * u) * (t3 - eta1 * u) + (t4 - eta1 * v) * (t4 - eta1 * v), (t3 + eta1 * u) * (t3 + eta1 * u) + (t4 + eta1 * v) * (t4 + eta1 * v));
    }
    let re_s = -u_sq - v_sq + (eta1 * cosi) * (eta1 * cosi);
    let im_s = -2.0 * eta1 * cosi * v;
    let mag_s = sqrt(re_s * re_s + im_s * im_s);
    let phasor_s = select(vec2f(1.0, 0.0), vec2f(re_s / mag_s, im_s / mag_s), mag_s != 0.0);
    let re_p = ((eta2_sq + k2_sq) * cosi) * ((eta2_sq + k2_sq) * cosi) - eta1_sq * (u_sq + v_sq);
    let im_p = 2.0 * eta1 * cosi * (two_eta2_k2 * u - (eta2_sq - k2_sq) * v);
    let mag_p = sqrt(re_p * re_p + im_p * im_p);
    let phasor_p = select(vec2f(1.0, 0.0), vec2f(re_p / mag_p, im_p / mag_p), mag_p != 0.0);
    return GConductorPolarized(r_s, r_p, phasor_s, phasor_p);
}
// #endif
// #if THIN_FILM
fn gthin_film_conductor_channel(
    channel: i32, ambient_ior: f32, film: GThinFilm, substrate_n: f32, substrate_k: f32, f82: f32, cos_i: f32
) -> f32 {
    let film_ior = select(film.ior, ambient_ior + (film.ior - ambient_ior) * gsmoothstep(0.0, 1.0, film.thickness), film.thickness < 1.0);
    let top = gfresnel_dielectric_polarized(cos_i, film_ior / ambient_ior);
    if top.tir {
        return 1.0;
    }
    let bottom = gfresnel_conductor_polarized(-top.cos_t, film_ior, substrate_n, substrate_k, f82);
    let opd = -2.0 * film_ior * film.thickness * top.cos_t;
    let phasor_s = bottom.phasor_s * -top.phasor_s;
    let phasor_p = bottom.phasor_p * -top.phasor_p;
    let r_s = gairy_summation(channel, top.r_s, bottom.r_s, opd, phasor_s);
    let r_p = gairy_summation(channel, top.r_p, bottom.r_p, opd, phasor_p);
    return gsaturate(0.5 * (r_s + r_p));
}
// #endif
struct GConductorNk { n: vec3f, k: vec3f, g: vec3f }
// #if THIN_FILM
fn gconductor_nk_from_f0_f82(f0: vec3f, b: vec3f) -> GConductorNk {
    var n_out = vec3f(0.0);
    var k_out = vec3f(0.0);
    var g_out = vec3f(0.0);
    for (var c = 0u; c < 3u; c = c + 1u) {
        let base = gsaturate(f0[c]);
        let s = gsaturate(1.0 - 1.0 / 7.0);
        let s5 = s * s * s * s * s;
        let schlick = base + (1.0 - base) * s5;
        let g = gsaturate(schlick - b[c] * (1.0 / 7.0) * s5 * s);
        let r = min(base, 0.999);
        let sqrt_r = sqrt(r);
        let n_bright = (1.0 + sqrt_r) / (1.0 - sqrt_r);
        let n_dark = (1.0 - r) / (1.0 + r);
        let n = n_bright + (n_dark - n_bright) * g;
        let k_sq = (r * (n + 1.0) * (n + 1.0) - (n - 1.0) * (n - 1.0)) / (1.0 - r);
        let k = gsafe_sqrt(k_sq);
        n_out[c] = n;
        k_out[c] = k;
        g_out[c] = g;
    }
    return GConductorNk(n_out, k_out, g_out);
}
// #endif
struct GFresnelRgb { value: vec3f, has_cos_t: bool, cos_t: f32 }
fn ggeneralized_schlick_rgb(cosine: f32, ior: f32, f0: vec3f, f90: vec3f, film: GThinFilm) -> GFresnelRgb {
    // #if THIN_FILM
    if gthin_film_valid(film) {
        var result = vec3f(0.0);
        var has_cos = false;
        var cos_t = 0.0;
        for (var c = 0u; c < 3u; c = c + 1u) {
            let value = gthin_film_dielectric_channel(i32(c), 1.0, film, ior, cosine);
            result[c] = value.value;
            if value.has_cos_t {
                has_cos = true;
                cos_t = value.cos_t;
            }
        }
        let f0_real = f0_from_ior(ior);
        if f0_real > 1.0e-5 && any(result != vec3f(1.0)) {
            for (var c = 0u; c < 3u; c = c + 1u) {
                let s = gsaturate((result[c] - 1.0) / (f0_real - 1.0));
                // Cycles lets a film with an F0 above that of the index return
                // more than it receives, which leaves negative light to pass.
                result[c] = min(result[c] * (1.0 + (f0[c] / f0_real - 1.0) * s), 1.0);
            }
        }
        return GFresnelRgb(result, has_cos, cos_t);
    }
    // #endif
    let f = gfresnel_dielectric_cos_t(cosine, ior);
    let f0_real = f0_from_ior(ior);
    let denominator = 1.0 - f0_real;
    let s = select(0.0, gsaturate((f.x - f0_real) / denominator), denominator != 0.0);
    return GFresnelRgb(f0 + (f90 - f0) * s, f.y > 0.5, f.z);
}
// #if COAT_TINT
fn gslab_color_at_angle(color: vec3f, cos_theta_i: f32, ior: f32) -> vec3f {
    let denominator = ior * ior - (1.0 - cos_theta_i * cos_theta_i);
    let optical_depth = select(0.0, ior / sqrt(denominator), denominator > 0.0);
    return gpow_color(color, optical_depth);
}
// #endif
// #if THIN_WALL
fn gthin_glass_transmission_alpha(alpha: f32, eta: f32) -> f32 {
    return gsaturate(alpha * 3.4 * (eta - 1.0) * (eta - 0.5) * (eta - 0.5) / (eta * eta * eta));
}
// #endif
// #if THIN_WALL
fn gthin_glass_fresnel(ior: f32, specular_tint: vec3f, trans_tint: vec3f, film: GThinFilm, cos_i: f32) -> GFresnelCoeff {
    let f0 = min(specular_tint * f0_from_ior(ior), vec3f(1.0));
    let front_f = ggeneralized_schlick_rgb(cos_i, ior, f0, vec3f(1.0), film);
    let front = gfresnel_split(gfresnel_flags(true, true), front_f.value);
    if gfresnel_is_zero(front) {
        return front;
    }
    let cos_t = select(0.0, front_f.cos_t, front_f.has_cos_t);
    let color = select(vec3f(0.0), gpow_color(trans_tint, -1.0 / cos_t), cos_t != 0.0);
    var back = front;
    // #if THIN_FILM
    if gthin_film_valid(film) {
        var adjusted = film;
        adjusted.ior = adjusted.ior * (1.0 / ior);
        let back_f = ggeneralized_schlick_rgb(-cos_t, 1.0 / ior, f0, vec3f(1.0), adjusted);
        back = gfresnel_split(gfresnel_flags(true, true), back_f.value);
    }
    // #endif
    let back_refl_color = back.reflectance * color;
    let denominator = vec3f(1.0) - back_refl_color * back_refl_color;
    let numerator = color * front.transmittance * back.transmittance;
    let transmittance = vec3f(
        gsafe_divide(numerator.x, denominator.x),
        gsafe_divide(numerator.y, denominator.y),
        gsafe_divide(numerator.z, denominator.z),
    );
    let reflectance = front.reflectance + transmittance * back.reflectance * color;
    return GFresnelCoeff(reflectance, transmittance);
}
// #endif

fn f0_from_ior(ior: f32) -> f32 {
    let ratio = (ior - 1.0) / (ior + 1.0);
    return ratio * ratio;
}

fn ior_from_f0(f0: f32) -> f32 {
    let root = sqrt(clamp(f0, 0.0, 0.99));
    return (1.0 + root) / (1.0 - root);
}

/// The unpolarised dielectric Fresnel reflectance, from the Fresnel equations.
fn dielectric_fresnel_value(cosine: f32, eta: f32) -> f32 {
    let eta_cos_theta_t_sq = eta * eta - (1.0 - cosine * cosine);
    if eta_cos_theta_t_sq <= 0.0 {
        return 1.0;
    }
    let c = abs(cosine);
    let cos_theta_t = -sqrt(eta_cos_theta_t_sq) / eta;
    let r_s = (c + eta * cos_theta_t) / (c - eta * cos_theta_t);
    let r_p = (cos_theta_t + eta * c) / (eta * c - cos_theta_t);
    return 0.5 * (r_s * r_s + r_p * r_p);
}

/// The average single-scattering dielectric Fresnel fit Cycles uses for energy
/// compensation.
fn fresnel_dielectric_fss(eta: f32) -> f32 {
    if eta < 1.0 {
        return 0.997118 + eta * (0.1014 - eta * (0.965241 + eta * 0.130607));
    }
    return (eta - 1.0) / (4.08567 + 1.00071 * eta);
}

/// The exact dielectric Fresnel remapped through Generalized Schlick.
fn generalized_schlick_fresnel(cosine: f32, eta: f32, f0: f32) -> f32 {
    let f_real = dielectric_fresnel_value(cosine, eta);
    let f0_real = f0_from_ior(eta);
    let s = clamp((f_real - f0_real) / (1.0 - f0_real), 0.0, 1.0);
    return f0 + (1.0 - f0) * s;
}

/// The F82-Tint conductor Fresnel with a white tint, which reduces to
/// Schlick's polynomial.
fn conductor_fresnel(cosine: f32, f0: vec3f) -> vec3f {
    let s = clamp(1.0 - clamp(cosine, 0.0, 1.0), 0.0, 1.0);
    let s2 = s * s;
    let s5 = s2 * s2 * s;
    let base = clamp(f0, vec3f(0.0), vec3f(1.0));
    return clamp(base + (vec3f(1.0) - base) * s5, vec3f(0.0), vec3f(1.0));
}

fn conductor_fss(f0: vec3f) -> vec3f {
    let base = clamp(f0, vec3f(0.0), vec3f(1.0));
    return base + (vec3f(1.0) - base) * (1.0 / 21.0);
}

fn darkening_from_fss(fss: f32, eavg: f32, missing: f32, energy_scale: f32) -> f32 {
    if fss == 1.0 {
        return 1.0;
    }
    let fms = fss * eavg / (1.0 - fss * (1.0 - eavg));
    return (1.0 + fms * missing) / energy_scale;
}

fn average3(value: vec3f) -> f32 {
    return (value.x + value.y + value.z) * (1.0 / 3.0);
}

struct PrincipledClosure {
    roughness: f32,
    eta: f32,
    f0: f32,
    has_dielectric: f32,
    dielectric_weight: f32,
    metal_weight: vec3f,
    metal_f0: vec3f,
    energy_scale: f32,
    diffuse_albedo: vec3f,
    specular_energy: vec3f,
    dielectric_layer_albedo: f32,
    diffuse_sample_weight: f32,
    dielectric_sample_weight: f32,
    metal_sample_weight: f32,
    dielectric_layer: f32,
    metal_layer: f32,
}

/// The index and the F0 of a dielectric after its specular factor. A tint still
/// multiplies the F0, so it can be above one here.
fn scaled_dielectric(ior_in: f32, specular_factor: f32) -> vec2f {
    let ior = max(ior_in, 1.0e-5);
    let factor = max(specular_factor, 0.0);
    let f0 = f0_from_ior(ior);
    if factor == 1.0 {
        return vec2f(ior, f0);
    }
    let scaled = f0 * factor;
    let eta = ior_from_f0(scaled);
    return vec2f(select(eta, 1.0 / eta, ior < 1.0), scaled);
}

/// The dielectric specular parameters: eta, F0, Fss and presence.
fn dielectric_specular_params(ior_in: f32, specular_factor: f32) -> vec4f {
    let scaled = scaled_dielectric(ior_in, specular_factor);
    let eta = scaled.x;
    let f0_clamped = gsaturate(scaled.y);
    let f0_real = f0_from_ior(eta);
    let fss_real = fresnel_dielectric_fss(eta);
    let s = clamp((fss_real - f0_real) / (1.0 - f0_real), 0.0, 1.0);
    let fss = f0_clamped + (1.0 - f0_clamped) * s;
    let present = select(0.0, 1.0, eta != 1.0);
    return vec4f(eta, f0_clamped, fss, present);
}

// ---- General Principled closure stack ----
struct GeneralLobe {
    kind: u32,
    weight: vec3f,
    sample_weight: f32,
    normal: vec3f,
    tangent: vec3f,
    bitangent: vec3f,
    transform_a: f32,
    transform_b: f32,
    oren: GOrenParam,
    bsdf: GMicroBsdf,
    stored_normal: vec3f,
    ss_albedo: vec3f,
    ss_radius: vec3f,
    ss_ior: f32,
    ss_alpha: f32,
    ss_anisotropy: f32,
    ss_method: u32,
};
fn lobe_base(kind: u32, weight: vec3f, sample_weight: f32, normal: vec3f) -> GeneralLobe {
    var lobe: GeneralLobe;
    lobe.kind = kind;
    lobe.weight = weight;
    lobe.sample_weight = sample_weight;
    lobe.normal = normal;
    return lobe;
}
struct GeneralClosure {
    // Every optional lobe at once: sheen, coat, metal, up to two
    // transmission lobes, dielectric, up to two subsurface and diffuse.
    layers: array<GeneralLobe, 9>,
    layer_count: u32,
    alpha: f32,
    transparent: vec3f,
    emission: vec3f,
    diffuse_albedo: vec3f,
    specular_energy: vec3f,
    roughness: f32,
    total_sample_weight: f32,
    stack_weight: vec3f,
    eta: f32,
    f0: f32,
    has_dielectric: bool,
    dielectric_weight: f32,
    dielectric_layer_albedo: f32,
    metal_weight: vec3f,
    metal_f0: vec3f,
    metal_f82_b: vec3f,
    transmission_ior: f32,
    transmission_backfacing: bool,
    dispersion_inv_abbe: f32,
    has_dispersion: bool,
    diffuse_sample_weight: f32,
    dielectric_sample_weight: f32,
    metal_sample_weight: f32,
};
fn empty_closure() -> GeneralClosure {
    var c: GeneralClosure;
    c.alpha = 1.0;
    c.stack_weight = vec3f(1.0);
    c.eta = 1.0;
    c.transmission_ior = 1.0;
    return c;
}
fn gclamp_color(value: vec3f, upper: vec3f) -> vec3f {
    return clamp(value, vec3f(0.0), max(upper, vec3f(0.0)));
}
// #if ANISOTROPY
fn grotate_around_axis(p: vec3f, axis: vec3f, angle: f32) -> vec3f {
    let c = cos(angle);
    let s = sin(angle);
    let om = 1.0 - c;
    return vec3f(
        (c + om * axis.x * axis.x) * p.x
            + (om * axis.x * axis.y - axis.z * s) * p.y
            + (om * axis.x * axis.z + axis.y * s) * p.z,
        (om * axis.x * axis.y + axis.z * s) * p.x
            + (c + om * axis.y * axis.y) * p.y
            + (om * axis.y * axis.z - axis.x * s) * p.z,
        (om * axis.x * axis.z - axis.y * s) * p.x
            + (om * axis.y * axis.z + axis.x * s) * p.y
            + (c + om * axis.z * axis.z) * p.z,
    );
}
// #endif
fn gvalid_reflection_normal(geometric: vec3f, view: vec3f, n: vec3f) -> vec3f {
    let diff = geometric - n;
    if dot(diff, diff) < 1.0e-12 {
        return n;
    }
    return ensure_valid_specular_reflection(geometric, view, n);
}
struct GSubsurfaceSetup {
    weight: vec3f,
    diffuse_weight: vec3f,
    channels: u32,
    sample_weight: f32,
    normal: vec3f,
    radius: vec3f,
};
// #if SUBSURFACE
fn gdipole_rd(alpha_prime: f32, fourthird_a: f32) -> f32 {
    let s = sqrt(3.0 * (1.0 - alpha_prime));
    return 0.5 * alpha_prime * (1.0 + exp(-fourthird_a * s)) * exp(-s);
}
// #endif
// #if SUBSURFACE
fn gdipole_alpha_prime(rd: f32, fourthird_a: f32) -> f32 {
    if rd < 1.0e-4 {
        return 0.0;
    }
    if rd >= 0.995 {
        return 0.999999;
    }
    var x0 = 0.0;
    var x1 = 1.0;
    var xmid = 0.5;
    for (var i = 0u; i < 12u; i = i + 1u) {
        xmid = 0.5 * (x0 + x1);
        if gdipole_rd(xmid, fourthird_a) < rd {
            x0 = xmid;
        } else {
            x1 = xmid;
        }
    }
    return xmid;
}
// #endif
// #if SUBSURFACE
fn gsubsurface_setup(
    method: u32, closure_weight: vec3f, radius_in: vec3f, scale: f32,
    clamped_base: vec3f, normal: vec3f, roughness: f32, ior_in: f32,
    anisotropy_in: f32, diffuse_ancestor: bool
) -> GSubsurfaceSetup {
    var radius = max(radius_in * scale, vec3f(0.0));
    let ior = clamp(ior_in, 1.01, 3.8);
    var weight = closure_weight;
    var diffuse_weight = vec3f(0.0);
    var channels = 3u;
    if method == 1u && diffuse_ancestor {
        channels = 0u;
        diffuse_weight = closure_weight;
    } else {
        for (var c = 0u; c < 3u; c = c + 1u) {
            if radius[c] < BSSRDF_MIN_RADIUS {
                diffuse_weight[c] = weight[c];
                weight[c] = 0.0;
                radius[c] = 0.0;
                channels = channels - 1u;
            }
        }
    }
    let sample_weight = average3(weight) * f32(channels);
    if channels > 0u {
        if method == 1u || method == 2u {
            radius = radius * (0.25 / PI);
        }
        // #if SUBSURFACE_SKIN
        else if method == 3u {
            let inv_eta = 1.0 / ior;
            let f_dr = inv_eta * (-1.44 * inv_eta + 0.710) + 0.668 + 0.0636 * ior;
            let fourthird_a = (4.0 / 3.0) * (1.0 + f_dr) / (1.0 - f_dr);
            for (var c = 0u; c < 3u; c = c + 1u) {
                let alpha_prime = gdipole_alpha_prime(clamped_base[c], fourthird_a);
                radius[c] = radius[c] * sqrt(3.0 * (1.0 - alpha_prime));
            }
        }
        // #endif
    }
    return GSubsurfaceSetup(weight, diffuse_weight, channels, sample_weight, normal, radius);
}
// #endif

fn general_closure(
    material: Material, sample: PrincipledSample, alpha: f32,
    normal_in: vec3f, geometric_normal: vec3f, view_in: vec3f,
    tangent_in: vec3f, has_tangent: bool, backfacing: bool, specular_transport: bool,
    wavelength_um: f32, diffuse_ancestor: bool
) -> GeneralClosure {
    var c = empty_closure();
    var normal = gsafe_normalize_fallback(normal_in, vec3f(0.0, 0.0, 1.0));
    if sample.normal_valid {
        normal = gsafe_normalize_fallback(sample.normal_override, normal);
    }
    let view = gsafe_normalize_fallback(view_in, vec3f(0.0, 0.0, 1.0));
    let view_cosine = clamp(dot(normal, view), 0.0, 1.0);
    let roughness = gsaturate(sample.roughness);
    let base_color = max(sample.base, vec3f(0.0));
    let clamped_base = min(base_color, vec3f(1.0));
    let metal_f0 = clamped_base;
    let specular_tint = max(sample.specular_tint, vec3f(0.0));
    let legacy_energy = ggx_energy_terms(roughness, view_cosine);
    let specular = dielectric_specular_params(max(material.alpha.w, 1.0e-5), sample.specular_factor);
    c.alpha = alpha;
    c.eta = specular.x;
    c.f0 = specular.y;
    c.metal_f0 = metal_f0;
    c.roughness = roughness;
    // #if GENERAL_ALPHA
    if alpha < 1.0 {
        let transparent = 1.0 - alpha;
        if transparent >= CLOSURE_WEIGHT_CUTOFF {
            c.transparent = vec3f(transparent);
        }
    }
    // #endif
    var weight = vec3f(alpha);
    let coat_weight_raw = max(sample.coat_weight, 0.0);
    let sheen_weight_raw = max(sample.sheen_weight, 0.0);
    let coat_normal_raw = select(
        normal,
        gsafe_normalize_fallback(sample.coat_normal_override, normal),
        sample.coat_normal_valid,
    );
    let valid_normal = gvalid_reflection_normal(geometric_normal, view, normal);

    // First layer: sheen.
    // #if SHEEN
    if specular_transport && sheen_weight_raw > CLOSURE_WEIGHT_CUTOFF {
        let sheen_tint = max(sample.sheen_tint, vec3f(0.0));
        let sheen_roughness = gsaturate(sample.sheen_roughness);
        let sheen_normal = gsafe_normalize_fallback(
            normal + (coat_normal_raw - normal) * gsaturate(coat_weight_raw), normal
        );
        let closure_weight = sheen_tint * sheen_weight_raw * weight;
        if average3(closure_weight) >= CLOSURE_WEIGHT_CUTOFF {
            let ltc = gsheen_setup(sheen_normal, view, sheen_roughness);
            if ltc.valid {
                let layer_weight = closure_weight * ltc.albedo;
                let sample_weight = average3(layer_weight);
                let layer_albedo = vec3f(max(layer_weight.x, max(layer_weight.y, layer_weight.z)));
                weight = gclamp_color(weight - layer_albedo, weight);
                var lobe = lobe_base(2u, layer_weight, sample_weight, ltc.normal);
                lobe.tangent = ltc.tangent;
                lobe.bitangent = ltc.bitangent;
                lobe.transform_a = ltc.transform_a;
                lobe.transform_b = ltc.transform_b;
                c.layers[c.layer_count] = lobe;
                c.layer_count = c.layer_count + 1u;
            }
        }
    }
    // #endif

    // Second layer: coat.
    // #if COAT
    if specular_transport && coat_weight_raw > CLOSURE_WEIGHT_CUTOFF {
        let coat_tint = max(sample.coat_tint, vec3f(0.0));
        let coat_ior = max(sample.coat_ior, 1.0);
        let coat_normal = gvalid_reflection_normal(geometric_normal, view, coat_normal_raw);
        let coat_roughness = gsaturate(sample.coat_roughness);
        let coat_weight_before = coat_weight_raw * weight;
        var tint_at_view = coat_tint;
        // #if COAT_TINT
        if any(coat_tint != vec3f(1.0)) {
            let cos_ni = dot(view, coat_normal);
            tint_at_view = gslab_color_at_angle(coat_tint, cos_ni, coat_ior);
        }
        // #endif
        var bsdf = micro_make(coat_normal, vec3f(0.0), false, coat_roughness * coat_roughness, coat_roughness * coat_roughness, coat_ior, false, 1u);
        let cos_ni = dot(coat_normal, view);
        var estimate = vec3f(0.0);
        var closure_weight = vec3f(0.0);
        var sample_weight = 0.0;
        if average3(coat_weight_before) >= CLOSURE_WEIGHT_CUTOFF {
            estimate = micro_estimate_coat(bsdf, view);
            let initial = average3(coat_weight_before);
            let preserve = micro_preserve_dielectric(bsdf, cos_ni, vec3f(gfresnel_dielectric_fss(coat_ior)));
            closure_weight = coat_weight_before * preserve.darkening;
            sample_weight = initial * average3(estimate) * preserve.average;
            bsdf.energy_scale = preserve.energy_scale;
            let lobe = lobe_base(3u, closure_weight, sample_weight, coat_normal);
            var with_bsdf = lobe;
            with_bsdf.bsdf = bsdf;
            c.layers[c.layer_count] = with_bsdf;
            c.layer_count = c.layer_count + 1u;
        }
        let layer_albedo = (vec3f(1.0) - tint_at_view * (vec3f(1.0) - estimate)) * coat_weight_before;
        weight = gclamp_color(weight - layer_albedo, weight);
    }
    // #endif

    // Emission is attenuated by alpha, sheen and coat.
    let raw_emission = sample.emission_color * sample.emission_strength;
    if any(raw_emission != vec3f(0.0)) {
        c.emission = raw_emission * weight;
    }

    let anisotropic = gsaturate(sample.anisotropic);
    // #if THIN_FILM
    let thinfilm_thickness = sample.thin_film_thickness;
    let thinfilm_ior = select(0.0, max(sample.thin_film_ior, 1.0e-5), thinfilm_thickness > THINFILM_THICKNESS_CUTOFF);
    let thinfilm = GThinFilm(thinfilm_thickness, thinfilm_ior);
    // #else
    let thinfilm_thickness = 0.0;
    let thinfilm_ior = 0.0;
    let thinfilm = GThinFilm(0.0, 0.0);
    // #endif
    var alpha_x = roughness * roughness;
    var alpha_y = roughness * roughness;
    var tangent = tangent_in;
    var tangent_present = has_tangent;
    // #if ANISOTROPY
    if anisotropic > 0.0 {
        if !tangent_present {
            tangent = gmake_orthonormals(normal)[0];
            tangent_present = true;
        }
        let aspect = sqrt(max(1.0 - anisotropic * 0.9, 0.0));
        alpha_x = alpha_x / aspect;
        alpha_y = alpha_y * aspect;
        if sample.anisotropic_rotation != 0.0 {
            tangent = grotate_around_axis(tangent, normal, sample.anisotropic_rotation * 2.0 * PI);
        }
    }
    // #endif
    alpha_x = gsaturate(alpha_x);
    alpha_y = gsaturate(alpha_y);

    // Metallic component.
    var metal_estimate = vec3f(0.0);
    // #if GENERAL_METAL
    let metallic = gsaturate(sample.metallic);
    if metallic > CLOSURE_WEIGHT_CUTOFF {
        if specular_transport {
            let metal_weight_before = metallic * weight;
            if average3(metal_weight_before) >= CLOSURE_WEIGHT_CUTOFF {
                let f82_tint = min(specular_tint, vec3f(1.0));
                let b = gfresnel_f82tint_b(clamped_base, f82_tint);
                c.metal_f82_b = b;
                var bsdf = micro_make(valid_normal, tangent, tangent_present, alpha_x, alpha_y, 1.0, false, 3u);
                bsdf.film_thickness = thinfilm.thickness;
                bsdf.film_ior = thinfilm.ior;
                bsdf.f0 = clamped_base;
                bsdf.b = b;
                let cos_ni = dot(valid_normal, view);
                let estimate = micro_estimate_metal(bsdf, view);
                let initial = average3(metal_weight_before);
                let preserve = micro_preserve_dielectric(bsdf, cos_ni, gfresnel_f82_fss(clamped_base, b));
                let preserved_weight = metal_weight_before * preserve.darkening;
                let sample_weight = initial * average3(estimate) * preserve.average;
                bsdf.energy_scale = preserve.energy_scale;
                var lobe = lobe_base(3u, preserved_weight, sample_weight, valid_normal);
                lobe.bsdf = bsdf;
                c.layers[c.layer_count] = lobe;
                c.layer_count = c.layer_count + 1u;
                c.metal_weight = preserved_weight;
                c.metal_sample_weight = sample_weight;
                c.metal_f0 = clamped_base;
                metal_estimate = estimate;
            }
        }
        weight = weight * (1.0 - metallic);
    }
    // #endif

    // Transmission component.
    let transmission_weight = gsaturate(sample.transmission_weight);
    // #if TRANSMISSION
    if transmission_weight > CLOSURE_WEIGHT_CUTOFF {
        if specular_transport {
            let trans_weight_spectrum = transmission_weight * weight;
            let cos_theta_i = dot(valid_normal, view);
            let ior = max(material.alpha.w, 1.0e-5);
            // #if THIN_WALL
            if sample.thin_wall {
                let fresnel = gthin_glass_fresnel(ior, specular_tint, clamped_base, thinfilm, cos_theta_i);
                let reflection_closure_weight = fresnel.reflectance * trans_weight_spectrum;
                var reflected_weight = reflection_closure_weight;
                if average3(reflection_closure_weight) >= CLOSURE_WEIGHT_CUTOFF {
                    var bsdf = micro_make(valid_normal, vec3f(0.0), false, roughness * roughness, roughness * roughness, 1.0, false, 0u);
                    let initial = average3(reflection_closure_weight);
                    // Cycles leaves a tint above one here and in the slab itself,
                    // where it gives negative light.
                    let preserve = micro_preserve_dielectric(bsdf, cos_theta_i, min(specular_tint, vec3f(1.0)));
                    reflected_weight = reflection_closure_weight * preserve.darkening;
                    bsdf.energy_scale = preserve.energy_scale;
                    let sample_weight = initial * preserve.average;
                    var lobe = lobe_base(3u, reflected_weight, sample_weight, valid_normal);
                    lobe.bsdf = bsdf;
                    c.layers[c.layer_count] = lobe;
                    c.layer_count = c.layer_count + 1u;
                }
                let transmission_closure_weight = fresnel.transmittance * trans_weight_spectrum;
                let transmission_alpha = gthin_glass_transmission_alpha(roughness * roughness, ior);
                if galpha_almost_specular(transmission_alpha, transmission_alpha) {
                    if average3(transmission_closure_weight) >= CLOSURE_WEIGHT_CUTOFF {
                        c.transparent = c.transparent + transmission_closure_weight;
                    }
                } else if average3(transmission_closure_weight) >= CLOSURE_WEIGHT_CUTOFF {
                    var bsdf = micro_make(-valid_normal, vec3f(0.0), false, transmission_alpha, transmission_alpha, 1.0, false, 0u);
                    let preserve = micro_preserve_dielectric(bsdf, cos_theta_i, vec3f(1.0));
                    bsdf.energy_scale = preserve.energy_scale;
                    let sample_weight = average3(transmission_closure_weight);
                    var lobe = lobe_base(4u, transmission_closure_weight, sample_weight, -valid_normal);
                    lobe.bsdf = bsdf;
                    c.layers[c.layer_count] = lobe;
                    c.layer_count = c.layer_count + 1u;
                }
                c.transmission_ior = ior;
                c.transmission_backfacing = false;
            } else {
            // #else
            {
            // #endif
                // #if DISPERSION
                let dispersion_scale = gsaturate(sample.dispersion_scale);
                let abbe = max(sample.dispersion_abbe, 0.0);
                let inv_abbe = gsafe_divide(dispersion_scale, abbe);
                // #else
                let inv_abbe = 0.0;
                // #endif
                let original_ior = ior;
                var effective_ior = select(original_ior, 1.0 / original_ior, backfacing);
                // #if DISPERSION
                if inv_abbe != 0.0 && wavelength_um > 0.0 {
                    effective_ior = gglass_ior_at_wavelength(original_ior, inv_abbe, wavelength_um, backfacing);
                    c.has_dispersion = true;
                } else if inv_abbe != 0.0 {
                    c.has_dispersion = true;
                }
                // #endif
                let glass_film_ior = select(thinfilm_ior, thinfilm_ior * effective_ior, backfacing);
                let glass_film = GThinFilm(thinfilm.thickness, glass_film_ior);
                let f0 = min(specular_tint * f0_from_ior(original_ior), vec3f(1.0));
                let trans_tint = sqrt(max(clamped_base, vec3f(0.0)));
                var bsdf = micro_make(valid_normal, tangent, tangent_present, alpha_x, alpha_y, effective_ior, true, 2u);
                bsdf.film_thickness = glass_film.thickness;
                bsdf.film_ior = glass_film.ior;
                bsdf.tint_reflect = vec3f(1.0);
                bsdf.tint_trans = trans_tint;
                bsdf.f0 = f0;
                bsdf.f90 = vec3f(1.0);
                let initial = average3(trans_weight_spectrum);
                if initial >= CLOSURE_WEIGHT_CUTOFF {
                    let estimate = micro_estimate_film(bsdf, view, true, true);
                    var fss = trans_tint;
                    if all(trans_tint == vec3f(0.0)) {
                        let f0_real = f0_from_ior(effective_ior);
                        let s = gsaturate((gfresnel_dielectric_fss(effective_ior) - f0_real) / (1.0 - f0_real));
                        fss = f0 + (vec3f(1.0) - f0) * s;
                    }
                    let preserve = micro_preserve_glass(bsdf, dot(valid_normal, view), fss);
                    let preserved_weight = trans_weight_spectrum * preserve.darkening;
                    let sample_weight = initial * average3(estimate) * preserve.average;
                    bsdf.energy_scale = preserve.energy_scale;
                    var lobe = lobe_base(3u, preserved_weight, sample_weight, valid_normal);
                    lobe.bsdf = bsdf;
                    c.layers[c.layer_count] = lobe;
                    c.layer_count = c.layer_count + 1u;
                }
                c.transmission_ior = effective_ior;
                c.transmission_backfacing = backfacing;
                c.dispersion_inv_abbe = inv_abbe;
            }
        }
        weight = weight * (1.0 - transmission_weight);
    }
    // #endif

    // Dielectric specular component.
    let scaled = scaled_dielectric(material.alpha.w, sample.specular_factor);
    let eta = scaled.x;
    let f0_tinted = min(specular_tint * scaled.y, vec3f(1.0));
    let active_dielectric = eta != 1.0 || thinfilm_thickness > THINFILM_THICKNESS_CUTOFF;
    if specular_transport && active_dielectric {
        if average3(weight) >= CLOSURE_WEIGHT_CUTOFF {
            var bsdf = micro_make(valid_normal, tangent, tangent_present, alpha_x, alpha_y, eta, false, 2u);
            bsdf.film_thickness = thinfilm.thickness;
            bsdf.film_ior = thinfilm.ior;
            bsdf.tint_reflect = vec3f(1.0);
            bsdf.tint_trans = vec3f(0.0);
            bsdf.f0 = f0_tinted;
            bsdf.f90 = vec3f(1.0);
            let estimate = micro_estimate_film(bsdf, view, true, false);
            let initial = average3(weight);
            let sample_before = initial * average3(estimate);
            let f0_real = f0_from_ior(eta);
            let denominator = 1.0 - f0_real;
            let s = select(0.0, gsaturate((gfresnel_dielectric_fss(eta) - f0_real) / denominator), denominator != 0.0);
            let fss = f0_tinted + (vec3f(1.0) - f0_tinted) * s;
            let preserve = micro_preserve_dielectric(bsdf, dot(valid_normal, view), fss);
            let closure_weight = weight * preserve.darkening;
            let sample_weight = sample_before * preserve.average;
            bsdf.energy_scale = preserve.energy_scale;
            let layer_albedo = closure_weight * max(estimate.x, max(estimate.y, estimate.z));
            c.has_dielectric = true;
            c.dielectric_weight = average3(closure_weight);
            c.dielectric_layer_albedo = average3(layer_albedo);
            c.dielectric_sample_weight = sample_weight;
            var lobe = lobe_base(3u, closure_weight, sample_weight, valid_normal);
            lobe.bsdf = bsdf;
            c.layers[c.layer_count] = lobe;
            c.layer_count = c.layer_count + 1u;
            weight = gclamp_color(weight - layer_albedo, weight);
        }
    }

    // Subsurface component.
    let subsurface_weight = gsaturate(sample.subsurface_weight);
    // #if SUBSURFACE
    if subsurface_weight > CLOSURE_WEIGHT_CUTOFF {
        let anisotropy = sample.subsurface_anisotropy;
        let closure_weight = clamped_base * (subsurface_weight * weight);
        // #if THIN_WALL
        if sample.thin_wall {
            let diffuse_roughness = gsaturate(sample.diffuse_roughness);
            let reflection_weight = closure_weight * gsaturate(0.5 * (1.0 - anisotropy));
            let transmission_weight_sub = closure_weight * gsaturate(0.5 * (1.0 + anisotropy));
            if average3(reflection_weight) >= CLOSURE_WEIGHT_CUTOFF || average3(transmission_weight_sub) >= CLOSURE_WEIGHT_CUTOFF {
                if diffuse_roughness < 1.0e-5 {
                    if average3(reflection_weight) >= CLOSURE_WEIGHT_CUTOFF {
                        let lobe = lobe_base(0u, reflection_weight, average3(reflection_weight), normal);
                        c.layers[c.layer_count] = lobe;
                        c.layer_count = c.layer_count + 1u;
                    }
                    if average3(transmission_weight_sub) >= CLOSURE_WEIGHT_CUTOFF {
                        let lobe = lobe_base(5u, transmission_weight_sub, average3(transmission_weight_sub), normal);
                        c.layers[c.layer_count] = lobe;
                        c.layer_count = c.layer_count + 1u;
                    }
                } else {
                    let param = goren_param(clamped_base, dot(normal, view), diffuse_roughness);
                    if average3(reflection_weight) >= CLOSURE_WEIGHT_CUTOFF {
                        var lobe = lobe_base(1u, reflection_weight, average3(reflection_weight), normal);
                        lobe.oren = param;
                        c.layers[c.layer_count] = lobe;
                        c.layer_count = c.layer_count + 1u;
                    }
                    if average3(transmission_weight_sub) >= CLOSURE_WEIGHT_CUTOFF {
                        var lobe = lobe_base(6u, transmission_weight_sub, average3(transmission_weight_sub), -normal);
                        lobe.stored_normal = -normal;
                        lobe.oren = param;
                        c.layers[c.layer_count] = lobe;
                        c.layer_count = c.layer_count + 1u;
                    }
                }
            }
        } else if average3(closure_weight) >= CLOSURE_WEIGHT_CUTOFF {
        // #else
        if average3(closure_weight) >= CLOSURE_WEIGHT_CUTOFF {
        // #endif
            let ior_for_subsurface = select(eta, sample.subsurface_ior, sample.subsurface_method == 3u);
            let setup = gsubsurface_setup(
                sample.subsurface_method, closure_weight, sample.subsurface_radius, sample.subsurface_scale,
                clamped_base, valid_normal, roughness, ior_for_subsurface, anisotropy, diffuse_ancestor
            );
            if average3(setup.diffuse_weight) >= CLOSURE_WEIGHT_CUTOFF {
                let lobe = lobe_base(0u, setup.diffuse_weight, average3(setup.diffuse_weight), setup.normal);
                c.layers[c.layer_count] = lobe;
                c.layer_count = c.layer_count + 1u;
            }
            if setup.sample_weight > 0.0 {
                var lobe = lobe_base(7u, setup.weight, setup.sample_weight, setup.normal);
                lobe.stored_normal = setup.radius;
                lobe.ss_albedo = clamped_base;
                lobe.ss_radius = setup.radius;
                lobe.ss_ior = clamp(ior_for_subsurface, 1.01, 3.8);
                lobe.ss_alpha = select(roughness * roughness, 1.0, sample.subsurface_method == 3u);
                lobe.ss_anisotropy = select(
                    clamp(anisotropy, -0.99, 0.9),
                    clamp(anisotropy, -0.99, 0.99),
                    sample.subsurface_method == 0u,
                );
                lobe.ss_method = sample.subsurface_method;
                c.layers[c.layer_count] = lobe;
                c.layer_count = c.layer_count + 1u;
            }
        }
    }
    // #endif

    // Diffuse component.
    let diffuse_roughness = gsaturate(sample.diffuse_roughness);
    let diffuse_weight = base_color * ((1.0 - subsurface_weight) * weight);
    // #if DIFFUSE_ROUGHNESS
    if diffuse_roughness < 1.0e-5 {
        // #endif
        if average3(diffuse_weight) >= CLOSURE_WEIGHT_CUTOFF {
            let lobe = lobe_base(0u, diffuse_weight, average3(diffuse_weight), normal);
            c.layers[c.layer_count] = lobe;
            c.layer_count = c.layer_count + 1u;
        }
        // #if DIFFUSE_ROUGHNESS
    } else {
        let param = goren_param(base_color, dot(normal, view), diffuse_roughness);
        if average3(diffuse_weight) >= CLOSURE_WEIGHT_CUTOFF {
            var lobe = lobe_base(1u, diffuse_weight, average3(diffuse_weight), normal);
            lobe.oren = param;
            c.layers[c.layer_count] = lobe;
            c.layer_count = c.layer_count + 1u;
        }
    }
    // #endif
    c.diffuse_albedo = diffuse_weight;
    c.diffuse_sample_weight = average3(diffuse_weight);
    c.stack_weight = weight;
    c.specular_energy = vec3f(c.dielectric_layer_albedo) + c.metal_weight * metal_estimate;
    var total = 0.0;
    for (var i = 0u; i < c.layer_count; i = i + 1u) {
        total = total + c.layers[i].sample_weight;
    }
    c.total_sample_weight = total;
    return c;
}

fn material_is_general(material: Material) -> bool {
    if any(material.spec.rgb != vec3f(1.0)) || material.spec.w >= 1.0e-5 {
        return true;
    }
    if material.general.x != 0.0 || material.general.z >= CLOSURE_WEIGHT_CUTOFF {
        return true;
    }
    if material.dispersion.z >= CLOSURE_WEIGHT_CUTOFF || material.subsurface_params.z >= CLOSURE_WEIGHT_CUTOFF {
        return true;
    }
    if material.sheen.x >= CLOSURE_WEIGHT_CUTOFF || material.sheen2.y > THINFILM_THICKNESS_CUTOFF {
        return true;
    }
    if any(material.params.yzw != vec3f(0.0)) {
        return true;
    }
    if material.normal.w > 0.5 || material.coat_normal.w > 0.5 {
        return true;
    }
    if material.emissive_meta.x != NO_TEXTURE || material.specular_meta.x != NO_TEXTURE || material.specular_color_meta.x != NO_TEXTURE || material.transmission_meta.x != NO_TEXTURE || material.coat_weight_meta.x != NO_TEXTURE || material.coat_roughness_meta.x != NO_TEXTURE || material.sheen_color_meta.x != NO_TEXTURE || material.sheen_roughness_meta.x != NO_TEXTURE {
        return true;
    }
    return false;
}

struct GLayerEval { eval: vec3f, pdf: f32 }
fn lobe_eval(lobe: GeneralLobe, wi: vec3f, wo: vec3f) -> GLayerEval {
    // #if SUBSURFACE
    if lobe.kind == 7u {
        return GLayerEval(vec3f(0.0), 0.0);
    }
    // #endif
    if lobe.kind == 0u {
        let cos_no = dot(lobe.normal, wo);
        if cos_no <= 0.0 { return GLayerEval(vec3f(0.0), 0.0); }
        let value = cos_no / PI;
        return GLayerEval(lobe.weight * value, value);
    }
    // #if DIFFUSE_ROUGHNESS
    if lobe.kind == 1u {
        let cos_no = dot(lobe.normal, wo);
        if cos_no <= 0.0 { return GLayerEval(vec3f(0.0), 0.0); }
        let pdf = cos_no / PI;
        let intensity = goren_intensity(lobe.oren, lobe.normal, wi, wo);
        return GLayerEval(lobe.weight * intensity, pdf);
    }
    // #endif
    // #if SHEEN
    if lobe.kind == 2u {
        let local = vec3f(dot(lobe.tangent, wo), dot(lobe.bitangent, wo), dot(lobe.normal, wo));
        let value = sheen_eval_local_g(lobe.transform_a, lobe.transform_b, local);
        return GLayerEval(lobe.weight * value, value);
    }
    // #endif
    if lobe.kind == 3u || lobe.kind == 4u {
        var incoming = wi;
        if lobe.kind == 4u {
            incoming = greflect(wi, lobe.bsdf.normal);
        }
        let result = micro_eval(lobe.bsdf, incoming, wo);
        return GLayerEval(lobe.weight * result.eval, result.pdf);
    }
    // #if THIN_WALL
    if lobe.kind == 5u {
        let cos_no = max(-dot(lobe.normal, wo), 0.0);
        let value = cos_no / PI;
        if value <= 0.0 { return GLayerEval(vec3f(0.0), 0.0); }
        return GLayerEval(lobe.weight * value, value);
    }
    let reflected = greflect(wi, lobe.stored_normal);
    let cos_no = dot(lobe.stored_normal, wo);
    if cos_no <= 0.0 { return GLayerEval(vec3f(0.0), 0.0); }
    let pdf = cos_no / PI;
    let intensity = goren_intensity(lobe.oren, lobe.stored_normal, reflected, wo);
    return GLayerEval(lobe.weight * intensity, pdf);
    // #else
    return GLayerEval(vec3f(0.0), 0.0);
    // #endif
}
struct GLayerSample {
    wo: vec3f,
    eval: vec3f,
    pdf: f32,
    eta: f32,
    transmitted: bool,
    singular: bool,
    valid: bool,
};
fn lobe_sample(lobe: GeneralLobe, wi: vec3f, ng: vec3f, rand: vec3f) -> GLayerSample {
    let rand2 = vec2f(rand.x, rand.y);
    // #if SUBSURFACE
    if lobe.kind == 7u {
        return GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false);
    }
    // #endif
    if lobe.kind == 0u {
        let wo = gsample_cos_hemisphere(lobe.normal, rand2);
        if dot(ng, wo) <= 0.0 { return GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false); }
        let pdf = dot(lobe.normal, wo) / PI;
        return GLayerSample(wo, lobe.weight * pdf, pdf, 1.0, false, false, true);
    }
    // #if DIFFUSE_ROUGHNESS
    if lobe.kind == 1u {
        let wo = gsample_cos_hemisphere(lobe.normal, rand2);
        if dot(ng, wo) <= 0.0 { return GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false); }
        let pdf = dot(lobe.normal, wo) / PI;
        let intensity = goren_intensity(lobe.oren, lobe.normal, wi, wo);
        return GLayerSample(wo, lobe.weight * intensity, pdf, 1.0, false, false, true);
    }
    // #endif
    // #if SHEEN
    if lobe.kind == 2u {
        let disk = gsample_uniform_disk(rand2);
        let disk_z = gsafe_sqrt(1.0 - dot(disk, disk));
        let local = normalize(vec3f(disk.x - disk_z * lobe.transform_b, disk.y, disk_z * lobe.transform_a));
        let wo = lobe.tangent * local.x + lobe.bitangent * local.y + lobe.normal * local.z;
        if dot(ng, wo) <= 0.0 { return GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false); }
        let value = sheen_eval_local_g(lobe.transform_a, lobe.transform_b, local);
        return GLayerSample(wo, lobe.weight * value, value, 1.0, false, false, true);
    }
    // #endif
    if lobe.kind == 3u || lobe.kind == 4u {
        let transmitted = lobe.kind == 4u;
        if transmitted && galpha_almost_specular(lobe.bsdf.alpha_x, lobe.bsdf.alpha_y) {
            return GLayerSample(-wi, lobe.weight * 1.0e6, 1.0e6, 1.0, true, true, true);
        }
        var incoming = wi;
        var geometric = ng;
        if transmitted {
            incoming = greflect(wi, lobe.bsdf.normal);
            geometric = -ng;
        }
        let sample = micro_sample(lobe.bsdf, geometric, incoming, rand);
        if !sample.valid { return GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false); }
        return GLayerSample(
            sample.wo,
            lobe.weight * sample.eval,
            sample.pdf,
            select(sample.eta, 1.0, transmitted),
            transmitted || sample.transmitted,
            sample.singular,
            true,
        );
    }
    // #if THIN_WALL
    if lobe.kind == 5u {
        let wo = gsample_cos_hemisphere(-lobe.normal, rand2);
        if dot(ng, wo) >= 0.0 { return GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false); }
        let pdf = dot(-lobe.normal, wo) / PI;
        return GLayerSample(wo, lobe.weight * pdf, pdf, 1.0, true, false, true);
    }
    let stored = lobe.stored_normal;
    let reflected = greflect(wi, stored);
    let wo = gsample_cos_hemisphere(stored, rand2);
    if dot(-ng, wo) <= 0.0 { return GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false); }
    let pdf = dot(stored, wo) / PI;
    let intensity = goren_intensity(lobe.oren, stored, reflected, wo);
    return GLayerSample(wo, lobe.weight * intensity, pdf, 1.0, true, false, true);
    // #else
    return GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false);
    // #endif
}

/// The Principled BSDF closure at a hit.
fn principled_closure(
    material: Material,
    surface: MaterialSample,
    view_cosine: f32,
    specular_transport: bool,
) -> PrincipledClosure {
    let metallic = clamp(surface.metallic, 0.0, 1.0);
    let roughness = clamp(surface.roughness, 0.0, 1.0);
    let base = max(surface.base, vec3f(0.0));
    let metal_f0 = clamp(base, vec3f(0.0), vec3f(1.0));
    let diffuse_off = base * (1.0 - metallic);
    if !specular_transport {
        return PrincipledClosure(
            roughness,
            1.0,
            0.0,
            0.0,
            0.0,
            vec3f(0.0),
            metal_f0,
            1.0,
            diffuse_off,
            vec3f(0.0),
            0.0,
            average3(diffuse_off),
            0.0,
            0.0,
            0.0,
            0.0,
        );
    }
    let metal_present = metallic > CLOSURE_WEIGHT_CUTOFF;
    let weight_after_metal = select(1.0, 1.0 - metallic, metal_present);
    let e = ggx_directional_reflectance(roughness, view_cosine);
    let missing = (1.0 - e) / e;
    let energy_scale = 1.0 + missing;
    let eavg = ggx_average_reflectance(roughness);
    let specular_factor = bitcast<f32>(material.buckets.z);
    let specular = dielectric_specular_params(max(material.alpha.w, 1.0e-5), specular_factor);
    let has_dielectric = specular.w > 0.5 && weight_after_metal > 0.0;
    let dielectric_layer = has_dielectric && weight_after_metal >= CLOSURE_WEIGHT_CUTOFF;
    let metal_layer = metal_present;
    var dielectric_weight = 0.0;
    var dielectric_layer_albedo = 0.0;
    var remaining = weight_after_metal;
    if has_dielectric {
        let darkening = darkening_from_fss(specular.z, eavg, missing, energy_scale);
        dielectric_weight = weight_after_metal * darkening;
        let interpolation = ggx_dielectric_interpolation(roughness, view_cosine, specular.x);
        let estimate = specular.y + (1.0 - specular.y) * interpolation;
        dielectric_layer_albedo = dielectric_weight * estimate;
        remaining = clamp(weight_after_metal - dielectric_layer_albedo, 0.0, weight_after_metal);
    }
    var metal_weight = vec3f(0.0);
    var metal_sample_weight = 0.0;
    var specular_energy = vec3f(dielectric_layer_albedo);
    if metal_present {
        let fss = conductor_fss(metal_f0);
        var darkening = vec3f(1.0);
        if fss.x != 1.0 || fss.y != 1.0 || fss.z != 1.0 {
            let fms = fss * eavg / (vec3f(1.0) - fss * (1.0 - eavg));
            darkening = (vec3f(1.0) + fms * missing) / energy_scale;
        }
        metal_weight = darkening * metallic;
        let interpolation = ggx_metal_interpolation(roughness, view_cosine);
        let estimate = metal_f0 + (vec3f(1.0) - metal_f0) * interpolation;
        metal_sample_weight = metallic * average3(estimate) * average3(darkening);
        specular_energy = vec3f(dielectric_layer_albedo) + metal_weight * estimate;
    }
    let diffuse_albedo = base * remaining;
    let diffuse_sample_weight = average3(diffuse_albedo);
    return PrincipledClosure(
        roughness,
        specular.x,
        specular.y,
        select(0.0, 1.0, has_dielectric),
        dielectric_weight,
        metal_weight,
        metal_f0,
        energy_scale,
        diffuse_albedo,
        specular_energy,
        dielectric_layer_albedo,
        diffuse_sample_weight,
        dielectric_layer_albedo,
        metal_sample_weight,
        select(0.0, 1.0, dielectric_layer),
        select(0.0, 1.0, metal_layer),
    );
}

fn closure_dielectric_fresnel(closure: PrincipledClosure, cosine: f32) -> f32 {
    if closure.has_dielectric < 0.5 {
        return 0.0;
    }
    return generalized_schlick_fresnel(cosine, closure.eta, closure.f0);
}

fn closure_specular_pick(closure: PrincipledClosure) -> f32 {
    let specular = closure.dielectric_sample_weight + closure.metal_sample_weight;
    let total = closure.diffuse_sample_weight + specular;
    if total > 0.0 {
        return clamp(specular / total, 0.0, 1.0);
    }
    return 0.0;
}

/// The primary surface's material UV derivatives and world footprint.
struct PrimaryDifferentials {
    uv: UvDerivatives,
    d_p_compact: f32,
}

// #if MIP_FILTERING
/// Map the primary light-map texel footprint to material UV derivatives.
///
/// One page texel step in light-map UV space maps through the triangle's
/// light-map Jacobian to barycentric weight changes, then through the
/// material UV set and the positions.
fn primary_differentials(texel: Texel, triangle: Triangle) -> PrimaryDifferentials {
    if uniforms.texture_mip_filtering == 0u {
        return PrimaryDifferentials(zero_derivatives(), 0.0);
    }
    let edge1 = triangle.uv1.xy - triangle.uv0.xy;
    let edge2 = triangle.uv2.xy - triangle.uv0.xy;
    let det = edge1.x * edge2.y - edge2.x * edge1.y;
    if abs(det) < 1.0e-20 {
        return PrimaryDifferentials(zero_derivatives(), 0.0);
    }
    let inverse = 1.0 / det;
    let step_x = vec2f(1.0 / f32(max(uniforms.width, 1u)), 0.0);
    let step_y = vec2f(0.0, 1.0 / f32(max(uniforms.height, 1u)));
    let l1_x = (step_x.x * edge2.y - edge2.x * step_x.y) * inverse;
    let l2_x = (edge1.x * step_x.y - step_x.x * edge1.y) * inverse;
    let l1_y = (step_y.x * edge2.y - edge2.x * step_y.y) * inverse;
    let l2_y = (edge1.x * step_y.y - step_y.x * edge1.y) * inverse;
    let material_uv1 = triangle.uv1.zw - triangle.uv0.zw;
    let material_uv2 = triangle.uv2.zw - triangle.uv0.zw;
    let world_edge1 = triangle.p1.xyz - triangle.p0.xyz;
    let world_edge2 = triangle.p2.xyz - triangle.p0.xyz;
    let world_x = world_edge1 * l1_x + world_edge2 * l2_x;
    let world_y = world_edge1 * l1_y + world_edge2 * l2_y;
    return PrimaryDifferentials(
        UvDerivatives(
            vec2f(
                l1_x * material_uv1.x + l2_x * material_uv2.x,
                l1_y * material_uv1.x + l2_y * material_uv2.x,
            ),
            vec2f(
                l1_x * material_uv1.y + l2_x * material_uv2.y,
                l1_y * material_uv1.y + l2_y * material_uv2.y,
            ),
        ),
        0.5 * (length(world_x) + length(world_y)),
    );
}
// #endif

struct TriangleTangents {
    d_p_du: vec3f,
    d_p_dv: vec3f,
}

// #if MIP_FILTERING
/// A triangle's world-space derivatives with respect to its material UVs.
fn triangle_dpdu_dpdv(triangle: Triangle) -> TriangleTangents {
    let edge1 = triangle.p1.xyz - triangle.p0.xyz;
    let edge2 = triangle.p2.xyz - triangle.p0.xyz;
    let tangent1 = triangle.uv1.zw - triangle.uv0.zw;
    let tangent2 = triangle.uv2.zw - triangle.uv0.zw;
    let det = tangent1.x * tangent2.y - tangent2.x * tangent1.y;
    if abs(det) < 1.0e-20 {
        return TriangleTangents(vec3f(0.0), vec3f(0.0));
    }
    let inverse = 1.0 / det;
    return TriangleTangents(
        (edge1 * tangent2.y - edge2 * tangent1.y) * inverse,
        (edge2 * tangent1.x - edge1 * tangent2.x) * inverse,
    );
}
// #endif

// #if MIP_FILTERING
/// Solve UV derivatives from two world-space surface derivatives.
///
/// Mirrors Cycles `differential_dudv`, including its axis projection.
fn differential_dudv(
    d_p_du_in: vec3f,
    d_p_dv_in: vec3f,
    d_p_dx_in: vec3f,
    d_p_dy_in: vec3f,
    normal: vec3f,
) -> UvDerivatives {
    var d_p_du = d_p_du_in;
    var d_p_dv = d_p_dv_in;
    var d_p_dx = d_p_dx_in;
    var d_p_dy = d_p_dy_in;
    let xn = abs(normal.x);
    let yn = abs(normal.y);
    let zn = abs(normal.z);
    if zn < xn || zn < yn {
        if yn < xn || yn < zn {
            d_p_du.x = d_p_du.y;
            d_p_dv.x = d_p_dv.y;
            d_p_dx.x = d_p_dx.y;
            d_p_dy.x = d_p_dy.y;
        }
        d_p_du.y = d_p_du.z;
        d_p_dv.y = d_p_dv.z;
        d_p_dx.y = d_p_dx.z;
        d_p_dy.y = d_p_dy.z;
    }
    let det = d_p_du.x * d_p_dv.y - d_p_dv.x * d_p_du.y;
    var inverse = 0.0;
    if det != 0.0 {
        inverse = 1.0 / det;
    }
    let du_dx = (d_p_dx.x * d_p_dv.y - d_p_dx.y * d_p_dv.x) * inverse;
    let dv_dx = (d_p_dx.y * d_p_du.x - d_p_dx.x * d_p_du.y) * inverse;
    let du_dy = (d_p_dy.x * d_p_dv.y - d_p_dy.y * d_p_dv.x) * inverse;
    let dv_dy = (d_p_dy.y * d_p_du.x - d_p_dy.x * d_p_du.y) * inverse;
    return UvDerivatives(vec2f(du_dx, du_dy), vec2f(dv_dx, dv_dy));
}
// #endif

// #if MIP_FILTERING
/// Transfer a compact hit footprint to material UV derivatives.
fn hit_derivatives(triangle: Triangle, normal: vec3f, d_p: f32) -> UvDerivatives {
    let tangents = triangle_dpdu_dpdv(triangle);
    let basis = gmake_orthonormals(normal);
    return differential_dudv(
        tangents.d_p_du,
        tangents.d_p_dv,
        basis[0] * d_p,
        basis[1] * d_p,
        normal,
    );
}
// #endif

// #if MIP_FILTERING
/// Widen a direction differential after a rough bounce.
fn widen_dd(prev_d_d: f32, average_roughness_squared: f32) -> f32 {
    if average_roughness_squared > 0.0 {
        return max(prev_d_d, sqrt(average_roughness_squared));
    }
    return prev_d_d;
}
// #endif

// #if MIP_FILTERING
/// The sample-weighted roughness squared used to widen ray differentials.
fn closure_average_roughness_squared(closure: PrincipledClosure) -> f32 {
    // Match the core layer cutoffs: a closure below the weight cutoff has no
    // layer and must not contribute to the average.
    let diffuse_weight = select(
        0.0,
        closure.diffuse_sample_weight,
        closure.diffuse_sample_weight >= CLOSURE_WEIGHT_CUTOFF,
    );
    let dielectric_weight = select(
        0.0,
        closure.dielectric_sample_weight,
        closure.dielectric_layer > 0.5,
    );
    let metal_weight = select(0.0, closure.metal_sample_weight, closure.metal_layer > 0.5);
    let specular_weight = dielectric_weight + metal_weight;
    let total = diffuse_weight + specular_weight;
    if gis_nan(total) || gis_inf(total) || total <= 0.0 {
        return 0.0;
    }
    let roughness = clamp(closure.roughness, 0.0, 1.0);
    let alpha = roughness * roughness;
    let specular_roughness_squared = alpha * alpha;
    return (diffuse_weight + specular_weight * specular_roughness_squared) / total;
}
// #endif

// #if MIP_FILTERING
/// The sample-weighted roughness squared of a general closure stack used to
/// widen ray differentials, matching Cycles' `bsdf_get_specular_roughness_squared`.
fn general_closure_average_roughness_squared(closure: GeneralClosure) -> f32 {
    var weighted = 0.0;
    var total = 0.0;
    for (var i = 0u; i < closure.layer_count; i = i + 1u) {
        let lobe = closure.layers[i];
        if lobe.sample_weight <= 0.0 {
            continue;
        }
        var roughness_squared = 1.0;
        if lobe.kind == 3u || lobe.kind == 4u {
            roughness_squared = lobe.bsdf.alpha_x * lobe.bsdf.alpha_y;
        }
        weighted = weighted + lobe.sample_weight * roughness_squared;
        total = total + lobe.sample_weight;
    }
    if gis_nan(total) || gis_inf(total) || total <= 0.0 {
        return 0.0;
    }
    return weighted / total;
}
// #endif

/// Whether light from behind the surface can reach a general closure.
fn general_closure_has_transmission(
    closure: GeneralClosure,
    transmission_weight: f32,
) -> bool {
    if transmission_weight > CLOSURE_WEIGHT_CUTOFF {
        return true;
    }
    for (var i = 0u; i < closure.layer_count; i = i + 1u) {
        let lobe = closure.layers[i];
        if (lobe.kind == 3u && lobe.bsdf.glass) {
            return true;
        }
        if lobe.kind == 4u || lobe.kind == 5u || lobe.kind == 6u {
            return true;
        }
    }
    return false;
}

/// The weight a continuation is drawn against: every layer's and the
/// transparent pass's.
fn closure_selection_weight(closure: GeneralClosure) -> f32 {
    return closure.total_sample_weight + average3(closure.transparent);
}

/// The directional densities of a general closure: the chosen layer alone
/// and the whole mixture, in one pass over the layers.
fn general_closure_direction_pdf_pair(
    closure: GeneralClosure,
    chosen: u32,
    view: vec3f,
    direction: vec3f,
) -> vec2f {
    let total = closure_selection_weight(closure);
    var chosen_pdf = 0.0;
    var total_pdf = 0.0;
    for (var i = 0u; i < closure.layer_count; i = i + 1u) {
        let lobe = closure.layers[i];
        if i == chosen || lobe.sample_weight > 0.0 {
            let pdf = lobe_eval(lobe, view, direction).pdf;
            if i == chosen {
                chosen_pdf = pdf;
            }
            if total > 0.0 && lobe.sample_weight > 0.0 {
                total_pdf = total_pdf + (lobe.sample_weight / total) * pdf;
            }
        }
    }
    return vec2f(chosen_pdf, total_pdf);
}

/// The white GGX geometry factor D * G2 / (4 n_i n_o), with the
/// flush-safe denominator scaling the estimator uses.
fn ggx_specular_geometry(
    normal: vec3f,
    incoming: vec3f,
    outgoing: vec3f,
    half: vec3f,
    roughness: f32,
) -> f32 {
    let n_dot_i = dot(normal, incoming);
    let n_dot_o = dot(normal, outgoing);
    if n_dot_i <= 0.0 || n_dot_o <= 0.0 {
        return 0.0;
    }
    let n_dot_h = max(dot(normal, half), 0.0);
    if n_dot_h <= 0.0 {
        return 0.0;
    }
    let limited = clamp(roughness, 1e-3, 1.0);
    let alpha = limited * limited;
    let alpha_sq = alpha * alpha;
    let distribution = ggx_distribution(normal, half, alpha_sq);
    let geometry = smith_g2(n_dot_i, n_dot_o, alpha_sq);
    return distribution * geometry
        / (4.0e8 * max(n_dot_i, 1e-4) * max(n_dot_o, 1e-4))
        * 1.0e8;
}

/// The Cycles Principled specular BRDF at one pair of directions.
fn specular_lobe(
    closure: PrincipledClosure,
    normal: vec3f,
    incoming: vec3f,
    outgoing: vec3f,
    half: vec3f,
) -> vec3f {
    let geometry = ggx_specular_geometry(
        normal,
        incoming,
        outgoing,
        half,
        closure.roughness,
    );
    if geometry <= 0.0 {
        return vec3f(0.0);
    }
    let cosine = clamp(dot(half, outgoing), 0.0, 1.0);
    let dielectric = closure.dielectric_weight * closure_dielectric_fresnel(closure, cosine);
    let conductor = conductor_fresnel(cosine, closure.metal_f0) * closure.metal_weight;
    let fresnel = vec3f(dielectric) + conductor;
    return fresnel * (geometry * closure.energy_scale);
}

/// The share of specular-continuation draws that sample by a cosine density;
/// the rest sample the single scatter's GGX visible normals.
///
/// The compensated lobe follows the single scatter's shape, so the GGX arm
/// carries most of the weight. The cosine arm remains a smooth fallback whose
/// weight is bounded by pi times the lobe over the mix share; the mixture
/// keeps the estimator unbiased and bounds each arm.
const MULTIPLE_SAMPLE_MIX: f32 = 0.5;

/// The GGX draw keeps its parameter inside this closed interval and the density
/// is renormalised over it, so the sampled half-vector and the pdf describe the
/// same distribution.
const GGX_DRAW_FLOOR: f32 = 1.0e-6;
const GGX_TRUNCATION: f32 = 1.0 - 2.0 * GGX_DRAW_FLOOR;

/// Sample the visible GGX half-vector for one view direction.
///
/// The visible-normal half density is
///   p_h(h) = D(h) G1(v) (v.h) / (n.v).
/// The reflection next = 2(v.h)h - v has the Jacobian 4(v.h), so the outgoing
/// direction density is D(h) G1(v) / (4(n.v)); ggx_visible_pdf states that
/// density directly, independently of this draw.
///
/// Sampling the distribution of visible normals, rather than the normal
/// distribution, cancels the view's masking term in the weight: the single
/// scatter's weight is the outgoing masking times the Fresnel, at most one.
/// The draw follows the visible-normal construction: stretch the view, take a
/// uniform point of the disk, warp its second coordinate toward the visible
/// side by s = (1 + Vh.z)/2, lift it to the hemisphere with the post-warp
/// height, then stretch and normalise. The warp is what makes the draw follow
/// p_h at every view; without it the draw is a uniform hemisphere in the
/// stretched frame and its density is not the visible-normal density.
/// The draw keeps its parameter inside the truncated interval and the pdf
/// divides by that interval's width, so the two describe one distribution.
fn sample_ggx_visible(
    normal: vec3f,
    view: vec3f,
    roughness: f32,
    u1_in: f32,
    u2: f32,
) -> vec3f {
    let limited = clamp(roughness, 1e-3, 1.0);
    let alpha = limited * limited;
    let u1 = GGX_DRAW_FLOOR + GGX_TRUNCATION * clamp(u1_in, 0.0, 1.0);
    let helper = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 1.0, 0.0), abs(normal.x) > 0.9);
    let tangent = normalize(cross(helper, normal));
    let bitangent = cross(normal, tangent);
    let view_x = dot(view, tangent);
    let view_y = dot(view, bitangent);
    let view_z = max(dot(view, normal), 0.0);
    let stretched = normalize(vec3f(alpha * view_x, alpha * view_y, max(view_z, 1e-8)));
    let lensq = stretched.x * stretched.x + stretched.y * stretched.y;
    let t1 = select(
        vec3f(1.0, 0.0, 0.0),
        vec3f(-stretched.y, stretched.x, 0.0) * inverseSqrt(max(lensq, 1e-20)),
        lensq > 0.0,
    );
    let t2 = cross(stretched, t1);
    let radius = sqrt(u1);
    let phi = 2.0 * PI * u2;
    let first = radius * cos(phi);
    let second = radius * sin(phi);
    let skew = 0.5 * (1.0 + stretched.z);
    let warped = (1.0 - skew) * sqrt(max(1.0 - first * first, 0.0)) + skew * second;
    let height = sqrt(max(0.0, 1.0 - first * first - warped * warped));
    let t = first * t1 + warped * t2 + height * stretched;
    let local = vec3f(alpha * t.x, alpha * t.y, max(t.z, 1e-8));
    let half = normalize(local.x * tangent + local.y * bitangent + local.z * normal);
    return half;
}

/// The solid-angle density of one visible-normal GGX sample.
fn ggx_visible_pdf(
    normal: vec3f,
    view: vec3f,
    half: vec3f,
    roughness: f32,
) -> f32 {
    let n_dot_h = max(dot(normal, half), 0.0);
    let n_dot_v = max(dot(normal, view), 0.0);
    if n_dot_h <= 0.0 || n_dot_v <= 0.0 {
        return 0.0;
    }
    let limited = clamp(roughness, 1e-3, 1.0);
    let alpha = limited * limited;
    let alpha_sq = alpha * alpha;
    return ggx_distribution(normal, half, alpha_sq) * smith_g1(n_dot_v, alpha_sq)
        / (4.0 * n_dot_v * GGX_TRUNCATION);
}

/// The full BSDF sampling density for a direction at a vertex.
fn bsdf_direction_pdf(
    closure: PrincipledClosure,
    hit_normal: vec3f,
    spec_normal: vec3f,
    face_normal: vec3f,
    view: vec3f,
    direction: vec3f,
    roughness: f32,
    specular_pick: f32,
) -> f32 {
    let diffuse_pick = 1.0 - specular_pick;
    let face_cosine = dot(face_normal, direction);
    var pdf = 0.0;
    if diffuse_pick > 0.0 && face_cosine > 0.0 {
        let cosine = dot(hit_normal, direction);
        if cosine > 0.0 {
            pdf = pdf + diffuse_pick * cosine / PI;
        }
    }
    if specular_pick > 0.0 && face_cosine >= 0.0 {
        let next_cosine = dot(spec_normal, direction);
        if next_cosine > 0.0 {
            let half_sum = direction + view;
            if dot(half_sum, half_sum) > 1e-12 {
                let half = normalize(half_sum);
                let pdf_cos = next_cosine / PI;
                let pdf_ggx = ggx_visible_pdf(spec_normal, view, half, roughness);
                pdf = pdf + specular_pick * (MULTIPLE_SAMPLE_MIX * pdf_cos + (1.0 - MULTIPLE_SAMPLE_MIX) * pdf_ggx);
            }
        }
    }
    return pdf;
}

/// A surface's alpha from the sampled base texture coverage.
///
/// An opaque material is one and reads no image, so its arithmetic is exactly
/// the opaque bake's. A mask is one where the factor times the image alpha
/// reaches the cutoff and zero below it. A blend keeps that product, so a
/// partly transparent surface carries a proportional share of its diffuse
/// response and the complement passes through.
fn material_alpha_from(material: Material, base_alpha: f32) -> f32 {
    // #if ALPHA
    let mode = u32(material.alpha.x);
    if mode == 0u {
        return 1.0;
    }
    let alpha = material.alpha.z * base_alpha;
    if mode == 1u {
        return select(0.0, 1.0, alpha >= material.alpha.y);
    }
    return clamp(alpha, 0.0, 1.0);
    // #else
    return 1.0;
    // #endif
}

/// A surface's alpha at a point whose path has no texture differentials.
fn material_alpha_point(material: Material, uv: vec2f) -> f32 {
    // #if ALPHA
    let mode = u32(material.alpha.x);
    if mode == 0u {
        return 1.0;
    }
    var alpha = material.alpha.z;
    // #if TEXTURES
    if material.texture.x != NO_TEXTURE {
        let coordinate = texture_uv(uv, material.base_transform, material.base_scale);
        alpha = alpha
            * sample_filtered_layer(
                0u,
                material.buckets.x,
                coordinate,
                material.texture.z,
                material.base_rect,
                i32(material.texture.x),
                material.filter_mode.x,
                zero_derivatives(),
            ).a;
    }
    // #endif
    if mode == 1u {
        return select(0.0, 1.0, alpha >= material.alpha.y);
    }
    return clamp(alpha, 0.0, 1.0);
    // #else
    return 1.0;
    // #endif
}

/// Add one outside hit to a target's distance bucket and the page's.
///
/// The page's seven words sit after every target's seven, so the length names
/// the page base without a separate target count.
fn add_distance_bucket(target_index: u32, bucket: u32) {
    let page_base = arrayLength(&footprint_distance_buckets) - DISTANCE_WORDS;
    atomicAdd(&footprint_distance_buckets[target_index * DISTANCE_WORDS + bucket], 1u);
    atomicAdd(&footprint_distance_buckets[page_base + bucket], 1u);
}

/// Add one outside hit whose distance is beyond the loader's padding ring.
fn add_beyond_band(target_index: u32) {
    let page_base = arrayLength(&footprint_distance_buckets) - DISTANCE_WORDS;
    atomicAdd(
        &footprint_distance_buckets[target_index * DISTANCE_WORDS + BEYOND_WORD],
        1u,
    );
    atomicAdd(&footprint_distance_buckets[page_base + BEYOND_WORD], 1u);
}

/// Count a shaded secondary hit against the page's chart mask.
///
/// A target surface carries light-map coordinates, so the engine samples the
/// page where the hit lands. A coordinate outside the page, or in a texel that
/// no chart covers, has no stored value for the light the surface receives.
/// A blocker carries no light-map coordinates and is never sampled through the
/// page, so it is not counted.
fn count_footprint(triangle: Triangle, bary: vec2f) {
    let target_index = triangle.info.w;
    if target_index == NO_TARGET {
        return;
    }
    atomicAdd(&footprint_counts[target_index * 2u], 1u);
    let h0 = 1.0 - bary.x - bary.y;
    let uv = triangle.uv0.xy * h0 + triangle.uv1.xy * bary.x + triangle.uv2.xy * bary.y;
    // A non-finite coordinate has no page texel to read. It counts outside and,
    // when the diagnostic runs, joins the furthest bucket.
    let finite = abs(uv.x) <= 3.4e38
        && abs(uv.y) <= 3.4e38
        && uv.x == uv.x
        && uv.y == uv.y;
    if !finite {
        atomicAdd(&footprint_counts[target_index * 2u + 1u], 1u);
        if uniforms.footprint_distance != 0u {
            add_distance_bucket(target_index, DISTANCE_BUCKETS - 1u);
            add_beyond_band(target_index);
        }
        return;
    }
    // The negated test also sends a coordinate off the page outside, where the
    // page cannot be read. A coordinate on the page's edge, within rounding,
    // reads the edge texel: the lookup below clamps into the page. Anything
    // further outside is outside.
    let inside = uv.x >= -PAGE_EPSILON
        && uv.x <= 1.0 + PAGE_EPSILON
        && uv.y >= -PAGE_EPSILON
        && uv.y <= 1.0 + PAGE_EPSILON;
    if !inside {
        atomicAdd(&footprint_counts[target_index * 2u + 1u], 1u);
        // An off-page coordinate has no chart texel to measure; it joins the
        // furthest bucket and is beyond any ring.
        if uniforms.footprint_distance != 0u {
            add_distance_bucket(target_index, DISTANCE_BUCKETS - 1u);
            add_beyond_band(target_index);
        }
        return;
    }
    // The page texel that holds the coordinate. A coordinate on an interior
    // texel edge names the texel to the right or below it, matching a nearest
    // read; a covered texel beside a chart still counts covered, and the
    // bilinear disagreement at that boundary is left to the share's allowance.
    let x = min(u32(clamp(uv.x, 0.0, 1.0) * f32(uniforms.width)), uniforms.width - 1u);
    let y = min(u32(clamp(uv.y, 0.0, 1.0) * f32(uniforms.height)), uniforms.height - 1u);
    let index = y * uniforms.width + x;
    let word = chart_mask[index >> 5u];
    if (word & (1u << (index & 31u))) != 0u {
        return;
    }
    atomicAdd(&footprint_counts[target_index * 2u + 1u], 1u);
    if uniforms.footprint_distance == 0u {
        return;
    }
    // The containing texel's squared distance in bake-page texels, bucketed
    // at 1, 2, 3, 8 and 16. The top bucket holds 16 and above.
    let squared = chart_distance[index];
    var bucket = DISTANCE_BUCKETS - 1u;
    if squared < 1u {
        bucket = 0u;
    } else if squared < 4u {
        bucket = 1u;
    } else if squared < 9u {
        bucket = 2u;
    } else if squared < 64u {
        bucket = 3u;
    } else if squared < 256u {
        bucket = 4u;
    }
    if f32(squared) > uniforms.band_squared {
        add_beyond_band(target_index);
    }
    add_distance_bucket(target_index, bucket);
}

/// The barycentric weights of a point in a triangle's light-map chart.
fn chart_weights(point: vec2f, a: vec2f, b: vec2f, c: vec2f) -> vec3f {
    let first = b - a;
    let second = c - a;
    let offset = point - a;
    let denominator = first.x * second.y - second.x * first.y;
    if abs(denominator) < 1e-20 {
        return vec3f(-1.0, -1.0, -1.0);
    }
    let l1 = (offset.x * second.y - second.x * offset.y) / denominator;
    let l2 = (first.x * offset.y - offset.x * first.y) / denominator;
    return vec3f(1.0 - l1 - l2, l1, l2);
}

/// Clamp the barycentric weights to the triangle and renormalise their sum.
fn normalized_weights(weights: vec3f) -> vec3f {
    let clamped = clamp(weights, vec3f(0.0), vec3f(1.0));
    return clamped / (clamped.x + clamped.y + clamped.z);
}

/// The point on a triangle at barycentric weights, from the first vertex along
/// the two edge offsets. This matches Cycles `triangle_point_from_uv` and keeps
/// a point on a coincident plane exactly on that plane.
fn triangle_point(triangle: Triangle, weights: vec3f) -> vec3f {
    return triangle.p0.xyz
        + weights.y * (triangle.p1.xyz - triangle.p0.xyz)
        + weights.z * (triangle.p2.xyz - triangle.p0.xyz);
}

/// Interpolate the surface point and normal from the triangle at the weights.
fn surface_from_weights(triangle: Triangle, weights: vec3f) -> Surface {
    let point = triangle_point(triangle, weights);
    let normal = normalize(
        triangle.n0.xyz * weights.x
            + triangle.n1.xyz * weights.y
            + triangle.n2.xyz * weights.z,
    );
    return Surface(point, normal, weights);
}

/// The barycentric weights of one primary sample in the texel's footprint.
///
/// The initial offset is Cycles' pixel filter sample: the first sample sits at
/// the texel centre, later samples use path dimension zero in the film frame.
/// A point outside the triangle is retried up to ten times by hashing the
/// filter offset, then falls back to the texel centre. The blue-noise index is
/// keyed by the page and global sample index, so batches and paths do not
/// change it.
fn primary_weights(
    texel: Texel,
    triangle: Triangle,
    sample: u32,
    rng_pixel: u32,
    sequence_length: u32,
) -> vec3f {
    let page_x = texel.page % uniforms.width;
    let page_y = texel.page / uniforms.width;
    let index = blue_noise_index(rng_pixel, sample, sequence_length);
    var pixel_filter = vec2f(0.5, 0.5);
    if (sample > 0u) {
        pixel_filter = path_rng_2d(index, 0u);
    }
    for (var attempt = 0u; attempt < 10u; attempt = attempt + 1u) {
        // The film y offset points up; the page row offset points down.
        let offset = vec2f(pixel_filter.x, 1.0 - pixel_filter.y);
        let uv = (vec2f(f32(page_x), f32(page_y)) + offset)
            / vec2f(f32(uniforms.width), f32(uniforms.height));
        let weights = chart_weights(uv, triangle.uv0.xy, triangle.uv1.xy, triangle.uv2.xy);
        if weights.x > 0.0 && weights.y > 0.0 && weights.z > 0.0 {
            return weights;
        }
        if attempt < 9u {
            pixel_filter = hash_float2_to_float2(pixel_filter);
        }
    }
    let centre = (vec2f(f32(page_x), f32(page_y)) + vec2f(0.5, 0.5))
        / vec2f(f32(uniforms.width), f32(uniforms.height));
    return chart_weights(centre, triangle.uv0.xy, triangle.uv1.xy, triangle.uv2.xy);
}

/// Direct light from the direct light tree.
///
/// One sample per footprint sample selects a light from the tree with its
/// selection PDF and samples the emitter in solid angle. The accepted
/// footprint samples are averaged, and each selected light's contribution is
/// divided by the selection density, so the estimate is unbiased over the
/// direct set. Each attempt reads the Cycles light dimension keyed by the
/// per-texel hash and global sample index. The batch's samples add to the
/// earlier batches' sum in global sample order, so batch boundaries do not
/// change the result.
fn direct_lighting(texel: Texel, triangle: Triangle, earlier: SampleSum) -> SampleSum {
    let root = uniforms.direct_tree_root;
    if root == NO_TREE_ROOT || uniforms.direct_count == 0u {
        return earlier;
    }
    let rng_pixel = per_texel_rng_pixel(texel);
    let sequence_length = blue_noise_sequence_length(uniforms.total_samples);
    var accumulated = earlier.sum;
    var accepted = earlier.count;
    for (var offset = 0u; offset < uniforms.samples; offset = offset + 1u) {
        let attempt = uniforms.sample_start + offset;
        let weights = primary_weights(texel, triangle, attempt, rng_pixel, sequence_length);
        if weights.x < -1e-6 || weights.y < -1e-6 || weights.z < -1e-6 {
            continue;
        }
        accepted = accepted + 1u;
        let primary = surface_from_weights(triangle, normalized_weights(weights));
        let path_index = blue_noise_index(rng_pixel, attempt, sequence_length);
        let light_rand = path_rng_3d(path_index, PRNG_BOUNCE_NUM + PRNG_LIGHT);
        let u_emitter_x = light_rand.x;
        let u_emitter_y = light_rand.y;
        let u_selection = light_rand.z;
        let selection = light_tree_sample(
            root,
            u_selection,
            primary.point,
            primary.normal,
            false,
        );
        if selection.valid == 0u || !(selection.pdf > 0.0) {
            continue;
        }
        let index = selection.light_index;
        let sample = sample_emitter(
            index,
            primary.point,
            primary.normal,
            u_emitter_x,
            u_emitter_y,
            false,
        );
        if sample.valid == 0u {
            continue;
        }
        let light = lights[index];
        var value = light_contribution(primary.point, primary.normal, index, sample)
            / selection.pdf;
        // #if SHADOWS
        if light.params2.x > 0.5 && any(value > vec3f(0.0)) {
            let raw_geometric = normalize(cross(
                triangle.p1.xyz - triangle.p0.xyz,
                triangle.p2.xyz - triangle.p0.xyz,
            ));
            let face_normal = select(
                raw_geometric,
                -raw_geometric,
                dot(raw_geometric, primary.normal) < 0.0,
            );
            value = value * shadow_transmission(
                primary.point,
                triangle,
                primary.weights,
                primary.normal,
                face_normal,
                texel.triangle,
                index,
                sample.position,
            );
        }
        // #endif
        accumulated = accumulated + value;
    }
    return SampleSum(accumulated, accepted);
}

/// The shading normal of a secondary hit from the interpolated vertex normal.
///
/// The interpolated normal keeps its side when the ray meets the geometric
/// face's front side, and is flipped when the ray meets its back side.
fn hit_shading_normal(normal: vec3f, front_face: u32) -> vec3f {
    let unit = normalize(normal);
    return select(unit, -unit, front_face == 0u);
}

/// The surface point a ray meets, with its normals turned toward the ray.
struct HitGeometry {
    weights: vec3f,
    point: vec3f,
    normal: vec3f,
    face_normal: vec3f,
    uv: vec2f,
}

fn hit_geometry(triangle: Triangle, hit: Hit) -> HitGeometry {
    let h1 = hit.bary.x;
    let h2 = hit.bary.y;
    let h0 = 1.0 - h1 - h2;
    let geometric_normal = normalize(cross(
        triangle.p1.xyz - triangle.p0.xyz,
        triangle.p2.xyz - triangle.p0.xyz,
    ));
    return HitGeometry(
        vec3f(h0, h1, h2),
        triangle_point(triangle, vec3f(h0, h1, h2)),
        hit_shading_normal(
            triangle.n0.xyz * h0 + triangle.n1.xyz * h1 + triangle.n2.xyz * h2,
            hit.front_face,
        ),
        select(geometric_normal, -geometric_normal, hit.front_face == 0u),
        triangle.uv0.zw * h0 + triangle.uv1.zw * h1 + triangle.uv2.zw * h2,
    );
}

/// Rotate a smooth shading normal toward the geometric normal just enough that
/// its mirror reflection of the view direction stays above the geometric
/// surface, as Cycles' bump-map correction does.
///
/// The shading normal is returned unchanged when its mirror reflection is
/// already above the threshold. Otherwise the normal rotates within the plane
/// of the geometric and shading normals until the reflection lands at the
/// threshold.
fn ensure_valid_specular_reflection(ng: vec3f, i: vec3f, n: vec3f) -> vec3f {
    if dot(ng, ng) < 0.5 || dot(n, n) < 0.5 {
        return n;
    }
    let difference = n - ng;
    if dot(difference, difference) < 1e-10 {
        return n;
    }
    let iz = dot(i, ng);
    if iz <= 0.0 {
        return n;
    }
    let r = 2.0 * dot(n, i) * n - i;
    let threshold = min(0.9 * iz, 0.01);
    if dot(ng, r) >= threshold {
        return n;
    }
    let projected = n - dot(n, ng) * ng;
    let projected_length = length(projected);
    let x_axis = select(n, projected / max(projected_length, 1e-20), projected_length > 1e-8);
    let ix = dot(i, x_axis);
    let a = ix * ix + iz * iz;
    if a <= 1e-12 {
        return n;
    }
    let b = 2.0 * (a + iz * threshold);
    let c = (threshold + iz) * (threshold + iz);
    let discriminant = sqrt(max(b * b - 4.0 * a * c, 0.0));
    let nz2 = clamp(
        select(
            0.25 * (b - discriminant) / a,
            0.25 * (b + discriminant) / a,
            ix < 0.0,
        ),
        0.0,
        1.0,
    );
    return normalize(sqrt(1.0 - nz2) * x_axis + sqrt(nz2) * ng);
}

/// Indirect light from diffuse paths.
///
/// Each accepted footprint path selects one light from the light tree at every
/// secondary hit, samples the emitter in solid angle, and divides by the
/// selection density. Finite emitters use power-heuristic MIS against the
/// BSDF direction density, and a gather ray that meets a finite emitter adds
/// the forward-sampled radiance with its matching MIS weight. Delta emitters
/// have no forward sample and always carry weight one. Every accepted path
/// advances through the full-footprint sequence, so the estimate covers the
/// whole texel square.
// #if SUBSURFACE
// ---- Cycles closed subsurface transport ----

struct LocalHit {
    hit: u32,
    triangle: u32,
    bary: vec2f,
    front: u32,
    t: f32,
};
fn empty_local_hit() -> LocalHit {
    return LocalHit(0u, 0u, vec2f(0.0), 0u, 0.0);
}

/// The nearest hit of one mesh along a ray, using the deterministic hierarchy.
fn local_trace_mesh(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    mesh_index: u32,
    excluded_triangle: u32,
    t_min: f32,
) -> LocalHit {
    if bvh[0] == 0u {
        return empty_local_hit();
    }
    let slabs = slab_ray(origin, direction);
    let order_base = 1u + bvh[0] * 8u;
    var best = empty_local_hit();
    var best_t = t_max;
    var reach = t_max;
    var stack: array<u32, STACK_SIZE>;
    var top = 0u;
    stack[0] = 0u;
    top = 1u;
    loop {
        if top == 0u {
            break;
        }
        top = top - 1u;
        let node = bvh_node(stack[top]);
        if !box_hit_from(node, slabs, reach, t_min) {
            continue;
        }
        if (node.left & LEAF_FLAG) != 0u {
            let first = node.left & ~LEAF_FLAG;
            let count = node.right;
            for (var index = 0u; index < count; index = index + 1u) {
                let triangle_id = bvh[order_base + first + index];
                if triangle_id == excluded_triangle {
                    continue;
                }
                let triangle = triangles[triangle_id];
                if triangle.info.y != mesh_index {
                    continue;
                }
                let result = intersect_triangle_from(origin, direction, triangle, t_min);
                // As in `software_trace`, the lowest id takes an exact tie.
                if result.hit != 0u
                    && (result.t < best_t
                        || (result.t == best_t && best.hit != 0u && triangle_id < best.triangle))
                {
                    best_t = result.t;
                    reach = best_t + distance_rounding(origin, direction, triangle, best_t);
                    best = LocalHit(1u, triangle_id, result.bary, result.front, result.t);
                }
            }
        } else {
            stack[top] = node.left;
            top = top + 1u;
            stack[top] = node.right;
            top = top + 1u;
        }
    }
    return best;
}

struct GChannelSample { channel: u32, pdf: vec3f }
fn gvolume_channel_pdf(albedo: vec3f, throughput: vec3f) -> vec3f {
    let weights = abs(throughput * albedo);
    let sum_weights = weights.x + weights.y + weights.z;
    if (1.0 - sum_weights) < 1.0 {
        return weights / sum_weights;
    }
    return vec3f(1.0 / 3.0);
}
fn gvolume_sample_channel(albedo: vec3f, throughput: vec3f, rand: f32) -> GChannelSample {
    let pdf = gvolume_channel_pdf(albedo, throughput);
    var sum = 0.0;
    for (var channel = 0u; channel < 3u; channel = channel + 1u) {
        if rand < sum + pdf[channel] {
            return GChannelSample(channel, pdf);
        }
        sum = sum + pdf[channel];
    }
    return GChannelSample(2u, pdf);
}

fn grandom_walk_remap_scalar(albedo: f32, d: f32, g: f32) -> vec2f {
    let g2 = g * g;
    let g3 = g2 * g;
    let g4 = g3 * g;
    let g5 = g4 * g;
    let g6 = g5 * g;
    let g7 = g6 * g;
    let a = 1.8260523782 + -1.28451056436 * g + -1.79904629312 * g2
        + 9.19393289202 * g3 + -22.8215585862 * g4 + 32.0234874259 * g5
        + -23.6264803333 * g6 + 7.21067002658 * g7;
    let b = 4.98511194385 + 0.127355959438 * exp(
        31.1491581433 * g + -201.847017512 * g2 + 841.576016723 * g3
        + -2018.09288505 * g4 + 2731.71560286 * g5 + -1935.41424244 * g6
        + 559.009054474 * g7
    );
    let c = 1.09686102424 + -0.394704063468 * g + 1.05258115941 * g2
        + -8.83963712726 * g3 + 28.8643230661 * g4 + -46.8802913581 * g5
        + 38.5402837518 * g6 + -12.7181042538 * g7;
    let dc = 0.496310210422 + 0.360146581622 * g + -2.15139309747 * g2
        + 17.8896899217 * g3 + -55.2984010333 * g4 + 82.065982243 * g5
        + -58.5106008578 * g6 + 15.8478295021 * g7;
    let e = 4.23190299701 + 0.00310603949088 * exp(
        76.7316253952 * g + -594.356773233 * g2 + 2448.8834203 * g3
        + -5576.68528998 * g4 + 7116.60171912 * g5 + -4763.54467887 * g6
        + 1303.5318055 * g7
    );
    let f = 2.40602999408 + -2.51814844609 * g + 9.18494908356 * g2
        + -79.2191708682 * g3 + 259.082868209 * g4 + -403.613804597 * g5
        + 302.85712436 * g6 + -87.4370473567 * g7;
    let blend = pow(max(albedo, 0.0), 0.25);
    var alpha = (1.0 - blend) * a * pow(atan(b * albedo), c)
        + blend * dc * pow(atan(e * albedo), f);
    alpha = clamp(alpha, 0.0, 0.999999);
    let sigma_t = (1.0 / max(d, 1.0e-16)) / (1.0 - g);
    return vec2f(sigma_t, alpha);
}
fn grandom_walk_remap_van_de_hulst(albedo: f32, radius: f32, g: f32) -> vec2f {
    let root = sqrt(9.59217 + 41.6808 * albedo + 17.7126 * albedo * albedo);
    let inner = 4.20863 * albedo - root + 4.09712;
    let s_sq = inner * inner;
    let alpha = clamp(gsafe_divide(1.0 - s_sq, 1.0 - g * s_sq), 0.0, 0.999999);
    let sigma_t = 1.0 / max(radius, 1.0e-16);
    return vec2f(sigma_t, alpha);
}
struct GRandomWalkMedium { sigma_t: vec3f, sigma_s: vec3f, alpha: vec3f, throughput: vec3f }
fn grandom_walk_coefficients(
    albedo: vec3f, radius: vec3f, anisotropy: f32, method: u32, throughput_in: vec3f
) -> GRandomWalkMedium {
    // #if SUBSURFACE_SCALAR
    let van_de_hulst = method == 0u || anisotropy < 0.0;
    // #endif
    var sigma_t = vec3f(0.0);
    var alpha = vec3f(0.0);
    for (var c = 0u; c < 3u; c = c + 1u) {
        var remapped: vec2f;
        // #if SUBSURFACE_SCALAR
        if van_de_hulst {
            // #endif
            remapped = grandom_walk_remap_van_de_hulst(albedo[c], radius[c], anisotropy);
            // #if SUBSURFACE_SCALAR
        } else {
            remapped = grandom_walk_remap_scalar(albedo[c], radius[c], anisotropy);
        }
        // #endif
        sigma_t[c] = remapped.x;
        alpha[c] = remapped.y;
    }
    var throughput = vec3f(
        gsafe_divide(throughput_in.x, albedo.x),
        gsafe_divide(throughput_in.y, albedo.y),
        gsafe_divide(throughput_in.z, albedo.z),
    );
    for (var c = 0u; c < 3u; c = c + 1u) {
        if alpha[c] < 0.2 {
            throughput[c] = throughput[c] * (alpha[c] / 0.2);
            alpha[c] = 0.2;
        }
    }
    return GRandomWalkMedium(sigma_t, sigma_t * alpha, alpha, throughput);
}
fn gdiffusion_length_dwivedi(alpha: f32) -> f32 {
    return 1.0 / sqrt(1.0 - pow(alpha, 2.44294 - 0.0215813 * alpha + 0.578637 / alpha));
}
fn gphase_dwivedi_eval(diffusion_length: f32, phase_log: f32, cos_theta: f32) -> f32 {
    return 1.0 / ((diffusion_length - cos_theta) * phase_log);
}
fn gphase_dwivedi_sample(diffusion_length: f32, phase_log: f32, rand: f32) -> f32 {
    return diffusion_length - (diffusion_length + 1.0) * exp(-rand * phase_log);
}
fn gphase_henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    if abs(g) < 1.0e-3 {
        return 1.0 / (4.0 * PI);
    }
    let fac = 1.0 + g * (g - 2.0 * cos_theta);
    return (1.0 - g * g) / (4.0 * PI * fac * gsafe_sqrt(fac));
}
fn gphase_direction(direction: vec3f, cos_theta: f32, rand: f32) -> vec3f {
    let phi = 2.0 * PI * rand;
    let sin_theta = gsafe_sqrt(1.0 - cos_theta * cos_theta);
    let local = vec3f(sin_theta * cos(phi), sin_theta * sin(phi), cos_theta);
    let basis = gmake_orthonormals(direction);
    return basis[0] * local.x + basis[1] * local.y + direction * local.z;
}
struct GPhaseSample { direction: vec3f, pdf: f32 }
fn gsample_phase_henyey_greenstein(direction: vec3f, g: f32, rand: vec2f) -> GPhaseSample {
    var cos_theta = 1.0 - 2.0 * rand.x;
    if abs(g) >= 1.0e-3 {
        let k = (1.0 - g * g) / (1.0 - g * cos_theta);
        cos_theta = (1.0 + g * g - k * k) / (2.0 * g);
    }
    let pdf = gphase_henyey_greenstein(cos_theta, g);
    return GPhaseSample(gphase_direction(direction, cos_theta, rand.y), pdf);
}

struct GEntryBounce { valid: bool, direction: vec3f }
fn gsubsurface_entry_bounce(
    normal: vec3f, view: vec3f, ior: f32, alpha_in: f32, method: u32, rand: vec2f
) -> GEntryBounce {
    var r = rand;
    var alpha = alpha_in;
    // #if SUBSURFACE_SKIN
    if method == 3u {
        if r.x < 0.5 {
            let wo = gsample_cos_hemisphere(-normal, vec2f(r.x * 2.0, r.y));
            return GEntryBounce(true, wo);
        }
        r.x = 2.0 * (r.x - 0.5);
        alpha = 1.0;
    }
    // #endif
    let cos_ni = dot(normal, view);
    if cos_ni <= 0.0 {
        return GEntryBounce(false, vec3f(0.0));
    }
    let basis = gmake_orthonormals(normal);
    let local_i = vec3f(dot(basis[0], view), dot(basis[1], view), cos_ni);
    let local_h = ggx_sample_vndf_g(local_i, alpha, alpha, r);
    let half = basis[0] * local_h.x + basis[1] * local_h.y + normal * local_h.z;
    let cos_hi = dot(half, view);
    let neta = 1.0 / clamp(ior, 1.01, 3.8);
    let arg = 1.0 - neta * neta * (1.0 - cos_hi * cos_hi);
    let dnp = max(gsafe_sqrt(arg), 1.0e-7);
    let nk = neta * cos_hi - dnp;
    let wo = -neta * view + nk * half;
    return GEntryBounce(true, normalize(wo));
}

struct GSubsurfaceExit {
    valid: bool,
    point: vec3f,
    triangle_id: u32,
    bary: vec2f,
    normal: vec3f,
    geometric: vec3f,
    throughput: vec3f,
};
fn ginvalid_exit(throughput: vec3f) -> GSubsurfaceExit {
    return GSubsurfaceExit(false, vec3f(0.0), 0u, vec2f(0.0), vec3f(0.0), vec3f(0.0), throughput);
}
fn gexit_from_hit(hit: LocalHit, entry_backfacing: bool, throughput: vec3f) -> GSubsurfaceExit {
    let triangle = triangles[hit.triangle];
    let h1 = hit.bary.x;
    let h2 = hit.bary.y;
    let h0 = 1.0 - h1 - h2;
    let point = triangle_point(triangle, vec3f(h0, h1, h2));
    let raw = normalize(cross(
        triangle.p1.xyz - triangle.p0.xyz,
        triangle.p2.xyz - triangle.p0.xyz,
    ));
    let geometric = select(raw, -raw, entry_backfacing);
    var normal = triangle.n0.xyz * h0 + triangle.n1.xyz * h1 + triangle.n2.xyz * h2;
    normal = gsafe_normalize_fallback(normal, geometric);
    if dot(normal, geometric) < 0.0 {
        normal = -normal;
    }
    return GSubsurfaceExit(true, point, hit.triangle, hit.bary, normal, geometric, throughput);
}

fn grandom_walk_pdf_vec(sigma: vec3f, t: f32, hit_surface: bool) -> vec3f {
    let transmittance = exp(-sigma * t);
    if hit_surface {
        return transmittance;
    }
    return sigma * transmittance;
}

fn gsubsurface_random_walk(
    entry_point: vec3f,
    entry_direction: vec3f,
    entry_triangle: u32,
    mesh_index: u32,
    normal: vec3f,
    entry_backfacing: bool,
    albedo: vec3f,
    radius: vec3f,
    anisotropy_org: f32,
    method: u32,
    throughput_in: vec3f,
    rng: PathRng,
) -> GSubsurfaceExit {
    let medium = grandom_walk_coefficients(albedo, radius, anisotropy_org, method, throughput_in);
    var throughput = medium.throughput;
    var alpha_max = max(medium.alpha.x, max(medium.alpha.y, medium.alpha.z));
    let diffusion_length = gdiffusion_length_dwivedi(alpha_max);
    if diffusion_length == 1.0 {
        return ginvalid_exit(throughput);
    }
    let phase_log = log((diffusion_length + 1.0) / (diffusion_length - 1.0));
    let guided_fraction_org = 1.0 - max(0.5, pow(abs(anisotropy_org), 0.125));
    let sigma_s_star = medium.sigma_s * (1.0 - anisotropy_org);
    let sigma_t_star = medium.sigma_t - medium.sigma_s + sigma_s_star;
    let min_sigma_t = min(medium.sigma_t.x, min(medium.sigma_t.y, medium.sigma_t.z));
    var origin = entry_point;
    var direction = entry_direction;
    var hit_flag = false;
    var final_hit = empty_local_hit();
    var have_opposite = false;
    var opposite_distance = 0.0;
    let walk_offset = subsurface_walk_offset(rng.offset);
    for (var bounce = 0u; bounce < 256u; bounce = bounce + 1u) {
        let step_offset = walk_offset + PRNG_BOUNCE_NUM * (bounce + 1u);
        var anisotropy = anisotropy_org;
        var guided_fraction = guided_fraction_org;
        var sigma_t = medium.sigma_t;
        var sigma_s = medium.sigma_s;
        if bounce > 9u {
            anisotropy = 0.0;
            guided_fraction = 0.75;
            sigma_t = sigma_t_star;
            sigma_s = sigma_s_star;
        }
        let rand_channel = path_rng_1d(
            rng.index,
            step_offset + PRNG_SUBSURFACE_COLOR_CHANNEL,
        );
        let channel_sample = gvolume_sample_channel(medium.alpha, throughput, rand_channel);
        let channel = channel_sample.channel;
        let channel_pdf = channel_sample.pdf;
        var sample_sigma_t = sigma_t[channel];
        let randt = path_rng_1d(
            rng.index,
            step_offset + PRNG_SUBSURFACE_SCATTER_DISTANCE,
        );
        var backward_fraction = 0.0;
        var forward_pdf_factor = 0.0;
        var forward_stretching = 1.0;
        var backward_pdf_factor = 0.0;
        var backward_stretching = 1.0;
        if bounce > 0u {
            let guided = path_rng_1d(
                rng.index,
                step_offset + PRNG_SUBSURFACE_GUIDE_STRATEGY,
            ) < guided_fraction;
            var guide_backward = false;
            if have_opposite {
                let x = clamp(dot(origin - entry_point, -normal), 0.0, opposite_distance);
                backward_fraction = 1.0 / (1.0 + exp((opposite_distance - 2.0 * x) / diffusion_length));
                guide_backward = path_rng_1d(
                    rng.index,
                    step_offset + PRNG_SUBSURFACE_GUIDE_DIRECTION,
                ) < backward_fraction;
            }
            let rand_scatter = path_rng_2d(
                rng.index,
                step_offset + PRNG_SUBSURFACE_BSDF,
            );
            var cos_theta = 0.0;
            var hg_pdf = 0.0;
            if guided {
                cos_theta = gphase_dwivedi_sample(diffusion_length, phase_log, rand_scatter.x);
                if guide_backward {
                    cos_theta = -cos_theta;
                }
                let new_direction = gphase_direction(normal, cos_theta, rand_scatter.y);
                hg_pdf = gphase_henyey_greenstein(dot(direction, new_direction), anisotropy);
                direction = new_direction;
            } else {
                let sampled = gsample_phase_henyey_greenstein(direction, anisotropy, rand_scatter);
                direction = sampled.direction;
                cos_theta = dot(direction, normal);
                hg_pdf = sampled.pdf;
            }
            forward_pdf_factor = (1.0 / (2.0 * PI))
                * gphase_dwivedi_eval(diffusion_length, phase_log, cos_theta)
                / max(hg_pdf, 1.0e-12);
            backward_pdf_factor = (1.0 / (2.0 * PI))
                * gphase_dwivedi_eval(diffusion_length, phase_log, -cos_theta)
                / max(hg_pdf, 1.0e-12);
            forward_stretching = 1.0 - cos_theta / diffusion_length;
            backward_stretching = 1.0 + cos_theta / diffusion_length;
            if guided {
                sample_sigma_t *= select(forward_stretching, backward_stretching, guide_backward);
            }
        }
        let t_sample = -log(max(1.0 - randt, 1.0e-20)) / max(sample_sigma_t, 1.0e-12);
        var trace_max = t_sample;
        var excluded = NO_TRIANGLE;
        if bounce == 0u {
            trace_max = max(t_sample, 10.0 / max(min_sigma_t, 1.0e-12));
            excluded = entry_triangle;
        }
        let local_hit = local_trace_mesh(origin, direction, trace_max, mesh_index, excluded, 0.0);
        var hit_surface = local_hit.hit != 0u;
        if bounce == 0u {
            if hit_surface {
                have_opposite = true;
                let triangle_hit = triangles[local_hit.triangle];
                let hh1 = local_hit.bary.x;
                let hh2 = local_hit.bary.y;
                let opposite_point = triangle_point(triangle_hit, vec3f(1.0 - hh1 - hh2, hh1, hh2));
                opposite_distance = dot(opposite_point - entry_point, -normal);
            }
            hit_surface = hit_surface && local_hit.t < t_sample;
        }
        let t = select(t_sample, local_hit.t, hit_surface);
        origin = origin + direction * t;
        let transmittance = exp(-sigma_t * t);
        var pdf = select(sigma_t * transmittance, transmittance, hit_surface);
        if bounce > 0u {
            let forward_sigma = sigma_t * forward_stretching;
            var guided_pdf = grandom_walk_pdf_vec(forward_sigma, t, hit_surface);
            if have_opposite {
                let back_pdf = grandom_walk_pdf_vec(sigma_t * backward_stretching, t, hit_surface);
                guided_pdf = mix(
                    guided_pdf * forward_pdf_factor,
                    back_pdf * backward_pdf_factor,
                    backward_fraction,
                );
            } else {
                guided_pdf = guided_pdf * forward_pdf_factor;
            }
            pdf = mix(pdf, guided_pdf, guided_fraction);
        }
        let pdf_dot = max(dot(channel_pdf, pdf), 1.0e-20);
        let numerator = select(sigma_s * transmittance, transmittance, hit_surface);
        throughput = throughput * numerator / pdf_dot;
        if hit_surface {
            hit_flag = true;
            final_hit = local_hit;
            break;
        }
        if max(throughput.x, max(throughput.y, throughput.z)) < 1.0e-6 {
            break;
        }
    }
    if !hit_flag {
        return ginvalid_exit(throughput);
    }
    return gexit_from_hit(final_hit, entry_backfacing, throughput);
}

fn burley_root_find(xi: f32) -> f32 {
    var r = select(15.0, exp(xi * xi * 2.4) - 1.0, xi <= 0.9);
    for (var i = 0u; i < 10u; i = i + 1u) {
        let exp_r_3 = exp(-r / 3.0);
        let exp_r = exp_r_3 * exp_r_3 * exp_r_3;
        let f = 1.0 - 0.25 * exp_r - 0.75 * exp_r_3 - xi;
        let df = 0.25 * exp_r + 0.25 * exp_r_3;
        if abs(f) < 1.0e-6 || df == 0.0 {
            break;
        }
        r = max(r - f / df, 0.0);
    }
    return r;
}
fn bssrdf_num_channels(radius: vec3f) -> f32 {
    var count = 0.0;
    if radius.x > 0.0 { count = count + 1.0; }
    if radius.y > 0.0 { count = count + 1.0; }
    if radius.z > 0.0 { count = count + 1.0; }
    return count;
}
fn bssrdf_sample(radius: vec3f, xi_in: f32) -> vec2f {
    let num_channels = bssrdf_num_channels(radius);
    var xi = xi_in * num_channels;
    var sampled_radius = 0.0;
    var sum = 0.0;
    for (var c = 0u; c < 3u; c = c + 1u) {
        let channel_radius = radius[c];
        if channel_radius > 0.0 {
            let next_sum = sum + 1.0;
            if xi < next_sum {
                xi = xi - sum;
                sampled_radius = channel_radius;
                break;
            }
            sum = next_sum;
        }
    }
    let r_scaled = burley_root_find(xi * 0.9963790093708328) * sampled_radius;
    let rm = 16.0 * sampled_radius;
    let height = gsafe_sqrt(rm * rm - r_scaled * r_scaled);
    return vec2f(r_scaled, height);
}
fn bssrdf_burley_pdf(d: f32, r: f32) -> f32 {
    if r == 0.0 || r >= 16.0 * d || d <= 0.0 {
        return 0.0;
    }
    let exp_r_3 = exp(-r / (3.0 * d));
    let exp_r = exp_r_3 * exp_r_3 * exp_r_3;
    return ((exp_r + exp_r_3) / (4.0 * d)) * (1.0 / 0.9963790093708328);
}
fn bssrdf_pdf_vec(radius: vec3f, r: f32) -> vec3f {
    return vec3f(
        bssrdf_burley_pdf(radius.x, r),
        bssrdf_burley_pdf(radius.y, r),
        bssrdf_burley_pdf(radius.z, r),
    );
}
fn bssrdf_disk_eval(radius: vec3f, disk_r: f32, r: f32) -> vec3f {
    let density = bssrdf_pdf_vec(radius, disk_r);
    let pdf = (density.x + density.y + density.z) / max(bssrdf_num_channels(radius), 1.0);
    if pdf > 0.0 {
        return bssrdf_pdf_vec(radius, r) / pdf;
    }
    return vec3f(0.0);
}
fn gsubsurface_disk(
    entry_point: vec3f,
    disk_normal_in: vec3f,
    entry_backfacing: bool,
    mesh_index: u32,
    radius: vec3f,
    throughput_in: vec3f,
    rng: PathRng,
) -> GSubsurfaceExit {
    let disk_rand = path_rng_2d(rng.index, rng.offset + PRNG_SUBSURFACE_DISK);
    let rand_x = disk_rand.x;
    let rand_y = disk_rand.y;
    let base_basis = gmake_orthonormals(normalize(disk_normal_in));
    var disk_n = base_basis[2];
    var disk_t = base_basis[0];
    var disk_b = base_basis[1];
    var pick_pdf_n = 0.5;
    var pick_pdf_t = 0.25;
    var pick_pdf_b = 0.25;
    var rand_axis = rand_y;
    if rand_y < 0.5 {
        rand_axis = rand_y * 2.0;
    } else if rand_y < 0.75 {
        let tmp = disk_n;
        disk_n = disk_t;
        disk_t = tmp;
        pick_pdf_n = 0.25;
        pick_pdf_t = 0.5;
        pick_pdf_b = 0.25;
        rand_axis = (rand_y - 0.5) * 4.0;
    } else {
        let tmp = disk_n;
        disk_n = disk_b;
        disk_b = tmp;
        pick_pdf_n = 0.25;
        pick_pdf_t = 0.25;
        pick_pdf_b = 0.5;
        rand_axis = (rand_y - 0.75) * 4.0;
    }
    let phi = 2.0 * PI * rand_axis;
    let sampled = bssrdf_sample(radius, rand_x);
    let disk_r = sampled.x;
    let disk_height = sampled.y;
    let disk_p = disk_t * (disk_r * cos(phi)) + disk_b * (disk_r * sin(phi));
    let ray_origin = entry_point + disk_n * disk_height + disk_p;
    let ray_direction = -disk_n;
    let ray_max = 2.0 * disk_height;
    var hit_ids: array<u32, 4>;
    var hit_barys: array<vec2f, 4>;
    var hit_points: array<vec3f, 4>;
    var hit_normals: array<vec3f, 4>;
    var hit_weights: array<vec3f, 4>;
    var hit_times: array<f32, 4>;
    var num_hits = 0u;
    var lcg_state = hash_uint3(rng.pixel ^ 0x68bc21ebu, rng.offset, rng.sample);
    if bvh[0] != 0u {
        let slabs = slab_ray(ray_origin, ray_direction);
        let order_base = 1u + bvh[0] * 8u;
        var stack: array<u32, STACK_SIZE>;
        var top = 0u;
        stack[0] = 0u;
        top = 1u;
        loop {
            if top == 0u {
                break;
            }
            top = top - 1u;
            let node = bvh_node(stack[top]);
            if !box_hit_from(node, slabs, ray_max, 0.0) {
                continue;
            }
            if (node.left & LEAF_FLAG) != 0u {
                let first = node.left & ~LEAF_FLAG;
                let count = node.right;
                for (var index = 0u; index < count; index = index + 1u) {
                    let triangle_id = bvh[order_base + first + index];
                    let triangle = triangles[triangle_id];
                    if triangle.info.y != mesh_index {
                        continue;
                    }
                    let result = intersect_triangle_from(ray_origin, ray_direction, triangle, 0.0);
                    if result.hit == 0u || result.t > ray_max {
                        continue;
                    }
                    var duplicate = false;
                    let checked = min(num_hits, 4u);
                    for (var i = 0u; i < checked; i = i + 1u) {
                        if hit_times[i] == result.t {
                            duplicate = true;
                            break;
                        }
                    }
                    if duplicate {
                        continue;
                    }
                    num_hits = num_hits + 1u;
                    var record = false;
                    var slot = 0u;
                    if num_hits <= 4u {
                        slot = num_hits - 1u;
                        record = true;
                    } else {
                        lcg_state = lcg_state * 1103515245u + 12345u;
                        let candidate = lcg_state % num_hits;
                        if candidate < 4u {
                            slot = candidate;
                            record = true;
                        }
                    }
                    if record {
                        hit_ids[slot] = triangle_id;
                        hit_barys[slot] = result.bary;
                        hit_times[slot] = result.t;
                    }
                }
            } else {
                stack[top] = node.left;
                top = top + 1u;
                stack[top] = node.right;
                top = top + 1u;
            }
        }
    }
    let hit_count = min(num_hits, 4u);
    if hit_count == 0u {
        return ginvalid_exit(throughput_in);
    }
    for (var i = 0u; i < hit_count; i = i + 1u) {
        let triangle = triangles[hit_ids[i]];
        let h1 = hit_barys[i].x;
        let h2 = hit_barys[i].y;
        let h0 = 1.0 - h1 - h2;
        let point = triangle_point(triangle, vec3f(h0, h1, h2));
        let raw = normalize(cross(
            triangle.p1.xyz - triangle.p0.xyz,
            triangle.p2.xyz - triangle.p0.xyz,
        ));
        let hit_n = select(raw, -raw, entry_backfacing);
        let pdf_n = pick_pdf_n * abs(dot(disk_n, hit_n));
        let pdf_t = pick_pdf_t * abs(dot(disk_t, hit_n));
        let pdf_b = pick_pdf_b * abs(dot(disk_b, hit_n));
        var mis = pdf_n / max(pdf_n * pdf_n + pdf_t * pdf_t + pdf_b * pdf_b, 1.0e-20);
        if num_hits > 4u {
            mis = mis * (f32(num_hits) / 4.0);
        }
        let r = length(point - entry_point);
        hit_points[i] = point;
        hit_normals[i] = hit_n;
        hit_weights[i] = bssrdf_disk_eval(radius, disk_r, r) * mis;
    }
    var sum_weights = 0.0;
    for (var i = 0u; i < hit_count; i = i + 1u) {
        sum_weights = sum_weights + average3(abs(hit_weights[i]));
    }
    let rand_resample = path_rng_1d(rng.index, rng.offset + PRNG_SUBSURFACE_DISK_RESAMPLE);
    let threshold = rand_resample * sum_weights;
    var partial_sum = 0.0;
    for (var i = 0u; i < hit_count; i = i + 1u) {
        let sample_weight = average3(abs(hit_weights[i]));
        let next_sum = partial_sum + sample_weight;
        if threshold < next_sum {
            let resampled = hit_weights[i] * (sum_weights / max(sample_weight, 1.0e-20));
            let final_throughput = throughput_in * resampled;
            let triangle = triangles[hit_ids[i]];
            let h1 = hit_barys[i].x;
            let h2 = hit_barys[i].y;
            let h0 = 1.0 - h1 - h2;
            var shading_normal = triangle.n0.xyz * h0 + triangle.n1.xyz * h1 + triangle.n2.xyz * h2;
            shading_normal = gsafe_normalize_fallback(shading_normal, hit_normals[i]);
            if dot(shading_normal, hit_normals[i]) < 0.0 {
                shading_normal = -shading_normal;
            }
            return GSubsurfaceExit(
                true,
                hit_points[i],
                hit_ids[i],
                hit_barys[i],
                shading_normal,
                hit_normals[i],
                final_throughput,
            );
        }
        partial_sum = next_sum;
    }
    return ginvalid_exit(throughput_in);
}
// #endif

/// The direct-light evaluation of the general closure stack (without the
/// selection inverse and path throughput).
struct GeneralNee {
    sum: vec3f,
    pdf: f32,
}

fn general_nee_and_pdf(
    closure: GeneralClosure,
    point: vec3f,
    view: vec3f,
    light_index: u32,
    sample: EmitterSample,
) -> GeneralNee {
    let to_light = sample.direction;
    let total = closure_selection_weight(closure);
    var sum = vec3f(0.0);
    var pdf = 0.0;
    for (var i = 0u; i < closure.layer_count; i = i + 1u) {
        let lobe = closure.layers[i];
        let evaluated = lobe_eval(lobe, view, to_light);
        if total > 0.0 && lobe.sample_weight > 0.0 {
            pdf = pdf + (lobe.sample_weight / total) * evaluated.pdf;
        }
        var n = lobe.normal;
        if lobe.kind == 5u {
            n = -lobe.normal;
        } else if lobe.kind == 6u {
            n = lobe.stored_normal;
        } else if lobe.kind == 3u {
            if dot(lobe.bsdf.normal, to_light) < 0.0 {
                n = -lobe.bsdf.normal;
            } else {
                n = lobe.bsdf.normal;
            }
        } else if lobe.kind == 4u {
            n = lobe.bsdf.normal;
        }
        let cos_no = dot(n, to_light);
        if cos_no <= 0.0 {
            continue;
        }
        if all(evaluated.eval == vec3f(0.0)) {
            continue;
        }
        let contribution = light_contribution(point, n, light_index, sample);
        if all(contribution <= vec3f(0.0)) {
            continue;
        }
        sum = sum + PI * evaluated.eval * (contribution / max(cos_no, 1.0e-6));
    }
    return GeneralNee(sum, pdf);
}

/// The general closure of a surface hit, with its tangent frame taken from
/// the hit triangle's material coordinates. The surface shading path and the
/// emitter-only pass share this setup so emission keeps one weighting.
fn surface_general_closure(
    material: Material,
    principled: PrincipledSample,
    triangle: Triangle,
    hit: Hit,
    hit_normal: vec3f,
    face_normal: vec3f,
    direction: vec3f,
    specular_transport: bool,
    wavelength_um: f32,
    diffuse_ancestor: bool,
) -> GeneralClosure {
    let dp1 = triangle.p1.xyz - triangle.p0.xyz;
    let dp2 = triangle.p2.xyz - triangle.p0.xyz;
    let duv1 = triangle.uv1.zw - triangle.uv0.zw;
    let duv2 = triangle.uv2.zw - triangle.uv0.zw;
    let determinant = duv1.x * duv2.y - duv1.y * duv2.x;
    var tangent = gmake_orthonormals(hit_normal)[0];
    var has_tangent = false;
    if abs(determinant) > 1.0e-12 {
        let candidate = (dp1 * duv2.y - dp2 * duv1.y) / determinant;
        if dot(candidate, candidate) > 1.0e-20 {
            tangent = normalize(candidate);
            has_tangent = true;
        }
    }
    return general_closure(
        material,
        principled,
        1.0,
        hit_normal,
        face_normal,
        -direction,
        tangent,
        has_tangent,
        hit.front_face == 0u,
        specular_transport,
        wavelength_um,
        diffuse_ancestor,
    );
}

/// Indirect light from the batch's paths, added to the earlier batches' sum in
/// global sample order.
fn indirect_lighting(texel: Texel, triangle: Triangle, earlier: SampleSum) -> SampleSum {
    let root = uniforms.light_tree_root;
    // A lamp needs power to enter the tree, and an emissive surface lights a
    // path without one. With neither, every path is black.
    let scene_emits = uniforms.has_emissive != 0u;
    if root == NO_TREE_ROOT && !scene_emits {
        return earlier;
    }
    var total_sum = earlier.sum;
    var accepted_paths = earlier.count;
    // #if MIP_FILTERING
    let primary_differential = primary_differentials(texel, triangle);
    // #endif
    let rng_pixel = per_texel_rng_pixel(texel);
    let sequence_length = blue_noise_sequence_length(uniforms.total_samples);

    for (var offset = 0u; offset < uniforms.samples; offset = offset + 1u) {
        let path = uniforms.sample_start + offset;
        let weights = primary_weights(texel, triangle, path, rng_pixel, sequence_length);
        if weights.x < -1e-6 || weights.y < -1e-6 || weights.z < -1e-6 {
            continue;
        }
        let index = blue_noise_index(rng_pixel, path, sequence_length);
        var rng = PathRng(rng_pixel, path, index, PRNG_BOUNCE_NUM);
        let primary = surface_from_weights(triangle, normalized_weights(weights));

        var origin = primary.point;
        var ray_dP = 0.0;
        var ray_dD = 0.0;
        // #if MIP_FILTERING
        ray_dP = primary_differential.d_p_compact;
        // #endif
        let shading_normal = primary.normal;
        // The light the texel receives straight from a lamp belongs to the
        // direct pass, so the first leg reads no lamp and needs no density.
        var vertex = GatherVertex(primary.point, shading_normal, 0.0, false);
        let raw_geometric = normalize(cross(
            triangle.p1.xyz - triangle.p0.xyz,
            triangle.p2.xyz - triangle.p0.xyz,
        ));
        var ray_geometric = select(
            raw_geometric,
            -raw_geometric,
            dot(raw_geometric, primary.normal) < 0.0,
        );
        var source_triangle = texel.triangle;
        var throughput = vec3f(1.0);
        // The primary surface's own BSDF is excluded: the stored value is the
        // incident light, so the first direction is cosine-weighted.
        let primary_direction = path_rng_3d(rng.index, PRNG_BOUNCE_NUM + PRNG_SURFACE_BSDF);
        var direction = gsample_cos_hemisphere(
            shading_normal,
            vec2f(primary_direction.x, primary_direction.y),
        );
        // The primary surface's continuation starts the first secondary bounce
        // block, as Cycles' path_state_next does after the primary BSDF draw.
        // A direction below the geometric face fails Cycles' diffuse sample
        // check and contributes nothing, so such a path ends here.
        rng.offset = rng.offset + PRNG_BOUNCE_NUM;
        var ended = dot(ray_geometric, direction) <= 0.0;
        var specular_depth = 0u;
        // The primary receiver's cosine continuation counts as the first
        // diffuse bounce, matching Cycles' path state at the first secondary
        // surface. A surface is shaded while both depths are within their
        // limits.
        var diffuse_depth = 1u;
        // True when a surface at a bounce limit still sampled its continuation:
        // the next leg then looks only for a forward finite-emitter hit, as
        // Cycles terminates at the next surface but keeps a lamp hit for MIS.
        var terminate_after = false;
        // True once the path has taken a specular continuation, recorded in
        // the per-path diagnostic record.
        var taken_specular = false;
        var path_wavelength = 0.0;
        // #if DISPERSION
        var path_wavelength_weight = vec3f(0.0);
        var wavelength_ready = false;
        var spectral = false;
        let wavelength_rand = path_rng_1d(
            rng.index,
            PRNG_BOUNCE_NUM + PRNG_WAVELENGTH,
        );
        // #endif
        // One extra pass after the last surface bounce looks only for the
        // light that its continuation ray meets, a finite emitter's or an
        // emissive surface's, and adds no surface bounce. A surface at a
        // depth limit starts the same pass, because its NEE was weighted
        // against the continuation it sampled.
        for (var bounce = 0u; bounce <= uniforms.bounces; bounce = bounce + 1u) {
            if ended {
                break;
            }
            let lamp_only = bounce == uniforms.bounces || terminate_after;
            if !lamp_only
                && (diffuse_depth > uniforms.diffuse_bounces
                    || specular_depth > uniforms.glossy_bounces)
            {
                break;
            }
            // The leg's origin stays with its vertex while the ray passes
            // transparent surfaces; `span_start` is how far it has come.
            let leg_origin = path_ray_origin(
                origin,
                direction,
                ray_geometric,
                triangles[source_triangle],
            );
            var ray_origin = leg_origin;
            var span_start = 0.0;
            var transparent_hits = 0u;
            // One turn for each surface the ray meets. A `continue` passes the
            // surface: the continuing block then moves the ray behind it.
            loop {
                let hit = trace_path(ray_origin, direction, 1e30, GATHER_CULL, source_triangle);
                // The next ray starts at this surface, reflected or passed on.
                source_triangle = hit.triangle;
                let triangle = triangles[select(hit.triangle, 0u, hit.hit == 0u)];
                var geometry: HitGeometry;
                var span_end = 1e30;
                if hit.hit != 0u {
                    geometry = hit_geometry(triangle, hit);
                    span_end = dot(geometry.point - leg_origin, direction);
                }
                // #if FINITE_LIGHTS
                if bounce > 0u && uniforms.finite_light_count > 0u {
                    total_sum = total_sum + forward_lamp_light(
                        root,
                        vertex,
                        throughput,
                        leg_origin,
                        direction,
                        span_start,
                        span_end,
                    );
                }
                // #endif
                if hit.hit == 0u {
                    ended = true;
                    break;
                }

                let hit_point = geometry.point;
                let hit_normal = geometry.normal;
                let face_normal = geometry.face_normal;
                let material = materials[triangle.info.x];
                let material_uv = geometry.uv;

                var hit_uv_derivatives = zero_derivatives();
                var transferred_dP = 0.0;
// #if MIP_FILTERING
                if uniforms.texture_mip_filtering != 0u {
                    let hit_distance = dot(hit_point - ray_origin, direction);
                    transferred_dP = ray_dP + hit_distance * ray_dD;
                    hit_uv_derivatives =
                        hit_derivatives(triangle, face_normal, transferred_dP);
                }
                // #endif

                // The branch is the estimator: an opaque surface always takes
                // the surface branch, a clear one always passes, and a partial
                // one is chosen with its own probability. No inverse weight is
                // applied, so the mean is alpha times the surface contribution
                // plus (1 - alpha) times the pass-through contribution.
                // #if GENERAL
                let general_material = material_is_general(material);
                var principled: PrincipledSample;
                var hit_surface: MaterialSample;
                var base_alpha = 1.0;
                if general_material {
                    principled = material_principled(material, material_uv, hit_uv_derivatives);
                    base_alpha = principled.base_alpha;
                } else {
                    hit_surface = material_surface(material, material_uv, hit_uv_derivatives);
                    base_alpha = hit_surface.base_alpha;
                }
                // #else
                let general_material = false;
                var hit_surface: MaterialSample;
                var base_alpha = 1.0;
                hit_surface = material_surface(material, material_uv, hit_uv_derivatives);
                base_alpha = hit_surface.base_alpha;
                // #endif
                // #if ALPHA
                let alpha = material_alpha_from(material, base_alpha);
                var surface = alpha >= 1.0;
                if alpha > 0.0 && alpha < 1.0 {
                    surface = path_rng_1d(
                        rng.index,
                        rng.offset + PRNG_SURFACE_ALPHA,
                    ) < alpha;
                }
                // #else
                let alpha = 1.0;
                let surface = true;
                // #endif
                // #if GENERAL
                var closure: GeneralClosure;
                var closure_dispersion = vec3f(1.0);
                if surface && general_material {
                    // #if DISPERSION
                    if !wavelength_ready
                        && principled.transmission_weight > CLOSURE_WEIGHT_CUTOFF
                        && !principled.thin_wall
                        && principled.dispersion_scale > 0.0
                        && principled.dispersion_abbe > 0.0
                    {
                        let sampled_wavelength = gsample_wavelength(wavelength_rand);
                        path_wavelength = sampled_wavelength.wavelength;
                        path_wavelength_weight = gdispersion_weight(
                            sampled_wavelength.wavelength,
                            sampled_wavelength.probability,
                        );
                        wavelength_ready = true;
                    }
                    // #endif
                    closure = surface_general_closure(
                        material,
                        principled,
                        triangle,
                        hit,
                        hit_normal,
                        face_normal,
                        direction,
                        uniforms.specular_transport != 0u,
                        path_wavelength,
                        diffuse_depth > 0u,
                    );
                    // #if DISPERSION
                    if closure.has_dispersion && !spectral {
                        spectral = true;
                        if !wavelength_ready {
                            let sampled_wavelength = gsample_wavelength(wavelength_rand);
                            path_wavelength = sampled_wavelength.wavelength;
                            path_wavelength_weight = gdispersion_weight(
                                sampled_wavelength.wavelength,
                                sampled_wavelength.probability,
                            );
                            wavelength_ready = true;
                        }
                        closure_dispersion = path_wavelength_weight;
                    }
                    // #endif
                }
                // #endif
                if lamp_only && surface {
                    // A terminated path still adds the emission of an emissive
                    // surface it meets, weighted like the surface path below
                    // but with no BSDF sample or light sample. It passes on
                    // through the surface's transparent weight, because the
                    // light samples at its vertex passed there too.
                    // #if GENERAL
                    if general_material {
                        let path_throughput = throughput * closure_dispersion;
                        total_sum = total_sum
                            + clamp_emission(path_throughput * closure.emission, bounce);
                        if any(closure.transparent > vec3f(0.0)) {
                            throughput = path_throughput * closure.transparent;
                            continue;
                        }
                    }
                    // #endif
                    ended = true;
                    break;
                }
                // The engine samples the page for any target surface that
                // shades light, whether this sample takes the surface branch
                // or passes the light through. A fully clear surface shades
                // nothing, so it is not checked.
                if alpha > 0.0 && !lamp_only {
                    count_footprint(triangle, hit.bary);
                }
                if !surface {
                    continue;
                }

                let view = -direction;
                // #if GENERAL
                if general_material {
// #if MIP_FILTERING
                    if uniforms.texture_mip_filtering != 0u {
                        ray_dP = transferred_dP;
                        ray_dD = widen_dd(ray_dD, general_closure_average_roughness_squared(closure));
                    }
                    // #endif
                    var light_normal = gsafe_normalize_fallback(hit_normal, vec3f(0.0, 0.0, 1.0));
                    if principled.normal_valid {
                        light_normal = gsafe_normalize_fallback(principled.normal_override, light_normal);
                    }
                    let has_transmission = general_closure_has_transmission(
                        closure,
                        principled.transmission_weight,
                    );
                    let path_throughput = throughput * closure_dispersion;
                    let emitted = path_throughput * closure.emission;
                    let light_rand = path_rng_3d(rng.index, rng.offset + PRNG_LIGHT);
                    let u_emitter_x = light_rand.x;
                    let u_emitter_y = light_rand.y;
                    let u_selection = light_rand.z;
                    let selection = light_tree_sample(
                        root,
                        u_selection,
                        hit_point,
                        light_normal,
                        has_transmission,
                    );
                    var light_value = vec3f(0.0);
                    if selection.valid != 0u && selection.pdf > 0.0 {
                        let index = selection.light_index;
                        let emitter = sample_emitter(
                            index,
                            hit_point,
                            light_normal,
                            u_emitter_x,
                            u_emitter_y,
                            has_transmission,
                        );
                        if emitter.valid != 0u {
                            let nee = general_nee_and_pdf(
                                closure,
                                hit_point,
                                view,
                                index,
                                emitter,
                            );
                            light_value = path_throughput * (nee.sum / selection.pdf);
                            if u32(lights[index].params3.z) != 0u {
                                let nee_pdf = selection.pdf
                                    * emitter_pdf_solid(
                                        index,
                                        hit_point,
                                        light_normal,
                                        emitter.position,
                                        has_transmission,
                                    );
                                light_value = light_value * power_heuristic(nee_pdf, nee.pdf);
                            }
                            // #if SHADOWS
                            if lights[index].params2.x > 0.5 && any(light_value > vec3f(0.0)) {
                                light_value = light_value * shadow_transmission(
                                    hit_point,
                                    triangle,
                                    geometry.weights,
                                    hit_normal,
                                    face_normal,
                                    hit.triangle,
                                    index,
                                    emitter.position,
                                );
                            }
                            // #endif
                        }
                    }
                    // The sampled light and the surface's own emission are two
                    // contributions, each with its own clamp.
                    total_sum = total_sum
                        + (clamp_contribution(light_value) + clamp_emission(emitted, bounce));

                    let transparent_average = average3(closure.transparent);
                    let total_weight = closure_selection_weight(closure);
                    if total_weight <= 0.0 {
                        ended = true;
                    } else {
                        let bsdf_rand = path_rng_3d(rng.index, rng.offset + PRNG_SURFACE_BSDF);
                        let selection = bsdf_rand.z;
                        let selection_target = clamp(selection, 0.0, 0.999999) * total_weight;
                        if selection_target < transparent_average {
                            // The pane passes the ray straight on, so the leg
                            // keeps its vertex: the light samples there reach
                            // the lamps behind the pane as well.
                            let pick_probability = transparent_average / total_weight;
                            throughput = path_throughput * closure.transparent / pick_probability;
                            continue;
                        } else {
                            var partial = transparent_average;
                            var chosen = 0u;
                            var chosen_start = transparent_average;
                            var found = false;
                            for (var li = 0u; li < closure.layer_count; li = li + 1u) {
                                let layer_weight = closure.layers[li].sample_weight;
                                let previous = partial;
                                partial = partial + layer_weight;
                                if selection_target < partial {
                                    chosen = li;
                                    chosen_start = previous;
                                    found = true;
                                    break;
                                }
                            }
                            if !found {
                                ended = true;
                            } else {
                                let lobe = closure.layers[chosen];
                                let lobe_specular = lobe.kind == 3u || lobe.kind == 4u;
                                let over_limit = select(
                                    diffuse_depth >= uniforms.diffuse_bounces,
                                    specular_depth >= uniforms.glossy_bounces,
                                    lobe_specular,
                                );
                                if over_limit {
                                    // A subsurface entry has no NEE at this
                                    // surface, so there is no forward strategy
                                    // to pair with; every other lobe samples
                                    // its continuation for a finite-emitter hit
                                    // or an emissive surface the emitter-only
                                    // leg can meet.
                                    if lobe.kind == 7u
                                        || (uniforms.finite_light_count == 0u
                                            && uniforms.has_emissive == 0u)
                                    {
                                        ended = true;
                                    } else {
                                        terminate_after = true;
                                    }
                                }
                                if !ended {
                                    let pick_probability = lobe.sample_weight / total_weight;
                                    // #if SUBSURFACE
                                    if lobe.kind == 7u {
                                        if pick_probability <= 0.0 {
                                            ended = true;
                                        } else {
                                            let entry_backfacing = hit.front_face == 0u;
                                            let walk_throughput = path_throughput * lobe.weight / pick_probability;
                                            let subsurface_rng = PathRng(
                                                rng.pixel,
                                                rng.sample,
                                                rng.index,
                                                rng.offset + PRNG_BOUNCE_NUM,
                                            );
                                            var exit_state: GSubsurfaceExit;
                                            // #if SUBSURFACE_DISK
                                            if lobe.ss_method == 1u {
                                                exit_state = gsubsurface_disk(
                                                    hit_point,
                                                    face_normal,
                                                    entry_backfacing,
                                                    triangle.info.y,
                                                    lobe.ss_radius,
                                                    walk_throughput,
                                                    subsurface_rng,
                                                );
                                            } else {
                                            // #else
                                            {
                                            // #endif
                                                let entry_rand = path_rng_2d(
                                                    subsurface_rng.index,
                                                    subsurface_rng.offset
                                                        + PRNG_SUBSURFACE_BSDF,
                                                );
                                                let entry = gsubsurface_entry_bounce(
                                                    lobe.normal,
                                                    view,
                                                    lobe.ss_ior,
                                                    lobe.ss_alpha,
                                                    lobe.ss_method,
                                                    entry_rand,
                                                );
                                                if !entry.valid || dot(face_normal, entry.direction) >= 0.0 {
                                                    ended = true;
                                                    exit_state = ginvalid_exit(walk_throughput);
                                                } else {
                                                    exit_state = gsubsurface_random_walk(
                                                        hit_point,
                                                        entry.direction,
                                                        hit.triangle,
                                                        triangle.info.y,
                                                        lobe.normal,
                                                        entry_backfacing,
                                                        lobe.ss_albedo,
                                                        lobe.ss_radius,
                                                        lobe.ss_anisotropy,
                                                        lobe.ss_method,
                                                        walk_throughput,
                                                        subsurface_rng,
                                                    );
                                                }
                                            }
                                            if !exit_state.valid {
                                                ended = true;
                                            } else {
                                                let exit_triangle = triangles[exit_state.triangle_id];
                                                let exit_rng = PathRng(
                                                    rng.pixel,
                                                    rng.sample,
                                                    rng.index,
                                                    rng.offset + 2u * PRNG_BOUNCE_NUM,
                                                );
                                                let exit_light = path_rng_3d(
                                                    exit_rng.index,
                                                    exit_rng.offset + PRNG_LIGHT,
                                                );
                                                let exit_selection = light_tree_sample(
                                                    root,
                                                    exit_light.z,
                                                    exit_state.point,
                                                    exit_state.normal,
                                                    false,
                                                );
                                                if exit_selection.valid != 0u
                                                    && exit_selection.pdf > 0.0
                                                {
                                                    let exit_index = exit_selection.light_index;
                                                    let exit_emitter = sample_emitter(
                                                        exit_index,
                                                        exit_state.point,
                                                        exit_state.normal,
                                                        exit_light.x,
                                                        exit_light.y,
                                                        false,
                                                    );
                                                    if exit_emitter.valid != 0u {
                                                        var exit_value = exit_state.throughput
                                                            * light_contribution(
                                                                exit_state.point,
                                                                exit_state.normal,
                                                                exit_index,
                                                                exit_emitter,
                                                            )
                                                            / exit_selection.pdf;
                                                        if u32(lights[exit_index].params3.z) != 0u {
                                                            let exit_nee_pdf = exit_selection.pdf
                                                                * emitter_pdf_solid(
                                                                    exit_index,
                                                                    exit_state.point,
                                                                    exit_state.normal,
                                                                    exit_emitter.position,
                                                                    false,
                                                                );
                                                            let exit_bsdf_pdf = max(
                                                                dot(
                                                                    exit_state.normal,
                                                                    exit_emitter.direction,
                                                                ),
                                                                0.0,
                                                            ) / PI;
                                                            exit_value = exit_value
                                                                * power_heuristic(
                                                                    exit_nee_pdf,
                                                                    exit_bsdf_pdf,
                                                                );
                                                        }
                                                        // #if SHADOWS
                                                        if lights[exit_index].params2.x > 0.5
                                                            && any(exit_value > vec3f(0.0))
                                                        {
                                                            exit_value = exit_value * shadow_transmission(
                                                                exit_state.point,
                                                                exit_triangle,
                                                                vec3f(
                                                                    1.0 - exit_state.bary.x - exit_state.bary.y,
                                                                    exit_state.bary.x,
                                                                    exit_state.bary.y,
                                                                ),
                                                                exit_state.normal,
                                                                exit_state.geometric,
                                                                exit_state.triangle_id,
                                                                exit_index,
                                                                exit_emitter.position,
                                                            );
                                                        }
                                                        // #endif
                                                        let exit_sampled = clamp_contribution(exit_value);
                                                        total_sum = total_sum + exit_sampled;
                                                    }
                                                }
                                                let exit_direction = path_rng_3d(
                                                    exit_rng.index,
                                                    exit_rng.offset + PRNG_SURFACE_BSDF,
                                                );
                                                direction = gsample_cos_hemisphere(
                                                    exit_state.normal,
                                                    vec2f(exit_direction.x, exit_direction.y),
                                                );
                                                if dot(exit_state.geometric, direction) <= 0.0 {
                                                    ended = true;
                                                } else {
                                                    rng.offset = exit_rng.offset;
                                                    throughput = exit_state.throughput;
                                                    origin = exit_state.point;
                                                    source_triangle = exit_state.triangle_id;
                                                    ray_geometric = exit_state.geometric;
                                                    diffuse_depth = diffuse_depth + 1u;
                                                    vertex = GatherVertex(
                                                        exit_state.point,
                                                        exit_state.normal,
                                                        max(
                                                            dot(exit_state.normal, direction),
                                                            0.0,
                                                        ) / PI,
                                                        false,
                                                    );
// #if MIP_FILTERING
                                                    if uniforms.texture_mip_filtering != 0u {
                                                        // The exit samples a cosine hemisphere,
                                                        // so the direction differential starts
                                                        // at the diffuse spread while the
                                                        // position differential keeps the
                                                        // subsurface entry radius.
                                                        let spread = average3(lobe.ss_radius);
                                                        ray_dP = select(
                                                            0.0,
                                                            spread,
                                                            spread > 0.0 && spread < 1.0e30,
                                                        );
                                                        ray_dD = widen_dd(0.0, 1.0);
                                                    }
                                                    // #endif
                                                }
                                            }
                                        }
                                    } else {
                                    // #else
                                    {
                                    // #endif
                                        let z_lobe = clamp(
                                            (selection_target - chosen_start)
                                                / max(lobe.sample_weight, 1.0e-30),
                                            0.0,
                                            1.0,
                                        );
                                        let selection_rand = vec3f(
                                            bsdf_rand.x,
                                            bsdf_rand.y,
                                            z_lobe,
                                        );
                                        let sample = lobe_sample(lobe, view, face_normal, selection_rand);
                                        if !sample.valid || pick_probability <= 0.0 || sample.pdf <= 0.0 {
                                            ended = true;
                                        } else {
                                            throughput = path_throughput * sample.eval / (pick_probability * sample.pdf);
                                            direction = normalize(sample.wo);
                                            origin = hit_point;
                                            ray_geometric = select(-face_normal, face_normal, dot(face_normal, direction) >= 0.0);
                                            let densities = general_closure_direction_pdf_pair(
                                                closure,
                                                chosen,
                                                view,
                                                direction,
                                            );
                                            var ray_pdf = GENERAL_DELTA_MIS_PDF;
                                            if densities.x > 0.0 {
                                                ray_pdf = select(0.0, densities.y, densities.y > 0.0);
                                            }
                                            vertex = GatherVertex(
                                                hit_point,
                                                light_normal,
                                                ray_pdf,
                                                has_transmission,
                                            );
                                            if lobe.kind == 3u || lobe.kind == 4u {
                                                specular_depth = specular_depth + 1u;
                                                taken_specular = true;
                                            } else {
                                                diffuse_depth = diffuse_depth + 1u;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    rng.offset = rng.offset + PRNG_BOUNCE_NUM;
                    if ended {
                        break;
                    }
                    break;
                } else {
                // #else
                {
                // #endif
                let spec_normal =
                    ensure_valid_specular_reflection(face_normal, view, hit_normal);
                let view_cosine_spec = clamp(dot(spec_normal, view), 0.0, 1.0);
                let closure = principled_closure(
                    material,
                    hit_surface,
                    view_cosine_spec,
                    uniforms.specular_transport != 0u,
                );
// #if MIP_FILTERING
                if uniforms.texture_mip_filtering != 0u {
                    ray_dP = transferred_dP;
                    ray_dD = widen_dd(ray_dD, closure_average_roughness_squared(closure));
                }
                // #endif
                let diffuse_albedo = closure.diffuse_albedo;
                let specular_energy = closure.specular_energy;
                let specular_pick = closure_specular_pick(closure);
                let path_throughput = throughput;
                let light_rand = path_rng_3d(rng.index, rng.offset + PRNG_LIGHT);
                let u_emitter_x = light_rand.x;
                let u_emitter_y = light_rand.y;
                let u_selection = light_rand.z;
                let selection = light_tree_sample(
                    root,
                    u_selection,
                    hit_point,
                    hit_normal,
                    false,
                );
                if selection.valid != 0u && selection.pdf > 0.0 {
                    let index = selection.light_index;
                    let sample = sample_emitter(
                        index,
                        hit_point,
                        hit_normal,
                        u_emitter_x,
                        u_emitter_y,
                        false,
                    );
                    if sample.valid != 0u {
                        let inverse = 1.0 / selection.pdf;
                        let diffuse_contribution =
                            light_contribution(hit_point, hit_normal, index, sample) * inverse;
                        let spec_contribution =
                            light_contribution(hit_point, spec_normal, index, sample) * inverse;
                        var value = path_throughput * (diffuse_albedo * diffuse_contribution);
                        var specular_lobe_value = vec3f(0.0);
                        if any(spec_contribution > vec3f(0.0)) && uniforms.specular_transport != 0u {
                            // The specular reflection of this light travels back
                            // toward the previous vertex, opposite the traced ray.
                            let incoming = sample.direction;
                            let specular = specular_lobe(
                                closure,
                                spec_normal,
                                incoming,
                                view,
                                half_vector(incoming, view),
                            );
                            specular_lobe_value = specular;
                            // The contribution is the incident E/pi, so the lobe's
                            // radiance term is pi times it.
                            value = value + path_throughput * (spec_contribution * specular) * PI;
                        }
                        let extent = u32(lights[index].params3.z);
                        if extent != 0u {
                            let nee_pdf = selection.pdf
                                * emitter_pdf_solid(
                                    index,
                                    hit_point,
                                    hit_normal,
                                    sample.position,
                                    false,
                                );
                            let bsdf_pdf = bsdf_direction_pdf(
                                closure,
                                hit_normal,
                                spec_normal,
                                face_normal,
                                view,
                                sample.direction,
                                hit_surface.roughness,
                                specular_pick,
                            );
                            value = value * power_heuristic(nee_pdf, bsdf_pdf);
                        }
                        let value_before_shadow = value;
                        // #if SHADOWS
                        if lights[index].params2.x > 0.5 && any(value > vec3f(0.0)) {
                            value = value * shadow_transmission(
                                hit_point,
                                triangle,
                                geometry.weights,
                                hit_normal,
                                face_normal,
                                hit.triangle,
                                index,
                                sample.position,
                            );
                        }
                        // #endif
                        let sampled = clamp_contribution(value);
// #if DEBUG
                        if uniforms.debug_dump != 0u && path < uniforms.debug_path_limit {
                            var listed = false;
                            for (var entry = 0u; entry < uniforms.debug_texel_count; entry = entry + 1u) {
                                if debug_texels[entry] == texel.page {
                                    listed = true;
                                    break;
                                }
                            }
                            if listed {
                                let slot = atomicAdd(&debug_counter, 1u);
                                if slot < uniforms.debug_record_limit {
                                    let base = slot * 32u;
                                    debug_records[base + 0u] = f32(texel.page);
                                    debug_records[base + 1u] = f32(path);
                                    debug_records[base + 2u] = f32(bounce);
                                    debug_records[base + 3u] = 0.0;
                                    debug_records[base + 4u] = f32(index);
                                    debug_records[base + 5u] = inverse;
                                    debug_records[base + 6u] = diffuse_contribution.x;
                                    debug_records[base + 7u] = diffuse_contribution.y;
                                    debug_records[base + 8u] = diffuse_contribution.z;
                                    debug_records[base + 9u] = diffuse_albedo.x;
                                    debug_records[base + 10u] = diffuse_albedo.y;
                                    debug_records[base + 11u] = diffuse_albedo.z;
                                    debug_records[base + 12u] = specular_lobe_value.x;
                                    debug_records[base + 13u] = specular_lobe_value.y;
                                    debug_records[base + 14u] = specular_lobe_value.z;
                                    debug_records[base + 15u] = path_throughput.x;
                                    debug_records[base + 16u] = path_throughput.y;
                                    debug_records[base + 17u] = path_throughput.z;
                                    debug_records[base + 18u] = value_before_shadow.x;
                                    debug_records[base + 19u] = value_before_shadow.y;
                                    debug_records[base + 20u] = value_before_shadow.z;
                                    debug_records[base + 21u] = sampled.x;
                                    debug_records[base + 22u] = sampled.y;
                                    debug_records[base + 23u] = sampled.z;
                                    debug_records[base + 24u] = hit_point.x;
                                    debug_records[base + 25u] = hit_point.y;
                                    debug_records[base + 26u] = hit_point.z;
                                    debug_records[base + 27u] = hit_normal.x;
                                    debug_records[base + 28u] = hit_normal.y;
                                    debug_records[base + 29u] = hit_normal.z;
                                    debug_records[base + 30u] = select(0.0, 1.0, taken_specular);
                                }
                            }
                        }
                        // #endif
                        total_sum = total_sum + sampled;
                    }
                }

                // The continuation samples one lobe with its own probability
                // and its matching direction density. The light NEE above reads
                // the pre-hit throughput, so it does not depend on this split.
                let bsdf_rand = path_rng_3d(rng.index, rng.offset + PRNG_SURFACE_BSDF);
                let lobe_pick = bsdf_rand.z;
                if specular_pick > 0.0 && lobe_pick < specular_pick {
                    if specular_depth >= uniforms.glossy_bounces {
                        if uniforms.finite_light_count == 0u && uniforms.has_emissive == 0u {
                            ended = true;
                        } else {
                            terminate_after = true;
                        }
                    }
                    if !ended {
                        specular_depth = specular_depth + 1u;
                        // The lobe is sampled as a mixture: the single scatter
                        // by the GGX half-vector, the multiple scatter by a
                        // cosine. The mixture density covers both lobes and
                        // bounds the per-bounce weight.
                        let use_cosine = path_rng_1d(
                            rng.index,
                            rng.offset + PRNG_SURFACE_MIX,
                        ) < MULTIPLE_SAMPLE_MIX;
                        var half = vec3f(0.0);
                        var next_direction = vec3f(0.0);
                        if use_cosine {
                            next_direction = gsample_cos_hemisphere(
                                spec_normal,
                                vec2f(bsdf_rand.x, bsdf_rand.y),
                            );
                        } else {
                            half = sample_ggx_visible(
                                spec_normal,
                                view,
                                hit_surface.roughness,
                                bsdf_rand.x,
                                bsdf_rand.y,
                            );
                            let view_dot_half = dot(view, half);
                            next_direction = 2.0 * view_dot_half * half - view;
                        }
                        let next_cosine = dot(spec_normal, next_direction);
                        var pdf_ggx = 0.0;
                        var pdf_cos = 0.0;
                        var valid = false;
                        if next_cosine > 0.0 && dot(face_normal, next_direction) >= 0.0 {
                            if use_cosine {
                                let half_sum = next_direction + view;
                                if dot(half_sum, half_sum) > 1e-12 {
                                    half = normalize(half_sum);
                                    pdf_ggx = ggx_visible_pdf(
                                        spec_normal,
                                        view,
                                        half,
                                        hit_surface.roughness,
                                    );
                                    pdf_cos = next_cosine / PI;
                                    valid = true;
                                }
                            } else if dot(view, half) > 0.0 {
                                pdf_ggx = ggx_visible_pdf(
                                    spec_normal,
                                    view,
                                    half,
                                    hit_surface.roughness,
                                );
                                pdf_cos = next_cosine / PI;
                                valid = true;
                            }
                        }
                        var carried = false;
                        if valid {
                            let pdf = MULTIPLE_SAMPLE_MIX * pdf_cos
                                + (1.0 - MULTIPLE_SAMPLE_MIX) * pdf_ggx;
                            if pdf > 0.0 {
                                let specular = specular_lobe(
                                    closure,
                                    spec_normal,
                                    normalize(next_direction),
                                    view,
                                    half,
                                );
                                throughput = path_throughput
                                    * specular
                                    * (next_cosine / (specular_pick * pdf));
                                direction = normalize(next_direction);
                                carried = true;
                                taken_specular = true;
                            }
                        }
                        if !carried {
                            ended = true;
                        }
                    }
                } else {
                    let diffuse_pick = 1.0 - specular_pick;
                    if diffuse_pick > 0.0 {
                        if diffuse_depth >= uniforms.diffuse_bounces {
                            if uniforms.finite_light_count == 0u && uniforms.has_emissive == 0u {
                                ended = true;
                            } else {
                                terminate_after = true;
                            }
                        }
                        if !ended {
                            diffuse_depth = diffuse_depth + 1u;
                            throughput = path_throughput * diffuse_albedo / diffuse_pick;
                            direction = gsample_cos_hemisphere(
                                hit_normal,
                                vec2f(bsdf_rand.x, bsdf_rand.y),
                            );
                            ended = dot(face_normal, direction) <= 0.0;
                        }
                    } else {
                        ended = true;
                    }
                }

                origin = hit_point;
                ray_geometric = face_normal;
                // Either lobe can send a ray along this direction, so the lamp
                // weight reads the density of both, as at the light sample.
                let ray_pdf = bsdf_direction_pdf(
                    closure,
                    hit_normal,
                    spec_normal,
                    face_normal,
                    view,
                    direction,
                    hit_surface.roughness,
                    specular_pick,
                );
                vertex = GatherVertex(hit_point, hit_normal, ray_pdf, false);
                rng.offset = rng.offset + PRNG_BOUNCE_NUM;
                break;
                }

                // This block reads variables only. The Metal writer puts it
                // ahead of the body, where a `let` of the body has no value.
                continuing {
                    // The cap bounds the crossings of one leg, not its
                    // surfaces: a surface at the cap was still shaded when
                    // chosen, and only the pass beyond it drops the path.
                    ended = transparent_hits >= TRANSPARENT_HIT_LIMIT;
                    if ended && any(throughput > vec3f(0.0)) {
                        atomicAdd(&rays.capped, 1u);
                    }
                    transparent_hits = transparent_hits + 1u;
                    rng.offset = rng.offset + PRNG_BOUNCE_NUM;
                    // #if MIP_FILTERING
                    if uniforms.texture_mip_filtering != 0u {
                        ray_dP = transferred_dP;
                    }
                    // #endif
                    ray_origin = geometry.point + direction * 1e-4;
                    span_start = span_end;
                    break if ended;
                }
            }
            if ended {
                break;
            }
        }
        accepted_paths = accepted_paths + 1u;
    }
    return SampleSum(total_sum, accepted_paths);
}

/// The representative surface point and normal of one valid texel.
///
/// The texel's centre is the representative point for material, alpha and
/// presence. The rasteriser stores the sub-sample that proved coverage; that
/// point serves the chart's edge texels, whose centre falls outside the
/// triangle.
fn texel_surface(texel: Texel) -> Surface {
    let triangle = triangles[texel.triangle];
    let page_x = texel.page % uniforms.width;
    let page_y = texel.page / uniforms.width;
    let centre = vec2f(
        (f32(page_x) + 0.5) / f32(uniforms.width),
        (f32(page_y) + 0.5) / f32(uniforms.height),
    );
    var weights = chart_weights(centre, triangle.uv0.xy, triangle.uv1.xy, triangle.uv2.xy);
    if weights.x < -1e-6 || weights.y < -1e-6 || weights.z < -1e-6 {
        let l1 = f32(texel.bary & 0xFFFFu) / 65535.0;
        let l2 = f32(texel.bary >> 16u) / 65535.0;
        weights = vec3f(1.0 - l1 - l2, l1, l2);
    } else {
        weights = normalized_weights(weights);
    }
    return surface_from_weights(triangle, weights);
}

/// The mean of a pass's accepted samples, or zero without any.
fn sample_mean(samples: SampleSum) -> vec3f {
    if samples.count == 0u {
        return vec3f(0.0);
    }
    return samples.sum / f32(samples.count);
}

/// The share of its incident light that a texel stores.
///
/// The DIFFUSE pass stores the primary surface's diffuse presence. A full metal
/// has no diffuse closure, so its texel is exactly zero; a partial metal keeps
/// the incident field, because the consumer applies its own diffuse colour and
/// the metalness down-weight live. The surface's alpha leaves the light alone,
/// at any value and on both sides of a mask's cutoff, because the consumer
/// applies it when it draws the surface. A bake that asks for it stores alpha
/// times the light instead.
fn stored_share(texel: Texel, triangle: Triangle) -> f32 {
    let surface = texel_surface(texel);
    let material = materials[triangle.info.x];
    let material_uv =
        triangle.uv0.zw * surface.weights.x + triangle.uv1.zw * surface.weights.y + triangle.uv2.zw * surface.weights.z;
    let primary = material_surface(
        material,
        material_uv,
        // #if MIP_FILTERING
        primary_differentials(texel, triangle).uv
        // #else
        zero_derivatives()
        // #endif
    );
    let presence = select(1.0, 0.0, primary.metallic >= 1.0);
    // #if ALPHA
    if uniforms.premultiply_alpha != 0u {
        return material_alpha_from(material, primary.base_alpha) * presence;
    }
    // #endif
    return presence;
}

/// Trace one valid texel's samples and store its radiance.
///
/// A batched page takes the batch's samples from the accumulators and returns
/// them; the chunk's last batch also stores the radiance, so the page needs no
/// separate finalize dispatch. The stored alpha of one is the coverage mark:
/// the host reads the page and requires it on every shaded texel.
fn shade(index: u32, batch_index: u32) {
    let texel = texels[index];
    let triangle = triangles[texel.triangle];
    var direct = SampleSum(vec3f(0.0), 0u);
    var indirect = SampleSum(vec3f(0.0), 0u);
    // #if BATCHED
    let slot = batch_index * 2u;
    if uniforms.batched != 0u {
        direct = batch_sums[slot];
        indirect = batch_sums[slot + 1u];
    }
    // #endif
    direct = direct_lighting(texel, triangle, direct);
    if uniforms.bounces > 0u {
        indirect = indirect_lighting(texel, triangle, indirect);
    }
    // #if BATCHED
    if uniforms.batched != 0u {
        batch_sums[slot] = direct;
        batch_sums[slot + 1u] = indirect;
        if uniforms.finalize == 0.0 {
            return;
        }
    }
    // #endif
    let radiance = sample_mean(direct) + sample_mean(indirect);
    out[texel.page] = vec4f(radiance * stored_share(texel, triangle), 1.0);
}

/// A vector at unit length, or the fallback below the reference's floor.
fn unit_or(value: vec3f, fallback: vec3f) -> vec3f {
    let magnitude = length(value);
    if !(magnitude > 1e-9) || !(magnitude < 1e30) {
        return fallback;
    }
    return value / magnitude;
}

/// The distance falloff the direction weight reads: the inverse square with a
/// floor, and a fade to zero at the light's range when it has one.
fn direction_distance_attenuation(distance: f32, range: f32) -> f32 {
    let inverse = 1.0 / max(distance * distance, 0.01);
    if range > 0.0 {
        let t = min(distance / range, 1.0);
        let inner = max(1.0 - t * t * t * t, 0.0);
        return inverse * inner * inner;
    }
    return inverse;
}

/// The spot cone's falloff: nothing outside the outer angle, a smooth step
/// across the penumbra and full light inside the inner angle.
fn direction_spot_attenuation(light: DirectionLight, unit_to_light: vec3f) -> f32 {
    let axis = unit_or(light.direction.xyz, vec3f(0.0));
    if all(axis == vec3f(0.0)) {
        return 0.0;
    }
    let cosine = dot(axis, -unit_to_light);
    let outer = light.params2.x;
    let inner = light.params.w;
    if cosine < outer {
        return 0.0;
    }
    if inner <= outer {
        return 1.0;
    }
    let t = clamp((cosine - outer) / (inner - outer), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

/// One sample of an area light's rectangle: the centre of one cell of a grid over
/// its width and height.
fn direction_area_sample(light: DirectionLight, sample: u32, side: u32) -> vec3f {
    let axis = unit_or(light.direction.xyz, vec3f(0.0, 1.0, 0.0));
    let height_axis = cross(axis, light.width_axis.xyz);
    let column = sample % side;
    let row = sample / side;
    let u = (f32(column) + 0.5) / f32(side) - 0.5;
    let v = (f32(row) + 0.5) / f32(side) - 0.5;
    return light.position.xyz
        + light.width_axis.xyz * (u * light.params2.y)
        + height_axis * (v * light.params2.z);
}

/// One light's weighted unit-vector sum at a point, before normalisation.
///
/// A light that casts shadows keeps only the share that reaches the point. A
/// light that casts no shadow contributes in full, as the engine applies it.
fn direction_light_sum(point: vec3f, normal: vec3f, index: u32) -> vec3f {
    let light = direction_lights[index];
    let kind = u32(light.params.x);
    let intensity = light.params.y;
    let luminance = dot(light.color.rgb, vec3f(0.2126, 0.7152, 0.0722));
    if !(intensity > 0.0) || !(luminance > 0.0) {
        return vec3f(0.0);
    }
    // The position's fourth channel carries the light's shadow flag.
    let casts_shadows = light.position.w > 0.5;
    var side = 1u;
    if kind == 3u {
        side = max(u32(light.params2.w), 1u);
    }
    let divisor = f32(side * side);

    var sum = vec3f(0.0);
    for (var sample = 0u; sample < side * side; sample = sample + 1u) {
        var emitter = light.position.xyz;
        if kind == 3u {
            emitter = direction_area_sample(light, sample, side);
        }

        var unit: vec3f;
        var distance: f32;
        var attenuation: f32;
        if kind == 0u {
            unit = unit_or(-light.direction.xyz, vec3f(0.0));
            if all(unit == vec3f(0.0)) {
                continue;
            }
            // A sun reads the same at every place.
            distance = 1e30;
            attenuation = 1.0;
        } else {
            let to_light = emitter - point;
            distance = length(to_light);
            if !(distance >= 1e-6) {
                continue;
            }
            unit = to_light / distance;
            attenuation = direction_distance_attenuation(distance, light.params.z);
            if kind == 2u {
                attenuation = attenuation * direction_spot_attenuation(light, unit);
            } else if kind == 3u {
                let axis = unit_or(light.direction.xyz, vec3f(0.0));
                if all(axis == vec3f(0.0)) {
                    continue;
                }
                // The rectangle emits from one face only.
                if dot(axis, -unit) <= 0.0 {
                    continue;
                }
            }
        }

        let cosine = max(dot(normal, unit), 0.0);
        if cosine == 0.0 {
            continue;
        }
        let weight = intensity * luminance * cosine * attenuation / divisor;
        if !(weight > 0.0) {
            continue;
        }
        var transmission = vec3f(1.0);
        if casts_shadows {
            transmission = direction_transmission(
                point,
                normal,
                unit,
                distance,
                emitter,
                kind == 0u,
            );
        }
        if all(transmission <= vec3f(0.0)) {
            continue;
        }
        // A tinted pane passes each channel by its own share, so the weight
        // follows the luminance that arrives.
        let arriving = dot(light.color.rgb * transmission, vec3f(0.2126, 0.7152, 0.0722));
        sum = sum + unit * (weight * (arriving / luminance));
    }
    return sum;
}

/// Store one direction texel: the normalized sum toward the lights, or zero.
fn direction_texel(index: u32) {
    let texel = direction_texels[index];
    let surface = texel_surface(texel);
    var sum = vec3f(0.0);
    for (var light = 0u; light < uniforms.direction_count; light = light + 1u) {
        sum = sum + direction_light_sum(surface.point, surface.normal, light);
    }
    let magnitude_squared = dot(sum, sum);
    var unit = vec3f(0.0);
    // The reference keeps a sum whose length is below a billionth at zero.
    if magnitude_squared > 1e-18 {
        unit = sum * inverseSqrt(magnitude_squared);
    }
    direction_out[texel.page] = vec4f(unit, 0.0);
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let index = uniforms.page_start + id.x;
    if index >= uniforms.page_end {
        return;
    }
    atomicAdd(&shaded_texels, 1u);
    // The accumulators cover one chunk, so they follow the invocation.
    shade(index, id.x);
}

@compute @workgroup_size(64)
fn direction_main(@builtin(global_invocation_id) id: vec3u) {
    let index = uniforms.page_start + id.x;
    if index >= uniforms.page_end {
        return;
    }
    atomicAdd(&shaded_texels, 1u);
    direction_texel(index);
}

@compute @workgroup_size(64)
fn probe(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= arrayLength(&probe_rays) {
        return;
    }
    let ray = probe_rays[id.x];
    var hit: Hit;
    if uniforms.probe_kind == 1u {
        hit = trace_shadow(
            ray.origin.xyz,
            ray.direction.xyz,
            ray.origin.w,
            uniforms.cull_mask,
            uniforms.probe_excluded_triangle,
        );
    } else if uniforms.probe_kind == 2u {
        hit = trace_path(
            ray.origin.xyz,
            ray.direction.xyz,
            ray.origin.w,
            uniforms.cull_mask,
            uniforms.probe_excluded_triangle,
        );
    } else {
        hit = trace(ray.origin.xyz, ray.direction.xyz, ray.origin.w, uniforms.cull_mask);
    }
    if hit.hit == 0u {
        probe_hits[id.x] = ProbeHit(
            0xFFFFFFFFu,
            0u,
            vec2f(0.0),
            vec2f(0.0),
            0u,
            0u,
            vec4f(0.0),
            vec4f(0.0),
        );
    } else {
        let triangle = triangles[hit.triangle];
        let h1 = hit.bary.x;
        let h2 = hit.bary.y;
        let h0 = 1.0 - h1 - h2;
        let uv = triangle.uv0.zw * h0 + triangle.uv1.zw * h1 + triangle.uv2.zw * h2;
        let material = materials[triangle.info.x];
        let sample = material_surface(material, uv, zero_derivatives());
        let alpha = material_alpha_point(material, uv);
        probe_hits[id.x] = ProbeHit(
            hit.triangle,
            hit.front_face,
            hit.bary,
            uv,
            triangle.info.x,
            0u,
            vec4f(sample.base, alpha),
            vec4f(sample.roughness, sample.metallic, material.alpha.w, alpha),
        );
    }
}
