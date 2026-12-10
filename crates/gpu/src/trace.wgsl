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
    // x roughness, yzw emissive factor (not traced).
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
    // factor alpha.
    alpha: vec4f,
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
    reserved1: u32,
    reserved2: u32,
    clamp: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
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
@group(0) @binding(16) var base_texture: texture_2d_array<f32>;
@group(0) @binding(17) var material_sampler: sampler;
@group(0) @binding(18) var metallic_texture: texture_2d_array<f32>;
@group(0) @binding(19) var metallic_sampler: sampler;
// One bit for each page texel, set where a packed chart covers the texel.
@group(0) @binding(20) var<storage, read> chart_mask: array<u32>;
// Two counters for each target, in target order: the checked secondary hits,
// then the checked hits that landed outside the chart mask. The host reads and
// clears the pairs between dispatches, so a pair never holds more than one
// dispatch's hits.
@group(0) @binding(21) var<storage, read_write> footprint_counts: array<atomic<u32>>;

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
/// hits are crossed, and the 17th transparent hit blocks the light.
fn shadow_transmission(point: vec3f, normal: vec3f, index: u32, emitter: vec3f) -> f32 {
    let light = lights[index];
    var origin = point + normal * 1e-4;
    // The first segment keeps the direction and the maximum distance that the
    // opaque march used, so an opaque scene traces exactly the same ray.
    var direction: vec3f;
    var t_max: f32;
    if u32(light.params.x) == 2u {
        direction = light.direction.xyz;
        t_max = 1e30;
    } else {
        let delta = emitter - point;
        let distance = length(delta);
        direction = delta / distance;
        t_max = distance - 1e-4;
    }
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
        if u32(light.params.x) != 2u {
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

/// A surface's diffuse albedo: its textured base colour times the diffuse share.
///
/// The metallic-roughness image packs metallic in blue. Principled's diffuse
/// lobe is weighted by one minus the metalness, so a full metal reflects no
/// diffuse light and a dielectric keeps the whole albedo.
fn material_albedo(material: Material, uv: vec2f) -> vec3f {
    // The base colour image's alpha is read by `material_alpha`, not here.
    var base = material.base.rgb;
    var metallic = material.base.a;
    if material.texture.x != NO_TEXTURE {
        let coordinate = texture_coordinate(
            uv,
            material.texture.z,
            material.base_transform,
            material.base_scale,
            material.base_rect,
        );
        base = base * textureSampleLevel(
            base_texture,
            material_sampler,
            coordinate,
            i32(material.texture.x),
            0.0,
        ).rgb;
    }
    if material.texture.y != NO_TEXTURE {
        let coordinate = texture_coordinate(
            uv,
            material.texture.w,
            material.metallic_transform,
            material.metallic_scale,
            material.metallic_rect,
        );
        metallic = metallic * textureSampleLevel(
            metallic_texture,
            metallic_sampler,
            coordinate,
            i32(material.texture.y),
            0.0,
        ).b;
    }
    return base * (1.0 - clamp(metallic, 0.0, 1.0));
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
        alpha = alpha * textureSampleLevel(
            base_texture,
            material_sampler,
            coordinate,
            i32(material.texture.x),
            0.0,
        ).a;
    }
    if mode == 1u {
        return select(0.0, 1.0, alpha >= material.alpha.y);
    }
    return clamp(alpha, 0.0, 1.0);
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
    // The negated test also sends a non-finite coordinate outside, where the
    // page cannot be read. A coordinate on the page's edge, within rounding,
    // reads the edge texel: the lookup below clamps into the page. Anything
    // further outside is outside.
    let inside = uv.x >= -PAGE_EPSILON
        && uv.x <= 1.0 + PAGE_EPSILON
        && uv.y >= -PAGE_EPSILON
        && uv.y <= 1.0 + PAGE_EPSILON;
    if !inside {
        atomicAdd(&footprint_counts[target_index * 2u + 1u], 1u);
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
    if (word & (1u << (index & 31u))) == 0u {
        atomicAdd(&footprint_counts[target_index * 2u + 1u], 1u);
    }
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

                throughput = throughput * material_albedo(material, material_uv);
                let choice = choose_light_at_hit(kind, hit_point, random(state));
                if choice.index != NO_LIGHT {
                    let emitter = sample_emitter(choice.index, random(state), random(state));
                    var value =
                        throughput
                        * light_contribution(hit_point, hit_normal, choice.index, emitter)
                        * choice.inverse;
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

/// Shade one valid texel and store its radiance.
fn shade(index: u32) {
    let texel = texels[index];
    let triangle = triangles[texel.triangle];

    // Shade the texel's centre, as a bake does. The rasteriser stores the
    // sub-sample that proved coverage; that point serves the chart's edge
    // texels, whose centre falls outside the triangle.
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

    let material = materials[triangle.info.x];
    let material_uv =
        triangle.uv0.zw * weights.x + triangle.uv1.zw * weights.y + triangle.uv2.zw * weights.z;
    let alpha = material_alpha(material, material_uv);

    var state = uniforms.seed ^ (texel.page * 747796405u) + 1u;
    let direct = direct_lighting(point, normal, &state);
    var indirect = vec3f(0.0);
    if uniforms.bounces > 0u {
        indirect = indirect_lighting(point, normal, &state);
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

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let index = uniforms.page_start + id.x;
    if index >= uniforms.page_end {
        return;
    }
    shade(index);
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
