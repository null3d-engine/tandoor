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
    // factor alpha, w the glTF specular factor times the IOR F0 scale.
    alpha: vec4f,
    // x base colour bucket, y metallic-roughness bucket. Each selects one of
    // the role's per-side texture arrays. z is the glTF specular factor's bits.
    buckets: vec4u,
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
    // x selection weight, y spare, z extent (0 delta, 1 sphere, 2 rect).
    params3: vec4f,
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
    padding0: u32,
    padding1: u32,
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
    // Roughness, metalness, the specular share scale, alpha.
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
// Two entries for each kind: the first index in the order, then the count.
@group(0) @binding(13) var<storage, read> kind_info: array<u32>;
@group(0) @binding(14) var<storage, read> kind_order: array<u32>;
@group(0) @binding(15) var<storage, read> direct_lights: array<u32>;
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

/// The engine's range window: one inside the cut, falling to zero at the cut.
fn range_window(center_distance: f32, range: f32) -> f32 {
    if range <= 0.0 {
        return 1.0;
    }
    let ratio = center_distance / range;
    let inner = clamp(1.0 - ratio * ratio * ratio * ratio, 0.0, 1.0);
    return inner * inner;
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
/// The high bit below the ambiguity flag marks a triangle in a coplanar
/// overlap. Its shadow rays use the deterministic hierarchy so the other
/// overlapping plane blocks at zero distance.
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
                if (triangle.info.z & cull_mask) == 0u
                    || (triangle.info.z & DUPLICATE_FLAG) != 0u
                {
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
    if excluded_triangle != NO_TRIANGLE
        && (triangles[excluded_triangle].info.z & COPLANAR_OVERLAP_FLAG) != 0u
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
    atomicAdd(&rays, 1u);
    return trace_path_ray(origin, direction, t_max, mask, excluded_triangle);
}

/// Sample a point on a light's emitter.
fn sample_emitter(index: u32, u1: f32, u2: f32) -> vec3f {
    let light = lights[index];
    let extent = u32(light.params3.z);
    if extent == 1u {
        let z = 1.0 - 2.0 * u1;
        let radius = sqrt(max(1.0 - z * z, 0.0));
        let phi = 2.0 * PI * u2;
        return light.position.xyz
            + light.position.w * vec3f(radius * cos(phi), radius * sin(phi), z);
    }
    if extent == 2u {
        let normal = normalize(light.direction.xyz);
        let helper = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 1.0, 0.0), abs(normal.x) > 0.9);
        let u = normalize(cross(helper, normal));
        let v = cross(normal, u);
        return light.position.xyz
            + u * ((u1 - 0.5) * light.params2.z)
            + v * ((u2 - 0.5) * light.params2.w);
    }
    return light.position.xyz;
}

/// One emitter sample's irradiance over pi at a white receiver.
fn light_contribution(point: vec3f, normal: vec3f, index: u32, emitter: vec3f) -> vec3f {
    let light = lights[index];
    let kind = u32(light.params.x);
    let watts = light.params.w;
    if watts <= 0.0 {
        return vec3f(0.0);
    }
    let extent = u32(light.params3.z);
    if kind == 3u && extent == 0u {
        return vec3f(0.0);
    }

    if kind == 2u {
        let cosine = max(dot(normal, light.direction.xyz), 0.0);
        return light.color.rgb * (watts / PI) * cosine;
    }

    let delta = emitter - point;
    let distance_squared = dot(delta, delta);
    if distance_squared < 1e-8 {
        return vec3f(0.0);
    }
    let distance = sqrt(distance_squared);
    let to_light = delta / distance;
    let cosine = max(dot(normal, to_light), 0.0);
    if cosine <= 0.0 {
        return vec3f(0.0);
    }

    var spot = 1.0;
    if kind == 1u {
        let cone_cosine = dot(-to_light, light.direction.xyz);
        spot = spot_attenuation(cone_cosine, light.params.y, light.params.z);
        if spot <= 0.0 {
            return vec3f(0.0);
        }
    }

    let window = range_window(length(light.position.xyz - point), light.params2.y);
    if window <= 0.0 {
        return vec3f(0.0);
    }

    var value = 0.0;
    if extent == 0u {
        value = watts / (4.0 * PI * PI * distance_squared) * cosine * spot * window;
    } else {
        let emitter_normal = select(
            light.direction.xyz,
            normalize(emitter - light.position.xyz),
            extent == 1u,
        );
        let emitter_cosine = dot(emitter_normal, -delta / distance);
        if emitter_cosine <= 0.0 {
            return vec3f(0.0);
        }
        value = watts / (PI * PI) * cosine * emitter_cosine / distance_squared * spot * window;
    }
    return light.color.rgb * value;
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
        let alpha = material_alpha(materials[triangle.info.x], material_uv);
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

/// The expected contribution of one light at a point, used to select it.
///
/// The value mirrors `LightRecord::selection_weight`: a sun's irradiance, a
/// point's or spot's inverse square, and an area light's divided square. A spot
/// that does not reach the point weighs little.
fn selection_weight_at(point: vec3f, index: u32) -> f32 {
    let light = lights[index];
    let watts = light.params.w;
    if watts <= 0.0 {
        return 0.0;
    }
    let luminance = dot(light.color.rgb, vec3f(0.2126, 0.7152, 0.0722));
    if luminance <= 0.0 {
        return 0.0;
    }
    let kind = u32(light.params.x);
    if kind == 3u && u32(light.params3.z) == 0u {
        return 0.0;
    }
    if kind == 2u {
        return watts * luminance / PI;
    }
    let offset = light.position.xyz - point;
    let distance_squared = max(
        dot(offset, offset),
        max(light.position.w * light.position.w, 1e-4),
    );
    if kind == 3u {
        return watts * luminance / (PI * PI * distance_squared);
    }
    var weight = watts * luminance / (4.0 * PI * PI * distance_squared);
    if kind == 1u {
        let offset_length = length(offset);
        let to_point = select(normalize(-offset), light.direction.xyz, offset_length < 1e-12);
        let cone_cosine = dot(to_point, light.direction.xyz);
        weight = weight * max(spot_attenuation(cone_cosine, light.params.y, light.params.z), 1e-4);
    }
    return weight;
}

struct Choice {
    index: u32,
    inverse: f32,
};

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

/// The texel a filter tap reads after the wrap mode acts on it.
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
/// The wrap acts on each tap, as a sampler's filter footprint does, so a tap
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

/// The cosine-weighted average of WHITE_ALBEDO over the view hemisphere.
const WHITE_ALBEDO_AVERAGE: array<f32, 21> = array<f32, 21>(
    1.0, 0.99997383, 0.9995591, 0.99783474, 0.9939623, 0.9871228,
    0.97638774, 0.960991, 0.94035757, 0.9141585, 0.88232917, 0.8451044,
    0.80300343, 0.75681484, 0.70753783, 0.65631187, 0.60432035, 0.552702,
    0.5024662, 0.4544415, 0.40924674,
);

/// The directional-hemispherical reflectance of a white single-scatter GGX at
/// 17 view cosines between zero and one, for each roughness step. Row-major:
/// roughness index times 17 plus the cosine index.
const WHITE_ALBEDO: array<f32, 357> = array<f32, 357>(
    0.0, 1.0, 1.0, 1.0, 1.0, 1.0,
    1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
    1.0, 1.0, 1.0, 1.0, 1.0, 0.0,
    0.99912274, 0.99978155, 0.9999036, 0.99994415, 0.9999624, 0.9999733,
    0.99998116, 0.99998385, 0.9999888, 0.99998957, 0.9999905, 0.9999925,
    0.99999434, 0.9999941, 0.99999344, 0.9999859, 0.0, 0.9845426,
    0.9963065, 0.9984021, 0.99910474, 0.99941945, 0.9995824, 0.99966806,
    0.999734, 0.9997853, 0.9998182, 0.99984276, 0.999861, 0.99987215,
    0.9998816, 0.9998974, 0.9999011, 0.0, 0.93829536, 0.980329,
    0.99116015, 0.9950289, 0.9968094, 0.9977474, 0.9982788, 0.99863446,
    0.9988814, 0.99904764, 0.9991667, 0.9992679, 0.99932814, 0.99939865,
    0.9994435, 0.99949825, 0.0, 0.8979218, 0.946322, 0.9721213,
    0.9835736, 0.989277, 0.9923917, 0.99425775, 0.99546087, 0.9962698,
    0.99684125, 0.9972681, 0.9975764, 0.997819, 0.99801105, 0.99817306,
    0.99829316, 0.0, 0.88859606, 0.9101177, 0.9413623, 0.96155477,
    0.97353077, 0.98074394, 0.98529416, 0.9883248, 0.9904093, 0.9918945,
    0.9929873, 0.9938141, 0.99445117, 0.9949572, 0.99536216, 0.9957121,
    0.0, 0.89637285, 0.88747823, 0.9091763, 0.9317316, 0.94883215,
    0.96084726, 0.9692029, 0.9750887, 0.9793181, 0.98242265, 0.9847498,
    0.98654264, 0.98793805, 0.9890455, 0.9899364, 0.9906829, 0.0,
    0.9071818, 0.8789281, 0.8847254, 0.9014901, 0.91887826, 0.9336466,
    0.94533855, 0.95434606, 0.96127206, 0.9666117, 0.97076863, 0.9740443,
    0.97665286, 0.9787575, 0.98047423, 0.9818692, 0.0, 0.9154105,
    0.8776295, 0.8692681, 0.87610227, 0.8888413, 0.9026423, 0.9154084,
    0.9264388, 0.9356668, 0.9432734, 0.949512, 0.9546338, 0.95885164,
    0.9623448, 0.9652568, 0.96768045, 0.0, 0.9201089, 0.87784725,
    0.8594246, 0.85633457, 0.8618363, 0.87142384, 0.8823978, 0.8932898,
    0.9033975, 0.9124318, 0.9203416, 0.9271878, 0.93308216, 0.9381447,
    0.9424949, 0.9462473, 0.0, 0.9211355, 0.8764873, 0.85135615,
    0.8400826, 0.83805865, 0.8417708, 0.84872776, 0.85726315, 0.8663177,
    0.8752528, 0.8837174, 0.89153224, 0.8986336, 0.9050206, 0.9107297,
    0.9158108, 0.0, 0.9191414, 0.8722672, 0.8424008, 0.8247572,
    0.8160171, 0.81357193, 0.8154004, 0.819999, 0.82626593, 0.8334256,
    0.8409472, 0.8484735, 0.8557784, 0.86272454, 0.8692381, 0.87528145,
    0.0, 0.91448575, 0.86487, 0.83108956, 0.80837274, 0.79393846,
    0.78575367, 0.7822317, 0.7821232, 0.78445727, 0.7884821, 0.7936265,
    0.7994619, 0.80566996, 0.8120191, 0.818343, 0.8245183, 0.0,
    0.90770876, 0.8544293, 0.81686026, 0.78976, 0.7704473, 0.75713706,
    0.74851555, 0.74355346, 0.7414317, 0.74149317, 0.74321204, 0.7461679,
    0.7500249, 0.75451714, 0.7594348, 0.76461494, 0.0, 0.89908993,
    0.8412735, 0.79967636, 0.7684551, 0.7447694, 0.7268833, 0.71358454,
    0.7039731, 0.697342, 0.69312453, 0.69086224, 0.6901772, 0.6907587,
    0.69235027, 0.6947397, 0.69774735, 0.0, 0.8889305, 0.8257538,
    0.77978134, 0.7444568, 0.7166775, 0.6946192, 0.6770746, 0.66317576,
    0.6522712, 0.6438485, 0.6374986, 0.63288546, 0.6297315, 0.62780553,
    0.62691176, 0.6268883, 0.0, 0.8775123, 0.8082677, 0.75755614,
    0.7180525, 0.68632436, 0.66039556, 0.6389897, 0.62121886, 0.606431,
    0.5941305, 0.5839271, 0.5755085, 0.56861895, 0.5630464, 0.55861294,
    0.55516326, 0.0, 0.86503077, 0.78916264, 0.7334364, 0.6896786,
    0.6541057, 0.62455547, 0.5996462, 0.57843083, 0.56022644, 0.54452205,
    0.53092295, 0.5191182, 0.508857, 0.49993438, 0.49218035, 0.4854539,
    0.0, 0.8516675, 0.76878047, 0.70785207, 0.6598271, 0.620539,
    0.58761686, 0.5595572, 0.53533494, 0.5142177, 0.49566087, 0.47924826,
    0.46465504, 0.45162195, 0.4399394, 0.4294348, 0.41996673, 0.0,
    0.83758533, 0.74741995, 0.6812167, 0.62899405, 0.58617234, 0.5501622,
    0.5193256, 0.4925495, 0.46904108, 0.44821388, 0.42962104, 0.41291577,
    0.3978216, 0.38411683, 0.37161976, 0.36018, 0.0, 0.8229265,
    0.7253467, 0.65390706, 0.5976408, 0.5515361, 0.5127686, 0.479557,
    0.45069385, 0.42532113, 0.40280545, 0.38266504, 0.36452663, 0.3480934,
    0.33312744, 0.3194341, 0.3068544,
);

/// The Principled diffuse remainder after the specular lobe's directional
/// reflectance at the outgoing direction, at the neutral glTF specular factor
/// (Blender Specular IOR Level 0.5) and the neutral IOR.
///
/// The values are 1 minus the lobe reflectance viewed from that direction:
/// base colour one, metallic zero, those specular settings, no coat, sheen or
/// transmission. The reflectance integrates the exact-Fresnel,
/// height-correlated masking-shadowing and multiple-scatter lobe over the
/// incident hemisphere, so the diffuse and specular shares together return the
/// incoming energy at that view. Rows are roughness 0 to 1 and columns are the
/// view cosine 0 to 1, both in 0.05 steps; the table is bilinear between the
/// points. The material's specular factor scales the complement of this curve.
const SPECULAR_ENERGY_WEIGHTS: array<f32, 441> = array<f32, 441>(
    0.0005812, 0.2478695, 0.4284075, 0.5616944, 0.6611056, 0.7358096, 0.7922437, 0.8350183, 0.8674908, 0.8921393, 0.9108133, 0.9249061, 0.9354750, 0.9433275, 0.9490831, 0.9532193, 0.9561053, 0.9580274, 0.9592081, 0.9598206, 0.9600000,
    0.0687821, 0.2507441, 0.4292166, 0.5620233, 0.6612560, 0.7358765, 0.7922724, 0.8350257, 0.8674900, 0.8921343, 0.9108057, 0.9248982, 0.9354683, 0.9433219, 0.9490787, 0.9532160, 0.9561029, 0.9580258, 0.9592072, 0.9598201, 0.9599995,
    0.1699718, 0.2857180, 0.4388945, 0.5660421, 0.6631196, 0.7367696, 0.7926828, 0.8351905, 0.8675288, 0.8921112, 0.9107561, 0.9248401, 0.9354137, 0.9432718, 0.9490383, 0.9531844, 0.9560792, 0.9580106, 0.9591986, 0.9598170, 0.9600046,
    0.2814443, 0.3759929, 0.4731655, 0.5809342, 0.6702752, 0.7403468, 0.7944562, 0.8360159, 0.8678498, 0.8921667, 0.9106832, 0.9247103, 0.9352686, 0.9431375, 0.9489234, 0.9530922, 0.9560110, 0.9579658, 0.9591752, 0.9598129, 0.9600167,
    0.3876335, 0.4722904, 0.5353371, 0.6132924, 0.6871812, 0.7493196, 0.7992076, 0.8384645, 0.8690203, 0.8926339, 0.9107680, 0.9246064, 0.9350824, 0.9429337, 0.9487331, 0.9529343, 0.9558942, 0.9578908, 0.9591372, 0.9598113, 0.9600512,
    0.4836372, 0.5533012, 0.6050419, 0.6596293, 0.7152165, 0.7657522, 0.8086657, 0.8437853, 0.8718994, 0.8940835, 0.9113936, 0.9247734, 0.9350148, 0.9427601, 0.9485346, 0.9527566, 0.9557567, 0.9578043, 0.9591075, 0.9598331, 0.9601082,
    0.5663297, 0.6223444, 0.6671951, 0.7087441, 0.7498717, 0.7886461, 0.8232070, 0.8527486, 0.8772549, 0.8971586, 0.9130554, 0.9255858, 0.9353321, 0.9428158, 0.9484676, 0.9526549, 0.9556730, 0.9577640, 0.9591250, 0.9599131, 0.9602575,
    0.6352337, 0.6810470, 0.7192631, 0.7530470, 0.7846780, 0.8142647, 0.8411647, 0.8648705, 0.8851810, 0.9021798, 0.9161332, 0.9273913, 0.9363398, 0.9433408, 0.9487240, 0.9527795, 0.9557547, 0.9578579, 0.9592622, 0.9601089, 0.9605135,
    0.6915940, 0.7300399, 0.7623265, 0.7904517, 0.8158352, 0.8389765, 0.8599380, 0.8786062, 0.8949169, 0.9088882, 0.9206369, 0.9303445, 0.9382350, 0.9445411, 0.9494899, 0.9532931, 0.9561398, 0.9581976, 0.9596086, 0.9604947, 0.9609574,
    0.7372279, 0.7703276, 0.7977014, 0.8213520, 0.8422501, 0.8608844, 0.8775389, 0.8923181, 0.9053040, 0.9165668, 0.9261941, 0.9342987, 0.9410162, 0.9464935, 0.9508795, 0.9543191, 0.9569489, 0.9588932, 0.9602634, 0.9611572, 0.9616614,
    0.7739542, 0.8031284, 0.8266070, 0.8466671, 0.8641582, 0.8795102, 0.8930447, 0.9049471, 0.9153729, 0.9244397, 0.9322501, 0.9389008, 0.9444898, 0.9491187, 0.9528897, 0.9559021, 0.9582506, 0.9600254, 0.9613089, 0.9621752, 0.9626898,
    0.8034240, 0.8297087, 0.8501535, 0.8673653, 0.8822011, 0.8950707, 0.9062898, 0.9160634, 0.9245715, 0.9319506, 0.9383146, 0.9437601, 0.9483721, 0.9522314, 0.9554152, 0.9579963, 0.9600431, 0.9616199, 0.9627875, 0.9636008, 0.9641092,
    0.8270436, 0.8512206, 0.8693147, 0.8842996, 0.8970553, 0.9080098, 0.9174702, 0.9256467, 0.9327167, 0.9388215, 0.9440759, 0.9485764, 0.9524005, 0.9556198, 0.9582982, 0.9604938, 0.9622594, 0.9636434, 0.9646906, 0.9654425, 0.9659369,
    0.8459834, 0.8686528, 0.8849562, 0.8981966, 0.9093280, 0.9187915, 0.9268984, 0.9338557, 0.9398372, 0.9449800, 0.9493944, 0.9531734, 0.9563888, 0.9591061, 0.9613809, 0.9632624, 0.9647946, 0.9660154, 0.9669600, 0.9676601, 0.9681441,
    0.8611935, 0.8828478, 0.8977765, 0.9096674, 0.9195307, 0.9278321, 0.9348873, 0.9409046, 0.9460530, 0.9504638, 0.9542424, 0.9574759, 0.9602314, 0.9625680, 0.9645360, 0.9661784, 0.9675330, 0.9686315, 0.9695023, 0.9701711, 0.9706605,
    0.8734388, 0.8944724, 0.9083614, 0.9192062, 0.9280811, 0.9354753, 0.9417111, 0.9469994, 0.9515049, 0.9553548, 0.9586489, 0.9614696, 0.9638790, 0.9659313, 0.9676720, 0.9691395, 0.9703674, 0.9713823, 0.9722086, 0.9728677, 0.9733793,
    0.8833288, 0.9040520, 0.9171688, 0.9272084, 0.9353137, 0.9419992, 0.9475955, 0.9523153, 0.9563221, 0.9597387, 0.9626610, 0.9651671, 0.9673149, 0.9691544, 0.9707273, 0.9720681, 0.9732073, 0.9741678, 0.9749712, 0.9756355, 0.9761765,
    0.8913460, 0.9120123, 0.9245647, 0.9339870, 0.9414922, 0.9476233, 0.9527190, 0.9569943, 0.9606115, 0.9636909, 0.9663250, 0.9685883, 0.9705353, 0.9722127, 0.9736590, 0.9749058, 0.9759806, 0.9769042, 0.9776953, 0.9783701, 0.9789418,
    0.8978720, 0.9186904, 0.9308383, 0.9397874, 0.9468250, 0.9525199, 0.9572210, 0.9611460, 0.9644564, 0.9672706, 0.9696783, 0.9717509, 0.9735403, 0.9750904, 0.9764370, 0.9776091, 0.9786325, 0.9795255, 0.9803054, 0.9809864, 0.9815803,
    0.9032077, 0.9243396, 0.9362129, 0.9448013, 0.9514718, 0.9568217, 0.9612092, 0.9648552, 0.9679211, 0.9705234, 0.9727495, 0.9746687, 0.9763301, 0.9777756, 0.9790385, 0.9801463, 0.9811226, 0.9819842, 0.9827469, 0.9834237, 0.9840255,
    0.9075905, 0.9291697, 0.9408639, 0.9491784, 0.9555590, 0.9606321, 0.9647665, 0.9681867, 0.9710539, 0.9734830, 0.9755598, 0.9773514, 0.9789048, 0.9802597, 0.9814482, 0.9824954, 0.9834239, 0.9842491, 0.9849855, 0.9856448, 0.9862369,
);

/// Bilinear interpolation of `SPECULAR_ENERGY_WEIGHTS` at one roughness and
/// view cosine, both clamped to the unit interval.
fn specular_energy_weight(roughness: f32, cosine: f32) -> f32 {
    let r = clamp(roughness, 0.0, 1.0) * 20.0;
    let c = clamp(cosine, 0.0, 1.0) * 20.0;
    let row = min(u32(floor(r)), 19u);
    let column = min(u32(floor(c)), 19u);
    let row_fraction = r - f32(row);
    let column_fraction = c - f32(column);
    let base = row * 21u + column;
    let low = SPECULAR_ENERGY_WEIGHTS[base]
        + (SPECULAR_ENERGY_WEIGHTS[base + 1u] - SPECULAR_ENERGY_WEIGHTS[base]) * column_fraction;
    let high = SPECULAR_ENERGY_WEIGHTS[base + 21u]
        + (SPECULAR_ENERGY_WEIGHTS[base + 22u] - SPECULAR_ENERGY_WEIGHTS[base + 21u]) * column_fraction;
    return low + (high - low) * row_fraction;
}

/// A surface's sampled material inputs at a point.
struct MaterialSample {
    base: vec3f,
    metallic: f32,
    roughness: f32,
}

/// The material's sampled base colour, metalness and roughness.
fn material_surface(material: Material, uv: vec2f) -> MaterialSample {
    // The base colour image's alpha is read by `material_alpha`, not here.
    var base = material.base.rgb;
    var metallic = material.base.a;
    var roughness = material.params.x;
    if material.texture.x != NO_TEXTURE {
        let coordinate = texture_uv(uv, material.base_transform, material.base_scale);
        base = base
            * sample_base(
                material.buckets.x,
                coordinate,
                material.texture.z,
                material.base_rect,
                i32(material.texture.x),
            ).rgb;
    }
    if material.texture.y != NO_TEXTURE {
        let coordinate = texture_uv(uv, material.metallic_transform, material.metallic_scale);
        let sample = sample_metallic(
            material.buckets.y,
            coordinate,
            material.texture.w,
            material.metallic_rect,
            i32(material.texture.y),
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

/// The dielectric F0 at the neutral glTF specular factor and IOR.
const NEUTRAL_DIELECTRIC_F0: f32 = 0.04;

/// The exact unpolarised dielectric Fresnel at one cosine.
///
/// The glTF specular factor scales the normal-incidence reflectance F0, while
/// the grazing limit F90 stays one, as Cycles Principled does after mapping
/// the factor to Specular IOR Level. The IOR is recovered from the scaled F0.
/// The curve is the average of the two polarisations from the Fresnel
/// equations, and it meets F0 at normal incidence and F90 at grazing. Schlick's
/// polynomial underestimates it through the mid angles.
fn dielectric_fresnel(cosine: f32, f0: f32, f90: f32) -> f32 {
    let factor = clamp(f90, 0.0, 1.0);
    if factor <= 0.0 {
        return 0.0;
    }
    let normal = clamp(f0 / factor, 0.0, 0.999999);
    let root = sqrt(normal);
    let ior = (1.0 + root) / (1.0 - root);
    let view = clamp(cosine, 0.0, 1.0);
    let sin_i = sqrt(max(1.0 - view * view, 0.0));
    let sin_t = sin_i / ior;
    let cos_t = sqrt(max(1.0 - sin_t * sin_t, 0.0));
    let parallel = (ior * view - cos_t) / max(ior * view + cos_t, 1.0e-8);
    let perpendicular = (view - ior * cos_t) / max(view + ior * cos_t, 1.0e-8);
    let exact = 0.5 * (parallel * parallel + perpendicular * perpendicular);
    return factor * clamp(exact, 0.0, 1.0);
}

/// The luminance weights the light choice and lobe split read.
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

/// The interval index and fraction for the roughness tables.
fn roughness_step(roughness: f32) -> vec2f {
    let scaled = clamp(roughness, 0.0, 1.0) * 20.0;
    let index = min(u32(scaled), 20u);
    return vec2f(f32(index), scaled - f32(index));
}

/// The white lobe's hemisphere-average reflectance at one roughness.
fn white_albedo_average(roughness: f32) -> f32 {
    let step = roughness_step(roughness);
    let index = u32(step.x);
    if index >= 20u {
        return WHITE_ALBEDO_AVERAGE[20];
    }
    return WHITE_ALBEDO_AVERAGE[index]
        + (WHITE_ALBEDO_AVERAGE[index + 1u] - WHITE_ALBEDO_AVERAGE[index]) * step.y;
}

/// The white lobe's directional reflectance at one view cosine and roughness.
///
/// The lowest sampled cosine bounds a grazing view. The table's zero-cosine
/// cell is a boundary convention, and the energy compensation cannot divide by
/// it, so the lookup saturates at the first measured cell instead.
fn white_albedo(cosine: f32, roughness: f32) -> f32 {
    let step = roughness_step(roughness);
    let row = u32(step.x);
    let next_row = min(row + 1u, 20u);
    let scaled = clamp(cosine, 1.0 / 16.0, 1.0) * 16.0;
    let column = min(u32(scaled), 16u);
    let next_column = min(column + 1u, 16u);
    let fraction = scaled - f32(column);
    let low = mix(
        WHITE_ALBEDO[row * 17u + column],
        WHITE_ALBEDO[row * 17u + next_column],
        fraction,
    );
    let high = mix(
        WHITE_ALBEDO[next_row * 17u + column],
        WHITE_ALBEDO[next_row * 17u + next_column],
        fraction,
    );
    return mix(low, high, step.y);
}

/// The mirror half vector of two directions, or zero when they cancel.
fn half_vector(incoming: vec3f, outgoing: vec3f) -> vec3f {
    let sum = incoming + outgoing;
    if dot(sum, sum) < 1e-12 {
        return vec3f(0.0);
    }
    return normalize(sum);
}

/// The dielectric specular lobe at one pair of directions.
///
/// F0 comes from the material's specular factor and IOR ratio, while F90 is
/// the white grazing limit. The single scatter keeps its angular Fresnel
/// profile; the energy compensation scales it by the reciprocal white
/// directional energy and adds the multiple-scatter share through the
/// average-Fresnel darkening.
///
/// The half vector is passed in rather than rebuilt from the directions: at a
/// very fine roughness the distribution is so narrow that a rounding-level
/// difference between the sampling density's half vector and a rebuilt one
/// changes the lobe by many orders of magnitude, and the estimator's weight no
/// longer cancels it.
fn dielectric_specular(
    material: Material,
    surface: MaterialSample,
    normal: vec3f,
    incoming: vec3f,
    outgoing: vec3f,
    half: vec3f,
) -> vec3f {
    let n_dot_i = dot(normal, incoming);
    let n_dot_o = dot(normal, outgoing);
    if n_dot_i <= 0.0 || n_dot_o <= 0.0 {
        return vec3f(0.0);
    }
    let n_dot_h = max(dot(normal, half), 0.0);
    if n_dot_h <= 0.0 {
        return vec3f(0.0);
    }

    let roughness = clamp(surface.roughness, 1e-3, 1.0);
    let alpha = roughness * roughness;
    let alpha_sq = alpha * alpha;
    let distribution = ggx_distribution(n_dot_h, alpha_sq);
    let geometry = smith_g2(n_dot_i, n_dot_o, alpha_sq);
    let f0 = clamp(NEUTRAL_DIELECTRIC_F0 * material.alpha.w, 0.0, 1.0);
    // Cycles Principled scales F0 by the specular factor and keeps the
    // grazing Fresnel limit at one. A zero F0 gives an effective IOR of one
    // and so reflects nothing at any angle.
    let f90 = 1.0;
    // The half-vector and view dot can round just above one when the light
    // sits on the mirror direction; clamp the cosine to its interval.
    let fresnel_cosine = clamp(dot(half, outgoing), 0.0, 1.0);
    let fresnel = dielectric_fresnel(fresnel_cosine, f0, f90);
    // Two grazing cosines multiply to a value below the smallest subnormal, and
    // a GPU that flushes that intermediate to zero turns the quotient into an
    // infinity. Scaling the denominator by 1e8 keeps it near four instead of
    // 4e-8, and the matching 1e8 on the result leaves the expression's value
    // unchanged. The floors bound the division, and the geometry term already
    // carries the same cosines, so the grazing ratio stays finite.
    let single = distribution * geometry * fresnel
        / (4.0e8 * max(n_dot_i, 1e-4) * max(n_dot_o, 1e-4))
        * 1.0e8;
    // The energy compensation scales the single scatter by the reciprocal of
    // the white directional energy and adds the multiple-scatter share through
    // the average-Fresnel darkening, the form the reference's Principled
    // surface uses. The view direction carries the energy, so the scale is
    // constant across the sampled lobe.
    let average_fresnel = f0 + (f90 - f0) / 21.0;
    let average_energy = clamp(white_albedo_average(roughness), 0.0, 1.0);
    let energy = clamp(white_albedo(n_dot_o, roughness), 1.0e-3, 1.0);
    let multiple_fresnel = average_fresnel * average_energy
        / max(1.0 - average_fresnel * (1.0 - average_energy), 1.0e-4);
    let compensated = single * (1.0 + multiple_fresnel * (1.0 - energy) / energy);
    return vec3f(compensated);
}

/// The white GGX single-scatter lobe.
///
/// The unit white reflectance lets the caller apply the metal's base colour
/// once to the single scatter and twice to the multiple scatter.
fn white_single(
    normal: vec3f,
    incoming: vec3f,
    outgoing: vec3f,
    roughness: f32,
    half: vec3f,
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
    // The two grazing cosines' product is below the smallest subnormal, and a
    // GPU that flushes that intermediate to zero makes the quotient infinite.
    // Scaling the denominator by 1e8 keeps it near four instead of 4e-8, and
    // the matching 1e8 on the result leaves the value unchanged.
    return distribution * geometry
        / (4.0e8 * max(n_dot_i, 1e-4) * max(n_dot_o, 1e-4))
        * 1.0e8;
}

/// The specular reflection of a light toward `incoming` seen from `outgoing`.
///
/// A dielectric part carries the Fresnel-weighted lobe and its multiple
/// scattering. A metal part carries its base colour once on the single
/// scatter and twice on the multiple scatter, because the multiple lobe
/// reflects at least twice. The two mix by the sampled metalness.
fn specular_lobe(
    material: Material,
    surface: MaterialSample,
    normal: vec3f,
    incoming: vec3f,
    outgoing: vec3f,
    half: vec3f,
) -> vec3f {
    let dielectric = dielectric_specular(material, surface, normal, incoming, outgoing, half);
    // A sample with no metalness has no metal arm at all. Computing it anyway
    // lets a zero base colour multiply any stray non-finite single value into
    // a NaN, and the mix keeps that NaN even at metalness zero.
    if surface.metallic <= 0.0 {
        return dielectric;
    }
    let single = white_single(normal, incoming, outgoing, surface.roughness, half);
    // The metal's multiple-scatter Fresnel is its base colour. The base enters
    // once on the single scatter and once through the multiple-scatter share,
    // so a white metal conserves the energy.
    let n_dot_o = dot(normal, outgoing);
    let energy = clamp(white_albedo(n_dot_o, surface.roughness), 1.0e-3, 1.0);
    let average_energy = clamp(white_albedo_average(surface.roughness), 0.0, 1.0);
    // The F82 conductor Fresnel's default-tint average is F0 plus the grazing
    // end over 21; a white metal keeps its unit average.
    let metal_average = surface.base + (vec3f(1.0) - surface.base) / 21.0;
    let metal_fresnel = metal_average * average_energy
        / max(vec3f(1.0) - metal_average * (1.0 - average_energy), vec3f(1.0e-4));
    let metal = surface.base * single
        * (1.0 + metal_fresnel * (1.0 - energy) / energy);
    return mix(dielectric, metal, surface.metallic);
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

/// The unit direction from a surface point toward a light or its sample.
fn light_toward(index: u32, point: vec3f, emitter: vec3f) -> vec3f {
    let light = lights[index];
    if u32(light.params.x) == 2u {
        return light.direction.xyz;
    }
    return normalize(emitter - point);
}

/// The expected value of one light at the hit, used to select it.
///
/// The diffuse part is the light's irradiance weight. The specular part is
/// the GGX distribution toward the light times the lobe's energy. The
/// distribution is a cheap proxy for the full lobe value, so a light near the
/// mirror direction is chosen often and one sample no longer dominates a
/// glint.
fn light_choice_weight(
    index: u32,
    point: vec3f,
    normal: vec3f,
    view: vec3f,
    diffuse_albedo: vec3f,
    specular_energy: vec3f,
    roughness: f32,
) -> f32 {
    let base = selection_weight_at(point, index);
    if base <= 0.0 {
        return 0.0;
    }
    let light = lights[index];
    let incoming = light_toward(index, point, light.position.xyz);
    let half_sum = incoming + view;
    var distribution = 0.0;
    if dot(half_sum, half_sum) > 1e-12 {
        let half = normalize(half_sum);
        let n_dot_h = max(dot(normal, half), 0.0);
        let limited = clamp(roughness, 1e-3, 1.0);
        let alpha = limited * limited;
        distribution = ggx_distribution(n_dot_h, alpha * alpha);
    }
    let diffuse = dot(diffuse_albedo, LIGHT_LUMA);
    let specular = PI * distribution * dot(specular_energy, LIGHT_LUMA);
    return base * max(diffuse + specular, 1e-6);
}

/// Choose a light of a kind where the light is evaluated.
///
/// The choice and the reciprocal density are read at the hit point, so a light
/// that reaches the hit is sampled in proportion to what it gives there. An
/// inflated inverse from a distant reference point would let the clamp remove
/// a light that the scene does see.
fn choose_light_at_hit(
    kind: u32,
    point: vec3f,
    normal: vec3f,
    view: vec3f,
    diffuse_albedo: vec3f,
    specular_energy: vec3f,
    roughness: f32,
    u: f32,
) -> Choice {
    let start = kind_info[2u * kind];
    let count = kind_info[2u * kind + 1u];
    var total = 0.0;
    for (var slot = 0u; slot < count; slot = slot + 1u) {
        total = total
            + light_choice_weight(
                kind_order[start + slot],
                point,
                normal,
                view,
                diffuse_albedo,
                specular_energy,
                roughness,
            );
    }
    if total <= 0.0 {
        return Choice(NO_LIGHT, 0.0);
    }
    let threshold = clamp(u, 0.0, 0.999999) * total;
    var accumulated = 0.0;
    var chosen = NO_LIGHT;
    var chosen_weight = 0.0;
    for (var slot = 0u; slot < count; slot = slot + 1u) {
        let index = kind_order[start + slot];
        let weight = light_choice_weight(
            index,
            point,
            normal,
            view,
            diffuse_albedo,
            specular_energy,
            roughness,
        );
        if weight <= 0.0 {
            continue;
        }
        accumulated = accumulated + weight;
        chosen = index;
        chosen_weight = weight;
        if accumulated >= threshold {
            return Choice(index, total / weight);
        }
    }
    if chosen == NO_LIGHT {
        return Choice(NO_LIGHT, 0.0);
    }
    return Choice(chosen, total / chosen_weight);
}

/// A surface's alpha at a point.
///
/// An opaque material is one and reads no image, so its arithmetic is exactly
/// the opaque bake's. A mask is one where the factor times the image alpha
/// reaches the cutoff and zero below it. A blend keeps that product, so a
/// partly transparent surface carries a proportional share of its diffuse
/// response and the complement passes through.
fn material_alpha(material: Material, uv: vec2f) -> f32 {
    let mode = u32(material.alpha.x);
    if mode == 0u {
        return 1.0;
    }
    var alpha = material.alpha.z;
    if material.texture.x != NO_TEXTURE {
        let coordinate = texture_uv(uv, material.base_transform, material.base_scale);
        alpha = alpha
            * sample_base_encoded(
                material.buckets.x,
                coordinate,
                material.texture.z,
                material.base_rect,
                i32(material.texture.x),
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
/// the page seed, page texel index and stream slot, so neighbouring texels and
/// light-kind streams get independent patterns and a global sample index is
/// pure across batches and paths.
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

/// Direct light from every light that the bake owns.
///
/// Each such light is sampled on its emitter; a light without an extent needs
/// one sample. The primary surface is averaged over the accepted footprint
/// samples, and the per-light means add, so the estimate covers the whole set.
/// A rejected primary sample does not advance the emitter random state.
fn direct_lighting(texel: Texel, triangle: Triangle, state: ptr<function, u32>) -> vec3f {
    let direct_count = uniforms.direct_count;
    if direct_count == 0u {
        return vec3f(0.0);
    }
    let per_light = max(1u, uniforms.total_samples / direct_count);

    var total = vec3f(0.0);
    for (var slot = 0u; slot < direct_count; slot = slot + 1u) {
        let index = direct_lights[slot];
        let light = lights[index];
        var accumulated = vec3f(0.0);
        var accepted = 0u;
        for (var attempt = 0u; attempt < per_light; attempt = attempt + 1u) {
            let weights = primary_weights(texel, triangle, attempt, 0u);
            if weights.x < -1e-6 || weights.y < -1e-6 || weights.z < -1e-6 {
                continue;
            }
            let primary = surface_from_weights(triangle, normalized_weights(weights));
            let emitter = sample_emitter(index, random(state), random(state));
            var value = light_contribution(primary.point, primary.normal, index, emitter);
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
                    emitter,
                );
            }
            accumulated = accumulated + value;
            accepted = accepted + 1u;
        }
        if accepted > 0u {
            total = total + accumulated / f32(accepted);
        }
    }
    return total;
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
/// The camera samples take turns over the light kinds, so every kind is sampled
/// at least once. At each hit, one light of the kind is chosen by its expected
/// contribution there and weighted by the reciprocal of that density, which
/// keeps the mean exact before the clamp. Each hit adds one light sample and
/// clamps it as Cycles clamps indirect light. Every kind advances through the
/// full-footprint sequence, so the estimate covers the whole texel square. A
/// primary footprint sample outside the triangle is rejected before any path
/// draws, so the accepted paths are averaged over the covered part of the
/// texel.
fn indirect_lighting(texel: Texel, triangle: Triangle, array_index: u32, seed: u32) -> vec3f {
    // The kinds that hold any light that can emit. The per-hit choice reads the
    // weights again at the hit; this list only decides which kinds take turns.
    var kind_present = array<f32, 4>(0.0, 0.0, 0.0, 0.0);
    for (var index = 0u; index < uniforms.light_count; index = index + 1u) {
        let light = lights[index];
        let kind = u32(light.params.x);
        kind_present[kind] = kind_present[kind] + light.params3.x;
    }
    var used = array<u32, 4>(0u, 0u, 0u, 0u);
    var used_count = 0u;
    for (var kind = 0u; kind < 4u; kind = kind + 1u) {
        if kind_present[kind] > 0.0 {
            used[used_count] = kind;
            used_count = used_count + 1u;
        }
    }
    if used_count == 0u {
        return vec3f(0.0);
    }

    var sums = array<vec3f, 4>(vec3f(0.0), vec3f(0.0), vec3f(0.0), vec3f(0.0));
    var counts = array<u32, 4>(0u, 0u, 0u, 0u);

    for (var offset = 0u; offset < uniforms.samples; offset = offset + 1u) {
        // The global sample index keeps the light-kind turns and the random
        // stream continuous across a batch boundary. The footprint index counts
        // complete turns through the kind slots, so each kind covers the whole
        // footprint square with its own stream shift.
        let path = uniforms.sample_start + offset;
        let slot = path % used_count;
        let weights = primary_weights(texel, triangle, path / used_count, slot);
        if weights.x < -1e-6 || weights.y < -1e-6 || weights.z < -1e-6 {
            continue;
        }
        let kind = used[slot];
        var path_state = sample_state(seed, path);
        let primary = surface_from_weights(triangle, normalized_weights(weights));

        var origin = primary.point;
        let shading_normal = primary.normal;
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
        for (var bounce = 0u; bounce < uniforms.bounces; bounce = bounce + 1u) {
            var ray_origin = path_ray_origin(
                origin,
                direction,
                ray_geometric,
                triangles[source_triangle],
            );
            var transparent_hits = 0u;
            loop {
                let hit = trace_path(ray_origin, direction, 1e30, GATHER_CULL, source_triangle);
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

                // The branch is the estimator: an opaque surface always takes
                // the surface branch, a clear one always passes, and a partial
                // one is chosen with its own probability. No inverse weight is
                // applied, so the mean is alpha times the surface contribution
                // plus (1 - alpha) times the pass-through contribution.
                let alpha = material_alpha(material, material_uv);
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
                    source_triangle = hit.triangle;
                    ray_geometric = face_normal;
                    ray_origin = hit_point + direction * 1e-4;
                    continue;
                }

                let hit_surface = material_surface(material, material_uv);
                let dielectric = 1.0 - hit_surface.metallic;
                let view = -direction;
                let spec_normal =
                    ensure_valid_specular_reflection(face_normal, view, hit_normal);
                let view_cosine_spec = clamp(dot(spec_normal, view), 0.0, 1.0);
                // Without specular transport there is no specular share to
                // subtract, so the diffuse lobe keeps its full albedo and the
                // lobe takes no direct light and no continuation. The branch
                // also keeps the table out of the diffuse-only trace.
                var weight = 1.0;
                var specular_energy = vec3f(0.0);
                if uniforms.specular_transport != 0u {
                    let specular = (1.0
                        - specular_energy_weight(hit_surface.roughness, view_cosine_spec))
                        * material.alpha.w;
                    weight = 1.0 - specular;
                    // The specular energy a full dielectric or metal part
                    // carries: the lobe's reflectance at the view for the
                    // dielectric, the base colour for the metal. It splits the
                    // continuation between the lobes.
                    specular_energy = mix(
                        vec3f(specular),
                        hit_surface.base,
                        hit_surface.metallic,
                    );
                }
                let diffuse_albedo = hit_surface.base * (dielectric * weight);
                let path_throughput = throughput;
                let diffuse_luma = dot(diffuse_albedo, LIGHT_LUMA);
                let specular_luma = dot(specular_energy, LIGHT_LUMA);
                let energy = diffuse_luma + specular_luma;
                var specular_pick = 0.0;
                if energy > 0.0 {
                    specular_pick = clamp(specular_luma / energy, 0.0, 1.0);
                }
                let choice = choose_light_at_hit(
                    kind,
                    hit_point,
                    hit_normal,
                    view,
                    diffuse_albedo,
                    specular_energy,
                    hit_surface.roughness,
                    random(&path_state),
                );
                if choice.index != NO_LIGHT {
                    let emitter = sample_emitter(choice.index, random(&path_state), random(&path_state));
                    let diffuse_contribution =
                        light_contribution(hit_point, hit_normal, choice.index, emitter)
                        * choice.inverse;
                    let spec_contribution =
                        light_contribution(hit_point, spec_normal, choice.index, emitter)
                        * choice.inverse;
                    var value = path_throughput * (diffuse_albedo * diffuse_contribution);
                    var specular_lobe_value = vec3f(0.0);
                    if any(spec_contribution > vec3f(0.0)) && uniforms.specular_transport != 0u {
                        // The specular reflection of this light travels back
                        // toward the previous vertex, opposite the traced ray.
                        let incoming = light_toward(choice.index, hit_point, emitter);
                        let specular = specular_lobe(
                            material,
                            hit_surface,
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
                    let value_before_shadow = value;
                    if lights[choice.index].params2.x > 0.5 && any(value > vec3f(0.0)) {
                        value = value * shadow_transmission(
                            hit_point,
                            triangle,
                            vec3f(h0, h1, h2),
                            hit_normal,
                            face_normal,
                            hit.triangle,
                            choice.index,
                            emitter,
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
                                debug_records[base + 3u] = f32(kind);
                                debug_records[base + 4u] = f32(choice.index);
                                debug_records[base + 5u] = choice.inverse;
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
                        let batch_slot = array_index * 4u + kind;
                        batch_sums[batch_slot] = batch_sums[batch_slot] + vec4f(sampled, 0.0);
                    } else {
                        sums[kind] = sums[kind] + sampled;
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
                                    material,
                                    hit_surface,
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
                        }
                    } else {
                        ended = true;
                    }
                }

                origin = hit_point;
                source_triangle = hit.triangle;
                ray_geometric = face_normal;
                break;
            }
            if ended {
                break;
            }
        }
        if uniforms.batched != 0u {
            let batch_slot = array_index * 4u + kind;
            batch_counts[batch_slot] = batch_counts[batch_slot] + 1u;
        } else {
            counts[kind] = counts[kind] + 1u;
        }
    }

    if uniforms.batched != 0u {
        return vec3f(0.0);
    }
    var total = vec3f(0.0);
    for (var slot = 0u; slot < used_count; slot = slot + 1u) {
        let kind = used[slot];
        if counts[kind] > 0u {
            total = total + sums[kind] / f32(counts[kind]);
        }
    }
    return total;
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
    let alpha = material_alpha(material, material_uv);
    // The DIFFUSE pass stores the primary surface's diffuse presence. A full
    // metal has no diffuse closure, so its texel is exactly zero; a partial
    // metal keeps the incident field, because the consumer applies its own
    // diffuse colour and the metalness down-weight live.
    let primary = material_surface(material, material_uv);
    let presence = select(1.0, 0.0, primary.metallic >= 1.0);

    let seed = uniforms.seed ^ (texel.page * 747796405u) + 1u;
    // The direct light is the page's, not the batch's: it is computed once,
    // with the total sample count, and only the first batch stores it.
    var direct = vec3f(0.0);
    if uniforms.batched == 0u || uniforms.sample_start == 0u {
        var state = seed;
        direct = direct_lighting(texel, triangle, &state);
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
        let sample = material_surface(material, uv);
        let alpha = material_alpha(material, uv);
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
