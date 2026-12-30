//! The single lobes against the Cycles 5.3 kernel.
//!
//! The expected numbers of a test that names a kernel function were printed by
//! that function: `kernel/closure/bsdf_diffuse.h`, `bsdf_oren_nayar.h`,
//! `bsdf_sheen.h`, `bsdf_microfacet.h` and `bssrdf.h`, compiled as they are and
//! fed with the same inputs and the same lookup tables. No input lies on an
//! axis, and no two channels or roughnesses are equal where they could be
//! mixed up.

use super::test_support::{NO_FILM, within};
use super::*;

/// The shading normal, the face normal, and the view direction.
const N: [f32; 3] = [0.30304575, -0.5050762, 0.808122];
const NG: [f32; 3] = [0.098893635, -0.44502136, 0.8900427];
const WI: [f32; 3] = [0.74199855, 0.21199958, 0.6359988];
/// A light direction above the surface, and one below it.
const UP: [f32; 3] = [-0.39503285, -0.67719924, 0.6207659];
const DOWN: [f32; 3] = [-0.5869392, 0.34238118, -0.733674];
/// The brush direction of the stretched lobes.
const TANGENT: [f32; 3] = [0.21566555, 0.9704949, 0.107832773];
/// The weight of a layer under test.
const WEIGHT: Color = [0.9, 0.6, 0.25];
/// The first two random numbers of each sample; the third one picks between
/// reflection and refraction.
const RAND: [f32; 2] = [0.3, 0.85];

/// Two lists of numbers agree to about a part in 50,000, which leaves room for
/// the rounding of two float32 implementations and for nothing else.
#[track_caller]
fn matches_kernel(actual: &[f32], expected: &[f32], label: &str) {
    within(actual, expected, 2e-5, 1e-3, label);
}

/// What a kernel sampler returns for one set of random numbers.
struct Drawn {
    wo: [f32; 3],
    eval: Color,
    pdf: f32,
    eta: f32,
    transmit: bool,
}

fn layer(kind: LayerKind) -> Layer {
    Layer {
        kind,
        weight: WEIGHT,
        sample_weight: average(WEIGHT),
    }
}

/// A layer's value and density at a direction are the kernel's, times the
/// weight of the layer.
#[track_caller]
fn check_eval(layer: &Layer, wo: [f32; 3], eval: Color, pdf: f32, label: &str) {
    let actual = layer.eval(WI, wo, NG);
    matches_kernel(&actual.0, &mul(WEIGHT, eval), label);
    matches_kernel(&[actual.1], &[pdf], label);
}

#[track_caller]
fn check_sample(layer: &Layer, pick: f32, drawn: &Drawn, label: &str) {
    let actual = layer
        .sample(WI, NG, [RAND[0], RAND[1], pick])
        .unwrap_or_else(|| panic!("{label}: no sample"));
    matches_kernel(&actual.wo, &drawn.wo, label);
    matches_kernel(&actual.eval, &mul(WEIGHT, drawn.eval), label);
    matches_kernel(&[actual.pdf, actual.eta], &[drawn.pdf, drawn.eta], label);
    assert_eq!(actual.transmit, drawn.transmit, "{label}");
    assert!(!actual.singular, "{label}");
}

/// `bsdf_diffuse_eval`, `bsdf_diffuse_sample`, `bsdf_translucent_eval` and
/// `bsdf_translucent_sample`.
#[test]
fn the_plain_diffuse_lobes_match_the_kernel() {
    let diffuse = layer(LayerKind::Diffuse { normal: N });
    check_eval(&diffuse, UP, [0.23044959; 3], 0.23044959, "diffuse");
    check_eval(&diffuse, DOWN, [0.0; 3], 0.0, "diffuse from below");
    let drawn = Drawn {
        wo: [0.28790855, 0.24153262, 0.9266987],
        eval: [0.2273187; 3],
        pdf: 0.2273187,
        eta: 1.0,
        transmit: false,
    };
    check_sample(&diffuse, 0.5, &drawn, "diffuse sample");

    let translucent = layer(LayerKind::Translucent { normal: N });
    check_eval(&translucent, DOWN, [0.3003878; 3], 0.3003878, "translucent");
    check_eval(&translucent, UP, [0.0; 3], 0.0, "translucent from above");
    let drawn = Drawn {
        wo: [0.3466986, 0.7738388, -0.53006923],
        eval: [0.2273187; 3],
        pdf: 0.2273187,
        eta: 1.0,
        transmit: true,
    };
    check_sample(&translucent, 0.5, &drawn, "translucent sample");
}

/// `bsdf_oren_nayar_G`, `bsdf_oren_nayar_param` and the four functions that
/// evaluate and sample the rough diffuse and rough translucent lobes.
#[test]
fn the_rough_diffuse_lobes_match_the_kernel() {
    // The kernel leaves its series for the exact form at a cosine of 1e-6,
    // where the two still differ by the cosine itself.
    for (cosine, expected) in [
        (-0.25, 1.1541297),
        (0.0, 0.9041297),
        (5e-7, 0.9041292),
        (1e-6, 0.9041276),
        (0.03, 0.873737),
        (0.4, 0.46701238),
        (0.9, 0.031145424),
    ] {
        let actual = oren_nayar_g(cosine);
        assert!((actual - expected).abs() < 3e-7, "G({cosine}): {actual}");
    }
    let param = oren_nayar_param([0.8, 0.35, 0.1], dot(N, WI), 0.65);
    matches_kernel(
        &[param.roughness, param.a, param.b],
        &[0.65, 0.26814848, 0.17429651],
        "param",
    );
    let bounces = [0.24785894, 0.10243777, 0.028395012];
    matches_kernel(&param.multiscatter_term, &bounces, "multiple bounces");

    let rough = layer(LayerKind::OrenNayar { normal: N, param });
    let eval = [0.15480235, 0.1409168, 0.13384682];
    check_eval(&rough, UP, eval, 0.23044959, "rough diffuse");
    // Near the view, the light and the view lean the same way.
    let beside = [0.21566556, 0.10783278, 0.970495];
    let eval = [0.2929726, 0.27663368, 0.26831454];
    check_eval(&rough, beside, eval, 0.2531108, "rough diffuse beside");
    check_eval(&rough, DOWN, [0.0; 3], 0.0, "rough diffuse from below");
    let drawn = Drawn {
        wo: [0.28790855, 0.24153262, 0.9266987],
        eval: [0.28484333, 0.27129254, 0.26439303],
        pdf: 0.2273187,
        eta: 1.0,
        transmit: false,
    };
    check_sample(&rough, 0.5, &drawn, "rough diffuse sample");

    let translucent = layer(LayerKind::RoughTranslucent {
        stored_normal: scale(N, -1.0),
        param,
    });
    let eval = [0.25099853, 0.22968239, 0.21882904];
    check_eval(&translucent, DOWN, eval, 0.3003878, "rough translucent");
    let drawn = Drawn {
        wo: [0.3466986, 0.7738388, -0.53006923],
        eval: [0.30790013, 0.29434934, 0.28744984],
        pdf: 0.2273187,
        eta: 1.0,
        transmit: true,
    };
    check_sample(&translucent, 0.5, &drawn, "rough translucent sample");
}

/// The roughness ends of the rough diffuse lobe. No roughness is Lambert's
/// law, also where the bounces between facets divide nothing by nothing, and a
/// roughness beyond one counts as one.
#[test]
fn the_rough_diffuse_lobe_keeps_to_its_roughness_range() {
    let color = [0.8, 0.35, 0.1];
    let cosine = dot(N, UP);
    for roughness in [0.0, -0.5] {
        let param = oren_nayar_param(color, dot(N, WI), roughness);
        let actual = oren_nayar_intensity(&param, N, WI, UP);
        matches_kernel(&actual, &[cosine / PI; 3], "no roughness");
    }
    let value = |roughness| {
        let param = oren_nayar_param(color, dot(N, WI), roughness);
        oren_nayar_intensity(&param, N, WI, UP)
    };
    assert_eq!(value(1.0), value(1.7));
    assert!(diffuse_roughness_is_almost_zero(0.99e-5));
    assert!(!diffuse_roughness_is_almost_zero(1e-5));
}

/// A direction that the face hides is no sample, though the shading normal
/// allows it; a transmitted one must lie behind the face.
#[test]
fn a_lobe_draws_no_direction_on_the_wrong_side_of_the_face() {
    let param = oren_nayar_param([0.8, 0.35, 0.1], dot(N, WI), 0.65);
    let ltc = sheen_setup(N, WI, 0.37).expect("a sheen lobe");
    let stored_normal = scale(N, -1.0);
    let glossy = MicrofacetBsdf {
        normal: stored_normal,
        ..lobe(
            MicrofacetKind::Reflective,
            [0.3, 0.3],
            1.0,
            FresnelModel::None,
        )
    };
    let kinds = [
        LayerKind::Diffuse { normal: N },
        LayerKind::OrenNayar { normal: N, param },
        sheen(&ltc),
        LayerKind::Translucent { normal: N },
        LayerKind::RoughTranslucent {
            stored_normal,
            param,
        },
        LayerKind::ThinTransmission { bsdf: glossy },
    ];
    for kind in kinds {
        let layer = layer(kind);
        let rand = [RAND[0], RAND[1], 0.5];
        let drawn = layer.sample(WI, NG, rand).expect("a sample");
        // The face turned over, and a face that holds the drawn direction.
        assert!(
            layer.sample(WI, scale(NG, -1.0), rand).is_none(),
            "{layer:?}"
        );
        let edge = |face: [f32; 3]| layer.sample(WI, face, rand).is_some();
        // The two products of this dot product cancel exactly.
        let along = [drawn.wo[1], -drawn.wo[0], 0.0];
        let lean = scale(drawn.wo, if drawn.transmit { -0.01 } else { 0.01 });
        assert!(edge(add(along, lean)), "{layer:?}");
        assert!(!edge(sub(along, lean)), "{layer:?}");
        // The kernel keeps a glossy direction in the plane of the face, and
        // drops a diffuse one.
        let glossy = matches!(layer.kind, LayerKind::ThinTransmission { .. });
        assert_eq!(edge(along), glossy, "{layer:?}");
    }
}

fn sheen(ltc: &SheenLtc) -> LayerKind {
    LayerKind::Sheen {
        normal: ltc.normal,
        tangent: ltc.tangent,
        bitangent: ltc.bitangent,
        transform_a: ltc.transform_a,
        transform_b: ltc.transform_b,
    }
}

/// `bsdf_sheen_setup`, `bsdf_sheen_eval` and `bsdf_sheen_sample`.
#[test]
fn the_sheen_lobe_matches_the_kernel() {
    let ltc = sheen_setup(N, WI, 0.37).expect("a sheen lobe");
    matches_kernel(
        &[ltc.transform_a, ltc.transform_b, ltc.albedo],
        &[0.37601918, -0.034110945, 0.02504468],
        "the sheen fit",
    );
    let tangent = [0.7102277, 0.6851117, 0.16185941];
    matches_kernel(&ltc.tangent, &tangent, "tangent");
    let bitangent = [-0.63540524, 0.5248999, 0.56633943];
    matches_kernel(&ltc.bitangent, &bitangent, "bitangent");
    let layer = layer(sheen(&ltc));
    check_eval(&layer, UP, [0.08931523; 3], 0.08931523, "sheen");
    check_eval(&layer, DOWN, [0.0; 3], 0.0, "sheen from below");
    let drawn = Drawn {
        wo: [-0.69949025, 0.0054341704, 0.7146214],
        eval: [0.24517912; 3],
        pdf: 0.24517912,
        eta: 1.0,
        transmit: false,
    };
    check_sample(&layer, 0.5, &drawn, "sheen sample");

    // Looking along the normal leaves the axes free, and the kernel takes the
    // ones that it derives from the normal alone.
    let ltc = sheen_setup(N, N, 0.37).expect("a sheen lobe");
    let tangent = [0.80934465, -0.3112864, -0.49805823];
    matches_kernel(&ltc.tangent, &tangent, "tangent at the normal");
    let bitangent = [0.50311476, 0.8049836, 0.31444675];
    matches_kernel(&ltc.bitangent, &bitangent, "bitangent at the normal");
}

/// `bsdf_sheen_setup` drops a lobe whose albedo is under 1e-5, also when its
/// transform is sound, and holds the roughness between 0.001 and one.
#[test]
fn the_sheen_setup_drops_the_lobes_the_kernel_drops() {
    let normal = [0.0, 0.0, 1.0];
    let setup = |cosine: f32, roughness| {
        sheen_setup(
            normal,
            [safe_sqrt(1.0 - cosine * cosine), 0.0, cosine],
            roughness,
        )
    };
    // The kernel's fit at the view cosine 0.05 and the smallest roughness.
    let kept = setup(0.05, 1e-4).expect("an albedo of 1.1e-5");
    matches_kernel(
        &[kept.transform_a, kept.transform_b],
        &[0.0010288745, -0.00021216401],
        "the smallest roughness",
    );
    assert!(setup(0.053, 1e-3).is_none(), "an albedo of 9.3e-6");
    assert!(setup(1.0, 0.1).is_none(), "no albedo, a transform of 0.05");
    // This node of the kernel's table holds 1e-5 itself, which is not under it.
    let limit = setup(1.0, 4.0 / 31.0).expect("an albedo of 1e-5");
    assert_eq!(limit.albedo, 1e-5);
    let rough = setup(0.6, 1.7).expect("the largest roughness");
    matches_kernel(
        &[rough.transform_a, rough.albedo],
        &[0.867692, 0.458934],
        "the largest roughness",
    );
}

/// The albedo of a sheen lobe is a fit, but its density is a density: over the
/// sphere it sums to one.
#[test]
fn the_sheen_density_sums_to_one() {
    for (a, b) in [(0.376, -0.034), (0.85, 0.2)] {
        const RINGS: u32 = 200;
        const TURNS: u32 = 64;
        let mut sum = 0.0_f64;
        for ring in 0..RINGS {
            let polar = PI * (ring as f32 + 0.5) / RINGS as f32;
            let (sine, cosine) = polar.sin_cos();
            for turn in 0..TURNS {
                let (y, x) = (M_2PI * (turn as f32 + 0.5) / TURNS as f32).sin_cos();
                let value = sheen_eval_local(a, b, [sine * x, sine * y, cosine]);
                sum += f64::from(value * sine);
            }
        }
        let step = f64::from(PI / RINGS as f32 * M_2PI / TURNS as f32);
        assert!((sum * step - 1.0).abs() < 1e-3, "{a} {b}: {}", sum * step);
    }
}

fn lobe(kind: MicrofacetKind, alpha: [f32; 2], ior: f32, fresnel: FresnelModel) -> MicrofacetBsdf {
    let [alpha_x, alpha_y] = alpha;
    MicrofacetBsdf {
        energy_scale: 1.25,
        ..MicrofacetBsdf::new(N, Some(TANGENT), alpha_x, alpha_y, ior, kind, fresnel)
    }
}

const FILM: FresnelThinFilm = FresnelThinFilm {
    thickness: 420.0,
    ior: 1.33,
};

fn schlick(thin_film: FresnelThinFilm) -> FresnelModel {
    let covered = thin_film.is_valid();
    FresnelModel::GeneralizedSchlick {
        thin_film,
        tint_reflectance: [0.9, 0.8, 0.7],
        tint_transmittance: [0.6, 0.75, 0.95],
        f0: [0.05, 0.08, 0.03],
        // The kernel has no edge colour under a film.
        f90: if covered { [1.0; 3] } else { [1.0, 0.9, 0.8] },
    }
}

fn metal(thin_film: FresnelThinFilm) -> FresnelModel {
    FresnelModel::F82Tint {
        thin_film,
        f0: [0.9, 0.6, 0.3],
        b: [0.3, 0.5, 0.1],
    }
}

/// One microfacet lobe and what the kernel says of it.
struct Glossy {
    label: &'static str,
    lobe: MicrofacetBsdf,
    /// `bsdf_microfacet_ggx_eval` toward `UP` and `DOWN`, value and density.
    up: (Color, f32),
    down: (Color, f32),
    /// `bsdf_microfacet_ggx_sample` with a third random number of 0.004, which
    /// reflects, and of 0.996, which refracts where the lobe can.
    low: Drawn,
    high: Option<Drawn>,
    /// `bsdf_microfacet_estimate_albedo` of the reflection and of the
    /// transmission.
    albedo: [Color; 2],
    /// `microfacet_ggx_preserve_energy` for the average Fresnel
    /// [0.9, 0.5, 0.2]: the energy scale, the weight factor and its mean.
    energy: (f32, Color, f32),
}

const fn reflected(wo: [f32; 3], eval: Color, pdf: f32) -> Drawn {
    Drawn {
        wo,
        eval,
        pdf,
        eta: 1.0,
        transmit: false,
    }
}

const fn refracted(wo: [f32; 3], eval: Color, pdf: f32, eta: f32) -> Option<Drawn> {
    Some(Drawn {
        wo,
        eval,
        pdf,
        eta,
        transmit: true,
    })
}

fn dielectric(thin_film: FresnelThinFilm) -> FresnelModel {
    FresnelModel::Dielectric { thin_film }
}

/// Every Fresnel model on a reflecting lobe and on a glass one, with equal and
/// with two roughnesses, and seen from both sides of the glass.
///
/// No facet that shows refracts `WI` toward `DOWN` out of the denser side, so
/// the two lobes with an index of 0.72 have no value there. The kernel takes
/// the half vector of the pair as it comes, and leaves the check of it open.
fn glossy_lobes() -> Vec<Glossy> {
    vec![
        Glossy {
            label: "reflective without Fresnel",
            lobe: lobe(
                MicrofacetKind::Reflective,
                [0.3, 0.3],
                1.0,
                FresnelModel::None,
            ),
            up: ([0.83237046, 0.83237046, 0.83237046], 0.6788081),
            down: ([0.0, 0.0, 0.0], 0.0),
            low: reflected(
                [-0.44593838, -0.8856462, 0.12949759],
                [0.98995596, 0.98995596, 0.98995596],
                0.86672443,
            ),
            high: None,
            albedo: [[1.0, 1.0, 1.0], [0.0, 0.0, 0.0]],
            energy: (1.1958041, [0.9810079, 0.91133946, 0.8648668], 0.9190714),
        },
        Glossy {
            label: "reflective dielectric",
            lobe: lobe(
                MicrofacetKind::Reflective,
                [0.25, 0.6],
                1.45,
                dielectric(NO_FILM),
            ),
            up: ([0.020724963, 0.020724963, 0.020724963], 0.3884121),
            down: ([0.0, 0.0, 0.0], 0.0),
            low: reflected(
                [-0.49691755, -0.8482534, 0.18313688],
                [0.043622892, 0.043622892, 0.043622892],
                0.54532516,
            ),
            high: None,
            albedo: [[0.05009777, 0.05009777, 0.05009777], [0.0, 0.0, 0.0]],
            energy: (1.301938, [0.9711667, 0.86990005, 0.80603445], 0.8823671),
        },
        Glossy {
            label: "reflective schlick",
            lobe: lobe(
                MicrofacetKind::Reflective,
                [0.55, 0.2],
                1.6,
                schlick(NO_FILM),
            ),
            up: ([0.03792137, 0.048872456, 0.018961683], 0.5537039),
            down: ([0.0, 0.0, 0.0], 0.0),
            low: reflected(
                [-0.41684282, -0.8979833, 0.14095384],
                [0.069304354, 0.078587934, 0.037336603],
                0.83613485,
            ),
            high: None,
            albedo: [
                [0.06269806, 0.07757886, 0.032157015],
                [0.5582013, 0.6772698, 0.9063583],
            ],
            energy: (1.2328483, [0.9775506, 0.8964347, 0.8433809], 0.9057888),
        },
        Glossy {
            label: "reflective metal",
            lobe: lobe(
                MicrofacetKind::Reflective,
                [0.35, 0.35],
                1.0,
                metal(NO_FILM),
            ),
            up: ([0.64645654, 0.43150607, 0.21680954], 0.58946043),
            down: ([0.0, 0.0, 0.0], 0.0),
            low: reflected(
                [-0.43801472, -0.89133674, 0.11688405],
                [0.68164754, 0.45895296, 0.23887193],
                0.68226963,
            ),
            high: None,
            albedo: [[0.9010514, 0.6042057, 0.30736], [0.0, 0.0, 0.0]],
            energy: (1.2550972, [0.97548574, 0.8877151, 0.8309822], 0.89806104),
        },
        Glossy {
            label: "reflective metal under a film",
            lobe: lobe(MicrofacetKind::Reflective, [0.35, 0.35], 1.0, metal(FILM)),
            up: ([0.5922966, 0.41113943, 0.18906088], 0.58946043),
            down: ([0.0, 0.0, 0.0], 0.0),
            low: reflected(
                [-0.43801472, -0.89133674, 0.11688405],
                [0.6249127, 0.3697551, 0.25917393],
                0.68226963,
            ),
            high: None,
            albedo: [[0.81921375, 0.5425675, 0.3046139], [0.0, 0.0, 0.0]],
            energy: (1.2550972, [0.97548574, 0.8877151, 0.8309822], 0.89806104),
        },
        Glossy {
            label: "glass without Fresnel, leaving",
            lobe: lobe(MicrofacetKind::Glass, [0.4, 0.4], 0.72, FresnelModel::None),
            up: ([0.61102915, 0.61102915, 0.61102915], 0.5050486),
            down: ([0.0; 3], 0.0),
            low: reflected(
                [-0.4257782, -0.8982037, 0.10928422],
                [0.59472823, 0.59472823, 0.59472823],
                0.55084765,
            ),
            high: None,
            albedo: [[1.0, 1.0, 1.0], [0.0, 0.0, 0.0]],
            energy: (1.3471646, [0.9672692, 0.8538868, 0.78361344], 0.8682565),
        },
        Glossy {
            label: "glass without Fresnel",
            lobe: lobe(MicrofacetKind::Glass, [0.4, 0.4], 1.5, FresnelModel::None),
            up: ([0.61102915, 0.61102915, 0.61102915], 0.2525243),
            down: ([0.5810613, 0.5810613, 0.5810613], 0.23350014),
            low: reflected(
                [-0.4257782, -0.8982037, 0.10928422],
                [0.59472823, 0.59472823, 0.59472823],
                0.27542382,
            ),
            high: refracted(
                [-0.6350906, 0.16339152, -0.7549591],
                [5.3732686, 5.3732686, 5.3732686],
                2.1715562,
                1.5,
            ),
            albedo: [[1.0, 1.0, 1.0], [1.0, 1.0, 1.0]],
            energy: (1.0608176, [0.9939573, 0.9704946, 0.9536071], 0.9726863),
        },
        Glossy {
            label: "glass dielectric",
            lobe: lobe(MicrofacetKind::Glass, [0.4, 0.4], 1.5, dielectric(NO_FILM)),
            up: ([0.031592198, 0.031592198, 0.031592198], 0.026112657),
            down: ([0.44830012, 0.44830012, 0.44830012], 0.36029983),
            low: reflected(
                [-0.4257782, -0.8982037, 0.10928422],
                [0.04762625, 0.04762625, 0.04762625],
                0.044112258,
            ),
            high: refracted(
                [-0.6350906, 0.16339152, -0.7549591],
                [4.9429736, 4.9429736, 4.9429736],
                3.995313,
                1.5,
            ),
            albedo: [
                [0.056882814, 0.056882814, 0.056882814],
                [0.9431172, 0.9431172, 0.9431172],
            ],
            energy: (1.0608176, [0.9939573, 0.9704946, 0.9536071], 0.9726863),
        },
        Glossy {
            label: "glass dielectric backface",
            lobe: lobe(MicrofacetKind::Glass, [0.3, 0.7], 0.72, dielectric(NO_FILM)),
            up: ([0.39713785, 0.39713785, 0.39713785], 0.33768147),
            down: ([0.0; 3], 0.0),
            low: reflected(
                [-0.47085246, -0.86590976, 0.16881353],
                [0.4536615, 0.4536615, 0.4536615],
                0.41325206,
            ),
            high: None,
            albedo: [[1.0, 1.0, 1.0], [0.0, 0.0, 0.0]],
            energy: (1.4099143, [0.961526, 0.8318004, 0.7540569], 0.84912777),
        },
        Glossy {
            label: "glass dielectric under a film",
            lobe: lobe(MicrofacetKind::Glass, [0.4, 0.4], 1.5, dielectric(FILM)),
            up: ([0.004087962, 0.019147897, 0.030084647], 0.0146907605),
            down: ([0.46368238, 0.49324274, 0.4725427], 0.3829555),
            low: reflected(
                [-0.4257782, -0.8982037, 0.10928422],
                [0.01983402, 0.01974732, 0.046735786],
                0.026649475,
            ),
            high: refracted(
                [-0.6350906, 0.16339152, -0.7549591],
                [5.1940722, 5.1948547, 4.951019],
                4.132997,
                1.5,
            ),
            albedo: [
                [0.01211678, 0.0294851, 0.059801895],
                [0.9878832, 0.9705149, 0.9401981],
            ],
            energy: (1.0608176, [0.9939573, 0.9704946, 0.9536071], 0.9726863),
        },
        Glossy {
            label: "glass schlick",
            lobe: lobe(MicrofacetKind::Glass, [0.6, 0.3], 1.35, schlick(NO_FILM)),
            up: ([0.028813392, 0.038159184, 0.014151217], 0.029215582),
            down: ([0.16283175, 0.20998193, 0.2958482], 0.22772019),
            low: reflected(
                [-0.38826066, -0.9108714, 0.13988161],
                [0.03691906, 0.043944176, 0.019369626],
                0.042644165,
            ),
            high: refracted(
                [-0.67085004, 0.08245778, -0.73699457],
                [4.2764683, 5.1934977, 6.9559812],
                5.821055,
                1.35,
            ),
            albedo: [
                [0.056739796, 0.073007375, 0.02840088],
                [0.5621735, 0.68155557, 0.9114559],
            ],
            energy: (1.0628748, [0.9937513, 0.9695193, 0.95210814], 0.97179294),
        },
        Glossy {
            label: "glass schlick under a film",
            lobe: lobe(MicrofacetKind::Glass, [0.6, 0.3], 1.35, schlick(FILM)),
            up: ([0.02804597, 0.04463881, 0.015884738], 0.031908967),
            // The kernel gives -0.0015208435 for green and a density of
            // 0.10414312: its film reflects more than all the light where
            // the F0 is above that of the index.
            down: ([0.08506016, 0.0, 0.23254661], 0.104653716),
            low: reflected(
                [-0.38826066, -0.9108714, 0.13988161],
                [0.046775248, 0.06693971, 0.025037592],
                0.05890286,
            ),
            high: refracted(
                [-0.67085004, 0.08245775, -0.7369945],
                [4.1806726, 4.879194, 6.843835],
                5.623612,
                1.35,
            ),
            albedo: [
                [0.063001044, 0.09555772, 0.035273403],
                [0.5579993, 0.66041464, 0.90212894],
            ],
            energy: (1.0628748, [0.9937513, 0.9695193, 0.95210814], 0.97179294),
        },
        Glossy {
            label: "reflective dielectric under a film",
            lobe: lobe(
                MicrofacetKind::Reflective,
                [0.4, 0.4],
                1.5,
                dielectric(FILM),
            ),
            up: ([0.004087962, 0.019147897, 0.030084647], 0.5050486),
            down: ([0.0, 0.0, 0.0], 0.0),
            low: reflected(
                [-0.4257782, -0.8982037, 0.10928422],
                [0.01983402, 0.01974732, 0.046735786],
                0.55084765,
            ),
            high: None,
            albedo: [[0.01211678, 0.0294851, 0.059801895], [0.0, 0.0, 0.0]],
            energy: (1.3184496, [0.96965086, 0.8637842, 0.79759073], 0.8770086),
        },
    ]
}

#[test]
fn the_glossy_lobes_match_the_kernel() {
    for case in glossy_lobes() {
        let Glossy { label, lobe, .. } = &case;
        let layer = layer(LayerKind::Microfacet(*lobe));
        check_eval(&layer, UP, case.up.0, case.up.1, label);
        check_eval(&layer, DOWN, case.down.0, case.down.1, label);
        check_sample(&layer, 0.004, &case.low, label);
        let high = case.high.as_ref().unwrap_or(&case.low);
        check_sample(&layer, 0.996, high, label);

        let [reflection, transmission] = case.albedo;
        for (parts, expected) in [
            ((true, false), reflection),
            ((false, true), transmission),
            ((true, true), add(reflection, transmission)),
        ] {
            let actual = lobe.estimate_albedo(WI, parts.0, parts.1);
            matches_kernel(&actual, &expected, &format!("{label} albedo {parts:?}"));
        }

        let (scale, factor, mean) = case.energy;
        let mut kept = *lobe;
        let mut weight = WEIGHT;
        let average = kept.preserve_energy(dot(N, WI), [0.9, 0.5, 0.2], &mut weight);
        matches_kernel(&[kept.energy_scale, average], &[scale, mean], label);
        matches_kernel(&weight, &mul(WEIGHT, factor), label);
    }
}

fn facing_up(lobe: MicrofacetBsdf) -> MicrofacetBsdf {
    MicrofacetBsdf {
        normal: [0.0, 0.0, 1.0],
        tangent: Some([1.0, 0.0, 0.0]),
        ..lobe
    }
}

fn mirror(alpha: [f32; 2]) -> MicrofacetBsdf {
    lobe(MicrofacetKind::Reflective, alpha, 1.0, FresnelModel::None)
}

fn glass(alpha: f32, ior: f32) -> MicrofacetBsdf {
    lobe(MicrofacetKind::Glass, [alpha; 2], ior, dielectric(NO_FILM))
}

/// The direction of a ray that comes from `view` and refracts at a facet, by
/// Snell's law: the part along the facet shrinks by the index, and the rest
/// goes through.
fn refract(view: [f32; 3], facet: [f32; 3], ior: f32) -> Option<[f32; 3]> {
    let across = scale(sub(view, scale(facet, dot(view, facet))), -1.0 / ior);
    let along = 1.0 - length_squared(across);
    (along > 0.0).then(|| sub(across, scale(facet, along.sqrt())))
}

/// Light passes a rough glass surface only at a facet that looks out of the
/// surface and that the view sees from the front.
#[test]
fn only_a_facet_that_shows_refracts_light() {
    let (mut shown, mut hidden) = (0, 0);
    for ior in [1.5, 0.72] {
        let glass = glass(0.5, ior);
        for step in 0..200_u32 {
            let z = 1.0 - (step as f32 + 0.5) / 100.0;
            let (y, x) = (step as f32 * 2.4).sin_cos();
            let ring = safe_sqrt(1.0 - z * z);
            let facet = [ring * x, ring * y, z];
            if dot(facet, WI) < 0.05 || dot(facet, N).abs() < 0.05 {
                continue;
            }
            let Some(light) = refract(WI, facet, ior) else {
                continue;
            };
            if dot(light, N) > -0.05 {
                continue;
            }
            let (eval, pdf) = glass.eval(WI, light);
            if dot(facet, N) > 0.0 {
                shown += 1;
                assert!(eval[0] > 0.0 && pdf > 0.0, "{ior} {facet:?}: {eval:?}");
            } else {
                hidden += 1;
                assert_eq!((eval, pdf), ([0.0; 3], 0.0), "{ior} {facet:?}");
            }
        }
    }
    assert!(shown > 40 && hidden > 5, "{shown} shown, {hidden} hidden");

    // One facet bends a ray by no more than what is left of a right angle
    // after the critical angle.
    let (critical, ior) = (0.72_f32.asin(), 0.72);
    let (across, _) = make_orthonormals(N);
    let ray = |bend: f32| sub(scale(across, bend.sin()), scale(N, bend.cos()));
    let widest = M_PI_2 - critical;
    let value = |bend| glass(0.5, ior).eval(N, ray(bend)).0[0];
    assert!(value(widest - 0.02) > 0.0);
    assert_eq!(value(widest + 0.02), 0.0);

    // A facet that stands on its edge does not show.
    let view = [0.75_f32.sqrt(), 0.0, 0.5];
    let light = [-0.9375_f32.sqrt(), 0.0, -0.25];
    let edge = facing_up(glass(0.5, 2.0)).eval(view, light);
    assert_eq!(edge, ([0.0; 3], 0.0));
}

/// The directions along the surface: a view along it sees nothing, and a light
/// along it adds nothing but keeps a density, as `bsdf_microfacet_ggx_eval`
/// has it. Straight down, `bsdf_microfacet_ggx_sample` picks its own axes.
#[test]
fn a_glossy_lobe_holds_at_grazing_and_straight_down() {
    let up = [0.0, 0.0, 1.0];
    let flat = [1.0, 0.0, 0.0];
    for alpha in [[0.25, 0.6], [0.3, 0.3], [1e-6, 1e-6]] {
        let lobe = facing_up(mirror(alpha));
        assert_eq!(lobe.eval(flat, normalize(UP)), ([0.0; 3], 0.0));
        assert!(lobe.sample(up, flat, [0.3, 0.85, 0.5]).is_none());
    }
    let stretched = MicrofacetBsdf {
        ior: 1.45,
        ..facing_up(mirror([0.25, 0.6]))
    };
    let (eval, pdf) = stretched.eval([0.6, 0.0, 0.8], flat);
    assert_eq!(eval, [0.0; 3]);
    matches_kernel(&[pdf], &[0.0038900445], "a light along the surface");

    let down = stretched
        .sample(up, up, [0.3, 0.85, 0.5])
        .expect("a sample");
    let wo = [-0.16457702, 0.82019484, 0.5479002];
    matches_kernel(&down.wo, &wo, "straight down");
    matches_kernel(&down.eval, &[0.24545938; 3], "straight down");
    matches_kernel(&[down.pdf], &[0.23036327], "straight down");
    assert_eq!(down.sampled_roughness, [0.25, 0.6]);
}

/// `bsdf_microfacet_ggx_sample` drops a reflection that ends below the shading
/// normal, though it is above the face, and one that ends below the face, but
/// keeps one in the plane of the face.
#[test]
fn a_reflection_stays_above_both_normals() {
    let rough = facing_up(mirror([0.9, 0.9]));
    let view = normalize([0.5, 0.3, 0.6]);
    let rand = [8.0 / 9.0, 3.0 / 9.0, 0.5];
    // The kernel's direction here is [-0.478, 0.872, -0.105].
    let face = normalize([-0.95, -0.2, 0.3]);
    assert!(dot(face, [-0.478, 0.872, -0.105]) > 0.1);
    assert!(rough.sample(face, view, rand).is_none());

    let smooth = facing_up(mirror([0.0, 0.0]));
    let view = [0.6, 0.0, 0.8];
    let drawn = |face| smooth.sample(face, view, rand).map(|sample| sample.wo);
    assert_eq!(drawn([0.8, 0.0, 0.6]), Some([-0.6, 0.0, 0.8]));
    assert_eq!(drawn([0.81, 0.0, 0.58]), None);
}

/// `bsdf_microfacet_ggx_sample` of a smooth glass, and of a glass that does not
/// bend light: both are a delta with the kernel's density of a million, and a
/// delta has no value to evaluate.
#[test]
fn a_smooth_or_unbending_glass_is_a_delta() {
    let smooth = glass(1e-6, 1.5);
    let sample = |lobe: &MicrofacetBsdf, pick| {
        lobe.sample(NG, WI, [RAND[0], RAND[1], pick])
            .expect("a sample")
    };
    let low = sample(&smooth, 0.004);
    let wo = [-0.35910138, -0.85016155, 0.38506037];
    matches_kernel(&low.wo, &wo, "smooth reflection");
    matches_kernel(&low.eval, &[74083.414; 3], "smooth reflection");
    matches_kernel(&[low.pdf, low.eta], &[59266.73, 1.0], "smooth reflection");
    assert!(low.singular && !low.transmit);
    let high = sample(&smooth, 0.996);
    let wo = [-0.6264758, 0.0783505, -0.7754929];
    matches_kernel(&high.wo, &wo, "smooth refraction");
    matches_kernel(&high.eval, &[1175916.5; 3], "smooth refraction");
    matches_kernel(
        &[high.pdf, high.eta],
        &[940733.25, 1.5],
        "smooth refraction",
    );
    assert!(high.singular && high.transmit);
    assert_eq!(smooth.eval(WI, low.wo), ([0.0; 3], 0.0));
    assert_eq!(smooth.eval(WI, high.wo), ([0.0; 3], 0.0));

    for ior in [1.00005, 0.99995] {
        let clear = glass(0.4, ior);
        let through = sample(&clear, 0.996);
        assert!(through.singular && through.transmit, "{ior}");
        matches_kernel(&through.eval, &[1.25e6; 3], "unbending glass");
        matches_kernel(&[through.pdf], &[1e6], "unbending glass");
        assert_eq!(clear.eval(WI, through.wo), ([0.0; 3], 0.0), "{ior}");
    }
    let bent = glass(0.4, 1.0002);
    let through = sample(&bent, 0.996);
    assert!(!through.singular && through.transmit);
    // The kernel's value; so near to one, the half vector of the pair keeps
    // only four digits.
    for eval in [through.eval, bent.eval(WI, through.wo).0] {
        assert!((eval[0] / 5187015.5 - 1.0).abs() < 2e-3, "{eval:?}");
    }

    // Glass of index one reflects nothing, so every number refracts.
    let up = [0.0, 0.0, 1.0];
    let nothing = facing_up(glass(1e-6, 1.0));
    let through = nothing.sample(up, up, [RAND[0], RAND[1], 0.0]);
    let through = through.expect("a sample");
    assert!(through.transmit);
    assert_eq!(through.wo, [0.0, 0.0, -1.0]);
    // The same holds for a view along the surface, where the fit for higher
    // indices has a reflection. The rounding of so small a cosine leaves 1e-4.
    let flat = [1.0, 0.0, 9e-4];
    let reflection = nothing.estimate_albedo(flat, true, false);
    assert!(reflection[0] < 1e-3, "{reflection:?}");

    // The kernel's limit of a specular surface is an alpha product of 2e-10.
    assert!(alpha_is_almost_specular(2e-10, 1.0));
    assert!(!alpha_is_almost_specular(2.1e-10, 1.0));
}

/// `bsdf_thin_glass_transmission_eval` and `bsdf_thin_glass_transmission_sample`:
/// the reflection of the mirrored view on the far side of the sheet.
#[test]
fn the_thin_transmission_matches_the_kernel() {
    let sheet = |alpha| {
        layer(LayerKind::ThinTransmission {
            bsdf: MicrofacetBsdf {
                normal: scale(N, -1.0),
                ..mirror([alpha; 2])
            },
        })
    };
    let rough = sheet(0.3);
    check_eval(&rough, DOWN, [0.46616578; 3], 0.37392825, "thin sheet");
    check_eval(&rough, UP, [0.0; 3], 0.0, "thin sheet from above");
    let drawn = Drawn {
        wo: [-0.8360568, -0.35101327, -0.4216615],
        eval: [0.9899562; 3],
        pdf: 0.86672467,
        eta: 1.0,
        transmit: true,
    };
    check_sample(&rough, 0.5, &drawn, "thin sheet sample");

    let straight = sheet(1e-6)
        .sample(WI, NG, [RAND[0], RAND[1], 0.5])
        .expect("a sample");
    assert_eq!(straight.wo, scale(WI, -1.0));
    assert_eq!(straight.eval, scale(WEIGHT, 1e6));
    assert!(straight.singular && straight.transmit);
    assert_eq!((straight.pdf, straight.eta), (1e6, 1.0));
}

/// One case of `bssrdf_setup`.
struct Skin {
    label: &'static str,
    method: SubsurfaceMethod,
    /// The radius of each channel before the scale of 0.2.
    radius: Color,
    ior: f32,
    anisotropy: f32,
    after_diffuse: bool,
    /// The weight, the weight that moves to a diffuse lobe, and the radius.
    colors: [Color; 3],
    /// The alpha, index, anisotropy and sample weight.
    values: [f32; 4],
}

/// `bssrdf_setup` with a closure weight of [0.6, 0.4, 0.2], an albedo of
/// [0.85, 0.45, 0.15] and a roughness of 0.7.
#[test]
fn the_subsurface_setup_matches_the_kernel() {
    let weight = [0.6, 0.4, 0.2];
    let radius = [1.0, 0.35, 0.12];
    let burley = Skin {
        label: "Burley",
        method: SubsurfaceMethod::Burley,
        radius,
        ior: 1.4,
        anisotropy: 0.95,
        after_diffuse: false,
        colors: [weight, [0.0; 3], [0.015915494, 0.005570423, 0.0019098592]],
        values: [0.49, 1.4, 0.9, 1.2],
    };
    let cases = [
        // After a diffuse bounce the kernel makes it a diffuse lobe.
        Skin {
            label: "Burley after a diffuse bounce",
            after_diffuse: true,
            colors: [weight, weight, [0.2, 0.07, 0.024]],
            values: [0.49, 1.4, 0.9, 0.0],
            ..burley
        },
        Skin {
            label: "legacy random walk after a diffuse bounce",
            method: SubsurfaceMethod::RandomWalkLegacy,
            ior: 4.5,
            anisotropy: -2.0,
            after_diffuse: true,
            values: [0.49, 3.8, -0.99, 1.2],
            ..burley
        },
        Skin {
            label: "random walk",
            method: SubsurfaceMethod::RandomWalk,
            ior: 0.8,
            colors: [weight, [0.0; 3], [0.2, 0.07, 0.024]],
            values: [0.49, 1.01, 0.95, 1.2],
            ..burley
        },
        Skin {
            label: "skin",
            method: SubsurfaceMethod::RandomWalkSkin,
            colors: [weight, [0.0; 3], [0.009375, 0.021516595, 0.021707933]],
            values: [1.0, 1.4, 0.9, 1.2],
            ..burley
        },
        Skin {
            label: "skin with a green radius too small",
            method: SubsurfaceMethod::RandomWalkSkin,
            radius: [1.0, 5e-9, 0.12],
            ior: 1.6,
            anisotropy: 0.3,
            colors: [
                [0.6, 0.0, 0.2],
                [0.0, 0.4, 0.0],
                [0.009375, 0.0, 0.021512713],
            ],
            values: [1.0, 1.6, 0.3, 0.53333336],
            ..burley
        },
        burley,
    ];
    let setup = |case: &Skin, scale: f32| {
        subsurface_setup(
            case.method,
            weight,
            case.radius,
            scale,
            [0.85, 0.45, 0.15],
            N,
            0.7,
            case.ior,
            case.anisotropy,
            case.after_diffuse,
        )
    };
    for case in &cases {
        let label = case.label;
        let actual = setup(case, 0.2);
        let [weight, diffuse, radius] = case.colors;
        matches_kernel(&actual.weight, &weight, label);
        matches_kernel(&actual.diffuse_weight, &diffuse, label);
        matches_kernel(&actual.radius, &radius, label);
        let values = [
            actual.alpha,
            actual.ior,
            actual.anisotropy,
            actual.sample_weight,
        ];
        matches_kernel(&values, &case.values, label);
        let channels = weight.iter().filter(|weight| **weight > 0.0).count() as u32;
        let volume = case.values[3] > 0.0;
        assert_eq!(
            actual.channels,
            if volume { channels } else { 0 },
            "{label}"
        );
    }
    // The kernel's smallest radius is 1e-8, and a channel of that size stays.
    let smallest = Skin {
        method: SubsurfaceMethod::RandomWalk,
        radius: [1e-8, 0.5, 0.99e-8],
        ..cases[0]
    };
    let actual = setup(&smallest, 1.0);
    assert_eq!(actual.radius, [1e-8, 0.5, 0.0]);
    assert_eq!(actual.weight, [0.6, 0.4, 0.0]);
    assert_eq!(actual.diffuse_weight, [0.0, 0.0, 0.2]);
    assert_eq!(actual.channels, 2);
}

/// `bssrdf_dipole_compute_alpha_prime` through the radius it shortens: the skin
/// radius is the plain one times `sqrt(3 (1 - alpha'))`. The albedos run from
/// the smallest that the kernel solves for to the largest, and past both.
#[test]
fn the_skin_radius_follows_the_albedo() {
    for (albedo, expected) in [
        ([0.0, 0.99e-4, 1e-4], [1.7320508, 1.7320508, 1.7309933]),
        ([0.02, 0.3, 0.7], [1.559137, 0.5184581, 0.12401959]),
        (
            [0.97, 0.99499, 0.995],
            [0.027063293, 0.027063293, 0.0017435128],
        ),
    ] {
        let setup = subsurface_setup(
            SubsurfaceMethod::RandomWalkSkin,
            WEIGHT,
            [1.0; 3],
            1.0,
            albedo,
            N,
            0.7,
            1.4,
            0.0,
            false,
        );
        for channel in 0..3 {
            let (actual, expected) = (setup.radius[channel], expected[channel]);
            assert!(
                (actual / expected - 1.0).abs() < 1e-4,
                "albedo {}: {actual} against {expected}",
                albedo[channel]
            );
        }
    }
}
