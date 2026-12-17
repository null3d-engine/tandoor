"""The closed-box reference values that the GPU analytic test compares against.

A 2 m interior cube (x, y, z from -1 to 1 m), Principled base colour 0.5 on
every face with roughness one, IOR 1.5 and glTF specular factor one, and a
100 W point lamp at the centre. The floor centre is the probe. The
DIFFUSE-indirect pass stores the incident light with the bounce surface's
closure. Three series model the bake's modes:

- The diffuse-only pass has no specular lobe, so its bounce surfaces keep the
  full diffuse albedo 0.5 with no view attenuation.
- The neutral-specular pass uses the exact Cycles Principled closure at the
  bounce surface: the dielectric specular GGX lobe with the exact dielectric
  Fresnel, the height-correlated masking-shadowing term and the GGX energy
  compensation; the diffuse layer keeps base colour times the remaining weight
  after the specular layer's estimated albedo. Next-event light carries both
  closures. The path continues by choosing a closure in proportion to Cycles'
  sample weights and sampling the chosen closure: a cosine hemisphere for
  diffuse and the half-vector/cosine mixture for the specular lobe.
- The one-specular pass uses the same diffuse and specular next-event light,
  but allows no specular continuation.

Two independent computations:

1. The exact first-bounce transport integral over the five hit faces:
       E1 = integral L_Q cos_probe cos_hit / (pi r_QP^2) dA
   where L_Q is the bounce surface's outgoing radiance toward the probe from
   the lamp's next-event light through the exact closure, evaluated by
   midpoint quadrature on each face class.
2. A path tracer with the exact Cycles Principled closure. The thousands of
   samples make the means at 1, 2, 3 and 8 bounces the expected values used by
   `crates/gpu/tests/closed_box.rs`.

The roughness-one GGX directional table column and the dielectric
Generalized-Schlick row are from the Cycles 5.3.0 tables
(`intern/cycles/scene/shader.tables`), sampled at the box material's fixed
roughness, IOR and specular factor.

Run from the repository root:

    python3 scripts/closed_box_reference.py
"""

import math
import random

HALF = 1.0
BASE_COLOUR = 0.5
WATTS = 100.0
PI = math.pi
PROBE = (0.0, -HALF, 0.0)
PROBE_NORMAL = (0.0, 1.0, 0.0)
QUADRATURE_STEPS = 1200
PATHS = 1_000_000
BOUNCES = 9
SEED = 12345

IOR = 1.5
SPECULAR_FACTOR = 1.0
F0 = ((IOR - 1.0) / (IOR + 1.0)) ** 2
F0_REAL = F0
FSS_REAL = (IOR - 1.0) / (4.08567 + 1.00071 * IOR)
FSS = F0 + (1.0 - F0) * min(max((FSS_REAL - F0_REAL) / (1.0 - F0_REAL), 0.0), 1.0)

# table_ggx_E at roughness one (x index 31), for the 32 sqrt-mu rows.
GGX_E_ROUGHNESS_ONE = [
    0.999079, 0.992852, 0.977166, 0.95617, 0.93154, 0.904402,
    0.875584, 0.845715, 0.815288, 0.784693, 0.754236, 0.724159,
    0.69465, 0.665856, 0.637885, 0.610818, 0.584708, 0.559592,
    0.535487, 0.512397, 0.490318, 0.469235, 0.449127, 0.429967,
    0.411725, 0.394369, 0.377864, 0.362174, 0.347264, 0.333098,
    0.319639, 0.306853,
]
GGX_EAVG_ROUGHNESS_ONE = 0.409137

# table_ggx_gen_schlick_ior_s at roughness one (x index 31) and the IOR 1.5
# z coordinate (sqrt(0.2) across the 32 IOR samples), for the 32 mu rows.
GGX_SCHLICK_IOR_S_ROUGHNESS_ONE = [
    0.0538878686, 0.0537334142, 0.0532605962, 0.0524728693, 0.0514026425,
    0.0500406432, 0.0484197349, 0.046562054, 0.0444844641, 0.0422508289,
    0.0398591483, 0.0373681496, 0.0347959692, 0.0321943343, 0.0295855176,
    0.0270129738, 0.0244867027, 0.0220408407, 0.0196892514, 0.0174605258,
    0.0153618002, 0.0133939383, 0.0115739399, 0.00990139602, 0.00836857939,
    0.00698308086, 0.0057371732, 0.00462558365, 0.00364117583, 0.00277894973,
    0.00202904174, 0.00138231548,
]

MULTIPLE_SAMPLE_MIX = 0.5
GGX_DRAW_FLOOR = 1.0e-6
GGX_TRUNCATION = 1.0 - 2.0 * GGX_DRAW_FLOOR


def lookup_table_read(x, values):
    """Cycles' one-dimensional table read over one fixed table column."""
    x = min(max(x, 0.0), 1.0) * (len(values) - 1)
    index = min(int(x), len(values) - 1)
    next_index = min(index + 1, len(values) - 1)
    fraction = x - index
    low = values[index]
    if fraction == 0.0:
        return low
    return (1.0 - fraction) * low + fraction * values[next_index]


def clip(value, low, high):
    return min(max(value, low), high)


def add(a, b):
    return [a[i] + b[i] for i in range(3)]


def sub(a, b):
    return [a[i] - b[i] for i in range(3)]


def mul(a, value):
    return [a[i] * value for i in range(3)]


def dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def length(a):
    return math.sqrt(dot(a, a))


def normalize(a):
    magnitude = length(a)
    return [a[i] / magnitude for i in range(3)]


def cross(a, b):
    return [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]


def ggx_directional_reflectance_roughness_one(view_cosine):
    return lookup_table_read(
        math.sqrt(clip(view_cosine, 0.0, 1.0)), GGX_E_ROUGHNESS_ONE
    )


def ggx_dielectric_interpolation_roughness_one(view_cosine):
    return lookup_table_read(
        math.sqrt(clip(view_cosine, 0.0, 1.0)), GGX_SCHLICK_IOR_S_ROUGHNESS_ONE
    )


def fresnel_dielectric(cosine, eta):
    eta_cos_theta_t_sq = eta * eta - (1.0 - cosine * cosine)
    if eta_cos_theta_t_sq <= 0.0:
        return 1.0
    c = abs(cosine)
    cos_theta_t = -math.sqrt(eta_cos_theta_t_sq) / eta
    r_s = (c + eta * cos_theta_t) / (c - eta * cos_theta_t)
    r_p = (cos_theta_t + eta * c) / (eta * c - cos_theta_t)
    return 0.5 * (r_s * r_s + r_p * r_p)


def generalized_schlick_fresnel(cosine):
    real = fresnel_dielectric(cosine, IOR)
    s = clip((real - F0_REAL) / (1.0 - F0_REAL), 0.0, 1.0)
    return F0 + (1.0 - F0) * s


class BoxClosure:
    """The Cycles Principled closure weights of the box material."""

    def __init__(self, view_cosine):
        energy = ggx_directional_reflectance_roughness_one(view_cosine)
        missing = (1.0 - energy) / energy
        self.energy_scale = 1.0 + missing
        darkening = 1.0
        if FSS != 1.0:
            fms = FSS * GGX_EAVG_ROUGHNESS_ONE / (
                1.0 - FSS * (1.0 - GGX_EAVG_ROUGHNESS_ONE)
            )
            darkening = (1.0 + fms * missing) / self.energy_scale
        self.dielectric_weight = darkening
        interpolation = ggx_dielectric_interpolation_roughness_one(view_cosine)
        estimate = F0 + (1.0 - F0) * interpolation
        self.layer_albedo = self.dielectric_weight * estimate
        remaining = clip(1.0 - self.layer_albedo, 0.0, 1.0)
        self.diffuse_albedo = BASE_COLOUR * remaining
        specular = self.layer_albedo
        total = self.diffuse_albedo + specular
        self.specular_pick = (specular / total) if total > 0.0 else 0.0


def smith_lambda_roughness_one(cosine):
    c = max(cosine, 1e-6)
    return 0.5 * (math.sqrt(1.0 + (1.0 - c * c) / (c * c)) - 1.0)


def specular_geometry_roughness_one(normal, incoming, outgoing, half):
    n_dot_i = dot(normal, incoming)
    n_dot_o = dot(normal, outgoing)
    if n_dot_i <= 0.0 or n_dot_o <= 0.0:
        return 0.0
    n_dot_h = max(dot(normal, half), 0.0)
    if n_dot_h <= 0.0:
        return 0.0
    # At roughness one alpha and alpha squared are one, so GGX D = 1/pi.
    distribution = 1.0 / PI
    geometry = 1.0 / (
        1.0
        + smith_lambda_roughness_one(n_dot_i)
        + smith_lambda_roughness_one(n_dot_o)
    )
    return distribution * geometry / (4.0 * n_dot_i * n_dot_o)


def specular_brdf(closure, normal, incoming, outgoing, half):
    geometry = specular_geometry_roughness_one(normal, incoming, outgoing, half)
    if geometry <= 0.0:
        return 0.0
    cosine = clip(dot(half, outgoing), 0.0, 1.0)
    fresnel = generalized_schlick_fresnel(cosine)
    return geometry * closure.energy_scale * closure.dielectric_weight * fresnel


def sample_ggx_visible(normal, view, roughness, u1_in, u2):
    limited = clip(roughness, 1e-3, 1.0)
    alpha = limited * limited
    u1 = GGX_DRAW_FLOOR + GGX_TRUNCATION * clip(u1_in, 0.0, 1.0)
    helper = [0.0, 1.0, 0.0] if abs(normal[0]) > 0.9 else [1.0, 0.0, 0.0]
    tangent = normalize(cross(helper, normal))
    bitangent = cross(normal, tangent)
    view_x = dot(view, tangent)
    view_y = dot(view, bitangent)
    view_z = max(dot(view, normal), 0.0)
    stretched = normalize(
        [alpha * view_x, alpha * view_y, max(view_z, 1e-8)]
    )
    lensq = stretched[0] * stretched[0] + stretched[1] * stretched[1]
    if lensq > 0.0:
        t1 = normalize([-stretched[1], stretched[0], 0.0])
    else:
        t1 = [1.0, 0.0, 0.0]
    t2 = cross(stretched, t1)
    radius = math.sqrt(u1)
    phi = 2.0 * PI * u2
    first = radius * math.cos(phi)
    second = radius * math.sin(phi)
    skew = 0.5 * (1.0 + stretched[2])
    warped = (
        (1.0 - skew) * math.sqrt(max(1.0 - first * first, 0.0))
        + skew * second
    )
    height = math.sqrt(max(0.0, 1.0 - first * first - warped * warped))
    t = add(add(mul(t1, first), mul(t2, warped)), mul(stretched, height))
    local = [alpha * t[0], alpha * t[1], max(t[2], 1e-8)]
    return normalize(
        add(add(mul(tangent, local[0]), mul(bitangent, local[1])), mul(normal, local[2]))
    )


def ggx_visible_pdf(normal, view, half, roughness):
    n_dot_h = max(dot(normal, half), 0.0)
    n_dot_v = max(dot(normal, view), 0.0)
    if n_dot_h <= 0.0 or n_dot_v <= 0.0:
        return 0.0
    limited = clip(roughness, 1e-3, 1.0)
    alpha = limited * limited
    alpha_sq = alpha * alpha
    n_dot_h_sq = n_dot_h * n_dot_h
    denominator = n_dot_h_sq * alpha_sq + (1.0 - n_dot_h_sq)
    distribution = alpha_sq / (PI * denominator * denominator)
    g1 = 2.0 * n_dot_v / (
        n_dot_v + math.sqrt(alpha_sq + (1.0 - alpha_sq) * n_dot_v * n_dot_v)
    )
    return distribution * g1 / (4.0 * n_dot_v * GGX_TRUNCATION)


def first_bounce_analytic(mode):
    """Exact first-bounce integral over the five faces, by midpoint quadrature."""

    def integrand(point, normal):
        lamp = lamp_irradiance_over_pi(point, normal)
        to_probe = sub(PROBE, point)
        ray = length(to_probe)
        cos_probe = (point[1] + HALF) / ray
        cos_hit = dot(normal, to_probe) / ray
        if cos_hit <= 0.0 or lamp <= 0.0:
            return 0.0
        to_lamp = mul(point, -1.0 / length(point))
        view = mul(to_probe, 1.0 / ray)
        half_sum = add(to_lamp, view)
        half = normalize(half_sum) if dot(half_sum, half_sum) > 1e-12 else [0.0, 0.0, 0.0]
        if mode == "diffuse":
            radiance = BASE_COLOUR * lamp
        else:
            closure = BoxClosure(max(cos_hit, 0.0))
            spec = specular_brdf(closure, normal, to_lamp, view, half)
            radiance = lamp * (closure.diffuse_albedo + PI * spec)
        return radiance * cos_probe * cos_hit / (PI * ray * ray)

    # The four side walls are equivalent under the box's symmetry around the
    # vertical axis; the ceiling is its own class.
    faces = [
        (lambda u, v: (u, HALF, v), (0.0, -1.0, 0.0), 1),
        (lambda u, v: (HALF, u, v), (-1.0, 0.0, 0.0), 4),
    ]
    step = 2.0 * HALF / QUADRATURE_STEPS
    area = step * step
    total = 0.0
    for point, normal, count in faces:
        subtotal = 0.0
        for i in range(QUADRATURE_STEPS):
            u = -HALF + (i + 0.5) * step
            for j in range(QUADRATURE_STEPS):
                v = -HALF + (j + 0.5) * step
                subtotal += integrand(point(u, v), normal)
        total += count * subtotal * area
    return total


def intersect(origin, direction):
    """The nearest face of the box hit from inside: distance and inward normal."""
    best_t = float("inf")
    best_normal = None
    for normal, plane in (
        ((0.0, 1.0, 0.0), -HALF),
        ((0.0, -1.0, 0.0), HALF),
        ((0.0, 0.0, 1.0), HALF),
        ((0.0, 0.0, -1.0), -HALF),
        ((1.0, 0.0, 0.0), -HALF),
        ((-1.0, 0.0, 0.0), HALF),
    ):
        axis = 0 if normal[0] else (1 if normal[1] else 2)
        component = direction[axis]
        if abs(component) < 1e-12:
            continue
        t = (plane - origin[axis]) / component
        if t <= 1e-6 or t >= best_t:
            continue
        hit = [origin[i] + direction[i] * t for i in range(3)]
        if all(
            -HALF - 1e-9 <= hit[i] <= HALF + 1e-9 for i in range(3) if i != axis
        ):
            best_t = t
            best_normal = normal
    return best_t, best_normal


def cosine_hemisphere(normal, u1, u2):
    radius = math.sqrt(u1)
    phi = 2.0 * PI * u2
    x = radius * math.cos(phi)
    y = radius * math.sin(phi)
    z = math.sqrt(max(1.0 - u1, 0.0))
    helper = (1.0, 0.0, 0.0) if abs(normal[0]) <= 0.9 else (0.0, 1.0, 0.0)
    tangent = [
        helper[1] * normal[2] - helper[2] * normal[1],
        helper[2] * normal[0] - helper[0] * normal[2],
        helper[0] * normal[1] - helper[1] * normal[0],
    ]
    length_value = math.sqrt(sum(c * c for c in tangent))
    tangent = [c / length_value for c in tangent]
    bitangent = [
        normal[1] * tangent[2] - normal[2] * tangent[1],
        normal[2] * tangent[0] - normal[0] * tangent[2],
        normal[0] * tangent[1] - normal[1] * tangent[0],
    ]
    direction = [
        tangent[i] * x + bitangent[i] * y + normal[i] * z for i in range(3)
    ]
    length_value = math.sqrt(sum(c * c for c in direction))
    return [c / length_value for c in direction]


def lamp_irradiance_over_pi(point, normal):
    distance = math.sqrt(sum(c * c for c in point))
    if distance < 1e-9:
        return 0.0
    to_lamp = [-c / distance for c in point]
    cosine = max(sum(normal[i] * to_lamp[i] for i in range(3)), 0.0)
    return WATTS * cosine / (4.0 * PI * PI * distance * distance)


def bounce_radiance(closure, hit, hit_normal, view):
    """The bounce surface's outgoing radiance toward the probe from the lamp."""
    lamp = lamp_irradiance_over_pi(hit, hit_normal)
    if lamp <= 0.0:
        return 0.0
    distance = length(hit)
    to_lamp = mul(hit, -1.0 / distance)
    half_sum = add(to_lamp, view)
    half = normalize(half_sum) if dot(half_sum, half_sum) > 1e-12 else [0.0, 0.0, 0.0]
    spec = specular_brdf(closure, hit_normal, to_lamp, view, half)
    return lamp * (closure.diffuse_albedo + PI * spec)


def path_series_chunk(mode, path_count, seed):
    """The cumulative sums at each bounce for one chunk of paths."""
    rng = random.Random(seed)
    totals = [0.0] * (BOUNCES + 1)

    def finish(bounce, path_sum):
        for later in range(bounce + 1, BOUNCES + 1):
            totals[later] += path_sum

    for _ in range(path_count):
        origin = PROBE
        normal = PROBE_NORMAL
        throughput = 1.0
        path_sum = 0.0
        direction = cosine_hemisphere(normal, rng.random(), rng.random())
        for bounce in range(1, BOUNCES + 1):
            ray_origin = [origin[i] + normal[i] * 1e-4 for i in range(3)]
            distance, hit_normal = intersect(ray_origin, direction)
            if hit_normal is None:
                finish(bounce - 1, path_sum)
                break
            hit = [ray_origin[i] + direction[i] * distance for i in range(3)]
            if sum(hit_normal[i] * direction[i] for i in range(3)) > 0.0:
                hit_normal = tuple(-c for c in hit_normal)
            to_origin = [origin[i] - hit[i] for i in range(3)]
            length_value = math.sqrt(sum(c * c for c in to_origin))
            if length_value > 0.0:
                view = [c / length_value for c in to_origin]
            else:
                view = [0.0, 0.0, 0.0]
            view_cosine = max(
                sum(hit_normal[i] * view[i] for i in range(3)), 0.0
            )
            if mode == "diffuse":
                lamp = lamp_irradiance_over_pi(hit, hit_normal)
                path_sum += throughput * BASE_COLOUR * lamp
                throughput *= BASE_COLOUR
            else:
                closure = BoxClosure(view_cosine)
                path_sum += throughput * bounce_radiance(
                    closure, hit, hit_normal, view
                )
            totals[bounce] += path_sum
            origin = tuple(hit)
            normal = hit_normal
            if bounce == BOUNCES:
                break
            if mode == "diffuse":
                direction = cosine_hemisphere(normal, rng.random(), rng.random())
                continue
            pick = closure.specular_pick
            lobe_pick = rng.random() if pick > 0.0 else 1.0
            if pick > 0.0 and lobe_pick < pick:
                if mode == "one_specular":
                    finish(bounce, path_sum)
                    break
                use_cosine = rng.random() < MULTIPLE_SAMPLE_MIX
                if use_cosine:
                    next_direction = cosine_hemisphere(
                        normal, rng.random(), rng.random()
                    )
                    half = [0.0, 0.0, 0.0]
                else:
                    half = sample_ggx_visible(
                        normal, view, 1.0, rng.random(), rng.random()
                    )
                    next_direction = sub(mul(half, 2.0 * dot(view, half)), view)
                next_cosine = dot(normal, next_direction)
                pdf_ggx = 0.0
                pdf_cos = 0.0
                valid = False
                if next_cosine > 0.0 and dot(normal, next_direction) >= 0.0:
                    if use_cosine:
                        half_sum = add(next_direction, view)
                        if dot(half_sum, half_sum) > 1e-12:
                            half = normalize(half_sum)
                            pdf_ggx = ggx_visible_pdf(normal, view, half, 1.0)
                            pdf_cos = next_cosine / PI
                            valid = True
                    elif dot(view, half) > 0.0:
                        pdf_ggx = ggx_visible_pdf(normal, view, half, 1.0)
                        pdf_cos = next_cosine / PI
                        valid = True
                if not valid:
                    finish(bounce, path_sum)
                    break
                pdf = MULTIPLE_SAMPLE_MIX * pdf_cos + (
                    1.0 - MULTIPLE_SAMPLE_MIX
                ) * pdf_ggx
                if pdf <= 0.0:
                    finish(bounce, path_sum)
                    break
                next_direction = normalize(next_direction)
                spec = specular_brdf(
                    closure, normal, next_direction, view, half
                )
                throughput *= spec * next_cosine / (pick * pdf)
                direction = next_direction
            else:
                diffuse_pick = 1.0 - pick
                if diffuse_pick <= 0.0:
                    finish(bounce, path_sum)
                    break
                throughput *= closure.diffuse_albedo / diffuse_pick
                direction = cosine_hemisphere(normal, rng.random(), rng.random())
                if sum(normal[i] * direction[i] for i in range(3)) <= 0.0:
                    finish(bounce, path_sum)
                    break
    return totals


def path_series(mode):
    """The cumulative means at each bounce for one pass mode."""
    if mode == "diffuse" or PATHS < 100_000:
        totals = path_series_chunk(mode, PATHS, SEED)
    else:
        import multiprocessing

        chunks = 8
        counts = [PATHS // chunks + (1 if index < PATHS % chunks else 0)
                  for index in range(chunks)]
        seeds = [SEED + index * 1_000_003 for index in range(chunks)]
        with multiprocessing.Pool(chunks) as pool:
            parts = pool.starmap(
                path_series_chunk,
                [(mode, count, seed) for count, seed in zip(counts, seeds)],
            )
        totals = [0.0] * (BOUNCES + 1)
        for part in parts:
            for bounce in range(BOUNCES + 1):
                totals[bounce] += part[bounce]
    return [total / PATHS for total in totals]


def main():
    analytic_values = {}
    for mode, label in (
        ("diffuse", "diffuse-only"),
        ("neutral", "neutral-specular"),
        ("one_specular", "one-specular"),
    ):
        key = "diffuse" if mode == "diffuse" else "neutral"
        if key not in analytic_values:
            analytic_values[key] = first_bounce_analytic(key)
        analytic = analytic_values[key]
        print(f"{label}: first-bounce quadrature {analytic:.6f}", flush=True)
        values = path_series(mode)
        previous_value = 0.0
        previous_term = None
        for bounce in range(1, BOUNCES + 1):
            term = values[bounce] - previous_value
            factor = term / previous_term if previous_term else math.nan
            print(
                f"  bounces={bounce}: {values[bounce]:.6f}"
                f"  term={term:.6f}"
                + (f"  factor={factor:.5f}" if previous_term else "")
            )
            previous_value = values[bounce]
            previous_term = term


if __name__ == "__main__":
    main()
