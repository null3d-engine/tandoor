"""The closed-box reference values that the GPU analytic test compares against.

A 2 m interior cube (x, y, z from -1 to 1 m), base colour 0.5 on every face,
and a 100 W point lamp at the centre. The floor centre is the probe. The
DIFFUSE-indirect pass stores the incident light with the bounce surface's
closure. Three series model the bake's modes:

- The diffuse-only pass has no specular lobe, so its bounce surfaces keep the
  full diffuse albedo 0.5 with no view attenuation.
- The neutral-specular pass keeps the view-resolved diffuse closure at
  roughness one: its per-bounce diffuse reflectance is base colour times the
  retention at the cosine between the hit normal and the direction to the
  previous path vertex. The specular lobe adds its box reflectance, 0.0139003,
  with the exact dielectric Fresnel, the height-correlated masking-shadowing
  term and the reciprocal-energy multiple-scatter scaling. At every vertex the
  next-event light carries both the diffuse closure and the specular
  reflectance, and the path continues on their sum.
- The one-specular pass uses the same view-resolved diffuse closure and
  specular next-event reflectance, but continues on the diffuse closure only.

Two independent computations:

1. The exact first-bounce transport integral over the five hit faces:
       E1 = (1 / pi) * integral rho_nee(cos_hit) L_d(Q) cos_probe cos_hit / r_QP^2 dA
   with L_d(Q) = P cos_lamp(Q) / (4 pi^2 r_Q^2) and rho_nee the mode's
   next-event reflectance at the hit's view cosine, evaluated by midpoint
   quadrature on each face.
2. A cosine-weighted diffuse path tracer that applies the mode's next-event
   and continuation reflectances repeatedly. The thousands of samples make the
   means at 1, 2, 3 and 8 bounces the expected values used by
   `crates/gpu/tests/closed_box.rs`.

Run from the repository root:

    python3 scripts/closed_box_reference.py
"""

import math
import random

HALF = 1.0
BASE_COLOUR = 0.5
SPECULAR_ALBEDO = 0.0139003
WATTS = 100.0
PI = math.pi
PROBE = (0.0, -HALF, 0.0)
PROBE_NORMAL = (0.0, 1.0, 0.0)
QUADRATURE_STEPS = 1200
PATHS = 1_000_000
BOUNCES = 9
SEED = 12345

# The diffuse retention at roughness one for view cosine 0 to 1 in 0.05 steps.
# It mirrors the shader table's last row; the box material uses roughness one.
RETENTION_AT_ONE = [
    0.9075905, 0.9291697, 0.9408639, 0.9491784, 0.9555590, 0.9606321,
    0.9647665, 0.9681867, 0.9710539, 0.9734830, 0.9755598, 0.9773514,
    0.9789048, 0.9802597, 0.9814482, 0.9824954, 0.9834239, 0.9842491,
    0.9849855, 0.9856448, 0.9862369,
]


def retention(cosine):
    """The diffuse retention at roughness one and a view cosine, linear between points."""
    c = min(max(cosine, 0.0), 1.0) * 20.0
    index = min(int(c), 19)
    fraction = c - index
    return RETENTION_AT_ONE[index] + (
        RETENTION_AT_ONE[index + 1] - RETENTION_AT_ONE[index]
    ) * fraction


def per_bounce_reflectance(view_cosine, mode):
    """The NEE reflectance and the continuation reflectance at a hit's view cosine."""
    if mode == "diffuse":
        return BASE_COLOUR, BASE_COLOUR
    diffuse = BASE_COLOUR * retention(view_cosine)
    if mode == "neutral":
        return diffuse + SPECULAR_ALBEDO, diffuse + SPECULAR_ALBEDO
    return diffuse + SPECULAR_ALBEDO, diffuse


def first_bounce_analytic(mode):
    """Exact first-bounce integral over the five faces, by midpoint quadrature."""

    def integrand(point, normal):
        x, y, z = point
        distance = math.sqrt(x * x + y * y + z * z)
        # The wall's E/pi from the lamp. A face lies at distance HALF from the
        # centre, so its cosine toward the lamp is HALF / distance.
        lamp = WATTS * HALF / (4.0 * PI * PI * distance**3)
        dx = PROBE[0] - x
        dy = PROBE[1] - y
        dz = PROBE[2] - z
        ray = math.sqrt(dx * dx + dy * dy + dz * dz)
        cos_probe = (y + HALF) / ray
        cos_hit = (normal[0] * dx + normal[1] * dy + normal[2] * dz) / ray
        nee, _ = per_bounce_reflectance(max(cos_hit, 0.0), mode)
        return lamp * cos_probe * cos_hit / (ray * ray) * nee / PI

    faces = [
        (lambda u, v: (u, HALF, v), (0.0, -1.0, 0.0)),
        (lambda u, v: (u, v, -HALF), (0.0, 0.0, 1.0)),
        (lambda u, v: (u, v, HALF), (0.0, 0.0, -1.0)),
        (lambda u, v: (-HALF, u, v), (1.0, 0.0, 0.0)),
        (lambda u, v: (HALF, u, v), (-1.0, 0.0, 0.0)),
    ]
    step = 2.0 * HALF / QUADRATURE_STEPS
    area = step * step
    total = 0.0
    for point, normal in faces:
        subtotal = 0.0
        for i in range(QUADRATURE_STEPS):
            u = -HALF + (i + 0.5) * step
            for j in range(QUADRATURE_STEPS):
                v = -HALF + (j + 0.5) * step
                subtotal += integrand(point(u, v), normal)
        total += subtotal * area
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
    length = math.sqrt(sum(c * c for c in tangent))
    tangent = [c / length for c in tangent]
    bitangent = [
        normal[1] * tangent[2] - normal[2] * tangent[1],
        normal[2] * tangent[0] - normal[0] * tangent[2],
        normal[0] * tangent[1] - normal[1] * tangent[0],
    ]
    direction = [
        tangent[i] * x + bitangent[i] * y + normal[i] * z for i in range(3)
    ]
    length = math.sqrt(sum(c * c for c in direction))
    return [c / length for c in direction]


def lamp_irradiance_over_pi(point, normal):
    distance = math.sqrt(sum(c * c for c in point))
    if distance < 1e-9:
        return 0.0
    to_lamp = [-c / distance for c in point]
    cosine = max(sum(normal[i] * to_lamp[i] for i in range(3)), 0.0)
    return WATTS * cosine / (4.0 * PI * PI * distance * distance)


def path_series(mode):
    """The cumulative means at each bounce for one pass mode.

    The diffuse-only pass continues on the full diffuse albedo, the
    one-specular pass on the view-resolved diffuse closure, and the neutral
    pass on the diffuse closure plus the specular reflectance.
    """
    rng = random.Random(SEED)
    totals = [0.0] * (BOUNCES + 1)
    for _ in range(PATHS):
        origin = PROBE
        normal = PROBE_NORMAL
        throughput = 1.0
        path_sum = 0.0
        for bounce in range(1, BOUNCES + 1):
            direction = cosine_hemisphere(normal, rng.random(), rng.random())
            ray_origin = [origin[i] + normal[i] * 1e-4 for i in range(3)]
            distance, hit_normal = intersect(ray_origin, direction)
            if hit_normal is None:
                break
            hit = [ray_origin[i] + direction[i] * distance for i in range(3)]
            if sum(hit_normal[i] * direction[i] for i in range(3)) > 0.0:
                hit_normal = tuple(-c for c in hit_normal)
            # The view at the hit is the direction back to the previous vertex.
            to_origin = [origin[i] - hit[i] for i in range(3)]
            length = math.sqrt(sum(c * c for c in to_origin))
            view_cosine = max(
                sum(hit_normal[i] * to_origin[i] for i in range(3)) / length, 0.0
            )
            nee, continued = per_bounce_reflectance(view_cosine, mode)
            path_sum += throughput * nee * lamp_irradiance_over_pi(hit, hit_normal)
            throughput *= continued
            totals[bounce] += path_sum
            origin = tuple(hit)
            normal = hit_normal
    return [total / PATHS for total in totals]


def main():
    for mode, label in (
        ("diffuse", "diffuse-only"),
        ("neutral", "neutral-specular"),
        ("one_specular", "one-specular"),
    ):
        analytic = first_bounce_analytic(mode)
        print(f"{label}: first-bounce quadrature {analytic:.6f}")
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
