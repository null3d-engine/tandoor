enable wgpu_ray_query;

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
    base: vec4f,
    params: vec4f,
};

struct Light {
    position: vec4f,
    color: vec4f,
    direction: vec4f,
    params: vec4f,
    params2: vec4f,
};

struct Uniforms {
    width: u32,
    height: u32,
    samples: u32,
    seed: u32,
    page_start: u32,
    page_end: u32,
    light_count: u32,
    spill_index: u32,
    clamp: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
};

@group(0) @binding(0) var<storage, read> texels: array<Texel>;
@group(0) @binding(1) var<storage, read> triangles: array<Triangle>;
@group(0) @binding(2) var<storage, read> materials: array<Material>;
@group(0) @binding(3) var<storage, read> lights: array<Light>;
@group(0) @binding(4) var<storage, read> cdf: array<f32>;
@group(0) @binding(5) var<storage, read> triangle_starts: array<u32>;
@group(0) @binding(6) var accel: acceleration_structure;
@group(0) @binding(7) var<storage, read_write> out: array<vec4f>;
@group(0) @binding(8) var<uniform> uniforms: Uniforms;
@group(0) @binding(9) var<storage, read_write> rays: atomic<u32>;

const PI: f32 = 3.141592653589793;
const SHADOW_CULL: u32 = 0xFEu;
const GATHER_CULL: u32 = 0xFFu;

struct Hit {
    kind: u32,
    instance: u32,
    primitive: u32,
    bary: vec2f,
};

fn trace(origin: vec3f, direction: vec3f, t_max: f32, mask: u32) -> Hit {
    atomicAdd(&rays, 1u);
    var query: ray_query;
    rayQueryInitialize(&query, accel, RayDesc(0u, mask, 1e-4, t_max, origin, direction));
    while rayQueryProceed(&query) {}
    let hit = rayQueryGetCommittedIntersection(&query);
    if hit.kind == RAY_QUERY_INTERSECTION_NONE {
        return Hit(0u, 0u, 0u, vec2f(0.0));
    }
    return Hit(1u, hit.instance_index, hit.primitive_index, hit.barycentrics);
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

fn sample_light(state: ptr<function, u32>) -> u32 {
    let total = cdf[uniforms.light_count - 1u];
    let value = random(state) * total;
    for (var index = 0u; index < uniforms.light_count; index = index + 1u) {
        if cdf[index] >= value {
            return index;
        }
    }
    return uniforms.light_count - 1u;
}

fn light_radiance(point: vec3f, normal: vec3f, index: u32) -> vec3f {
    let light = lights[index];
    let kind = u32(light.params.x);
    let watts = light.params.w;
    if watts <= 0.0 {
        return vec3f(0.0);
    }

    var to_light: vec3f;
    var distance: f32;
    if kind == 2u {
        to_light = -normalize(light.direction.xyz);
        distance = 1e30;
    } else {
        let delta = light.position.xyz - point;
        distance = length(delta);
        if distance < 1e-5 {
            return vec3f(0.0);
        }
        to_light = delta / distance;
    }

    let cosine = max(dot(normal, to_light), 0.0);
    if cosine <= 0.0 {
        return vec3f(0.0);
    }

    var spot = 1.0;
    if kind == 1u {
        let axis = normalize(light.direction.xyz);
        let cone_cosine = dot(-to_light, axis);
        let half_cosine = light.params.y;
        let blend_width = max((1.0 - half_cosine) * light.params.z, 1e-6);
        let t = clamp((cone_cosine - half_cosine) / blend_width, 0.0, 1.0);
        spot = t * t * (3.0 - 2.0 * t);
        if spot <= 0.0 {
            return vec3f(0.0);
        }
    }

    if light.params2.x > 0.5 {
        let hit = trace(point + normal * 1e-4, to_light, distance - 1e-4, SHADOW_CULL);
        if hit.kind != 0u {
            return vec3f(0.0);
        }
    }

    if kind == 2u {
        return light.color.rgb * (watts / PI) * cosine * spot;
    }
    return light.color.rgb * (watts / (4.0 * PI * PI * distance * distance)) * cosine * spot;
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let index = uniforms.page_start + id.x;
    if index >= uniforms.page_end {
        return;
    }

    let texel = texels[index];
    let triangle = triangles[texel.triangle];
    let l1 = f32(texel.bary & 0xFFFFu) / 65535.0;
    let l2 = f32(texel.bary >> 16u) / 65535.0;
    let l0 = 1.0 - l1 - l2;
    let point = triangle.p0.xyz * l0 + triangle.p1.xyz * l1 + triangle.p2.xyz * l2;
    let normal = normalize(triangle.n0.xyz * l0 + triangle.n1.xyz * l1 + triangle.n2.xyz * l2);

    var state = uniforms.seed ^ (texel.page * 747796405u) + 1u;
    var indirect = vec3f(0.0);
    for (var sample = 0u; sample < uniforms.samples; sample = sample + 1u) {
        let direction = cosine_hemisphere(normal, random(&state), random(&state));
        let hit = trace(point + normal * 1e-4, direction, 1e30, GATHER_CULL);
        if hit.kind != 0u {
            let hit_triangle = triangles[triangle_starts[hit.instance] + hit.primitive];
            let h1 = hit.bary.x;
            let h2 = hit.bary.y;
            let h0 = 1.0 - h1 - h2;
            let hit_point = hit_triangle.p0.xyz * h0 + hit_triangle.p1.xyz * h1 + hit_triangle.p2.xyz * h2;
            let hit_normal = normalize(
                hit_triangle.n0.xyz * h0 + hit_triangle.n1.xyz * h1 + hit_triangle.n2.xyz * h2,
            );
            let material = materials[hit_triangle.info.x];
            let albedo = material.base.rgb * (1.0 - material.params.x);
            let light_index = sample_light(&state);
            var contribution = albedo * light_radiance(hit_point, hit_normal, light_index);
            if uniforms.clamp > 0.0 {
                contribution = min(contribution, vec3f(uniforms.clamp));
            }
            indirect += contribution;
        }
    }

    var direct = vec3f(0.0);
    if uniforms.spill_index < uniforms.light_count {
        direct = light_radiance(point, normal, uniforms.spill_index);
    }

    out[texel.page] = vec4f(direct + indirect / f32(uniforms.samples), 1.0);
}
