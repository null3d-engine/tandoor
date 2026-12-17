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
    // x roughness factor, yzw emissive factor (the emissive is not traced).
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
    // A batch covers `samples` paths starting at `sample_start`.
    sample_start: u32,
    total_samples: u32,
    // One when the page accumulates its sample batches in the batch buffers.
    batched: u32,
    // One when a batch writes the page's accumulated radiance.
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
};

/// The per-texel sample-batch accumulators, one set for each of four kinds.
///
/// A batched page adds every path's contribution here in global sample order,
/// then each batch divides once and writes the radiance; the last batch's
/// write is the page's result. The addition order is the same as a single
/// dispatch, so the two agree bit for bit.
@group(0) @binding(45) var<storage, read_write> batch_sums: array<vec4f>;
@group(0) @binding(46) var<storage, read_write> batch_counts: array<u32>;
/// xyz is the primary direct light, w the primary alpha times the metal
/// presence.
@group(0) @binding(47) var<storage, read_write> batch_head: array<vec4f>;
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
@group(0) @binding(6) var<storage, read_write> rays: atomic<u32>;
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

fn next_u32(state: ptr<function, u32>) -> u32 {
    *state = *state * 747796405u + 2891336453u;
    let word = ((*state >> ((*state >> 28u) + 4u)) ^ *state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn random(state: ptr<function, u32>) -> f32 {
    return f32(next_u32(state)) / 4294967295.0;
}

/// The state of one sample path, from the texel seed and its global index.
///
/// The index is the page's sample number, so a batch boundary does not change
/// a path's draws: sample `i` uses the same stream whoever dispatches it.
fn sample_state(seed: u32, index: u32) -> u32 {
    var h = seed ^ (index * 747796405u);
    h = (h ^ (h >> 16u)) * 2246822519u;
    h = (h ^ (h >> 13u)) * 3266489917u;
    return (h ^ (h >> 16u)) | 1u;
}

fn cosine_hemisphere(normal: vec3f, u1: f32, u2: f32) -> vec3f {
    let radius = sqrt(u1);
    let phi = 2.0 * PI * u2;
    let x = radius * cos(phi);
    let y = radius * sin(phi);
    let z = sqrt(max(1.0 - u1, 0.0));
    let helper = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 1.0, 0.0), abs(normal.x) > 0.9);
    let tangent = normalize(cross(helper, normal));
    let bitangent = cross(normal, tangent);
    return normalize(tangent * x + bitangent * y + normal * z);
}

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
    let scale_z = 1.0 / direction[kz];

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
    let t = (u * (scale_z * a[kz]) + v * (scale_z * b[kz]) + w * (scale_z * c[kz])) / determinant;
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

    let geometric = cross(triangle.p1.xyz - triangle.p0.xyz, triangle.p2.xyz - triangle.p0.xyz);
    let front = select(0u, 1u, dot(geometric, direction) < 0.0);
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

fn box_hit_from(
    node: BvhNode,
    origin: vec3f,
    inverse: vec3f,
    t_max: f32,
    t_min: f32,
) -> bool {
    let first = (node.min - origin) * inverse;
    let second = (node.max - origin) * inverse;
    let low = min(first, second);
    let high = max(first, second);
    let near = max(max(low.x, low.y), max(low.z, t_min));
    let far = min(min(high.x, high.y), min(high.z, t_max));
    return near <= far;
}

fn software_trace(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    cull_mask: u32,
    excluded_triangle: u32,
    t_min: f32,
) -> Hit {
    if bvh[0] == 0u {
        return miss();
    }
    let inverse = 1.0 / direction;
    let order_base = 1u + bvh[0] * 8u;
    var best = miss();
    var best_t = t_max;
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
        if !box_hit_from(node, origin, inverse, best_t, t_min) {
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
                if (triangle.info.z & cull_mask) == 0u {
                    continue;
                }
                let result = intersect_triangle_from(origin, direction, triangle, t_min);
                if result.hit != 0u && result.t < best_t {
                    best_t = result.t;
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
    return software_trace(origin, direction, t_max, cull_mask, NO_TRIANGLE, T_MIN);
}

fn software_trace_shadow(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    cull_mask: u32,
    excluded_triangle: u32,
) -> Hit {
    return software_trace(origin, direction, t_max, cull_mask, excluded_triangle, 0.0);
}

fn software_trace_path(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    cull_mask: u32,
    excluded_triangle: u32,
) -> Hit {
    return software_trace(origin, direction, t_max, cull_mask, excluded_triangle, PATH_T_MIN);
}

// INSERT: trace_ray

fn trace(origin: vec3f, direction: vec3f, t_max: f32, mask: u32) -> Hit {
    atomicAdd(&rays, 1u);
    return trace_ray(origin, direction, t_max, mask);
}

fn trace_shadow(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    mask: u32,
    excluded_triangle: u32,
) -> Hit {
    atomicAdd(&rays, 1u);
    return trace_shadow_ray(origin, direction, t_max, mask, excluded_triangle);
}

fn trace_path(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    mask: u32,
    excluded_triangle: u32,
) -> Hit {
    atomicAdd(&rays, 1u);
    return trace_path_ray(origin, direction, t_max, mask, excluded_triangle);
}

const NO_TREE_ROOT: u32 = 0xFFFFFFFFu;

fn safe_normalize_or(value: vec3f, fallback: vec3f) -> vec3f {
    let magnitude = length(value);
    if magnitude < 1e-12 {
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

fn area_basis(normal_in: vec3f) -> OrthoBasis {
    let normal = safe_normalize_or(normal_in, vec3f(0.0, -1.0, 0.0));
    return orthonormals_normalized(normal);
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

fn power_heuristic(primary: f32, secondary: f32) -> f32 {
    let primary_sq = primary * primary;
    let secondary_sq = secondary * secondary;
    let total = primary_sq + secondary_sq;
    if total > 0.0 {
        return primary_sq / total;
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
    if node.link.x == 2u {
        return light_tree_importance(
            normal,
            has_transmission,
            -axis,
            cos(theta_o + theta_e),
            axis,
            theta_o,
            theta_e,
            1.0,
            1.0,
            energy,
        );
    }
    let bbox_min = node.bbox_min.xyz;
    let bbox_max = node.bbox_max.xyz;
    let centroid = 0.5 * (bbox_min + bbox_max);
    let extent = bbox_max - centroid;
    let visible = has_transmission
        || (dot(normal, centroid - point) + dot(abs(normal), abs(extent)) > 0.0);
    if !visible {
        return vec2f(0.0);
    }
    let offset = centroid - point;
    let unit = unit_len(offset);
    let distance_sq = dot(offset, offset);
    let radius = bbox_max - centroid;
    let radius_sq = dot(radius, radius);
    let cos_theta_u = select(
        sqrt(max(0.0, 1.0 - radius_sq / max(distance_sq, 1e-30))),
        -1.0,
        distance_sq <= radius_sq,
    );
    let distance = max(unit.distance, 0.5 * length(centroid - bbox_max));
    return light_tree_importance(
        normal,
        has_transmission,
        unit.direction,
        cos_theta_u,
        axis,
        theta_o,
        theta_e,
        distance,
        distance,
        energy,
    );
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
    if kind == 2u {
        let toward_light = safe_normalize_or(light.direction.xyz, vec3f(0.0, 0.0, 1.0));
        return light_tree_importance(
            normal,
            has_transmission,
            toward_light,
            cos(theta_o + theta_e),
            -toward_light,
            theta_o,
            theta_e,
            1.0,
            1.0,
            energy,
        );
    }
    let centroid = light.position.xyz;
    let radius = max(light.position.w, 0.0);
    let axis = select(
        safe_normalize_or(light.direction.xyz, vec3f(0.0, -1.0, 0.0)),
        safe_normalize_or(point - centroid, vec3f(0.0, 0.0, 1.0)),
        kind == 0u,
    );
    let unit = unit_len(centroid - point);
    let point_to_centroid = unit.direction;
    let min_distance = unit.distance;
    let is_sphere = radius > 0.0 && (kind == 0u || kind == 1u);
    var max_distance = min_distance;
    var min_param_distance = min_distance;
    var cos_theta_u = 0.0;
    if kind == 0u {
        if is_sphere {
            if min_distance > radius {
                cos_theta_u = cos_from_sin(radius / min_distance);
                max_distance = min_distance / max(cos_theta_u, 1e-30);
            } else {
                cos_theta_u = -1.0;
                max_distance = radius / 1.4142135623730951;
                min_param_distance = max_distance;
            }
        } else {
            let hypotenuse = sqrt(radius * radius + min_distance * min_distance);
            cos_theta_u = select(1.0, min_distance / hypotenuse, hypotenuse > 0.0);
            max_distance = hypotenuse;
        }
        return light_tree_importance(
            normal,
            has_transmission,
            point_to_centroid,
            cos_theta_u,
            axis,
            0.0,
            theta_e,
            max_distance,
            min_param_distance,
            energy,
        );
    }
    if kind == 1u {
        if is_sphere {
            if min_distance > radius {
                cos_theta_u = cos_from_sin(radius / min_distance);
                max_distance = min_distance / max(cos_theta_u, 1e-30);
            } else {
                cos_theta_u = -1.0;
                max_distance = radius / 1.4142135623730951;
                min_param_distance = max_distance;
            }
        } else {
            let hypotenuse = sqrt(radius * radius + min_distance * min_distance);
            cos_theta_u = select(1.0, min_distance / hypotenuse, hypotenuse > 0.0);
            max_distance = hypotenuse;
        }
        let cos_axis_point = dot(axis, -point_to_centroid);
        let cos_min_outgoing_angle = cos(max(
            0.0,
            acos(clamp(cos_axis_point, -1.0, 1.0))
                - acos(clamp(cos_theta_u, -1.0, 1.0)),
        ));
        let spot_energy = energy
            * spot_attenuation(
                cos_min_outgoing_angle,
                cos(theta_e),
                light.params.z,
            );
        return light_tree_importance(
            normal,
            has_transmission,
            point_to_centroid,
            cos_theta_u,
            axis,
            theta_o,
            theta_e,
            max_distance,
            min_param_distance,
            spot_energy,
        );
    }
    // Area light.
    let basis = area_basis(light.direction.xyz);
    let extent_u = basis.tangent * light.params2.z;
    let extent_v = basis.bitangent * light.params2.w;
    var bound_cos = 3.402823466e+38;
    for (var corner = 0u; corner < 4u; corner = corner + 1u) {
        let su = select(-0.5, 0.5, (corner & 1u) != 0u);
        let sv = select(-0.5, 0.5, (corner & 2u) != 0u);
        let corner_point = centroid + extent_u * su + extent_v * sv;
        let corner_unit = unit_len(corner_point - point);
        bound_cos = min(bound_cos, dot(point_to_centroid, corner_unit.direction));
        max_distance = max(max_distance, corner_unit.distance);
    }
    let front_facing = dot(axis, point_to_centroid) < 0.0;
    let above_surface = dot(normal, centroid - point)
        + abs(dot(normal, extent_u))
        + abs(dot(normal, extent_v))
        > 0.0;
    if !(front_facing && above_surface) {
        return vec2f(0.0);
    }
    return light_tree_importance(
        normal,
        has_transmission,
        point_to_centroid,
        bound_cos,
        axis,
        theta_o,
        theta_e,
        max_distance,
        min_param_distance,
        energy,
    );
}

fn light_tree_child_importance(
    node_index: u32,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
) -> vec2f {
    let node = light_tree_nodes[node_index];
    if node.link.x == 0u {
        return light_tree_node_importance(node, point, normal, has_transmission);
    }
    let first = node.link.y;
    let count = node.link.z;
    if count == 1u {
        return light_tree_emitter_importance(first, point, normal, has_transmission);
    }
    if count != 0u {
        return light_tree_node_importance(node, point, normal, has_transmission);
    }
    return vec2f(0.0);
}

fn light_tree_left_probability(
    left_index: u32,
    right_index: u32,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
) -> f32 {
    let left = light_tree_child_importance(left_index, point, normal, has_transmission);
    let right = light_tree_child_importance(right_index, point, normal, has_transmission);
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
    if count > 1u {
        *rand = *rand * 2.0 - select(0.0, 1.0, sample_max);
    }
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

fn light_tree_sample(
    root: u32,
    rand: f32,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
) -> LightTreeSelection {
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
}

fn light_tree_pdf(
    root: u32,
    point: vec3f,
    normal: vec3f,
    has_transmission: bool,
    target_emitter: u32,
) -> f32 {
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

fn sample_delta_light(
    light: Light,
    point: vec3f,
    kind: u32,
) -> EmitterSample {
    let delta = light.position.xyz - point;
    let distance_squared = dot(delta, delta);
    if distance_squared < 1e-12 {
        return invalid_emitter_sample();
    }
    let distance = sqrt(distance_squared);
    let direction = delta / distance;
    var attenuation = 1.0;
    if kind == 1u {
        let cone_cosine = dot(-direction, light.direction.xyz);
        attenuation = spot_attenuation(cone_cosine, light.params.y, light.params.z);
        if attenuation <= 0.0 {
            return invalid_emitter_sample();
        }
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
    kind: u32,
) -> EmitterSample {
    let radius = light.position.w;
    if radius <= 0.0 {
        return invalid_emitter_sample();
    }
    let r_sq = radius * radius;
    let light_to_point = point - light.position.xyz;
    let d_sq = dot(light_to_point, light_to_point);
    if d_sq < 1e-12 {
        return invalid_emitter_sample();
    }
    let d = sqrt(d_sq);
    let light_n = light_to_point / d;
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
        var attenuation = 1.0;
        if kind == 1u {
            let cone_cosine = dot(-cone.direction, light.direction.xyz);
            attenuation = spot_attenuation(cone_cosine, light.params.y, light.params.z);
            if attenuation <= 0.0 {
                return invalid_emitter_sample();
            }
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
        1.0,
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
    let basis = area_basis(light.direction.xyz);
    let position = light.position.xyz
        + basis.tangent * ((u1 - 0.5) * light.params2.z)
        + basis.bitangent * ((u2 - 0.5) * light.params2.w);
    let delta = position - point;
    let distance_squared = dot(delta, delta);
    if distance_squared < 1e-12 {
        return invalid_emitter_sample();
    }
    let distance = sqrt(distance_squared);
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
    if (kind == 0u || kind == 1u) && extent == 1u {
        return sample_sphere_light(
            light,
            point,
            normal,
            clamped_u1,
            clamped_u2,
            has_transmission,
            kind,
        );
    }
    if kind == 3u && extent == 2u {
        return sample_rectangle_light(light, point, clamped_u1, clamped_u2);
    }
    if kind == 0u || kind == 1u {
        return sample_delta_light(light, point, kind);
    }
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
    if distance_squared < 1e-12 {
        return 0.0;
    }
    let distance = sqrt(distance_squared);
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

struct LampHit {
    hit: u32,
    light_index: u32,
    distance: f32,
    point: vec3f,
};

fn intersect_finite_lights(origin: vec3f, direction: vec3f, t_max: f32) -> LampHit {
    var best = LampHit(0u, 0u, t_max, vec3f(0.0));
    if uniforms.finite_light_count == 0u {
        return best;
    }
    for (var index = 0u; index < uniforms.light_count; index = index + 1u) {
        let light = lights[index];
        let extent = u32(light.params3.z);
        if extent != 1u && extent != 2u {
            continue;
        }
        if light.params.w <= 0.0
            || (light.color.r == 0.0 && light.color.g == 0.0 && light.color.b == 0.0)
        {
            continue;
        }
        if extent == 1u {
            let radius = light.position.w;
            if radius <= 0.0 {
                continue;
            }
            let oc = origin - light.position.xyz;
            let b = dot(oc, direction);
            let c = dot(oc, oc) - radius * radius;
            let discriminant = b * b - c;
            if discriminant < 0.0 {
                continue;
            }
            let root = sqrt(discriminant);
            var t = -b - root;
            if t <= PATH_T_MIN {
                t = -b + root;
            }
            if t > PATH_T_MIN && t < best.distance {
                best = LampHit(
                    1u,
                    index,
                    t,
                    origin + direction * t,
                );
            }
        } else {
            let area_u = light.params2.z;
            let area_v = light.params2.w;
            if area_u <= 0.0 || area_v <= 0.0 {
                continue;
            }
            let emitter_normal = safe_normalize_or(light.direction.xyz, vec3f(0.0, -1.0, 0.0));
            let denominator = dot(direction, emitter_normal);
            if denominator >= 0.0 {
                continue;
            }
            let t = dot(light.position.xyz - origin, emitter_normal) / denominator;
            if !(t > PATH_T_MIN) || !(t < best.distance) {
                continue;
            }
            let hit_point = origin + direction * t;
            let basis = area_basis(light.direction.xyz);
            let relative = hit_point - light.position.xyz;
            let u = dot(relative, basis.tangent);
            let v = dot(relative, basis.bitangent);
            if abs(u) <= 0.5 * area_u && abs(v) <= 0.5 * area_v {
                best = LampHit(1u, index, t, hit_point);
            }
        }
    }
    return best;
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

/// The share of a light that reaches a point through transparent surfaces.
///
/// The ray marches through transparent hits, multiplying the transmission by
/// one minus each hit's alpha, and stops at the first opaque hit. This is the
/// shadow rule, not the indirect cap: up to `TRANSPARENT_HIT_LIMIT` transparent
/// hits are crossed, and the 17th transparent hit blocks the light. `reaim`
/// turns the ray back toward the emitter after each transparent hit, as a point
/// or spot light needs; a sun keeps its direction. A shadow rule segment uses
/// zero minimum distance and ignores the excluded triangle.
fn march_transmission(
    origin_in: vec3f,
    direction_in: vec3f,
    t_max_in: f32,
    emitter: vec3f,
    reaim: bool,
    shadow_rule: bool,
    excluded_triangle: u32,
) -> f32 {
    var origin = origin_in;
    var direction = direction_in;
    var t_max = t_max_in;
    var transmission = 1.0;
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
        let h1 = hit.bary.x;
        let h2 = hit.bary.y;
        let h0 = 1.0 - h1 - h2;
        let hit_point = triangle_point(triangle, vec3f(h0, h1, h2));
        let material_uv = triangle.uv0.zw * h0 + triangle.uv1.zw * h1 + triangle.uv2.zw * h2;
        let alpha = material_alpha(materials[triangle.info.x], material_uv, zero_derivatives());
        if alpha >= 1.0 {
            return 0.0;
        }
        // In the shadow march, up to TRANSPARENT_HIT_LIMIT transparent hits are
        // crossed; the 17th transparent hit blocks the light. This bounds the
        // loop on a deep stack, where the remaining transmission is tiny.
        if transparent_hits >= TRANSPARENT_HIT_LIMIT {
            return 0.0;
        }
        transparent_hits = transparent_hits + 1u;
        transmission = transmission * (1.0 - alpha);
        if transmission <= TRANSMISSION_EPSILON {
            return 0.0;
        }
        origin = hit_point + direction * 1e-4;
        if reaim {
            let delta = emitter - origin;
            let distance = length(delta);
            direction = delta / distance;
            t_max = distance - 1e-4;
        }
    }
    // The loop only leaves by returning; the value keeps the type checker
    // satisfied.
    return 0.0;
}

/// The share of a light that reaches a point through transparent surfaces.
///
/// The ray starts at the exact point, skips the source triangle when the light
/// lies in front of the geometric face (`ray.self.prim`), and lifts near a
/// smooth-normal shadow terminator. Other triangles on the same mesh still
/// cast shadows.
fn shadow_transmission(
    point: vec3f,
    triangle: Triangle,
    weights: vec3f,
    normal: vec3f,
    geometric: vec3f,
    source_triangle: u32,
    index: u32,
    emitter: vec3f,
) -> f32 {
    let light = lights[index];
    let start = shadow_ray_start(point, triangle, weights, normal, geometric, light, emitter);
    let excluded_triangle = select(NO_TRIANGLE, source_triangle, start.skip_self);
    if u32(light.params.x) == 2u {
        return march_transmission(
            start.origin,
            light.direction.xyz,
            1e30,
            emitter,
            false,
            true,
            excluded_triangle,
        );
    }
    let delta = emitter - start.origin;
    let distance = length(delta);
    if !(distance > 0.0) {
        return 1.0;
    }
    return march_transmission(
        start.origin,
        delta / distance,
        distance,
        emitter,
        true,
        true,
        excluded_triangle,
    );
}

/// The share of a direction light that reaches a point.
///
/// A direction light uses the radiance pass's shadow rule: the ray starts one
/// part of the scene's diagonal along the normal, passes transparent surfaces
/// with their alpha removed, and an opaque surface stops it. The first segment
/// also honors the reference tool's minimum: half of that offset along the
/// ray. The shared intersection starts at `T_MIN`, so the origin moves to the
/// tool's minimum and the far end shortens by the same distance.
fn direction_transmission(
    point: vec3f,
    normal: vec3f,
    unit: vec3f,
    distance: f32,
    emitter: vec3f,
    sun: bool,
) -> f32 {
    let offset = uniforms.direction_offset;
    let shift = max(offset * 0.5 - T_MIN, 0.0);
    let origin = point + normal * offset + unit * shift;
    let t_max = select(distance - offset, 1e30, sun) - shift;
    if !(t_max > T_MIN) {
        // A light closer than the offsets is not stopped by its own surface.
        return 1.0;
    }
    return march_transmission(origin, unit, t_max, emitter, !sun, false, NO_TRIANGLE);
}

/// The Cycles indirect clamp: scale the whole colour when its summed magnitude
/// passes the limit, so the hue stays.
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

/// One bilinear sample of an image inside a bucket layer.
///
/// The wrap acts on each tap, as a sampler's filter_mode footprint does, so a tap
/// that crosses the repeat or mirror seam reads the texel on the other side.
fn sample_layer(
    layer_texture: texture_2d_array<f32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
) -> vec4f {
    let dimensions = textureDimensions(layer_texture);
    let width = max(i32(round(rect.z * f32(dimensions.x))), 1);
    let height = max(i32(round(rect.w * f32(dimensions.y))), 1);
    let origin = vec2<i32>(
        i32(round(rect.x * f32(dimensions.x))),
        i32(round(rect.y * f32(dimensions.y))),
    );
    let x = uv.x * f32(width) - 0.5;
    let y = uv.y * f32(height) - 0.5;
    let base_x = floor(x);
    let base_y = floor(y);
    let fraction_x = x - base_x;
    let fraction_y = y - base_y;
    let x0 = wrap_tap(base_x, width, packed_wrap & 0xFFu);
    let x1 = wrap_tap(base_x + 1.0, width, packed_wrap & 0xFFu);
    let y0 = wrap_tap(base_y, height, (packed_wrap >> 8u) & 0xFFu);
    let y1 = wrap_tap(base_y + 1.0, height, (packed_wrap >> 8u) & 0xFFu);
    let low = mix(
        textureLoad(layer_texture, origin + vec2<i32>(x0, y0), layer, 0),
        textureLoad(layer_texture, origin + vec2<i32>(x1, y0), layer, 0),
        fraction_x,
    );
    let high = mix(
        textureLoad(layer_texture, origin + vec2<i32>(x0, y1), layer, 0),
        textureLoad(layer_texture, origin + vec2<i32>(x1, y1), layer, 0),
        fraction_x,
    );
    return mix(low, high, fraction_y);
}

/// The sRGB transfer function, encoded value to linear light.
fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        return value / 12.92;
    }
    return pow((value + 0.055) / 1.055, 2.4);
}

/// Sample the base colour array of one side bucket in its stored sRGB encoding.
///
/// The four taps blend in the stored encoding; the caller decodes the blended
/// colour once.
fn sample_base_encoded(
    bucket: u32,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
) -> vec4f {
    if bucket == 0u { return sample_layer(base_bucket_0, uv, packed_wrap, rect, layer); }
    if bucket == 1u { return sample_layer(base_bucket_1, uv, packed_wrap, rect, layer); }
    if bucket == 2u { return sample_layer(base_bucket_2, uv, packed_wrap, rect, layer); }
    if bucket == 3u { return sample_layer(base_bucket_3, uv, packed_wrap, rect, layer); }
    if bucket == 4u { return sample_layer(base_bucket_4, uv, packed_wrap, rect, layer); }
    if bucket == 5u { return sample_layer(base_bucket_5, uv, packed_wrap, rect, layer); }
    if bucket == 6u { return sample_layer(base_bucket_6, uv, packed_wrap, rect, layer); }
    if bucket == 7u { return sample_layer(base_bucket_7, uv, packed_wrap, rect, layer); }
    return vec4f(1.0);
}

/// Sample the base colour array of one side bucket in linear light.
///
/// The four taps blend in their stored sRGB encoding and the blended colour
/// decodes once, matching Cycles. Alpha is coverage, not colour, so it stays
/// linear.
fn sample_base(bucket: u32, uv: vec2f, packed_wrap: u32, rect: vec4f, layer: i32) -> vec4f {
    let sample = sample_base_encoded(bucket, uv, packed_wrap, rect, layer);
    return vec4f(
        srgb_to_linear(sample.r),
        srgb_to_linear(sample.g),
        srgb_to_linear(sample.b),
        sample.a,
    );
}

/// Sample the metallic-roughness array of one side bucket.
fn sample_metallic(bucket: u32, uv: vec2f, packed_wrap: u32, rect: vec4f, layer: i32) -> vec4f {
    if bucket == 0u { return sample_layer(metallic_bucket_0, uv, packed_wrap, rect, layer); }
    if bucket == 1u { return sample_layer(metallic_bucket_1, uv, packed_wrap, rect, layer); }
    if bucket == 2u { return sample_layer(metallic_bucket_2, uv, packed_wrap, rect, layer); }
    if bucket == 3u { return sample_layer(metallic_bucket_3, uv, packed_wrap, rect, layer); }
    if bucket == 4u { return sample_layer(metallic_bucket_4, uv, packed_wrap, rect, layer); }
    if bucket == 5u { return sample_layer(metallic_bucket_5, uv, packed_wrap, rect, layer); }
    if bucket == 6u { return sample_layer(metallic_bucket_6, uv, packed_wrap, rect, layer); }
    if bucket == 7u { return sample_layer(metallic_bucket_7, uv, packed_wrap, rect, layer); }
    return vec4f(1.0);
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

/// One bilinear sample of one mip level of an image inside a bucket layer.
fn sample_layer_level(
    layer_texture: texture_2d_array<f32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    level: u32,
) -> vec4f {
    let dimensions = textureDimensions(layer_texture);
    let base_width = max(i32(round(rect.z * f32(dimensions.x))), 1);
    let base_height = max(i32(round(rect.w * f32(dimensions.y))), 1);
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
    let low = mix(
        textureLoad(layer_texture, vec2<i32>(x0, y0), layer, i32(level)),
        textureLoad(layer_texture, vec2<i32>(x1, y0), layer, i32(level)),
        fraction_x,
    );
    let high = mix(
        textureLoad(layer_texture, vec2<i32>(x0, y1), layer, i32(level)),
        textureLoad(layer_texture, vec2<i32>(x1, y1), layer, i32(level)),
        fraction_x,
    );
    return mix(low, high, fraction_y);
}

/// One point sample of the stored level-zero image inside a bucket layer.
fn sample_nearest_layer(
    layer_texture: texture_2d_array<f32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
) -> vec4f {
    let dimensions = textureDimensions(layer_texture);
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
    return textureLoad(layer_texture, origin + vec2<i32>(ix, iy), layer, 0);
}

/// Sample a mip chain trilinearly at one continuous level.
fn sample_trilinear_levels(
    layer_texture: texture_2d_array<f32>,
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
    let low_sample = sample_layer_level(layer_texture, uv, packed_wrap, rect, layer, low);
    let weight = level - f32(low);
    if high == low || weight <= 0.0 {
        return low_sample;
    }
    let high_sample = sample_layer_level(layer_texture, uv, packed_wrap, rect, layer, high);
    return mix(low_sample, high_sample, weight);
}

/// Sample one image with trilinear mip filtering.
fn sample_trilinear_layer(
    layer_texture: texture_2d_array<f32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    derivatives: UvDerivatives,
) -> vec4f {
    let dimensions = textureDimensions(layer_texture);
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
        layer_texture,
        uv,
        packed_wrap,
        rect,
        layer,
        clamp(flevel, 0.0, f32(max_level)),
        max_level,
    );
}

/// Sample one image with anisotropic filtering along the major UV axis.
fn sample_anisotropic_layer(
    layer_texture: texture_2d_array<f32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    derivatives: UvDerivatives,
) -> vec4f {
    let dimensions = textureDimensions(layer_texture);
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
            layer_texture,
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

/// Sample one bucket array with a slot's resolved filter_mode mode.
fn sample_filtered_layer(
    layer_texture: texture_2d_array<f32>,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    filter_mode: u32,
    derivatives: UvDerivatives,
) -> vec4f {
    if filter_mode == FILTER_LEVEL0 {
        return sample_layer(layer_texture, uv, packed_wrap, rect, layer);
    }
    if filter_mode == FILTER_NEAREST {
        return sample_nearest_layer(layer_texture, uv, packed_wrap, rect, layer);
    }
    if filter_mode == FILTER_TRILINEAR {
        return sample_trilinear_layer(layer_texture, uv, packed_wrap, rect, layer, derivatives);
    }
    return sample_anisotropic_layer(layer_texture, uv, packed_wrap, rect, layer, derivatives);
}

/// Sample the base colour bucket with an explicit filter_mode, before decoding.
fn sample_base_encoded_filtered(
    bucket: u32,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    filter_mode: u32,
    derivatives: UvDerivatives,
) -> vec4f {
    if bucket == 0u { return sample_filtered_layer(base_bucket_0, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 1u { return sample_filtered_layer(base_bucket_1, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 2u { return sample_filtered_layer(base_bucket_2, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 3u { return sample_filtered_layer(base_bucket_3, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 4u { return sample_filtered_layer(base_bucket_4, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 5u { return sample_filtered_layer(base_bucket_5, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 6u { return sample_filtered_layer(base_bucket_6, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 7u { return sample_filtered_layer(base_bucket_7, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    return vec4f(1.0);
}

/// Sample the base colour bucket and decode the blended colour once.
fn sample_base_filtered(
    bucket: u32,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    filter_mode: u32,
    derivatives: UvDerivatives,
) -> vec4f {
    if filter_mode == FILTER_LEVEL0 {
        return sample_base(bucket, uv, packed_wrap, rect, layer);
    }
    let sample = sample_base_encoded_filtered(bucket, uv, packed_wrap, rect, layer, filter_mode, derivatives);
    return vec4f(
        srgb_to_linear(sample.r),
        srgb_to_linear(sample.g),
        srgb_to_linear(sample.b),
        sample.a,
    );
}

/// Sample the metallic-roughness bucket with an explicit filter_mode.
fn sample_metallic_filtered(
    bucket: u32,
    uv: vec2f,
    packed_wrap: u32,
    rect: vec4f,
    layer: i32,
    filter_mode: u32,
    derivatives: UvDerivatives,
) -> vec4f {
    if filter_mode == FILTER_LEVEL0 {
        return sample_metallic(bucket, uv, packed_wrap, rect, layer);
    }
    if bucket == 0u { return sample_filtered_layer(metallic_bucket_0, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 1u { return sample_filtered_layer(metallic_bucket_1, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 2u { return sample_filtered_layer(metallic_bucket_2, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 3u { return sample_filtered_layer(metallic_bucket_3, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 4u { return sample_filtered_layer(metallic_bucket_4, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 5u { return sample_filtered_layer(metallic_bucket_5, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 6u { return sample_filtered_layer(metallic_bucket_6, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    if bucket == 7u { return sample_filtered_layer(metallic_bucket_7, uv, packed_wrap, rect, layer, filter_mode, derivatives); }
    return vec4f(1.0);
}

/// A surface's sampled material inputs at a point.
struct MaterialSample {
    base: vec3f,
    metallic: f32,
    roughness: f32,
}

/// The material's sampled base colour, metalness and roughness.
fn material_surface(
    material: Material,
    uv: vec2f,
    derivatives: UvDerivatives,
) -> MaterialSample {
    // The base colour image's alpha is read by `material_alpha`, not here.
    var base = material.base.rgb;
    var metallic = material.base.a;
    var roughness = material.params.x;
    if material.texture.x != NO_TEXTURE {
        let coordinate = texture_uv(uv, material.base_transform, material.base_scale);
        let moved_derivatives = transform_derivatives(
            material.base_transform,
            material.base_scale,
            derivatives,
        );
        base = base
            * sample_base_filtered(
                material.buckets.x,
                coordinate,
                material.texture.z,
                material.base_rect,
                i32(material.texture.x),
                material.filter_mode.x,
                moved_derivatives,
            ).rgb;
    }
    if material.texture.y != NO_TEXTURE {
        let coordinate = texture_uv(uv, material.metallic_transform, material.metallic_scale);
        let moved_derivatives = transform_derivatives(
            material.metallic_transform,
            material.metallic_scale,
            derivatives,
        );
        let sample = sample_metallic_filtered(
            material.buckets.y,
            coordinate,
            material.texture.w,
            material.metallic_rect,
            i32(material.texture.y),
            material.filter_mode.y,
            moved_derivatives,
        );
        metallic = metallic * sample.b;
        roughness = roughness * sample.g;
    }
    return MaterialSample(base, clamp(metallic, 0.0, 1.0), roughness);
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

/// The GGX normal distribution at one half-vector cosine.
///
/// The stable form keeps the alpha squared term; the algebraically equal
/// `n_h^2 (alpha^2 - 1) + 1` subtracts one from a tiny alpha squared and
/// rounds to zero at the peak.
fn ggx_distribution(n_dot_h: f32, alpha_sq: f32) -> f32 {
    let n_dot_h_sq = n_dot_h * n_dot_h;
    let denominator = n_dot_h_sq * alpha_sq + (1.0 - n_dot_h_sq);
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
const CLOSURE_WEIGHT_CUTOFF: f32 = 1.0e-5;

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
}

/// The dielectric specular parameters: eta, F0, Fss and presence.
fn dielectric_specular_params(ior_in: f32, specular_factor: f32) -> vec4f {
    let ior = max(ior_in, 1.0e-5);
    let level = max(0.5 * specular_factor, 0.0);
    var eta = ior;
    var f0 = f0_from_ior(eta);
    if level != 0.5 {
        f0 = f0 * 2.0 * level;
        eta = ior_from_f0(f0);
        if ior < 1.0 {
            eta = 1.0 / eta;
        }
    }
    let f0_clamped = clamp(f0, 0.0, 1.0);
    let f0_real = f0_from_ior(eta);
    let fss_real = fresnel_dielectric_fss(eta);
    let s = clamp((fss_real - f0_real) / (1.0 - f0_real), 0.0, 1.0);
    let fss = f0_clamped + (1.0 - f0_clamped) * s;
    let present = select(0.0, 1.0, eta != 1.0);
    return vec4f(eta, f0_clamped, fss, present);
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

struct DifferentialBasis {
    first: vec3f,
    second: vec3f,
}

/// Cycles' `make_orthonormals`: two unit vectors tangent to a normal.
fn differential_orthonormals(normal: vec3f) -> DifferentialBasis {
    var first = vec3f(1.0, 0.0, 0.0);
    if abs(normal.x) > abs(normal.y) {
        let span = normal.x * normal.x + normal.z * normal.z;
        if span > 0.0 {
            let inverse = inverseSqrt(span);
            first = vec3f(normal.z * inverse, 0.0, -normal.x * inverse);
        }
    } else {
        let span = normal.y * normal.y + normal.z * normal.z;
        if span > 0.0 {
            let inverse = inverseSqrt(span);
            first = vec3f(0.0, normal.z * inverse, -normal.y * inverse);
        } else {
            first = vec3f(0.0, 1.0, 0.0);
        }
    }
    return DifferentialBasis(first, cross(normal, first));
}

struct TriangleTangents {
    d_p_du: vec3f,
    d_p_dv: vec3f,
}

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

/// Transfer a compact hit footprint to material UV derivatives.
fn hit_derivatives(triangle: Triangle, normal: vec3f, d_p: f32) -> UvDerivatives {
    let tangents = triangle_dpdu_dpdv(triangle);
    let basis = differential_orthonormals(normal);
    return differential_dudv(
        tangents.d_p_du,
        tangents.d_p_dv,
        basis.first * d_p,
        basis.second * d_p,
        normal,
    );
}

/// Widen a direction differential after a rough bounce.
fn widen_dd(prev_d_d: f32, average_roughness_squared: f32) -> f32 {
    if average_roughness_squared > 0.0 {
        return max(prev_d_d, sqrt(average_roughness_squared));
    }
    return prev_d_d;
}

/// The sample-weighted roughness squared used to widen ray differentials.
fn closure_average_roughness_squared(closure: PrincipledClosure) -> f32 {
    let specular_weight = closure.dielectric_sample_weight + closure.metal_sample_weight;
    let total = closure.diffuse_sample_weight + specular_weight;
    if total <= 0.0 {
        return 0.0;
    }
    let roughness = clamp(closure.roughness, 0.0, 1.0);
    let alpha = roughness * roughness;
    let specular_roughness_squared = alpha * alpha;
    return (closure.diffuse_sample_weight + specular_weight * specular_roughness_squared)
        / total;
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
    let distribution = ggx_distribution(n_dot_h, alpha_sq);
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
    return ggx_distribution(n_dot_h, alpha_sq) * smith_g1(n_dot_v, alpha_sq)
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

/// A surface's alpha at a point.
///
/// An opaque material is one and reads no image, so its arithmetic is exactly
/// the opaque bake's. A mask is one where the factor times the image alpha
/// reaches the cutoff and zero below it. A blend keeps that product, so a
/// partly transparent surface carries a proportional share of its diffuse
/// response and the complement passes through.
fn material_alpha(material: Material, uv: vec2f, derivatives: UvDerivatives) -> f32 {
    let mode = u32(material.alpha.x);
    if mode == 0u {
        return 1.0;
    }
    var alpha = material.alpha.z;
    if material.texture.x != NO_TEXTURE {
        let coordinate = texture_uv(uv, material.base_transform, material.base_scale);
        let moved_derivatives = transform_derivatives(
            material.base_transform,
            material.base_scale,
            derivatives,
        );
        alpha = alpha
            * sample_base_encoded_filtered(
                material.buckets.x,
                coordinate,
                material.texture.z,
                material.base_rect,
                i32(material.texture.x),
                material.filter_mode.x,
                moved_derivatives,
            ).a;
    }
    if mode == 1u {
        return select(0.0, 1.0, alpha >= material.alpha.y);
    }
    return clamp(alpha, 0.0, 1.0);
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

/// The base-`base` radical inverse of an index, the van der Corput sequence.
fn radical_inverse(index: u32, base: u32) -> f32 {
    var value = index;
    var result = 0.0;
    var denominator = 1.0;
    while value > 0u {
        denominator = denominator * f32(base);
        result = result + f32(value % base) / denominator;
        value = value / base;
    }
    return result;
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
/// The sample is a shifted Halton (2, 3) point in the light-map UV square the
/// texel covers. The per-texel shift is a Cranley-Patterson rotation drawn from
/// the page seed, page texel index and stream slot, so neighbouring texels get
/// independent patterns and a global sample index is pure across batches and
/// paths.
fn primary_weights(texel: Texel, triangle: Triangle, sample: u32, stream: u32) -> vec3f {
    var shift_state = sample_state(uniforms.seed ^ (texel.page * 2654435761u), stream);
    let shift = vec2f(random(&shift_state), random(&shift_state));
    let halton = vec2f(radical_inverse(sample, 2u), radical_inverse(sample, 3u));
    let offset = fract(halton + shift);
    let page_x = texel.page % uniforms.width;
    let page_y = texel.page / uniforms.width;
    let uv = (vec2f(f32(page_x), f32(page_y)) + offset)
        / vec2f(f32(uniforms.width), f32(uniforms.height));
    return chart_weights(uv, triangle.uv0.xy, triangle.uv1.xy, triangle.uv2.xy);
}

/// Direct light from the direct light tree.
///
/// One sample per footprint sample selects a light from the tree with its
/// selection PDF and samples the emitter in solid angle. The accepted
/// footprint samples are averaged, and each selected light's contribution is
/// divided by the selection density, so the estimate is unbiased over the
/// direct set. Each attempt's three random dimensions come from a stream
/// keyed by the global sample index, so batch boundaries do not change a
/// sample.
fn direct_lighting(texel: Texel, triangle: Triangle, seed: u32) -> vec3f {
    let root = uniforms.direct_tree_root;
    if root == NO_TREE_ROOT || uniforms.direct_count == 0u {
        return vec3f(0.0);
    }
    let attempts = max(uniforms.total_samples, 1u);
    var accumulated = vec3f(0.0);
    var accepted = 0u;
    for (var attempt = 0u; attempt < attempts; attempt = attempt + 1u) {
        let weights = primary_weights(texel, triangle, attempt, 0u);
        if weights.x < -1e-6 || weights.y < -1e-6 || weights.z < -1e-6 {
            continue;
        }
        accepted = accepted + 1u;
        let primary = surface_from_weights(triangle, normalized_weights(weights));
        var light_rng = sample_state(seed, attempt);
        let u_emitter_x = random(&light_rng);
        let u_emitter_y = random(&light_rng);
        let u_selection = random(&light_rng);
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
        accumulated = accumulated + value;
    }
    if accepted > 0u {
        return accumulated / f32(accepted);
    }
    return vec3f(0.0);
}

/// The shading normal of a secondary hit from the interpolated vertex normal.
///
/// The interpolated normal keeps its side when the ray meets the geometric
/// face's front side, and is flipped when the ray meets its back side.
fn hit_shading_normal(normal: vec3f, front_face: u32) -> vec3f {
    let unit = normalize(normal);
    return select(unit, -unit, front_face == 0u);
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
fn indirect_lighting(texel: Texel, triangle: Triangle, array_index: u32, seed: u32) -> vec3f {
    let root = uniforms.light_tree_root;
    if root == NO_TREE_ROOT || uniforms.light_count == 0u {
        return vec3f(0.0);
    }
    let batch_slot = array_index * 4u;
    var total_sum = vec3f(0.0);
    var accepted_paths = 0u;
    let primary_differential = primary_differentials(texel, triangle);

    for (var offset = 0u; offset < uniforms.samples; offset = offset + 1u) {
        let path = uniforms.sample_start + offset;
        let weights = primary_weights(texel, triangle, path, 0u);
        if weights.x < -1e-6 || weights.y < -1e-6 || weights.z < -1e-6 {
            continue;
        }
        var path_state = sample_state(seed, path);
        let primary = surface_from_weights(triangle, normalized_weights(weights));

        var origin = primary.point;
        var ray_dP = primary_differential.d_p_compact;
        var ray_dD = 0.0;
        let shading_normal = primary.normal;
        var prev_point = primary.point;
        var prev_normal = shading_normal;
        var mis_ray_pdf = 0.0;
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
        var direction = cosine_hemisphere(shading_normal, random(&path_state), random(&path_state));
        var ended = false;
        var specular_depth = 0u;
        var diffuse_depth = 0u;
        // True once the path has taken a specular continuation, recorded in
        // the per-path diagnostic record.
        var taken_specular = false;
        // One extra pass after the last surface bounce looks only for a
        // forward finite-emitter hit along the continuation ray; a lamp hit
        // ends the path without adding another surface bounce.
        for (var bounce = 0u; bounce <= uniforms.bounces; bounce = bounce + 1u) {
            let lamp_only = bounce == uniforms.bounces;
            var ray_origin = path_ray_origin(
                origin,
                direction,
                ray_geometric,
                triangles[source_triangle],
            );
            var transparent_hits = 0u;
            loop {
                var lamp = LampHit(0u, 0u, 1e30, vec3f(0.0));
                if bounce > 0u && uniforms.finite_light_count > 0u {
                    lamp = intersect_finite_lights(ray_origin, direction, 1e30);
                }
                let hit = trace_path(ray_origin, direction, 1e30, GATHER_CULL, source_triangle);
                if lamp.hit != 0u {
                    var triangle_distance = 1e30;
                    if hit.hit != 0u {
                        let triangle_at_hit = triangles[hit.triangle];
                        let th1 = hit.bary.x;
                        let th2 = hit.bary.y;
                        let th0 = 1.0 - th1 - th2;
                        let point_at_hit = triangle_point(triangle_at_hit, vec3f(th0, th1, th2));
                        triangle_distance = dot(point_at_hit - ray_origin, direction);
                    }
                    if lamp.distance < triangle_distance {
                        let light = lights[lamp.light_index];
                        let extent = u32(light.params3.z);
                        var eval_fac = 1.0 / (4.0 * PI);
                        if extent == 1u {
                            let radius = light.position.w;
                            eval_fac = 1.0 / (4.0 * PI * PI * radius * radius);
                        } else if extent == 2u {
                            let area = light.params2.z * light.params2.w;
                            eval_fac = 1.0 / (PI * area);
                        }
                        var attenuation = 1.0;
                        if u32(light.params.x) == 1u {
                            attenuation = spot_attenuation(
                                dot(-direction, light.direction.xyz),
                                light.params.y,
                                light.params.z,
                            );
                        }
                        let emitted = light.color.rgb
                            * (light.params.w * eval_fac * attenuation);
                        let emitter_index = u32(light.params3.x);
                        let selection_pdf = light_tree_pdf(
                            root,
                            prev_point,
                            prev_normal,
                            false,
                            emitter_index,
                        );
                        let emitter_pdf = emitter_pdf_solid(
                            lamp.light_index,
                            prev_point,
                            prev_normal,
                            lamp.point,
                            false,
                        );
                        let mis_weight = power_heuristic(mis_ray_pdf, selection_pdf * emitter_pdf);
                        let forward = clamp_contribution(throughput * emitted * mis_weight);
                        if uniforms.batched != 0u {
                            batch_sums[batch_slot] = batch_sums[batch_slot] + vec4f(forward, 0.0);
                        } else {
                            total_sum = total_sum + forward;
                        }
                        ended = true;
                        break;
                    }
                }
                if hit.hit == 0u {
                    ended = true;
                    break;
                }

                let triangle = triangles[hit.triangle];
                let h1 = hit.bary.x;
                let h2 = hit.bary.y;
                let h0 = 1.0 - h1 - h2;
                let hit_point = triangle_point(triangle, vec3f(h0, h1, h2));
                let hit_normal = hit_shading_normal(
                    triangle.n0.xyz * h0 + triangle.n1.xyz * h1 + triangle.n2.xyz * h2,
                    hit.front_face,
                );
                let geometric_normal = normalize(cross(
                    triangle.p1.xyz - triangle.p0.xyz,
                    triangle.p2.xyz - triangle.p0.xyz,
                ));
                let face_normal =
                    select(geometric_normal, -geometric_normal, hit.front_face == 0u);
                let material = materials[triangle.info.x];
                let material_uv =
                    triangle.uv0.zw * h0 + triangle.uv1.zw * h1 + triangle.uv2.zw * h2;

                var hit_uv_derivatives = zero_derivatives();
                var transferred_dP = 0.0;
                if uniforms.texture_mip_filtering != 0u {
                    let hit_distance = dot(hit_point - ray_origin, direction);
                    transferred_dP = ray_dP + hit_distance * ray_dD;
                    hit_uv_derivatives =
                        hit_derivatives(triangle, face_normal, transferred_dP);
                }

                // The branch is the estimator: an opaque surface always takes
                // the surface branch, a clear one always passes, and a partial
                // one is chosen with its own probability. No inverse weight is
                // applied, so the mean is alpha times the surface contribution
                // plus (1 - alpha) times the pass-through contribution.
                let alpha = material_alpha(material, material_uv, hit_uv_derivatives);
                if lamp_only {
                    var lamp_surface = alpha >= 1.0;
                    if alpha > 0.0 && alpha < 1.0 {
                        lamp_surface = random(&path_state) < alpha;
                    }
                    if lamp_surface {
                        ended = true;
                        break;
                    }
                    if transparent_hits >= TRANSPARENT_HIT_LIMIT {
                        ended = true;
                        break;
                    }
                    transparent_hits = transparent_hits + 1u;
                    if uniforms.texture_mip_filtering != 0u {
                        ray_dP = transferred_dP;
                    }
                    source_triangle = hit.triangle;
                    ray_geometric = face_normal;
                    ray_origin = hit_point + direction * 1e-4;
                    continue;
                }
                // The engine samples the page for any target surface that
                // shades light, whether this sample takes the surface branch
                // or passes the light through. A fully clear surface shades
                // nothing, so it is not checked.
                if alpha > 0.0 {
                    count_footprint(triangle, hit.bary);
                }
                var surface = alpha >= 1.0;
                if alpha > 0.0 && alpha < 1.0 {
                    surface = random(&path_state) < alpha;
                }
                if !surface {
                    // The cap bounds pass-through crossings, not surfaces: this
                    // hit's surface branch was available above, and only a pass
                    // beyond the limit drops the path.
                    if transparent_hits >= TRANSPARENT_HIT_LIMIT {
                        ended = true;
                        break;
                    }
                    transparent_hits = transparent_hits + 1u;
                    if uniforms.texture_mip_filtering != 0u {
                        ray_dP = transferred_dP;
                    }
                    source_triangle = hit.triangle;
                    ray_geometric = face_normal;
                    ray_origin = hit_point + direction * 1e-4;
                    continue;
                }

                let hit_surface = material_surface(material, material_uv, hit_uv_derivatives);
                let view = -direction;
                let spec_normal =
                    ensure_valid_specular_reflection(face_normal, view, hit_normal);
                let view_cosine_spec = clamp(dot(spec_normal, view), 0.0, 1.0);
                let closure = principled_closure(
                    material,
                    hit_surface,
                    view_cosine_spec,
                    uniforms.specular_transport != 0u,
                );
                if uniforms.texture_mip_filtering != 0u {
                    ray_dP = transferred_dP;
                    ray_dD = widen_dd(ray_dD, closure_average_roughness_squared(closure));
                }
                let diffuse_albedo = closure.diffuse_albedo;
                let specular_energy = closure.specular_energy;
                let specular_pick = closure_specular_pick(closure);
                let path_throughput = throughput;
                let u_emitter_x = random(&path_state);
                let u_emitter_y = random(&path_state);
                let u_selection = random(&path_state);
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
                        if lights[index].params2.x > 0.5 && any(value > vec3f(0.0)) {
                            value = value * shadow_transmission(
                                hit_point,
                                triangle,
                                vec3f(h0, h1, h2),
                                hit_normal,
                                face_normal,
                                hit.triangle,
                                index,
                                sample.position,
                            );
                        }
                        let sampled = clamp_contribution(value);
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
                        if uniforms.batched != 0u {
                            batch_sums[batch_slot] = batch_sums[batch_slot] + vec4f(sampled, 0.0);
                        } else {
                            total_sum = total_sum + sampled;
                        }
                    }
                }

                // The continuation samples one lobe with its own probability
                // and its matching direction density. The light NEE above reads
                // the pre-hit throughput, so it does not depend on this split.
                let lobe_pick = random(&path_state);
                if specular_pick > 0.0 && lobe_pick < specular_pick {
                    if specular_depth >= uniforms.glossy_bounces {
                        ended = true;
                    } else {
                        specular_depth = specular_depth + 1u;
                        // The lobe is sampled as a mixture: the single scatter
                        // by the GGX half-vector, the multiple scatter by a
                        // cosine. The mixture density covers both lobes and
                        // bounds the per-bounce weight.
                        let use_cosine = random(&path_state) < MULTIPLE_SAMPLE_MIX;
                        var half = vec3f(0.0);
                        var next_direction = vec3f(0.0);
                        if use_cosine {
                            next_direction = cosine_hemisphere(
                                spec_normal,
                                random(&path_state),
                                random(&path_state),
                            );
                        } else {
                            half = sample_ggx_visible(
                                spec_normal,
                                view,
                                hit_surface.roughness,
                                random(&path_state),
                                random(&path_state),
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
                                mis_ray_pdf = specular_pick * pdf;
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
                    if diffuse_pick > 0.0 && diffuse_depth < uniforms.diffuse_bounces {
                        diffuse_depth = diffuse_depth + 1u;
                        throughput = path_throughput * diffuse_albedo / diffuse_pick;
                        direction = cosine_hemisphere(
                            hit_normal,
                            random(&path_state),
                            random(&path_state),
                        );
                        if dot(face_normal, direction) <= 0.0 {
                            ended = true;
                        } else {
                            mis_ray_pdf = diffuse_pick * max(dot(hit_normal, direction), 0.0) / PI;
                        }
                    } else {
                        ended = true;
                    }
                }

                origin = hit_point;
                source_triangle = hit.triangle;
                ray_geometric = face_normal;
                prev_point = hit_point;
                prev_normal = hit_normal;
                break;
            }
            if ended {
                break;
            }
        }
        if uniforms.batched != 0u {
            batch_counts[batch_slot] = batch_counts[batch_slot] + 1u;
        } else {
            accepted_paths = accepted_paths + 1u;
        }
    }

    if uniforms.batched != 0u {
        return vec3f(0.0);
    }
    if accepted_paths > 0u {
        return total_sum / f32(accepted_paths);
    }
    return vec3f(0.0);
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

/// Shade one valid texel and store its radiance.
fn shade(index: u32) {
    let texel = texels[index];
    let triangle = triangles[texel.triangle];
    let surface = texel_surface(texel);

    let material = materials[triangle.info.x];
    let material_uv =
        triangle.uv0.zw * surface.weights.x + triangle.uv1.zw * surface.weights.y + triangle.uv2.zw * surface.weights.z;
    let primary_differential = primary_differentials(texel, triangle);
    let alpha = material_alpha(material, material_uv, primary_differential.uv);
    // The DIFFUSE pass stores the primary surface's diffuse presence. A full
    // metal has no diffuse closure, so its texel is exactly zero; a partial
    // metal keeps the incident field, because the consumer applies its own
    // diffuse colour and the metalness down-weight live.
    let primary = material_surface(material, material_uv, primary_differential.uv);
    let presence = select(1.0, 0.0, primary.metallic >= 1.0);

    let seed = uniforms.seed ^ (texel.page * 747796405u) + 1u;
    // The direct light is the page's, not the batch's: it is computed once,
    // with the total sample count, and only the first batch stores it.
    var direct = vec3f(0.0);
    if uniforms.batched == 0u || uniforms.sample_start == 0u {
        direct = direct_lighting(texel, triangle, seed);
    }
    var indirect = vec3f(0.0);
    if uniforms.bounces > 0u {
        indirect = indirect_lighting(texel, triangle, index, seed);
    }

    // Principled's alpha mixes the surface with a transparent BSDF, so the
    // DIFFUSE pass stores alpha times the opaque result; an opaque surface
    // multiplies by exactly one. Near-zero alpha texels are stored raw; a
    // consumer's post-process may zero-fill them, so a downstream comparison
    // applies that post-process first. A zero alpha stores zero but still
    // traces the light; an early return there is a possible later optimisation,
    // not a correctness change.
    if uniforms.batched == 0u {
        out[texel.page] = vec4f((direct + indirect) * (alpha * presence), 1.0);
    } else if uniforms.sample_start == 0u {
        // The single dispatch writes the radiance once. A batched page adds
        // every path to the batch buffers in global sample order; the last
        // batch then divides once and writes the same expression.
        batch_head[index] = vec4f(direct, alpha * presence);
    }
}

/// Write one batched texel's radiance from its accumulated paths.
///
/// Each batch calls this for every texel after adding its own paths, so the
/// page needs no separate finalize dispatch. The stored alpha of one is the
/// coverage mark: the host reads the page and requires it on every shaded
/// texel.
fn finalize_texel(index: u32) {
    let texel = texels[index];
    var total = vec3f(0.0);
    for (var kind = 0u; kind < 4u; kind = kind + 1u) {
        let slot = index * 4u + kind;
        let count = batch_counts[slot];
        if count > 0u {
            total = total + batch_sums[slot].xyz / f32(count);
        }
    }
    let head = batch_head[index];
    out[texel.page] = vec4f((head.xyz + total) * head.w, 1.0);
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

/// One sample of an area light's rectangle, in the reference tool's basis.
fn direction_area_sample(light: DirectionLight, sample: u32, side: u32) -> vec3f {
    let axis = unit_or(light.direction.xyz, vec3f(0.0, 1.0, 0.0));
    let helper = select(
        vec3f(0.0, 1.0, 0.0),
        vec3f(1.0, 0.0, 0.0),
        abs(axis.y) >= 0.99,
    );
    let tangent = unit_or(cross(axis, helper), vec3f(1.0, 0.0, 0.0));
    let bitangent = cross(axis, tangent);
    let column = sample % side;
    let row = sample / side;
    let u = (f32(column) + 0.5) / f32(side) - 0.5;
    let v = (f32(row) + 0.5) / f32(side) - 0.5;
    return light.position.xyz
        + tangent * (u * light.params2.y)
        + bitangent * (v * light.params2.z);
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
        var transmission = 1.0;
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
        if !(transmission > 0.0) {
            continue;
        }
        sum = sum + unit * (weight * transmission);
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
    shade(index);
    if uniforms.batched != 0u && uniforms.finalize != 0.0 {
        // This invocation has just added its own paths to its texel's
        // accumulators and owns them, so the divide and store are safe here.
        // Every batch writes, and the last batch's write is the page's result;
        // the write does not depend on which batch the uniform names as last.
        finalize_texel(index);
    }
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
    let hit = trace(ray.origin.xyz, ray.direction.xyz, ray.origin.w, uniforms.cull_mask);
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
        let alpha = material_alpha(material, uv, zero_derivatives());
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
