"""The closed-box reference values that the GPU analytic test compares against.

A 2 m interior cube (x, y, z from -1 to 1 m), base colour 0.5 on every face,
and a 100 W point lamp at the centre. The floor centre is the probe. The
DIFFUSE-indirect pass stores the incident light with the bounce surface's
attenuated diffuse closure, 0.4931056, plus the specular lobe's sphere albedo,
0.0139003 at roughness one with the exact dielectric Fresnel, the
height-correlated masking-shadowing term and the reciprocal-energy
multiple-scatter scaling. The total per-bounce reflectance is 0.5070059.

The neutral-specular series applies the continuation composition: a vertex
reached after a specular continuation keeps the specular next-event
reflectance S and drops the diffuse next-event reflectance D. The specular
pick probability is p = Se / (D + Se), where Se = 1 - DIFFUSE_RETENTION is
the product's specular_energy at roughness one. With R = D + S, the expected
weight of bounce k (k = 1 for the first wall hit) is
    w_k = R^(k - 1) * (R - (1 - (1 - p)^(k - 1)) * D).
The diffuse-only series has no specular continuation and keeps the per-bounce
weight D^k.

Two independent computations:

1. The exact first-bounce transport integral over the five hit faces:
       E1 = (rho / pi) * integral L_d(Q) cos_probe cos_hit / r_QP^2 dA
   with L_d(Q) = P cos_lamp(Q) / (4 pi^2 r_Q^2), evaluated by midpoint
   quadrature on each face.
2. A cosine-weighted diffuse path tracer that applies the same transport
   operator repeatedly. The thousands of samples make the means at 1, 2, 3 and
   8 bounces the expected values used by `crates/gpu/tests/closed_box.rs`.

Run from the repository root:

    python3 scripts/closed_box_reference.py
"""

import math
import random

HALF = 1.0
DIFFUSE_RETENTION = 0.9862112
BASE_COLOUR = 0.5
SPECULAR_ALBEDO = 0.0139003
DIFFUSE_ONLY = DIFFUSE_RETENTION * BASE_COLOUR
TOTAL = DIFFUSE_ONLY + SPECULAR_ALBEDO
SPECULAR_ENERGY = 1.0 - DIFFUSE_RETENTION
SPECULAR_PICK = SPECULAR_ENERGY / (DIFFUSE_ONLY + SPECULAR_ENERGY)
WATTS = 100.0
PI = math.pi
PROBE = (0.0, -HALF, 0.0)
PROBE_NORMAL = (0.0, 1.0, 0.0)
QUADRATURE_STEPS = 1200
PATHS = 1_000_000
BOUNCES = 9
SEED = 12345


def first_bounce_analytic() -> float:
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
        return lamp * cos_probe * cos_hit / (ray * ray)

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
    return TOTAL / PI * total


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


def gate_weights():
    """The expected per-bounce weight of the neutral-specular gate series."""
    weights = []
    for bounce in range(1, BOUNCES + 1):
        taken = 1.0 - (1.0 - SPECULAR_PICK) ** (bounce - 1)
        weights.append(TOTAL ** (bounce - 1) * (TOTAL - taken * DIFFUSE_ONLY))
    return weights


def path_series(weights):
    rng = random.Random(SEED)
    totals = [0.0] * (BOUNCES + 1)
    for _ in range(PATHS):
        origin = PROBE
        normal = PROBE_NORMAL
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
            path_sum += weights[bounce - 1] * lamp_irradiance_over_pi(hit, hit_normal)
            totals[bounce] += path_sum
            origin = tuple(hit)
            normal = hit_normal
    return [total / PATHS for total in totals]


def main():
    analytic = first_bounce_analytic()
    print(f"first-bounce analytic quadrature at the total reflectance: {analytic:.6f}")
    cases = (
        ("diffuse-only", [DIFFUSE_ONLY**bounce for bounce in range(1, BOUNCES + 1)], DIFFUSE_ONLY),
        ("neutral-specular", gate_weights(), TOTAL),
    )
    for name, weights, first in cases:
        print(f"{name}: first-bounce reflectance {first:.7f}, quadrature {analytic * first / TOTAL:.6f}")
        values = path_series(weights)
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
