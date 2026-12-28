//! Each lobe against what it must do on its own: return all the light that
//! falls on a white surface, sample the function that it evaluates, give two
//! directions the same value either way round, and hide its facets behind each
//! other by as much as their slopes say.
//!
//! These checks read no second copy of a formula, so they also find a fault
//! that the shader and this crate share.

use super::*;

const NORMAL: [f32; 3] = [0.0, 0.0, 1.0];
/// The view cosines of each check, from near the normal to grazing.
const COSINES: [f32; 3] = [0.95, 0.6, 0.2];

/// A view direction off both tangent axes.
fn view(cosine: f32) -> [f32; 3] {
    let sine = (1.0 - cosine * cosine).sqrt();
    [sine * 0.8, sine * 0.6, cosine]
}

/// A white material whose only lobe is a plain diffuse one.
fn white() -> PrincipledMaterial {
    PrincipledMaterial {
        base_color: [1.0; 3],
        specular_factor: 0.0,
        ..PrincipledMaterial::default()
    }
}

/// One white material, the side that the ray meets, and how far its lobes may
/// fall from a full return.
struct Case {
    label: String,
    material: PrincipledMaterial,
    leaving: bool,
    tolerance: f64,
}

/// White materials that hold every lobe between them.
fn cases(roughnesses: &[f32]) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut push = |label: String, material, leaving, tolerance| {
        cases.push(Case {
            label,
            material,
            leaving,
            tolerance,
        });
    };
    for &roughness in roughnesses {
        for anisotropic in [0.0, 0.3] {
            // The energy tables are for equal roughnesses, as in Cycles. A
            // stretched lobe misses by up to 6 % at a roughness of one.
            let tolerance = if anisotropic > 0.0 { 0.06 } else { 0.01 };
            let rough = PrincipledMaterial {
                roughness,
                anisotropic,
                ..white()
            };
            let label = |kind: &str| format!("{kind} {roughness} stretched {anisotropic}");
            let glass = PrincipledMaterial {
                transmission_weight: 1.0,
                ..rough
            };
            let film = PrincipledMaterial {
                thin_film_thickness: 400.0,
                thin_film_ior: 1.8,
                ..glass
            };
            for (leaving, side) in [(false, "entering"), (true, "leaving")] {
                push(label(&format!("glass {side}")), glass, leaving, tolerance);
                // The tables hold the energy of glass without a film.
                let label = label(&format!("glass with a film {side}"));
                push(label, film, leaving, tolerance + 0.03);
            }
            let metal = PrincipledMaterial {
                metallic: 1.0,
                ..rough
            };
            push(label("metal"), metal, false, tolerance);
            let specular = PrincipledMaterial {
                specular_factor: 1.0,
                ..rough
            };
            push(label("dielectric over diffuse"), specular, false, tolerance);
        }
        let thin = PrincipledMaterial {
            roughness,
            transmission_weight: 1.0,
            thin_wall: true,
            ..white()
        };
        push(format!("thin glass {roughness}"), thin, false, 0.01);
        // A rough coat takes its single-scatter share off the layers below, so
        // some light is lost between them, as in Cycles.
        let coat = PrincipledMaterial {
            coat_weight: 1.0,
            coat_roughness: roughness,
            ..white()
        };
        push(format!("coat {roughness}"), coat, false, 0.05);
        let sheen = PrincipledMaterial {
            sheen_weight: 1.0,
            sheen_roughness: roughness,
            sheen_tint: [1.0; 3],
            ..white()
        };
        push(format!("sheen {roughness}"), sheen, false, 0.01);
        let diffuse = PrincipledMaterial {
            diffuse_roughness: roughness,
            ..white()
        };
        push(format!("rough diffuse {roughness}"), diffuse, false, 0.01);
        let leaf = PrincipledMaterial {
            thin_wall: true,
            subsurface_weight: 1.0,
            subsurface_anisotropy: 0.3,
            ..diffuse
        };
        push(
            format!("rough thin subsurface {roughness}"),
            leaf,
            false,
            0.01,
        );
    }
    let leaf = PrincipledMaterial {
        thin_wall: true,
        subsurface_weight: 1.0,
        subsurface_anisotropy: 0.3,
        ..white()
    };
    push("thin subsurface".to_owned(), leaf, false, 0.01);
    cases
}

impl Case {
    fn closure(&self, view: [f32; 3]) -> PrincipledClosure {
        let mut geometry = PrincipledGeometry::with_normal(NORMAL, view);
        geometry.backfacing = self.leaving;
        PrincipledClosure::evaluate(&self.material, &geometry, true)
    }
}

/// What a lobe's own samples return, and the share of them that it refuses.
struct Sampled {
    albedo: f64,
    refused: f64,
}

fn sampled(layer: &Layer, view: [f32; 3]) -> Sampled {
    const SAMPLES: u32 = 32_768;
    let mut result = Sampled {
        albedo: 0.0,
        refused: 0.0,
    };
    for index in 0..SAMPLES {
        // The three-dimensional additive sequence of the root of x^4 = x + 1.
        let rand = [0.819_172_5, 0.671_043_6, 0.549_700_5]
            .map(|step: f64| ((f64::from(index) + 0.5) * step).fract() as f32);
        match layer.sample(view, NORMAL, rand) {
            Some(sample) => result.albedo += f64::from(sample.eval[0] / sample.pdf),
            None => result.refused += 1.0,
        }
    }
    result.albedo /= f64::from(SAMPLES);
    result.refused /= f64::from(SAMPLES);
    result
}

/// The integrals of a lobe's value and of its density over the whole sphere.
fn integrated(layer: &Layer, view: [f32; 3]) -> (f64, f64) {
    const RINGS: u32 = 400;
    const TURNS: u32 = 400;
    let mut albedo = 0.0;
    let mut density = 0.0;
    for ring in 0..RINGS {
        let cosine = 2.0 * (ring as f32 + 0.5) / RINGS as f32 - 1.0;
        let sine = (1.0 - cosine * cosine).sqrt();
        for turn in 0..TURNS {
            let (sin_turn, cos_turn) = (2.0 * PI * (turn as f32 + 0.5) / TURNS as f32).sin_cos();
            let light = [sine * cos_turn, sine * sin_turn, cosine];
            let (value, pdf) = layer.eval(view, light, NORMAL);
            albedo += f64::from(value[0]);
            density += f64::from(pdf);
        }
    }
    let step = 4.0 * std::f64::consts::PI / f64::from(RINGS * TURNS);
    (albedo * step, density * step)
}

/// A white surface returns all the light that falls on it, whatever lobe the
/// light takes.
#[test]
fn every_white_lobe_returns_all_of_its_light() {
    for case in cases(&[0.05, 0.3, 0.5, 1.0]) {
        for cosine in COSINES {
            let view = view(cosine);
            let closure = case.closure(view);
            let returned: f64 = closure
                .layers
                .iter()
                .map(|layer| sampled(layer, view).albedo)
                .sum();
            assert!(
                (returned - 1.0).abs() <= case.tolerance,
                "{} at cosine {cosine}: {returned}",
                case.label
            );
        }
    }
}

/// A lobe's samples and its evaluation are one function: the value integrates
/// to the mean of the samples, and the density to the share of samples that the
/// lobe keeps. A light sample reads the evaluation and a bounced ray the
/// samples, so a difference would light a surface from one of them alone.
#[test]
fn each_lobe_evaluates_what_it_samples() {
    for case in cases(&[0.3, 0.5, 1.0]) {
        for cosine in COSINES {
            let view = view(cosine);
            for (index, layer) in case.closure(view).layers.iter().enumerate() {
                let label = format!("{} layer {index} at cosine {cosine}", case.label);
                let sampled = sampled(layer, view);
                let (albedo, density) = integrated(layer, view);
                assert!(
                    (albedo - sampled.albedo).abs() <= 0.01,
                    "{label}: {albedo} evaluated, {} sampled",
                    sampled.albedo
                );
                assert!(
                    (density + sampled.refused - 1.0).abs() <= 0.01,
                    "{label}: a density of {density}, {} refused",
                    sampled.refused
                );
            }
        }
    }
}

/// Light takes a path as well backwards as forwards. A reflection has one value
/// both ways. A refraction differs by the squared ratio of the two indices,
/// because radiance grows in the denser medium.
#[test]
fn a_lobe_has_one_value_for_a_path_and_its_reverse() {
    const IOR: f32 = 1.5;
    let below = scale(NORMAL, -1.0);
    let glass = |normal, ior, alpha_x, alpha_y| {
        let film = FresnelThinFilm::default();
        MicrofacetBsdf::new(
            normal,
            Some([1.0, 0.0, 0.0]),
            alpha_x,
            alpha_y,
            ior,
            MicrofacetKind::Glass,
            FresnelModel::Dielectric { thin_film: film },
        )
    };
    let rough = |view: [f32; 3]| oren_nayar_param([0.7; 3], view[2], 0.8);
    let mut refracted = 0;
    for (alpha_x, alpha_y) in [(0.25, 0.25), (0.5, 0.2)] {
        for turn in 0..12_u32 {
            for cosine in [0.9_f32, 0.5, 0.2] {
                let one = view(0.8);
                let sine = (1.0 - cosine * cosine).sqrt();
                let (sin_turn, cos_turn) = (turn as f32 * PI / 6.0).sin_cos();
                let other = [sine * cos_turn, sine * sin_turn, cosine];
                let label = format!("alpha {alpha_x} {alpha_y}, {other:?}");
                let same = |forth: f32, back: f32, kind: &str| {
                    assert!(
                        (forth - back).abs() <= 2e-3 * forth.max(back),
                        "{kind} {label}: {forth} against {back}"
                    );
                };

                let front = glass(NORMAL, IOR, alpha_x, alpha_y);
                let forth = front.eval(one, other).0[0] / other[2];
                let back = front.eval(other, one).0[0] / one[2];
                assert!(forth > 0.0, "{label}");
                same(forth, back, "reflection");

                let forth = oren_nayar_eval(&rough(one), NORMAL, one, other).0[0] / other[2];
                let back = oren_nayar_eval(&rough(other), NORMAL, other, one).0[0] / one[2];
                same(forth, back, "rough diffuse");

                let under = [other[0], other[1], -other[2]];
                let forth = front.eval(one, under).0[0] / other[2];
                let back = glass(below, 1.0 / IOR, alpha_x, alpha_y).eval(under, one).0[0] / one[2];
                same(forth, back * IOR * IOR, "refraction");
                refracted += u32::from(forth > 0.0);
            }
        }
    }
    assert!(refracted > 10, "{refracted} pairs refract");
}

/// The facets that a direction sees for each one that shows, by quadrature.
///
/// The facets on the side of a direction cover `sum(D(h) max(v.h, 0))` of its
/// view, and the surface itself covers `|v.n|`. Their ratio is one plus the
/// Smith term. The distribution is written out for slopes along x and y.
fn facets_per_view(alpha: [f32; 2], direction: [f32; 3]) -> f64 {
    const RINGS: u32 = 800;
    const TURNS: u32 = 800;
    let [ax, ay] = alpha.map(f64::from);
    // The facets look out of the surface, and see both sides alike.
    let [x, y, z] = direction.map(f64::from);
    let z = z.abs();
    let mut covered = 0.0;
    for ring in 0..RINGS {
        let polar = std::f64::consts::FRAC_PI_2 * (f64::from(ring) + 0.5) / f64::from(RINGS);
        let (sine, cosine) = polar.sin_cos();
        for turn in 0..TURNS {
            let turn = std::f64::consts::TAU * (f64::from(turn) + 0.5) / f64::from(TURNS);
            let (hx, hy) = (sine * turn.cos(), sine * turn.sin());
            let stretched = (hx / ax).powi(2) + (hy / ay).powi(2) + cosine * cosine;
            let facets = 1.0 / (std::f64::consts::PI * ax * ay * stretched * stretched);
            covered += facets * (x * hx + y * hy + z * cosine).max(0.0) * sine;
        }
    }
    let step = std::f64::consts::FRAC_PI_2 * std::f64::consts::TAU / f64::from(RINGS * TURNS);
    covered * step / z
}

/// The masking of the facets follows from their distribution, for a light above
/// the surface and for one below it. The Fresnel share cancels between a lobe's
/// value and its density and leaves the masking of the pair over the masking of
/// the view alone. An error of five parts in a hundred in either term fails.
#[test]
fn the_facets_hide_each_other_as_their_slopes_say() {
    let unit = |v: [f32; 3]| normalize(v);
    let lights = [
        [0.1, 0.9, 0.35],
        [-0.8, -0.3, 0.6],
        [-0.85, -0.2, -0.45],
        [-0.3, -0.5, -0.9],
    ]
    .map(unit);
    for alpha in [[0.3, 0.3], [0.8, 0.8], [0.25, 0.7], [1.0, 0.4]] {
        let lobe = MicrofacetBsdf::new(
            NORMAL,
            Some([1.0, 0.0, 0.0]),
            alpha[0],
            alpha[1],
            1.5,
            MicrofacetKind::Glass,
            FresnelModel::Dielectric {
                thin_film: FresnelThinFilm::default(),
            },
        );
        for cosine in [0.9, 0.35] {
            let view = view(cosine);
            let seen = facets_per_view(alpha, view);
            let mut checked = 0;
            let mut check = |light: [f32; 3], eval: Color, pdf: f32, label: &str| {
                let expected = seen / (seen + facets_per_view(alpha, light) - 1.0);
                let ratio = f64::from(eval[1] / pdf);
                assert!(
                    (ratio / expected - 1.0).abs() < 2e-3,
                    "{label} {alpha:?} at {cosine} toward {light:?}: {ratio} against {expected}"
                );
                checked += 1;
            };
            for light in lights {
                let (eval, pdf) = lobe.eval(view, light);
                if pdf > 0.0 {
                    check(light, eval, pdf, "eval");
                }
            }
            for rand in [
                [0.2, 0.7, 0.01],
                [0.6, 0.3, 0.02],
                [0.3, 0.4, 0.9],
                [0.8, 0.9, 0.8],
            ] {
                if let Some(sample) = lobe.sample(NORMAL, view, rand) {
                    check(sample.wo, sample.eval, sample.pdf, "sample");
                }
            }
            assert!(checked >= 6, "{alpha:?} at {cosine}: only {checked} pairs");
        }
    }
}
