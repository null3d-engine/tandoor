//! The Principled closure stack against Cycles' own kernel.

use super::test_support::near;
use super::*;

/// One closure of the stack: its kind, weight, sample weight and normal, then
/// the two alphas, the index and the energy scale of a facet lobe, or the
/// alpha, the index and the anisotropy of a subsurface one.
type Lobe = (&'static str, Color, f32, [f32; 3], [f32; 4]);

struct Case {
    label: &'static str,
    material: PrincipledMaterial,
    geometry: PrincipledGeometry,
    wavelength: Option<f32>,
    emission: Color,
    transparent: Color,
    layers: &'static [Lobe],
    /// The value and the density of the whole stack toward `ABOVE`.
    above: Option<(Color, f32)>,
    /// The same toward `BELOW`.
    below: Option<(Color, f32)>,
    /// The mean roughness squared, weighted by the sample weights.
    roughness: f32,
}

const ABOVE: [f32; 3] = [-0.6, 0.25, 0.8];
const BELOW: [f32; 3] = [-0.55, -0.5, -0.55];

/// No two vectors of this geometry share a plane with an axis.
const GEOMETRY: PrincipledGeometry = PrincipledGeometry {
    normal: [0.2, -0.3, 0.9],
    geometric_normal: None,
    tangent: Some([0.9, 0.3, 0.1]),
    coat_normal: Some([-0.1, 0.25, 0.95]),
    view: [0.35, 0.5, 0.7],
    backfacing: false,
};
const BACK: PrincipledGeometry = PrincipledGeometry {
    backfacing: true,
    ..GEOMETRY
};

/// Blender's socket defaults, written out.
const PLAIN: PrincipledMaterial = PrincipledMaterial {
    base_color: [0.8; 3],
    alpha: 1.0,
    metallic: 0.0,
    roughness: 0.5,
    ior: 1.5,
    specular_factor: 1.0,
    specular_tint: [1.0; 3],
    diffuse_roughness: 0.0,
    anisotropic: 0.0,
    anisotropic_rotation: 0.0,
    transmission_weight: 0.0,
    dispersion_scale: 0.0,
    dispersion_abbe: 20.0,
    thin_wall: false,
    subsurface_weight: 0.0,
    subsurface_radius: [1.0, 0.2, 0.1],
    subsurface_scale: 0.005,
    subsurface_anisotropy: 0.0,
    subsurface_ior: 1.4,
    subsurface_method: SubsurfaceMethod::RandomWalk,
    coat_weight: 0.0,
    coat_roughness: 0.03,
    coat_ior: 1.5,
    coat_tint: [1.0; 3],
    sheen_weight: 0.0,
    sheen_roughness: 0.5,
    sheen_tint: [1.0; 3],
    thin_film_thickness: 0.0,
    thin_film_ior: 1.33,
    emission_color: [1.0; 3],
    emission_strength: 0.0,
};
/// Every layer at once, each input away from its neutral value.
const STACK: PrincipledMaterial = PrincipledMaterial {
    coat_weight: 0.7,
    coat_roughness: 0.25,
    coat_ior: 1.4,
    coat_tint: [0.8, 0.5, 0.9],
    sheen_weight: 0.4,
    sheen_roughness: 0.35,
    sheen_tint: [0.9, 0.6, 0.3],
    ..BARE
};
/// The same without sheen and coat.
const BARE: PrincipledMaterial = PrincipledMaterial {
    base_color: [0.7, 0.45, 0.2],
    alpha: 0.83,
    metallic: 0.35,
    roughness: 0.45,
    ior: 1.6,
    specular_factor: 0.7,
    specular_tint: [0.95, 0.8, 0.6],
    diffuse_roughness: 0.4,
    anisotropic: 0.6,
    anisotropic_rotation: 0.15,
    transmission_weight: 0.3,
    subsurface_weight: 0.25,
    thin_film_thickness: 350.0,
    thin_film_ior: 1.8,
    emission_color: [2.0, 0.7, 1.3],
    emission_strength: 1.7,
    ..PLAIN
};
/// A smooth wall without a volume.
const THIN: PrincipledMaterial = PrincipledMaterial {
    thin_wall: true,
    roughness: 0.0005,
    diffuse_roughness: 0.0,
    anisotropic: 0.0,
    transmission_weight: 0.6,
    subsurface_anisotropy: 0.3,
    thin_film_thickness: 0.0,
    ..BARE
};

/// What `svm_node_closure_bsdf` and `bsdf_eval` of the Cycles 5.3.0 kernel
/// return, compiled for the CPU from Blender's kernel source. Cycles puts the
/// diffuse part of a subsurface layer after its volume part. The order only says
/// which random number picks which of the two.
#[rustfmt::skip]
const CASES: &[Case] = &[
Case { label: "every layer", material: STACK, geometry: GEOMETRY, wavelength: None,
emission: [2.341055, 0.6088209, 1.655447],
transparent: [0.17, 0.17, 0.17],
layers: &[
("Sheen", [0.001964038, 0.001309359, 0.0006546793], 0.001309359, [-0.009423635, 0.08831079, 0.9960484], [0.0; 4]),
("Reflection", [0.5766283, 0.5766283, 0.5766283], 0.01771095, [-0.101274, 0.2531849, 0.9621024], [0.0625, 0.0625, 1.4, 1.005603]),
("Reflection", [0.2342852, 0.1699862, 0.2431859], 0.0882547, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 1.0, 1.098445]),
("Glass", [0.1338232, 0.09910367, 0.1444516], 0.08556275, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 1.6, 1.020228]),
("Reflection", [0.287388, 0.213437, 0.3122998], 0.02206584, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 1.478546, 1.098445]),
("Bssrdf", [0.04947246, 0.02363255, 0.01537937], 0.08848438, [0.2062843, -0.3094264, 0.9282792], [0.2025, 1.478546, 0.0, 0.0]),
("OrenNayar", [0.1484174, 0.07089763, 0.04613811], 0.08848437, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
],
above: Some(([0.03154902, 0.01569972, 0.01172811], 0.04916529)),
below: Some(([0.007400421, 0.004328536, 0.004187164], 0.01426628)),
roughness: 0.4756134, },
Case { label: "glass from inside at one wavelength", material: PrincipledMaterial { thin_film_thickness: 0.0, dispersion_scale: 0.8, dispersion_abbe: 25.0, ..STACK }, geometry: BACK, wavelength: Some(0.5192581),
emission: [2.341055, 0.6088209, 1.655447],
transparent: [0.17, 0.17, 0.17],
layers: &[
("Sheen", [0.001964038, 0.001309359, 0.0006546793], 0.001309359, [-0.009423635, 0.08831079, 0.9960484], [0.0; 4]),
("Reflection", [0.5766283, 0.5766283, 0.5766283], 0.01771095, [-0.101274, 0.2531849, 0.9621024], [0.0625, 0.0625, 1.4, 1.005603]),
("Reflection", [0.2342852, 0.1699862, 0.2431859], 0.09878319, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 1.0, 1.098445]),
("Glass", [0.1316704, 0.09594631, 0.1368996], 0.08194379, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 0.6218262, 1.121695]),
("Reflection", [0.287388, 0.213437, 0.3122998], 0.01422618, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 1.478546, 1.098445]),
("Bssrdf", [0.05188079, 0.02478237, 0.01612711], 0.09279028, [0.2062843, -0.3094264, 0.9282792], [0.2025, 1.478546, 0.0, 0.0]),
("OrenNayar", [0.1556424, 0.07434711, 0.04838133], 0.09279027, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
],
above: Some(([0.03262989, 0.01683331, 0.01183076], 0.05015152)),
below: Some(([0.01718266, 0.01012341, 0.009736752], 0.0295852)),
roughness: 0.4879275, },
Case { label: "a film on glass from inside", material: PrincipledMaterial { anisotropic_rotation: 0.0, ..BARE }, geometry: BACK, wavelength: None,
emission: [2.822, 0.9877001, 1.8343],
transparent: [0.17, 0.17, 0.17],
layers: &[
("Reflection", [0.2824167, 0.2757713, 0.2694594], 0.1127389, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 1.0, 1.098445]),
("Glass", [0.1587116, 0.1556373, 0.1516608], 0.1553366, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 0.625, 1.122085]),
("Reflection", [0.3464289, 0.3462623, 0.3460404], 0.0281875, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 1.478546, 1.098445]),
("Bssrdf", [0.05963606, 0.03833947, 0.01704094], 0.1150165, [0.2062843, -0.3094264, 0.9282792], [0.2025, 1.478546, 0.0, 0.0]),
("OrenNayar", [0.1789082, 0.1150184, 0.05112283], 0.1150165, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
],
above: Some(([0.03207469, 0.02007526, 0.008996052], 0.03756701)),
below: Some(([0.003135208, 0.002407965, 0.001604485], 0.006191565)),
roughness: 0.4601624, },
Case { label: "a rough thin wall", material: PrincipledMaterial { emission_strength: 0.0, diffuse_roughness: 0.4, roughness: 0.45, ..THIN }, geometry: GEOMETRY, wavelength: None,
emission: [0.0, 0.0, 0.0],
transparent: [0.17, 0.17, 0.17],
layers: &[
("Reflection", [0.2824167, 0.2757713, 0.2694594], 0.1261883, [0.2062843, -0.3094264, 0.9282792], [0.2025, 0.2025, 1.0, 1.098445]),
("Reflection", [0.0332761, 0.02429557, 0.01809037], 0.025141, [0.2062843, -0.3094264, 0.9282792], [0.2025, 0.2025, 1.0, 1.098445]),
("ThinTransmission", [0.1841823, 0.112446, 0.04518475], 0.1139377, [-0.2062843, 0.3094264, -0.9282792], [0.1220339, 0.1220339, 1.0, 1.035729]),
("Reflection", [0.1979594, 0.1978642, 0.1977374], 0.01038451, [0.2062843, -0.3094264, 0.9282792], [0.2025, 0.2025, 1.478546, 1.098445]),
("OrenNayar", [0.01250783, 0.008040968, 0.003573894], 0.008040898, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
("RoughTranslucent", [0.02322883, 0.01493323, 0.006637231], 0.0149331, [-0.2062843, 0.3094264, -0.9282792], [0.0; 4]),
("OrenNayar", [0.10721, 0.06892258, 0.03063338], 0.06892198, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
],
above: Some(([0.02477747, 0.01574617, 0.007041586], 0.04173825)),
below: Some(([0.09892493, 0.06044331, 0.02434312], 0.1646762)),
roughness: 0.2726833, },
Case { label: "a smooth thin wall", material: THIN, geometry: GEOMETRY, wavelength: None,
emission: [2.822, 0.9877001, 1.8343],
transparent: [0.3541823, 0.282446, 0.2151848],
layers: &[
("Reflection", [0.2905, 0.2905, 0.2905], 0.1322403, [0.2062843, -0.3094264, 0.9282792], [2.5e-7, 2.5e-7, 1.0, 1.0]),
("Reflection", [0.03343925, 0.02477235, 0.01880097], 0.02567086, [0.2062843, -0.3094264, 0.9282792], [2.5e-7, 2.5e-7, 1.0, 1.0]),
("Reflection", [0.2158, 0.2158, 0.2158], 0.01114485, [0.2062843, -0.3094264, 0.9282792], [2.5e-7, 2.5e-7, 1.478546, 1.0]),
("Diffuse", [0.0124549, 0.008006724, 0.003558544], 0.008006724, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
("Translucent", [0.02313054, 0.01486963, 0.006608725], 0.01486963, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
("Diffuse", [0.1067563, 0.06862906, 0.03050181], 0.06862906, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
],
above: Some(([0.01993417, 0.01281483, 0.005695479], 0.04918159)),
below: Some(([0.003736803, 0.00240223, 0.001067658], 0.00921944)),
roughness: 0.3511856, },
Case { label: "an index below one over skin", material: PrincipledMaterial { metallic: 0.0, ior: 0.8, thin_film_thickness: 0.0, subsurface_method: SubsurfaceMethod::RandomWalkSkin, subsurface_ior: 1.7, ..BARE }, geometry: GEOMETRY, wavelength: None,
emission: [2.822, 0.9877001, 1.8343],
transparent: [0.17, 0.17, 0.17],
layers: &[
("Glass", [0.2440628, 0.2392248, 0.2329644], 0.1575247, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 0.8, 1.125303]),
("Reflection", [0.5456786, 0.545635, 0.5455771], 0.01031332, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 0.8298894, 1.098445]),
("Bssrdf", [0.09973414, 0.06411491, 0.02849557], 0.1923446, [0.2062843, -0.3094264, 0.9282792], [1.0, 1.7, 0.0, 0.0]),
("OrenNayar", [0.2992024, 0.1923447, 0.08548672], 0.1923446, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
],
above: Some(([0.05230843, 0.03314106, 0.01454849], 0.05853099)),
below: Some(([0.01273288, 0.01002539, 0.006524919], 0.01636326)),
roughness: 0.7086919, },
Case { label: "black glass", material: PrincipledMaterial { metallic: 0.0, base_color: [0.0; 3], transmission_weight: 0.8, thin_film_thickness: 0.0, ..BARE }, geometry: GEOMETRY, wavelength: None,
emission: [2.822, 0.9877001, 1.8343],
transparent: [0.17, 0.17, 0.17],
layers: &[
("Glass", [0.6521632, 0.6520656, 0.6519356], 0.04372904, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 1.6, 1.020228]),
("Reflection", [0.1522764, 0.1522032, 0.1521057], 0.007988088, [0.2062843, -0.3094264, 0.9282792], [0.2985699, 0.1373422, 1.478546, 1.098445]),
],
above: Some(([0.0005372394, 0.0004553778, 0.0003462797], 0.01331334)),
below: Some(([0.0, 0.0, 0.0], 0.0)),
roughness: 0.04100624, },
Case { label: "a base outside zero to one", material: PrincipledMaterial { base_color: [1.4, 0.6, -0.3], specular_tint: [0.9, 1.3, 0.5], metallic: 0.4, subsurface_weight: 0.3, subsurface_radius: [0.0, 0.2, 0.1], ..PLAIN }, geometry: GEOMETRY, wavelength: None,
emission: [0.0, 0.0, 0.0],
transparent: [0.0, 0.0, 0.0],
layers: &[
("Reflection", [0.3991949, 0.3791292, 0.3498973], 0.2029043, [0.2062843, -0.3094264, 0.9282792], [0.25, 0.25, 1.0, 1.145427]),
("Reflection", [0.5296395, 0.530682, 0.5286008], 0.03107888, [0.2062843, -0.3094264, 0.9282792], [0.25, 0.25, 1.5, 1.145427]),
("Diffuse", [0.1681939, 0.0, 0.0], 0.05606464, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
("Bssrdf", [0.0, 0.1009024, 0.0], 0.06726827, [0.2062843, -0.3094264, 0.9282792], [0.25, 1.5, 0.0, 0.0]),
("Diffuse", [0.5494334, 0.2354389, 0.0], 0.2616241, [0.2062843, -0.3094264, 0.9282792], [0.0; 4]),
],
above: Some(([0.1303457, 0.04568672, 0.000281861], 0.09429014)),
below: Some(([0.0, 0.0, 0.0], 0.0)),
roughness: 0.645589, },
Case { label: "a normal that reflects into the surface", material: STACK, geometry: PrincipledGeometry { normal: [0.55, -0.2, 0.75], geometric_normal: Some([-0.1, 0.15, 1.0]), coat_normal: Some([0.1, 0.2, 0.9]), view: [-0.9, 0.2, 0.35], ..GEOMETRY }, wavelength: None,
emission: [1.716118, 0.4341462, 1.22953],
transparent: [0.17, 0.17, 0.17],
layers: &[
("Sheen", [0.1297562, 0.08650412, 0.04325206], 0.08650412, [0.261163, 0.09221574, 0.96088], [0.0; 4]),
("Reflection", [0.4762282, 0.4762282, 0.4762282], 0.08755358, [0.1078328, 0.2156656, 0.970495], [0.0625, 0.0625, 1.4, 1.031621]),
("Reflection", [0.1687919, 0.1173286, 0.1721498], 0.07350411, [0.1232443, 0.03754444, 0.9916659], [0.2985699, 0.1373422, 1.0, 1.167456]),
("Glass", [0.09731875, 0.0695371, 0.1044], 0.06669793, [0.1232443, 0.03754444, 0.9916659], [0.2985699, 0.1373422, 1.6, 1.072364]),
("Reflection", [0.1992703, 0.1439162, 0.2192282], 0.04937637, [0.1232443, 0.03754444, 0.9916659], [0.2985699, 0.1373422, 1.478546, 1.167456]),
("Bssrdf", [0.02904029, 0.01349808, 0.009152248], 0.05169062, [0.1232443, 0.03754444, 0.9916659], [0.2025, 1.478546, 0.0, 0.0]),
("OrenNayar", [0.08712088, 0.04049423, 0.02745674], 0.05169062, [0.5781472, -0.2102353, 0.7883825], [0.0; 4]),
],
above: None,
below: None,
roughness: 0.4239698, },];

fn facet_shape(bsdf: &MicrofacetBsdf) -> ([f32; 3], [f32; 4]) {
    let shape = [bsdf.alpha_x, bsdf.alpha_y, bsdf.ior, bsdf.energy_scale];
    (bsdf.normal, shape)
}

fn lobe(layer: &Layer) -> Lobe {
    let (kind, (normal, shape)) = match &layer.kind {
        LayerKind::Diffuse { normal } => ("Diffuse", (*normal, [0.0; 4])),
        LayerKind::OrenNayar { normal, .. } => ("OrenNayar", (*normal, [0.0; 4])),
        LayerKind::Sheen { normal, .. } => ("Sheen", (*normal, [0.0; 4])),
        LayerKind::Microfacet(bsdf) => match bsdf.kind {
            MicrofacetKind::Glass => ("Glass", facet_shape(bsdf)),
            _ => ("Reflection", facet_shape(bsdf)),
        },
        LayerKind::ThinTransmission { bsdf } => ("ThinTransmission", facet_shape(bsdf)),
        LayerKind::Translucent { normal } => ("Translucent", (*normal, [0.0; 4])),
        LayerKind::RoughTranslucent { stored_normal, .. } => {
            ("RoughTranslucent", (*stored_normal, [0.0; 4]))
        }
        LayerKind::Bssrdf(setup) => {
            let shape = [setup.alpha, setup.ior, setup.anisotropy, 0.0];
            ("Bssrdf", (setup.normal, shape))
        }
    };
    (kind, layer.weight, layer.sample_weight, normal, shape)
}

/// The closure list, its weights and its value in two directions are those of
/// the Cycles kernel, for every branch of the node.
#[test]
fn the_closure_stack_is_the_one_that_cycles_builds() {
    for case in CASES {
        let label = case.label;
        let closure = PrincipledClosure::evaluate_at_wavelength(
            &case.material,
            &case.geometry,
            true,
            case.wavelength,
        );
        near(
            &closure.emission,
            &case.emission,
            &format!("{label}: emission"),
        );
        near(
            &closure.transparent_weight,
            &case.transparent,
            &format!("{label}: transparency"),
        );
        assert_eq!(closure.layers.len(), case.layers.len(), "{label}");
        for (layer, expected) in closure.layers.iter().zip(case.layers) {
            let actual = lobe(layer);
            let label = format!("{label}: {}", expected.0);
            assert_eq!(actual.0, expected.0, "{label}");
            near(&actual.1, &expected.1, &format!("{label} weight"));
            near(
                &[actual.2],
                &[expected.2],
                &format!("{label} sample weight"),
            );
            near(&actual.3, &expected.3, &format!("{label} normal"));
            near(&actual.4, &expected.4, &format!("{label} shape"));
        }
        near(
            &[closure.average_roughness_squared()],
            &[case.roughness],
            &format!("{label}: roughness"),
        );
        let view = normalize(case.geometry.view);
        let normal = normalize(case.geometry.normal);
        for (light, expected) in [(ABOVE, case.above), (BELOW, case.below)] {
            let Some((value, density)) = expected else {
                continue;
            };
            let (total, pdf) = closure.evaluate_layers_pdf(view, normalize(light), normal);
            near(&total, &value, &format!("{label}: value toward {light:?}"));
            near(
                &[pdf],
                &[density],
                &format!("{label}: density toward {light:?}"),
            );
        }
    }
}

/// The kinds of the layers of a white plain surface with one input changed.
fn kinds(material: PrincipledMaterial) -> Vec<&'static str> {
    let closure = PrincipledClosure::evaluate(&material, &GEOMETRY, true);
    closure.layers.iter().map(|layer| lobe(layer).0).collect()
}

/// A component exists above the cutoff and not at it, as `svm_node_closure_bsdf`
/// compares each input with `>`. A component that does not exist takes nothing
/// off the layers below, so the whole weight reaches the base.
#[test]
fn a_component_starts_above_the_cutoff() {
    // No dielectric lobe, so that the weight below is exactly one.
    let plain = PrincipledMaterial {
        specular_factor: 0.0,
        ..PLAIN
    };
    type Set = fn(&mut PrincipledMaterial, f32);
    type Exists = fn(&PrincipledClosure) -> bool;
    let components: [(&str, Set, Exists); 5] = [
        (
            "sheen",
            // A bright tint keeps the lobe itself above the cutoff.
            |material, weight| {
                material.sheen_weight = weight;
                material.sheen_tint = [40.0; 3];
            },
            |closure| closure.sheen.is_some(),
        ),
        (
            "coat",
            |material, weight| material.coat_weight = weight,
            |closure| closure.coat.is_some(),
        ),
        (
            "metal",
            |material, weight| material.metallic = weight,
            |closure| closure.metal.is_some(),
        ),
        (
            "transmission",
            |material, weight| material.transmission_weight = weight,
            |closure| closure.transmission.is_some(),
        ),
        (
            "subsurface",
            |material, weight| material.subsurface_weight = weight,
            |closure| closure.subsurface.is_some(),
        ),
    ];
    for (label, set, exists) in components {
        for (weight, expected) in [
            (0.0, false),
            (CLOSURE_WEIGHT_CUTOFF, false),
            (1.5 * CLOSURE_WEIGHT_CUTOFF, true),
        ] {
            let mut material = plain;
            set(&mut material, weight);
            let closure = PrincipledClosure::evaluate(&material, &GEOMETRY, true);
            assert_eq!(exists(&closure), expected, "{label} at {weight}");
            if !expected {
                assert_eq!(closure.stack_weight, [1.0; 3], "{label} at {weight}");
            }
        }
    }

    // A film at the cutoff thickness is no film: a surface with the index of
    // its surroundings then reflects nothing.
    let film = |thickness: f32| {
        kinds(PrincipledMaterial {
            ior: 1.0,
            thin_film_thickness: thickness,
            thin_film_ior: 1.8,
            ..PLAIN
        })
    };
    assert_eq!(film(THINFILM_THICKNESS_CUTOFF), ["Diffuse"]);
    assert_eq!(
        film(2.0 * THINFILM_THICKNESS_CUTOFF),
        ["Reflection", "Diffuse"]
    );
}

/// Each part of a subsurface layer needs a weight of its own: a channel without
/// colour adds no diffuse part, and a black base no volume.
#[test]
fn a_subsurface_part_without_weight_adds_no_layer() {
    let split = |base_color: Color| {
        kinds(PrincipledMaterial {
            base_color,
            specular_factor: 0.0,
            subsurface_weight: 1.0,
            subsurface_radius: [1.0, 0.2, 0.0],
            ..PLAIN
        })
    };
    assert_eq!(split([0.7, 0.4, 0.3]), ["Diffuse", "Bssrdf"]);
    assert_eq!(split([0.7, 0.4, 0.0]), ["Bssrdf"]);
    assert_eq!(split([0.0, 0.0, 0.3]), ["Diffuse"]);
}

/// A lobe with equal alphas has no direction of its own, so it carries no
/// tangent. A stretched one takes the tangent of the surface, or an axis of its
/// frame when the surface has none.
#[test]
fn only_a_stretched_lobe_has_a_tangent() {
    let tangent = |anisotropic: f32, geometry: &PrincipledGeometry| {
        let metal = PrincipledMaterial {
            metallic: 1.0,
            anisotropic,
            ..PLAIN
        };
        let closure = PrincipledClosure::evaluate(&metal, geometry, true);
        match &closure.layers[0].kind {
            LayerKind::Microfacet(bsdf) => bsdf.tangent,
            other => panic!("a metal lobe, not {other:?}"),
        }
    };
    assert_eq!(tangent(0.0, &GEOMETRY), None);
    assert_eq!(tangent(0.6, &GEOMETRY), GEOMETRY.tangent);
    let bare = PrincipledGeometry {
        tangent: None,
        ..GEOMETRY
    };
    let axis = tangent(0.6, &bare).expect("an axis of the frame");
    near(
        &axis,
        &make_orthonormals(normalize(GEOMETRY.normal)).0,
        "axis",
    );
}

/// The cutoff is on the whole layer, before a channel without a radius leaves
/// it, as `bssrdf_alloc` and then `bssrdf_setup` of Cycles have it. The volume
/// that is left stays however faint it is. The diffuse part has to meet the
/// cutoff again.
#[test]
fn a_faint_subsurface_layer_is_kept_or_dropped_as_a_whole() {
    let split = |red: f32, blue: f32| {
        kinds(PrincipledMaterial {
            base_color: [red, 0.0, blue].map(|part| part * CLOSURE_WEIGHT_CUTOFF),
            specular_factor: 0.0,
            subsurface_weight: 1.0,
            subsurface_radius: [1.0, 0.2, 0.0],
            ..PLAIN
        })
    };
    assert_eq!(split(1.8, 1.8), ["Bssrdf"]);
    assert_eq!(split(0.6, 3.3), ["Diffuse", "Bssrdf"]);
    assert_eq!(split(1.2, 1.2), [""; 0]);

    // The input has a cutoff of its own, which it must exceed. On a white
    // surface the whole layer is then as strong as the cutoff.
    let white = |subsurface_weight: f32| {
        kinds(PrincipledMaterial {
            base_color: [1.0; 3],
            specular_factor: 0.0,
            subsurface_weight,
            ..PLAIN
        })
    };
    assert_eq!(white(CLOSURE_WEIGHT_CUTOFF), ["Diffuse"]);
    assert_eq!(white(1.5 * CLOSURE_WEIGHT_CUTOFF), ["Bssrdf", "Diffuse"]);
}

/// A tint above one raises the reflectance at the normal to one and no
/// further. The weights and sample weights of the layers are those of
/// `svm_node_closure_bsdf` of the Cycles 5.3.0 kernel for this view.
#[test]
fn a_tint_above_one_reflects_no_more_than_all_the_light() {
    let geometry = PrincipledGeometry {
        normal: [0.0, 0.0, 1.0],
        geometric_normal: None,
        tangent: None,
        view: [0.6, 0.0, 0.8],
        ..GEOMETRY
    };
    type Weights = &'static [(Color, f32)];
    #[rustfmt::skip]
    let cases: [(f32, f32, Color, f32, Weights); 6] = [
        (1.5, 1.0, [20.0; 3], 0.0, &[([0.978_356_2; 3], 0.784_014_94), ([0.107_992_59; 3], 0.107_992_59)]),
        (1.5, 1.0, [40.0; 3], 0.0, &[([1.0; 3], 1.0)]),
        (2.6, 1.0, [8.0, 1.0, 1.0], 0.0, &[([1.0, 0.919_213_95, 0.919_213_95], 0.443_028_63), ([0.0, 0.040_393_025, 0.040_393_025], 0.026_928_684)]),
        (2.6, 1.0, [30.0, 1.0, 1.0], 0.0, &[([1.0, 0.919_213_95, 0.919_213_95], 0.443_028_63), ([0.0, 0.040_393_025, 0.040_393_025], 0.026_928_684)]),
        (8.0, 2.0, [1.0; 3], 0.0, &[([1.0; 3], 1.0)]),
        (1.5, 1.0, [40.0; 3], 1.0, &[([0.995_498_06; 3], 0.995_498_06)]),
    ];
    for (ior, specular_factor, specular_tint, transmission_weight, expected) in cases {
        let material = PrincipledMaterial {
            base_color: [0.5; 3],
            ior,
            specular_factor,
            specular_tint,
            transmission_weight,
            ..PLAIN
        };
        let closure = PrincipledClosure::evaluate(&material, &geometry, true);
        let label = format!("index {ior}, tint {specular_tint:?}");
        assert_eq!(closure.layers.len(), expected.len(), "{label}");
        for (layer, (weight, sample_weight)) in closure.layers.iter().zip(expected) {
            near(&layer.weight, weight, &label);
            near(&[layer.sample_weight], &[*sample_weight], &label);
        }
    }
}

/// The two sides of a thin wall share the light that arrives, whatever the
/// tint, the index and the film. Cycles gives a side negative light here.
#[test]
fn a_thin_wall_shares_out_no_more_than_all_the_light() {
    for ior in [0.7, 1.0, 1.5, 2.86] {
        for tint in [[1.0; 3], [12.0, 28.0, 0.5], [60.0, 0.0, 5.0]] {
            for thickness in [0.0, 250.0, 700.0] {
                for roughness in [0.0, 0.4, 1.0] {
                    let material = PrincipledMaterial {
                        base_color: [1.0; 3],
                        ior,
                        roughness,
                        specular_tint: tint,
                        transmission_weight: 1.0,
                        thin_wall: true,
                        thin_film_thickness: thickness,
                        thin_film_ior: 1.8,
                        ..PLAIN
                    };
                    let closure = PrincipledClosure::evaluate(&material, &GEOMETRY, true);
                    let label =
                        format!("index {ior}, tint {tint:?}, film {thickness}, rough {roughness}");
                    let mut total = closure.transparent_weight;
                    for layer in &closure.layers {
                        assert!(layer.weight.iter().all(|w| *w >= 0.0), "{label}: {layer:?}");
                        assert!(layer.sample_weight >= 0.0, "{label}: {layer:?}");
                        total = add(total, layer.weight);
                    }
                    assert!(reduce_max(total) <= 1.0 + 1e-5, "{label}: {total:?}");
                }
            }
        }
    }
}

/// The short form of the reflection for a half vector is the reflection of the
/// lobes themselves: what they return, over what a mirror facet of the same
/// surface returns.
#[test]
fn the_specular_summary_is_the_share_that_the_facets_reflect() {
    let view = PrincipledGeometry::from_view_cosine(0.6).view;
    near(&view, &[0.8, 0.0, 0.6], "view");
    for (ior, metallic) in [(1.7, 0.4), (0.7, 0.0), (1.4, 1.0)] {
        let closure = PrincipledClosure::new([0.7, 0.45, 0.2], metallic, 0.5, ior, 0.8, 0.6, true);
        let facets = MicrofacetBsdf::new(
            [0.0, 0.0, 1.0],
            None,
            0.25,
            0.25,
            1.0,
            MicrofacetKind::Reflective,
            FresnelModel::None,
        );
        for light in [[-0.7, 0.2, 0.5], [0.1, -0.8, 0.3], [0.7, 0.1, 0.8]] {
            let light = normalize(light);
            let mut lobes = [0.0; 3];
            let mut specular = 0.0;
            for layer in &closure.layers {
                if matches!(layer.kind, LayerKind::Microfacet(_)) {
                    lobes = add(lobes, layer.eval(view, light, [0.0, 0.0, 1.0]).0);
                    specular += layer.sample_weight;
                }
            }
            let mirror = facets.eval(view, light).0[0];
            let half = normalize(add(view, light));
            let summary = closure.specular_fresnel_weighted(dot(half, view));
            let label = format!("index {ior}, metal {metallic}, light {light:?}");
            near(&scale(summary, mirror), &lobes, &label);
            let share = specular / closure.total_sample_weight;
            near(&[closure.specular_pick()], &[share], &label);
        }
    }
}

/// The factor scales the reflectance at the normal, and the index follows it on
/// its own side of one. The mean Fresnel term for the later bounces is that of
/// `bsdf_microfacet_setup_fresnel_generalized_schlick` in the Cycles 5.3.0
/// kernel, compiled for the CPU.
#[test]
fn the_specular_factor_scales_the_reflectance_at_the_normal() {
    for (ior, factor, mean) in [
        (1.5_f32, 0.35, 0.050_121_81),
        (2.6, 0.9, 0.222_755_6),
        (2.6, 1.0, 0.239_251_7),
        (0.6, 0.7, 0.614_005_2),
        (0.6, 1.0, 0.682_260_2),
    ] {
        let specular = dielectric_specular(ior, factor);
        let label = format!("index {ior}, factor {factor}: {specular:?}");
        assert!(specular.present, "{label}");
        let single = ((ior - 1.0) / (ior + 1.0)).powi(2) * factor;
        near(&[specular.f0], &[single], &label);
        assert_eq!(specular.eta < 1.0, ior < 1.0, "{label}");
        let back = ((specular.eta - 1.0) / (specular.eta + 1.0)).powi(2);
        near(&[back], &[single], &label);
        near(&[specular.fss], &[mean], &label);
    }
}

/// Evenly spread random numbers pick each layer as often as its sample weight
/// says, and the sample is the one of that layer.
#[test]
fn each_layer_is_picked_by_its_weight() {
    let material = PrincipledMaterial {
        subsurface_weight: 0.0,
        ..STACK
    };
    let closure = PrincipledClosure::evaluate(&material, &GEOMETRY, true);
    let view = normalize(GEOMETRY.view);
    let normal = normalize(GEOMETRY.normal);
    let direction = [0.3, 0.55, 0.8];
    const PICKS: u32 = 4_000;
    let mut picked = vec![0_u32; closure.layers.len()];
    for pick in 0..PICKS {
        let rand = (pick as f32 + 0.5) / PICKS as f32;
        let sample = closure
            .sample_layer(view, normal, rand, direction)
            .expect("every lobe keeps this direction");
        picked[sample.layer] += 1;
        let own = closure.layers[sample.layer]
            .sample(view, normal, direction)
            .expect("the same direction");
        assert_eq!(
            (sample.wo, sample.eval, sample.pdf),
            (own.wo, own.eval, own.pdf)
        );
        let share = closure.layers[sample.layer].sample_weight / closure.total_sample_weight;
        near(&[sample.selection_probability], &[share], "probability");
    }
    for (count, layer) in picked.iter().zip(&closure.layers) {
        let expected = PICKS as f32 * layer.sample_weight / closure.total_sample_weight;
        assert!(
            (*count as f32 - expected).abs() <= 1.5,
            "{picked:?}: {expected} for {layer:?}"
        );
    }
    let last = closure.sample_layer(view, normal, 1.0, direction);
    assert_eq!(last.map(|sample| sample.layer), Some(picked.len() - 1));

    // Two equal layers part the numbers in the middle, and the middle itself
    // belongs to the second one.
    let halves = PrincipledMaterial {
        thin_wall: true,
        subsurface_weight: 1.0,
        subsurface_anisotropy: 0.0,
        specular_factor: 0.0,
        ..PLAIN
    };
    let halves = PrincipledClosure::evaluate(&halves, &GEOMETRY, true);
    assert_eq!(halves.layers.len(), 2);
    for (rand, layer) in [(0.499_99, 0), (0.5, 1)] {
        let sample = halves.sample_layer(view, normal, rand, direction);
        assert_eq!(sample.map(|sample| sample.layer), Some(layer), "{rand}");
    }

    // A stack without layers has no sample, no value and no density.
    let black = PrincipledMaterial {
        base_color: [0.0; 3],
        specular_factor: 0.0,
        ..PLAIN
    };
    let empty = PrincipledClosure::evaluate(&black, &GEOMETRY, true);
    let nothing = empty.evaluate_layers_pdf(view, normal, normal);
    assert_eq!(nothing, ([0.0; 3], 0.0));
    assert!(empty.sample_layer(view, normal, 0.5, direction).is_none());
}

/// The short constructor passes on its five inputs and leaves the rest alone.
#[test]
fn the_short_constructor_keeps_its_inputs() {
    let expected = PrincipledMaterial {
        base_color: [0.1, 0.2, 0.3],
        metallic: 0.4,
        roughness: 0.6,
        ior: 1.3,
        specular_factor: 0.7,
        ..PrincipledMaterial::default()
    };
    let material = PrincipledMaterial::legacy([0.1, 0.2, 0.3], 0.4, 0.6, 1.3, 0.7);
    assert_eq!(material, expected);
}
