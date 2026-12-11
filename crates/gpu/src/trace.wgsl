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
    // the role's per-side texture arrays.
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
    cull_mask: u32,
    direct_count: u32,
    direction_count: u32,
    footprint_distance: u32,
    clamp: f32,
    direction_offset: f32,
    // The squared radius of the loader's padding ring, in bake-page texels.
    band_squared: f32,
    pad2: f32,
};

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

// INSERT: trace_ray

fn trace(origin: vec3f, direction: vec3f, t_max: f32, mask: u32) -> Hit {
    atomicAdd(&rays, 1u);
    return trace_ray(origin, direction, t_max, mask);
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

/// The share of a light that reaches a point through transparent surfaces.
///
/// The ray marches through transparent hits, multiplying the transmission by
/// one minus each hit's alpha, and stops at the first opaque hit. This is the
/// shadow rule, not the indirect cap: up to `TRANSPARENT_HIT_LIMIT` transparent
/// hits are crossed, and the 17th transparent hit blocks the light. `reaim`
/// turns the ray back toward the emitter after each transparent hit, as a point
/// or spot light needs; a sun keeps its direction.
fn march_transmission(
    origin_in: vec3f,
    direction_in: vec3f,
    t_max_in: f32,
    emitter: vec3f,
    reaim: bool,
) -> f32 {
    var origin = origin_in;
    var direction = direction_in;
    var t_max = t_max_in;
    var transmission = 1.0;
    var transparent_hits = 0u;
    loop {
        let hit = trace(origin, direction, t_max, SHADOW_CULL);
        if hit.hit == 0u {
            return transmission;
        }
        let triangle = triangles[hit.triangle];
        let h1 = hit.bary.x;
        let h2 = hit.bary.y;
        let h0 = 1.0 - h1 - h2;
        let hit_point = triangle.p0.xyz * h0 + triangle.p1.xyz * h1 + triangle.p2.xyz * h2;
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
fn shadow_transmission(point: vec3f, normal: vec3f, index: u32, emitter: vec3f) -> f32 {
    let light = lights[index];
    let origin = point + normal * 1e-4;
    if u32(light.params.x) == 2u {
        return march_transmission(origin, light.direction.xyz, 1e30, emitter, false);
    }
    let delta = emitter - point;
    let distance = length(delta);
    return march_transmission(origin, delta / distance, distance - 1e-4, emitter, true);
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
    return march_transmission(origin, unit, t_max, emitter, !sun);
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

/// Choose a light of a kind where the light is evaluated.
///
/// The choice and the reciprocal density are read at the hit point, so a light
/// that reaches the hit is sampled in proportion to what it gives there. An
/// inflated inverse from a distant reference point would let the clamp remove
/// a light that the scene does see.
fn choose_light_at_hit(kind: u32, point: vec3f, u: f32) -> Choice {
    let start = kind_info[2u * kind];
    let count = kind_info[2u * kind + 1u];
    var total = 0.0;
    for (var slot = 0u; slot < count; slot = slot + 1u) {
        total = total + selection_weight_at(point, kind_order[start + slot]);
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
        let weight = selection_weight_at(point, index);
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

/// Apply a texture transform and its wrap modes, then map the image's unit
/// square into its rectangle in the layer.
fn texture_coordinate(
    uv: vec2f,
    packed_wrap: u32,
    transform: vec4f,
    scale: vec4f,
    rect: vec4f,
) -> vec2f {
    let scaled = vec2f(uv.x * scale.x, uv.y * scale.y);
    let shifted = vec2f(
        transform.z * scaled.x - transform.w * scaled.y + transform.x,
        transform.w * scaled.x + transform.z * scaled.y + transform.y,
    );
    let wrapped = vec2f(
        wrap_coordinate(shifted.x, packed_wrap & 0xFFu),
        wrap_coordinate(shifted.y, (packed_wrap >> 8u) & 0xFFu),
    );
    return rect.xy + wrapped * rect.zw;
}

/// Sample the base colour array of one side bucket.
fn sample_base(bucket: u32, coordinate: vec2f, layer: i32) -> vec4f {
    if bucket == 0u { return textureSampleLevel(base_bucket_0, material_sampler, coordinate, layer, 0.0); }
    if bucket == 1u { return textureSampleLevel(base_bucket_1, material_sampler, coordinate, layer, 0.0); }
    if bucket == 2u { return textureSampleLevel(base_bucket_2, material_sampler, coordinate, layer, 0.0); }
    if bucket == 3u { return textureSampleLevel(base_bucket_3, material_sampler, coordinate, layer, 0.0); }
    if bucket == 4u { return textureSampleLevel(base_bucket_4, material_sampler, coordinate, layer, 0.0); }
    if bucket == 5u { return textureSampleLevel(base_bucket_5, material_sampler, coordinate, layer, 0.0); }
    if bucket == 6u { return textureSampleLevel(base_bucket_6, material_sampler, coordinate, layer, 0.0); }
    if bucket == 7u { return textureSampleLevel(base_bucket_7, material_sampler, coordinate, layer, 0.0); }
    return vec4f(1.0);
}

/// Sample the metallic-roughness array of one side bucket.
fn sample_metallic(bucket: u32, coordinate: vec2f, layer: i32) -> vec4f {
    if bucket == 0u { return textureSampleLevel(metallic_bucket_0, material_sampler, coordinate, layer, 0.0); }
    if bucket == 1u { return textureSampleLevel(metallic_bucket_1, material_sampler, coordinate, layer, 0.0); }
    if bucket == 2u { return textureSampleLevel(metallic_bucket_2, material_sampler, coordinate, layer, 0.0); }
    if bucket == 3u { return textureSampleLevel(metallic_bucket_3, material_sampler, coordinate, layer, 0.0); }
    if bucket == 4u { return textureSampleLevel(metallic_bucket_4, material_sampler, coordinate, layer, 0.0); }
    if bucket == 5u { return textureSampleLevel(metallic_bucket_5, material_sampler, coordinate, layer, 0.0); }
    if bucket == 6u { return textureSampleLevel(metallic_bucket_6, material_sampler, coordinate, layer, 0.0); }
    if bucket == 7u { return textureSampleLevel(metallic_bucket_7, material_sampler, coordinate, layer, 0.0); }
    return vec4f(1.0);
}

/// The Principled diffuse energy share at one roughness, at the neutral glTF
/// specular factor 1.0 (Blender Specular IOR Level 0.5) and IOR 1.5.
///
/// The game measured the values on uniform CPU panels: base colour one,
/// metallic zero, those specular settings, no coat, sheen or transmission, at
/// 0.05 roughness steps. The share is linear between the measured points; the
/// material's specular factor scales the complement of this curve.
fn specular_energy_weight(roughness: f32) -> f32 {
    let points = array<f32, 21>(
        0.9600000, 0.9600003, 0.9600027, 0.9600134, 0.9600432,
        0.9601122, 0.9602507, 0.9605002, 0.9609341, 0.9615996,
        0.9626147, 0.9639828, 0.9657907, 0.9679644, 0.9704728,
        0.9731914, 0.9760090, 0.9788009, 0.9814802, 0.9839528,
        0.9862112,
    );
    let scaled = clamp(roughness, 0.0, 1.0) * 20.0;
    let index = min(u32(floor(scaled)), 20u);
    if index >= 20u {
        return points[20];
    }
    let fraction = scaled - f32(index);
    return points[index] + (points[index + 1u] - points[index]) * fraction;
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
        let coordinate = texture_coordinate(
            uv,
            material.texture.z,
            material.base_transform,
            material.base_scale,
            material.base_rect,
        );
        base = base
            * sample_base(material.buckets.x, coordinate, i32(material.texture.x)).rgb;
    }
    if material.texture.y != NO_TEXTURE {
        let coordinate = texture_coordinate(
            uv,
            material.texture.w,
            material.metallic_transform,
            material.metallic_scale,
            material.metallic_rect,
        );
        let sample = sample_metallic(material.buckets.y, coordinate, i32(material.texture.y));
        metallic = metallic * sample.b;
        roughness = roughness * sample.g;
    }
    return MaterialSample(base, clamp(metallic, 0.0, 1.0), roughness);
}

/// The diffuse share of the dielectric lobe at one roughness.
///
/// The measured table is the neutral specular factor; the material's factor
/// scales the complement, so the diffuse keeps the remainder.
fn diffuse_weight(material: Material, roughness: f32) -> f32 {
    let share = clamp(
        (1.0 - specular_energy_weight(roughness)) * material.alpha.w,
        0.0,
        1.0,
    );
    return 1.0 - share;
}

/// The Smith masking term for one direction.
fn smith_g1(cosine: f32, alpha_sq: f32) -> f32 {
    return 2.0 * cosine
        / (cosine + sqrt(alpha_sq + (1.0 - alpha_sq) * cosine * cosine));
}

/// A GGX microfacet specular BRDF for light toward `incoming` and view toward
/// `outgoing`, both pointing away from the surface.
///
/// The dielectric F0 comes from the specular factor and the IOR; a metal uses
/// its base colour as F0. This is the directional reflection of the light at an
/// indirect hit; it replaces the earlier isotropic energy share, which could
/// not tell where the specular energy went.
fn specular_brdf(
    material: Material,
    surface: MaterialSample,
    normal: vec3f,
    incoming: vec3f,
    outgoing: vec3f,
) -> vec3f {
    let n_dot_i = dot(normal, incoming);
    let n_dot_o = dot(normal, outgoing);
    if n_dot_i <= 0.0 || n_dot_o <= 0.0 {
        return vec3f(0.0);
    }
    let half_sum = incoming + outgoing;
    if dot(half_sum, half_sum) < 1e-12 {
        return vec3f(0.0);
    }
    let half = normalize(half_sum);
    let n_dot_h = max(dot(normal, half), 0.0);
    if n_dot_h <= 0.0 {
        return vec3f(0.0);
    }

    let roughness = clamp(surface.roughness, 1e-3, 1.0);
    let alpha = roughness * roughness;
    let alpha_sq = alpha * alpha;
    // Algebraically equal to n_h^2 (alpha^2 - 1) + 1, but that form subtracts
    // one from a tiny alpha^2 and rounds it away at the half-vector peak,
    // leaving zero and dividing by zero. This form keeps the alpha^2 term.
    let n_dot_h_sq = n_dot_h * n_dot_h;
    let denominator = n_dot_h_sq * alpha_sq + (1.0 - n_dot_h_sq);
    let distribution = alpha_sq / (PI * denominator * denominator);
    let geometry = smith_g1(n_dot_i, alpha_sq) * smith_g1(n_dot_o, alpha_sq);

    // The spare alpha word is the specular factor times the IOR F0 ratio to
    // IOR 1.5, so 0.04 times it is the dielectric F0.
    let dielectric_f0 = vec3f(clamp(0.04 * material.alpha.w, 0.0, 1.0));
    let f0 = mix(dielectric_f0, surface.base, surface.metallic);
    // The half-vector and view dot can round just above one when the light
    // sits on the mirror direction; the Schlick polynomial then takes a
    // negative base and pow returns NaN. Clamp the cosine to its interval.
    let fresnel_cosine = clamp(dot(half, outgoing), 0.0, 1.0);
    let fresnel = f0 + (vec3f(1.0) - f0) * pow(1.0 - fresnel_cosine, 5.0);
    // A pair of nearly perpendicular directions can underflow the cosine
    // product to zero. The floor bounds the division; the geometry term
    // already carries the same cosines, so the grazing ratio stays finite.
    let cosines = 4.0 * max(n_dot_i, 1e-4) * max(n_dot_o, 1e-4);
    return distribution * geometry * fresnel / cosines;
}

/// The unit direction from a surface point toward a light or its sample.
fn light_toward(index: u32, point: vec3f, emitter: vec3f) -> vec3f {
    let light = lights[index];
    if u32(light.params.x) == 2u {
        return light.direction.xyz;
    }
    return normalize(emitter - point);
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
        let coordinate = texture_coordinate(
            uv,
            material.texture.z,
            material.base_transform,
            material.base_scale,
            material.base_rect,
        );
        alpha = alpha
            * sample_base(material.buckets.x, coordinate, i32(material.texture.x)).a;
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

/// Direct light from every light that the bake owns.
///
/// Each such light is sampled on its emitter; a light without an extent needs
/// one sample. The per-light means add, so the estimate covers the whole set.
fn direct_lighting(point: vec3f, normal: vec3f, state: ptr<function, u32>) -> vec3f {
    let direct_count = uniforms.direct_count;
    if direct_count == 0u {
        return vec3f(0.0);
    }
    let per_light = max(1u, uniforms.samples / direct_count);

    var total = vec3f(0.0);
    for (var slot = 0u; slot < direct_count; slot = slot + 1u) {
        let index = direct_lights[slot];
        let light = lights[index];
        var accumulated = vec3f(0.0);
        for (var attempt = 0u; attempt < per_light; attempt = attempt + 1u) {
            let emitter = sample_emitter(index, random(state), random(state));
            var value = light_contribution(point, normal, index, emitter);
            if light.params2.x > 0.5 && any(value > vec3f(0.0)) {
                value = value * shadow_transmission(point, normal, index, emitter);
            }
            accumulated = accumulated + value;
        }
        total = total + accumulated / f32(per_light);
    }
    return total;
}

/// Indirect light from diffuse paths.
///
/// The camera samples take turns over the light kinds, so every kind is sampled
/// at least once. At each hit, one light of the kind is chosen by its expected
/// contribution there and weighted by the reciprocal of that density, which
/// keeps the mean exact before the clamp. Each hit adds one light sample and
/// clamps it as Cycles clamps indirect light.
fn indirect_lighting(point: vec3f, normal: vec3f, state: ptr<function, u32>) -> vec3f {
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

    for (var path = 0u; path < uniforms.samples; path = path + 1u) {
        let kind = used[path % used_count];

        var origin = point;
        var shading_normal = normal;
        var throughput = vec3f(1.0);
        var ended = false;
        for (var bounce = 0u; bounce < uniforms.bounces; bounce = bounce + 1u) {
            let direction = cosine_hemisphere(shading_normal, random(state), random(state));
            var ray_origin = origin + shading_normal * 1e-4;
            var transparent_hits = 0u;
            loop {
                let hit = trace(ray_origin, direction, 1e30, GATHER_CULL);
                if hit.hit == 0u {
                    ended = true;
                    break;
                }

                let triangle = triangles[hit.triangle];
                let h1 = hit.bary.x;
                let h2 = hit.bary.y;
                let h0 = 1.0 - h1 - h2;
                let hit_point = triangle.p0.xyz * h0 + triangle.p1.xyz * h1 + triangle.p2.xyz * h2;
                var hit_normal = normalize(
                    triangle.n0.xyz * h0 + triangle.n1.xyz * h1 + triangle.n2.xyz * h2,
                );
                if dot(hit_normal, direction) > 0.0 {
                    hit_normal = -hit_normal;
                }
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
                    surface = random(state) < alpha;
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
                    ray_origin = hit_point + direction * 1e-4;
                    continue;
                }

                let hit_surface = material_surface(material, material_uv);
                let dielectric = 1.0 - hit_surface.metallic;
                let weight = diffuse_weight(material, hit_surface.roughness);
                let path_throughput = throughput;
                throughput = throughput * hit_surface.base * (dielectric * weight);

                let choice = choose_light_at_hit(kind, hit_point, random(state));
                if choice.index != NO_LIGHT {
                    let emitter = sample_emitter(choice.index, random(state), random(state));
                    let contribution =
                        light_contribution(hit_point, hit_normal, choice.index, emitter)
                        * choice.inverse;
                    var value = throughput * contribution;
                    if any(contribution > vec3f(0.0)) {
                        // The specular reflection of this light travels back
                        // toward the previous vertex, opposite the traced ray.
                        let incoming = light_toward(choice.index, hit_point, emitter);
                        let specular = specular_brdf(
                            material,
                            hit_surface,
                            hit_normal,
                            incoming,
                            -direction,
                        );
                        // `contribution` is the incident E/pi, so the BRDF's
                        // radiance term is pi times it.
                        value = value + path_throughput * (contribution * specular) * PI;
                    }
                    if lights[choice.index].params2.x > 0.5 && any(value > vec3f(0.0)) {
                        value = value * shadow_transmission(
                            hit_point,
                            hit_normal,
                            choice.index,
                            emitter,
                        );
                    }
                    sums[kind] = sums[kind] + clamp_contribution(value);
                }

                origin = hit_point;
                shading_normal = hit_normal;
                break;
            }
            if ended {
                break;
            }
        }
        counts[kind] = counts[kind] + 1u;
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

/// The surface point and normal of one valid texel.
///
/// The texel's centre is shaded, as a bake does. The rasteriser stores the
/// sub-sample that proved coverage; that point serves the chart's edge texels,
/// whose centre falls outside the triangle.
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
        weights = clamp(weights, vec3f(0.0), vec3f(1.0));
        weights = weights / (weights.x + weights.y + weights.z);
    }

    let point = triangle.p0.xyz * weights.x + triangle.p1.xyz * weights.y + triangle.p2.xyz * weights.z;
    let normal = normalize(
        triangle.n0.xyz * weights.x + triangle.n1.xyz * weights.y + triangle.n2.xyz * weights.z,
    );
    return Surface(point, normal, weights);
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

    var state = uniforms.seed ^ (texel.page * 747796405u) + 1u;
    let direct = direct_lighting(surface.point, surface.normal, &state);
    var indirect = vec3f(0.0);
    if uniforms.bounces > 0u {
        indirect = indirect_lighting(surface.point, surface.normal, &state);
    }

    // Principled's alpha mixes the surface with a transparent BSDF, so the
    // DIFFUSE pass stores alpha times the opaque result; an opaque surface
    // multiplies by exactly one. Near-zero alpha texels are stored raw; a
    // consumer's post-process may zero-fill them, so a downstream comparison
    // applies that post-process first. A zero alpha stores zero but still
    // traces the light; an early return there is a possible later optimisation,
    // not a correctness change.
    out[texel.page] = vec4f((direct + indirect) * alpha, 1.0);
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
        probe_hits[id.x] = ProbeHit(0xFFFFFFFFu, 0u, vec2f(0.0));
    } else {
        probe_hits[id.x] = ProbeHit(hit.triangle, hit.front_face, hit.bary);
    }
}
