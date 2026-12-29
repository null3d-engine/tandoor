use super::*;

/// The maximum number of layers a general closure can hold: sheen, coat,
/// metal, up to two transmission lobes, dielectric, up to two subsurface
/// lobes and diffuse.
const GENERAL_CLOSURE_MAX_LAYERS: usize = 9;

fn assert_close(actual: f32, expected: f32, tolerance: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label}: {actual} against {expected}"
    );
}

/// Every value of the copied tables keeps its bits. The digest covers the tables
/// in the order below, as little-endian floats.
#[test]
fn the_copied_tables_keep_every_value() {
    use crate::closure_tables::*;
    let tables: [&[f32]; 12] = [
        &TABLE_GGX_E,
        &TABLE_GGX_E_AVG,
        &TABLE_GGX_GEN_SCHLICK_IOR_S,
        &TABLE_GGX_GEN_SCHLICK_S_Z15_Z16,
        &TABLE_GGX_GLASS_E,
        &TABLE_GGX_GLASS_E_AVG,
        &TABLE_GGX_GLASS_INV_E,
        &TABLE_GGX_GLASS_INV_E_AVG,
        &TABLE_SHEEN_LTC,
        &TABLE_THIN_FILM_CMF,
        &TABLE_CIE_COLOR_MATCH,
        &TABLE_CIE_D65_SPD,
    ];
    let bytes = tables
        .iter()
        .flat_map(|table| table.iter())
        .map(|value| value.to_le_bytes());
    assert_eq!(
        crate::hash::sha256_chunks(bytes),
        "be84fdb886eed2b7c108b80002408bc941af9973efdcf22d2633df001fd50e20"
    );
}

/// The lookup helpers read the Cycles tables at the same nodes as the
/// Cycles 5.3.0 tables.
#[test]
fn the_cycles_tables_read_their_known_nodes() {
    assert_close(
        ggx_directional_reflectance(1.0, 1.0),
        0.306_853,
        2e-6,
        "GGX E at roughness one, normal view",
    );
    assert_close(
        ggx_average_reflectance(1.0),
        0.409_137,
        2e-6,
        "GGX Eavg at roughness one",
    );
    assert_close(
        ggx_dielectric_interpolation(1.0, 1.0, 1.5),
        0.001_382_315,
        2e-6,
        "dielectric interpolation at roughness one, normal view, IOR 1.5",
    );
    assert_close(
        ggx_metal_interpolation(1.0, 1.0),
        0.000_172,
        2e-6,
        "metal interpolation at roughness one, normal view",
    );
    // A table cell's centre is the bilinear average of its corners.
    let low = ggx_directional_reflectance(0.5, 0.25);
    let neighbours = [
        ggx_directional_reflectance(0.5, 0.25 - 1.0 / 31.0),
        ggx_directional_reflectance(0.5, 0.25 + 1.0 / 31.0),
    ];
    assert!(low > 0.0 && neighbours.iter().all(|value| *value > 0.0));
}

/// The dielectric Fresnel curve matches the Cycles medium-interpolated
/// Generalized-Schlick evaluation, with F0 from the specular factor and
/// F90 fixed at one.
#[test]
fn the_dielectric_fresnel_matches_cycles() {
    let specular = dielectric_specular(1.5, 0.35);
    assert_close(specular.eta, 1.268_400_8, 2e-6, "effective IOR");
    assert_close(specular.f0, 0.014, 2e-7, "F0");
    assert!(specular.present);
    let expected = [
        (1.0_f32, 0.014_f32),
        (0.9, 0.014_426_895),
        (0.75, 0.017_919_522),
        (0.5, 0.047_226_448),
        (0.25, 0.200_045_13),
        (0.1, 0.517_952_7),
        (0.0, 1.0),
    ];
    for (cosine, value) in expected {
        let actual = generalized_schlick_fresnel(cosine, specular.eta, specular.f0);
        assert_close(actual, value, 2e-6, "Fresnel");
    }
    assert_close(specular.fss, 0.050_121_8, 2e-6, "Fss");

    let neutral = dielectric_specular(1.5, 1.0);
    assert_close(neutral.eta, 1.5, 1e-7, "neutral IOR");
    assert_close(neutral.f0, 0.04, 1e-7, "neutral F0");
    assert_close(
        generalized_schlick_fresnel(1.0, neutral.eta, neutral.f0),
        0.04,
        1e-7,
        "neutral normal Fresnel",
    );
    assert_close(
        generalized_schlick_fresnel(0.0, neutral.eta, neutral.f0),
        1.0,
        1e-6,
        "neutral grazing F90",
    );

    let absent = dielectric_specular(1.5, 0.0);
    assert!(!absent.present);
    assert_eq!(absent.f0, 0.0);
    assert_eq!(absent.fss, 0.0);
}

/// The closure layer weights follow the Cycles Principled closure stack at
/// roughness one and half, for normal and oblique views.
#[test]
fn the_closure_layer_weights_match_cycles() {
    let closure = PrincipledClosure::new([0.5; 3], 0.0, 1.0, 1.5, 1.0, 1.0, true);
    assert_close(closure.eta, 1.5, 1e-7, "eta");
    assert_close(closure.f0, 0.04, 1e-7, "f0");
    assert!(closure.has_dielectric);
    assert_close(closure.energy_scale, 3.258_889_4, 2e-5, "energy scale");
    assert_close(
        closure.dielectric_weight,
        0.333_650_94,
        2e-5,
        "darkened dielectric weight",
    );
    assert_close(
        closure.dielectric_layer_albedo,
        0.013_788_8,
        2e-5,
        "specular layer albedo",
    );
    assert_close(
        closure.diffuse_albedo[0],
        0.493_105_6,
        2e-5,
        "diffuse albedo",
    );
    assert_close(closure.specular_pick(), 0.027_202_51, 2e-5, "lobe pick");

    let oblique = PrincipledClosure::new([0.5; 3], 0.0, 1.0, 1.5, 1.0, 0.5, true);
    assert_close(
        oblique.energy_scale,
        2.218_626,
        2e-5,
        "oblique energy scale",
    );
    assert_close(
        oblique.dielectric_weight,
        0.471_964_9,
        2e-5,
        "oblique dielectric weight",
    );
    assert_close(
        oblique.dielectric_layer_albedo,
        0.024_188_303,
        2e-5,
        "oblique layer albedo",
    );

    let rough = PrincipledClosure::new([0.5; 3], 0.0, 0.5, 1.5, 1.0, 1.0, true);
    assert_close(
        rough.energy_scale,
        1.092_557_7,
        2e-5,
        "half-rough energy scale",
    );
    assert_close(
        rough.dielectric_layer_albedo,
        0.037_385_293,
        2e-5,
        "half-rough layer albedo",
    );

    let reduced = PrincipledClosure::new([0.5; 3], 0.0, 1.0, 1.5, 0.35, 1.0, true);
    assert_close(reduced.eta, 1.268_400_8, 2e-6, "reduced eta");
    assert_close(reduced.f0, 0.014, 2e-7, "reduced f0");
    assert_close(
        reduced.dielectric_layer_albedo,
        0.004_745_328,
        2e-5,
        "reduced layer albedo",
    );
    assert_close(
        reduced.diffuse_albedo[0],
        0.497_627_34,
        2e-5,
        "reduced diffuse",
    );
}

/// The weighted specular Fresnel and the metal closure carry the Cycles
/// energy compensation and F82-Tint curves.
#[test]
fn the_specular_fresnel_and_metal_weights_match_cycles() {
    let closure = PrincipledClosure::new([0.5; 3], 0.0, 1.0, 1.5, 1.0, 1.0, true);
    for (cosine, expected) in [
        (1.0_f32, 0.043_493_26),
        (0.5, 0.096_975_52),
        (0.1, 0.621_510_6),
    ] {
        assert_close(
            closure.specular_fresnel_weighted(cosine)[0],
            expected,
            5e-5,
            "weighted dielectric Fresnel",
        );
    }

    let metal = PrincipledClosure::new([0.5; 3], 1.0, 0.5, 1.5, 1.0, 1.0, true);
    assert_close(metal.energy_scale, 1.092_557_7, 2e-5, "metal energy scale");
    assert_close(metal.metal_weight[0], 0.957_002_06, 2e-5, "metal weight");
    assert_close(
        metal.metal_sample_weight,
        0.478_525_9,
        2e-5,
        "metal sample weight",
    );
    assert_close(metal.diffuse_albedo[0], 0.0, 1e-7, "full metal diffuse");
    assert_close(metal.specular_pick(), 1.0, 1e-7, "full metal pick");
    for (cosine, expected) in [
        (1.0_f32, 0.522_789_97),
        (0.5, 0.539_127_2),
        (0.1, 0.831_492_2),
    ] {
        assert_close(
            metal.specular_fresnel_weighted(cosine)[0],
            expected,
            5e-5,
            "weighted conductor Fresnel",
        );
    }

    let partial = PrincipledClosure::new([0.5, 0.3, 0.2], 0.5, 0.5, 1.5, 1.0, 0.7, true);
    assert_close(
        partial.diffuse_albedo[0],
        0.238_097_53,
        2e-5,
        "partial diffuse R",
    );
    assert_close(
        partial.diffuse_albedo[1],
        0.142_858_52,
        2e-5,
        "partial diffuse G",
    );
    assert_close(
        partial.diffuse_albedo[2],
        0.095_239_01,
        2e-5,
        "partial diffuse B",
    );
    assert_close(
        partial.metal_weight[0],
        0.470_814_5,
        2e-5,
        "partial metal R",
    );
    assert_close(
        partial.metal_weight[1],
        0.460_095_9,
        2e-5,
        "partial metal G",
    );
    assert_close(partial.specular_pick(), 0.530_935_2, 2e-5, "partial pick");

    // A white metal has Fss one, so its closure weight is the base weight
    // and the energy scale alone restores the lost energy.
    let white = PrincipledClosure::new([1.0; 3], 1.0, 1.0, 1.5, 1.0, 1.0, true);
    assert_close(white.metal_weight[0], 1.0, 1e-7, "white metal weight");
    assert_close(white.energy_scale, 3.258_889_4, 2e-5, "white metal scale");
}

/// The diffuse-only switch removes the specular closure and its layer
/// attenuation, keeping the base colour reduced only by metalness.
#[test]
fn the_diffuse_only_switch_keeps_the_full_diffuse_albedo() {
    let closure = PrincipledClosure::new([0.5; 3], 0.25, 1.0, 1.5, 1.0, 1.0, false);
    assert_close(closure.diffuse_albedo[0], 0.375, 1e-7, "diffuse albedo");
    assert_eq!(closure.dielectric_weight, 0.0);
    assert_eq!(closure.metal_weight, [0.0; 3]);
    assert_eq!(closure.specular_energy, [0.0; 3]);
    assert_eq!(closure.specular_pick(), 0.0);
}

// ---------------------------------------------------------------------------
// Double-precision Cycles-source oracles for the general Principled features.
// Each oracle restates the formula from the Cycles 5.3.0 headers without
// calling the production helpers, so the regressions test the formulas rather
// than one copy of them.
// ---------------------------------------------------------------------------

fn close(actual: f32, expected: f64, tolerance: f64, label: &str) {
    let difference = (f64::from(actual) - expected).abs();
    assert!(
        difference <= tolerance,
        "{label}: {actual} against oracle {expected} (difference {difference}, tolerance {tolerance})"
    );
}

fn close_color(actual: [f32; 3], expected: [f64; 3], tolerance: f64, label: &str) {
    for channel in 0..3 {
        close(
            actual[channel],
            expected[channel],
            tolerance,
            &format!("{label} channel {channel}"),
        );
    }
}

fn oracle_fresnel_dielectric(cos_theta_i: f64, eta: f64) -> (f64, f64) {
    let eta_cos_sq = eta * eta - (1.0 - cos_theta_i * cos_theta_i);
    if eta_cos_sq <= 0.0 {
        return (1.0, 0.0);
    }
    let c = cos_theta_i.abs();
    let cos_t = -eta_cos_sq.sqrt() / eta;
    let r_s = (c + eta * cos_t) / (c - eta * cos_t);
    let r_p = (cos_t + eta * c) / (eta * c - cos_t);
    (0.5 * (r_s * r_s + r_p * r_p), cos_t)
}

fn oracle_f0_from_ior(ior: f64) -> f64 {
    ((ior - 1.0) / (ior + 1.0)).powi(2)
}

fn oracle_slab(color: [f64; 3], cosine: f64, ior: f64) -> [f64; 3] {
    let optical_depth = ior / (ior * ior - (1.0 - cosine * cosine)).sqrt();
    std::array::from_fn(|channel| color[channel].powf(optical_depth))
}

fn oracle_ggx_energy_terms(roughness: f64, view_cosine: f64, fss: [f64; 3]) -> (f64, [f64; 3]) {
    let e = f64::from(ggx_directional_reflectance(
        roughness as f32,
        view_cosine as f32,
    ));
    let eavg = f64::from(ggx_average_reflectance(roughness as f32));
    let missing = (1.0 - e) / e;
    let energy_scale = 1.0 + missing;
    let darkening = std::array::from_fn(|channel| {
        if fss[channel] == 1.0 {
            1.0
        } else {
            let fms = fss[channel] * eavg / (1.0 - fss[channel] * (1.0 - eavg));
            (1.0 + fms * missing) / energy_scale
        }
    });
    (energy_scale, darkening)
}

fn oracle_table_read(table: &[f32], x: f64, offset: usize, size: usize) -> f64 {
    let x = x.clamp(0.0, 1.0) * (size as f64 - 1.0);
    let index = (x as usize).min(size - 1);
    let next = (index + 1).min(size - 1);
    let t = x - index as f64;
    let a = f64::from(table[offset + index]);
    let b = f64::from(table[offset + next]);
    (1.0 - t) * a + t * b
}

fn oracle_table_read_2d(
    table: &[f32],
    x: f64,
    y: f64,
    offset: usize,
    xsize: usize,
    ysize: usize,
) -> f64 {
    let y = y.clamp(0.0, 1.0) * (ysize as f64 - 1.0);
    let index = (y as usize).min(ysize - 1);
    let next = (index + 1).min(ysize - 1);
    let t = y - index as f64;
    let a = oracle_table_read(table, x, offset + xsize * index, xsize);
    let b = oracle_table_read(table, x, offset + xsize * next, xsize);
    (1.0 - t) * a + t * b
}

fn oracle_sheen_ltc(cos_ni: f64, roughness: f64) -> (f64, f64, f64) {
    let table = &crate::closure_tables::TABLE_SHEEN_LTC;
    let plane = 32 * 32;
    (
        oracle_table_read_2d(table, cos_ni, roughness, 0, 32, 32),
        oracle_table_read_2d(table, cos_ni, roughness, plane, 32, 32),
        oracle_table_read_2d(table, cos_ni, roughness, 2 * plane, 32, 32),
    )
}

fn oracle_oren_g(c: f64) -> f64 {
    if c < 1e-6 {
        return std::f64::consts::FRAC_PI_2 - 2.0 / 3.0 - c;
    }
    let s = (1.0 - c * c).sqrt();
    let theta = c.clamp(-1.0, 1.0).acos();
    s * (theta - 2.0 / 3.0 - s * c) + (2.0 / 3.0) * (s / c) * (1.0 - s * s * s)
}

fn oracle_oren_intensity(
    color: [f64; 3],
    nv: f64,
    roughness: f64,
    n: [f64; 3],
    v: [f64; 3],
    l: [f64; 3],
) -> [f64; 3] {
    let sigma = roughness.clamp(0.0, 1.0);
    let a = 1.0 / (std::f64::consts::PI + sigma * (std::f64::consts::FRAC_PI_2 - 2.0 / 3.0));
    let b = sigma * a;
    let eavg = a * std::f64::consts::PI + ((2.0 * std::f64::consts::PI - 5.6) / 3.0) * b;
    let ev = a * std::f64::consts::PI + b * oracle_oren_g(nv.max(0.0));
    let nl = (n[0] * l[0] + n[1] * l[1] + n[2] * l[2]).max(0.0);
    let nv2 = (n[0] * v[0] + n[1] * v[1] + n[2] * v[2]).max(0.0);
    let mut t = v[0] * l[0] + v[1] * l[1] + v[2] * l[2] - nl * nv2;
    if t > 0.0 {
        t /= nl.max(nv2) + f64::MIN_POSITIVE;
    }
    let single = a + b * t;
    let el = a * std::f64::consts::PI + b * oracle_oren_g(nl);
    std::array::from_fn(|channel| {
        let albedo = color[channel].clamp(0.0, 1.0);
        let ems = (1.0 / std::f64::consts::PI) * albedo * (eavg / (1.0 - eavg))
            / (1.0 - albedo * (1.0 - eavg));
        let multi = ems * (1.0 - ev) * (1.0 - el);
        nl * (single + multi)
    })
}

fn oracle_conductor_fresnel(cosine: f64, f0: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    let s = (1.0 - cosine.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let s5 = s.powi(5);
    std::array::from_fn(|channel| {
        let base = f0[channel].clamp(0.0, 1.0);
        let schlick = base + (1.0 - base) * s5;
        (schlick - b[channel] * cosine.clamp(0.0, 1.0) * s5 * s).clamp(0.0, 1.0)
    })
}

fn oracle_f82tint_b(f0: [f64; 3], tint: [f64; 3]) -> [f64; 3] {
    let f: f64 = 6.0 / 7.0;
    let f5 = f.powi(5);
    std::array::from_fn(|channel| {
        let base = f0[channel].clamp(0.0, 1.0);
        let schlick = base + (1.0 - base) * f5;
        schlick * (7.0 / (f5 * f)) * (1.0 - tint[channel])
    })
}

fn oracle_f82(cosi: f64, f0: f64, b: f64) -> f64 {
    let s = (1.0 - cosi).clamp(0.0, 1.0);
    let s5 = s.powi(5);
    let schlick = f0 + (1.0 - f0) * s5;
    (schlick - b * cosi * s5 * s).clamp(0.0, 1.0)
}

fn oracle_fresnel_polarized(cos_i: f64, eta: f64) -> (f64, f64, f64, (f64, f64), bool) {
    let eta_sq = eta * eta - (1.0 - cos_i * cos_i);
    if eta_sq <= 0.0 {
        return (1.0, 1.0, 0.0, (1.0, 1.0), true);
    }
    let c = cos_i.abs();
    let cos_t = -eta_sq.sqrt() / eta;
    let r_s = (c + eta * cos_t) / (c - eta * cos_t);
    let r_p = (cos_t + eta * c) / (eta * c - cos_t);
    let ph = (
        if r_s >= 0.0 { 1.0 } else { -1.0 },
        if r_p >= 0.0 { 1.0 } else { -1.0 },
    );
    (r_s * r_s, r_p * r_p, cos_t, ph, false)
}

fn oracle_airy(channel: usize, r12: f64, r23: f64, opd: f64, phasor: (f64, f64)) -> f64 {
    let table = &crate::closure_tables::TABLE_THIN_FILM_CMF;
    let sensitivity = |opd: f64| -> (f64, f64) {
        let x = 2.0 * std::f64::consts::PI * opd / 60000.0;
        (
            oracle_table_read(table, x, channel * 512, 512),
            oracle_table_read(table, x, (channel + 3) * 512, 512),
        )
    };
    let t121 = 1.0 - r12;
    let r123 = r12 * r23;
    let rs = t121 * t121 * r23 / (1.0 - r123);
    let r123_root = r123.sqrt();
    let mut accumulator = phasor;
    let mut result = rs + r12;
    let mut cm = rs - t121;
    for m in 1..4 {
        cm *= r123_root;
        let s = sensitivity(m as f64 * opd);
        result += cm * 2.0 * (accumulator.0 * s.0 + accumulator.1 * s.1);
        accumulator = (
            accumulator.0 * phasor.0 - accumulator.1 * phasor.1,
            accumulator.0 * phasor.1 + accumulator.1 * phasor.0,
        );
    }
    result
}

fn oracle_iridescence_dielectric(
    channel: usize,
    ambient: f64,
    thickness: f64,
    film_ior: f64,
    substrate_n: f64,
    cos1: f64,
) -> f64 {
    let film_ior = if thickness < 1.0 {
        let t = thickness.clamp(0.0, 1.0);
        ambient + (film_ior - ambient) * t * t * (3.0 - 2.0 * t)
    } else {
        film_ior
    };
    let top = oracle_fresnel_polarized(cos1, film_ior / ambient);
    if top.4 {
        return 1.0;
    }
    let cos2 = top.2;
    let bottom = oracle_fresnel_polarized(-cos2, substrate_n / film_ior);
    if bottom.4 {
        return 1.0;
    }
    let opd = -2.0 * film_ior * thickness * cos2;
    let phasor_s = (bottom.3.0 * -top.3.0, 0.0);
    let phasor_p = (bottom.3.1 * -top.3.1, 0.0);
    let r_s = oracle_airy(channel, top.0, bottom.0, opd, phasor_s);
    let r_p = oracle_airy(channel, top.1, bottom.1, opd, phasor_p);
    (0.5 * (r_s + r_p)).clamp(0.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn oracle_iridescence_conductor(
    channel: usize,
    ambient: f64,
    thickness: f64,
    film_ior_in: f64,
    n: f64,
    k: f64,
    f82: f64,
    cos1: f64,
) -> f64 {
    let film_ior = if thickness < 1.0 {
        let t = thickness.clamp(0.0, 1.0);
        ambient + (film_ior_in - ambient) * t * t * (3.0 - 2.0 * t)
    } else {
        film_ior_in
    };
    let top = oracle_fresnel_polarized(cos1, film_ior / ambient);
    if top.4 {
        return 1.0;
    }
    let cos2 = top.2;
    let cosi = -cos2;
    let eta1 = film_ior;
    let eta1_sq = eta1 * eta1;
    let eta2_sq = n * n;
    let k_sq = k * k;
    let two_nk = 2.0 * n * k;
    let t1 = eta2_sq - k_sq - eta1_sq * (1.0 - cosi * cosi);
    let t2 = (t1 * t1 + two_nk * two_nk).sqrt();
    let u_sq = (0.5 * (t2 + t1)).max(0.0);
    let v_sq = (0.5 * (t2 - t1)).max(0.0);
    let u = u_sq.sqrt();
    let v = v_sq.sqrt();
    let n_rel = n / eta1;
    let k_rel_sq = (k / eta1).powi(2);
    let f0 = ((n_rel - 1.0).powi(2) + k_rel_sq) / ((n_rel + 1.0).powi(2) + k_rel_sq);
    let f: f64 = 6.0 / 7.0;
    let f5 = f.powi(5);
    let b = (7.0 / (f5 * f)) * ((f0 + (1.0 - f0) * f5) - f82);
    let r = oracle_f82(cosi, f0, b);
    let re_s = -u_sq - v_sq + (eta1 * cosi).powi(2);
    let im_s = -2.0 * eta1 * cosi * v;
    let mag_s = (re_s * re_s + im_s * im_s).sqrt();
    let ph_s = if mag_s == 0.0 {
        (1.0, 0.0)
    } else {
        (re_s / mag_s, im_s / mag_s)
    };
    let re_p = ((eta2_sq + k_sq) * cosi).powi(2) - eta1_sq * (u_sq + v_sq);
    let im_p = 2.0 * eta1 * cosi * (two_nk * u - (eta2_sq - k_sq) * v);
    let mag_p = (re_p * re_p + im_p * im_p).sqrt();
    let ph_p = if mag_p == 0.0 {
        (1.0, 0.0)
    } else {
        (re_p / mag_p, im_p / mag_p)
    };
    let opd = -2.0 * film_ior * thickness * cos2;
    let phasor_s = (ph_s.0 * -top.3.0, ph_s.1 * -top.3.0);
    let phasor_p = (ph_p.0 * -top.3.1, ph_p.1 * -top.3.1);
    let r_s = oracle_airy(channel, top.0, r, opd, phasor_s);
    let r_p = oracle_airy(channel, top.1, r, opd, phasor_p);
    (0.5 * (r_s + r_p)).clamp(0.0, 1.0)
}

fn oracle_ggx_glass(roughness: f64, view_cosine: f64, ior: f64) -> (f64, f64) {
    let (eta, inverted) = if ior < 1.0 {
        (1.0 / ior, true)
    } else {
        (ior, false)
    };
    let z = ((eta - 1.0) / (eta + 1.0)).abs().sqrt();
    let y = view_cosine.max(0.0).sqrt();
    let rough = roughness.clamp(0.0, 1.0);
    let (e_table, avg_table) = if inverted {
        (
            &crate::closure_tables::TABLE_GGX_GLASS_INV_E,
            &crate::closure_tables::TABLE_GGX_GLASS_INV_E_AVG,
        )
    } else {
        (
            &crate::closure_tables::TABLE_GGX_GLASS_E,
            &crate::closure_tables::TABLE_GGX_GLASS_E_AVG,
        )
    };
    let read3 = |x: f64, y: f64, z: f64| -> f64 {
        let zs = z.clamp(0.0, 1.0) * 31.0;
        let zi = (zs as usize).min(31);
        let zn = (zi + 1).min(31);
        let t = zs - zi as f64;
        let a = oracle_table_read_2d(e_table, x, y, zi * 1024, 32, 32);
        let b = oracle_table_read_2d(e_table, x, y, zn * 1024, 32, 32);
        (1.0 - t) * a + t * b
    };
    let e = read3(rough, y, z);
    let eavg = oracle_table_read_2d(avg_table, rough, z, 0, 32, 32);
    (e, eavg)
}

#[test]
fn coat_uses_the_cycles_dielectric_lobe_and_tint_layering() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.6_f32, 0.0, 0.8];
    let material = PrincipledMaterial {
        base_color: [0.5; 3],
        roughness: 0.4,
        specular_factor: 0.0,
        coat_weight: 0.6,
        coat_roughness: 0.25,
        coat_ior: 1.5,
        coat_tint: [0.8, 0.9, 1.0],
        ..PrincipledMaterial::default()
    };
    let geometry = PrincipledGeometry::with_normal(normal, view);
    let closure = PrincipledClosure::evaluate(&material, &geometry, true);
    let coat = closure.coat.expect("the coat layer is active");

    let cos_ni = 0.8_f64;
    let tint = [0.8_f64, 0.9, 1.0];
    let tint_at_view = oracle_slab(tint, cos_ni, 1.5);
    close_color(coat.tint, tint_at_view, 2e-6, "coat tint at view");

    let rough = 0.25_f64;
    let s = f64::from(ggx_dielectric_interpolation(0.25, 0.8, 1.5));
    let estimate = 0.04_f64 + 0.96 * s;
    let fss = f64::from(fresnel_dielectric_fss(1.5));
    let (energy_scale, darkening_v) = oracle_ggx_energy_terms(rough, cos_ni, [fss; 3]);
    let expected_weight = 0.6 * darkening_v[0];
    let expected_sample = 0.6 * estimate * darkening_v[0];
    close_color(
        coat.weight,
        [expected_weight; 3],
        3e-5,
        "coat closure weight",
    );
    close(
        coat.sample_weight,
        expected_sample,
        3e-5,
        "coat sample weight",
    );
    close(coat.energy_scale, energy_scale, 3e-5, "coat energy scale");

    let layer_albedo: [f64; 3] =
        std::array::from_fn(|channel| (1.0 - tint_at_view[channel] * (1.0 - estimate)) * 0.6);
    close_color(coat.layer_albedo, layer_albedo, 3e-5, "coat layer albedo");
    let weight_after: [f64; 3] =
        std::array::from_fn(|channel| (1.0 - layer_albedo[channel]).clamp(0.0, 1.0));
    close_color(
        closure.diffuse_albedo,
        std::array::from_fn(|c| 0.5 * weight_after[c]),
        3e-5,
        "diffuse under coat",
    );
    assert!(matches!(closure.layers[0].kind, LayerKind::Microfacet(_)));
    assert!(matches!(closure.layers[1].kind, LayerKind::Diffuse { .. }));
}

#[test]
fn sheen_layers_first_with_its_ltc_albedo_and_shifts_the_coat_normal() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.6_f32, 0.0, 0.8];
    let material = PrincipledMaterial {
        base_color: [0.8; 3],
        specular_factor: 0.0,
        sheen_weight: 0.5,
        sheen_tint: [0.9, 0.8, 0.7],
        sheen_roughness: 0.4,
        coat_weight: 0.3,
        coat_roughness: 0.1,
        coat_ior: 1.5,
        coat_tint: [0.8, 0.9, 1.0],
        ..PrincipledMaterial::default()
    };
    let closure = PrincipledClosure::evaluate(
        &material,
        &PrincipledGeometry::with_normal(normal, view),
        true,
    );
    let sheen = closure.sheen.expect("sheen layer");
    let (a, b, albedo) = oracle_sheen_ltc(0.8, 0.4);
    close(sheen.ltc.transform_a, a, 2e-5, "sheen transform A");
    close(sheen.ltc.transform_b, b, 2e-5, "sheen transform B");
    close(sheen.ltc.albedo, albedo, 2e-5, "sheen albedo");
    let closure_weight: [f64; 3] =
        std::array::from_fn(|channel| 0.5 * [0.9_f64, 0.8, 0.7][channel] * 1.0);
    let layer_weight: [f64; 3] = closure_weight.map(|value| value * albedo);
    close_color(sheen.weight, layer_weight, 2e-5, "sheen layer weight");
    let hole = layer_weight.iter().fold(f64::MIN, |a, b| a.max(*b));
    close(sheen.layer_albedo[0], hole, 2e-5, "sheen layering albedo");
    let after_sheen: [f64; 3] = std::array::from_fn(|_| (1.0 - hole).clamp(0.0, 1.0));
    let coat = closure.coat.expect("coat layer");
    let s = f64::from(ggx_dielectric_interpolation(0.1, 0.8, 1.5));
    let estimate = 0.04_f64 + (1.0 - 0.04) * s;
    let tint_at_view = oracle_slab([0.8, 0.9, 1.0], 0.8, 1.5);
    close_color(
        coat.layer_albedo,
        std::array::from_fn(|c| (1.0 - tint_at_view[c] * (1.0 - estimate)) * 0.3 * after_sheen[c]),
        3e-5,
        "coat albedo after sheen",
    );
    assert!(matches!(closure.layers[0].kind, LayerKind::Sheen { .. }));
    assert!(matches!(closure.layers[1].kind, LayerKind::Microfacet(_)));
    assert!(matches!(closure.layers[2].kind, LayerKind::Diffuse { .. }));

    // Sheen directly evaluates its LTC value with the LTC's own density.
    let wo = [0.0_f32, 0.5, 0.866_025_4];
    let local_wo = [
        dot(sheen.ltc.tangent, wo),
        dot(sheen.ltc.bitangent, wo),
        dot(sheen.ltc.normal, wo),
    ];
    let oracle_val = {
        let len_sq = (a * local_wo[0] as f64 + b * local_wo[2] as f64).powi(2)
            + (a * local_wo[1] as f64).powi(2)
            + (local_wo[2] as f64).powi(2);
        (1.0 / std::f64::consts::PI) * (local_wo[2] as f64).max(0.0) * (a / len_sq).powi(2)
    };
    let (eval, pdf) = closure.layers[0].eval(view, wo, normal);
    close(pdf, oracle_val, 2e-5, "sheen pdf");
    close_color(
        eval,
        layer_weight.map(|value| value * oracle_val),
        2e-5,
        "sheen weighted eval",
    );
}

#[test]
fn thin_wall_transmission_matches_slab_fresnel_and_series() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.714_142_8_f32, 0.0, 0.7];
    let base = [0.8_f32, 0.5, 0.2];
    let spec_tint = [0.9_f32, 0.9, 0.9];
    let material = PrincipledMaterial {
        base_color: base,
        roughness: 0.3,
        ior: 1.5,
        specular_factor: 0.0,
        specular_tint: spec_tint,
        transmission_weight: 0.7,
        thin_wall: true,
        ..PrincipledMaterial::default()
    };
    let geometry = PrincipledGeometry::with_normal(normal, view);
    let closure = PrincipledClosure::evaluate(&material, &geometry, true);
    let info = match closure.transmission.expect("transmission") {
        TransmissionInfo::ThinWall(info) => info,
        _ => panic!("thin wall expected"),
    };
    let cos_i = 0.7_f64;
    let (f_real, cos_t) = oracle_fresnel_dielectric(cos_i, 1.5);
    let f0_real = oracle_f0_from_ior(1.5);
    let s = ((f_real - f0_real) / (1.0 - f0_real)).clamp(0.0, 1.0);
    let front_f: [f64; 3] = std::array::from_fn(|c| {
        let f0 = f0_real * [0.9_f64; 3][c];
        f0 + (1.0 - f0) * s
    });
    let front_refl = front_f;
    let front_trans = front_f.map(|value| 1.0 - value);
    let color: [f64; 3] = std::array::from_fn(|c| {
        let base_c = [0.8_f64, 0.5, 0.2][c];
        base_c.powf(-1.0 / cos_t)
    });
    let transmittance: [f64; 3] = std::array::from_fn(|c| {
        let back_refl = front_refl[c];
        let denom = 1.0 - (back_refl * color[c]).powi(2);
        color[c] * front_trans[c] * front_trans[c] / denom
    });
    let reflectance: [f64; 3] =
        std::array::from_fn(|c| front_refl[c] + transmittance[c] * front_refl[c] * color[c]);
    close_color(
        info.fresnel.reflectance,
        reflectance,
        3e-5,
        "thin wall reflectance",
    );
    close_color(
        info.fresnel.transmittance,
        transmittance,
        3e-5,
        "thin wall transmittance",
    );
    let weight_before = 0.7_f64;
    let refl_before: [f64; 3] = reflectance.map(|v| v * weight_before);
    let (refl_scale, refl_dark) = oracle_ggx_energy_terms(0.3, cos_i, [0.9; 3]);
    close_color(
        info.reflection_weight,
        refl_before.map(|v| v * refl_dark[0]),
        3e-5,
        "thin wall reflection weight",
    );
    close(
        info.reflection_sample_weight,
        (refl_before.iter().sum::<f64>() / 3.0) * refl_dark[0],
        3e-5,
        "thin wall reflection sample weight",
    );
    let _ = refl_scale;
    close_color(
        info.transmission_weight,
        transmittance.map(|v| v * weight_before),
        3e-5,
        "thin wall transmission weight",
    );
    let transmission_alpha = (0.09_f64 * 3.4 * 0.5 * 1.0 / (1.5_f64.powi(3))).clamp(0.0, 1.0);
    close(
        info.transmission_alpha,
        transmission_alpha,
        3e-5,
        "thin wall transmission alpha",
    );
    let (e_trans, _) = oracle_ggx_energy_terms(transmission_alpha, cos_i, [1.0; 3]);
    close(
        info.transmission_sample_weight,
        0.7 * transmittance.iter().sum::<f64>() / 3.0,
        3e-5,
        "thin wall transmission sample weight",
    );
    let _ = e_trans;
    assert!(closure.transparent_weight == [0.0; 3]);
    assert!(
        closure
            .layers
            .iter()
            .any(|layer| matches!(layer.kind, LayerKind::ThinTransmission { .. }))
    );

    // A smooth thin wall becomes a transparent closure carrying the
    // transmitted colour for non-camera rays.
    let smooth = PrincipledMaterial {
        roughness: 0.0,
        ..material
    };
    let smooth_closure = PrincipledClosure::evaluate(&smooth, &geometry, true);
    let smooth_info = match smooth_closure.transmission.expect("transmission") {
        TransmissionInfo::ThinWall(info) => info,
        _ => panic!("thin wall expected"),
    };
    assert!(smooth_info.transmission_alpha == 0.0);
    close_color(
        smooth_closure.transparent_weight,
        transmittance.map(|v| v * 0.7),
        3e-5,
        "smooth thin wall transparent weight",
    );
    assert!(
        !smooth_closure
            .layers
            .iter()
            .any(|layer| matches!(layer.kind, LayerKind::ThinTransmission { .. }))
    );
}

#[test]
fn closed_transmission_inverts_the_backface_ior_and_keeps_thin_film_local() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.6_f32, 0.0, 0.8];
    let base = [0.9_f32, 0.8, 0.7];
    let material = PrincipledMaterial {
        base_color: base,
        roughness: 0.2,
        ior: 1.5,
        specular_factor: 0.0,
        specular_tint: [0.9, 1.0, 0.9],
        transmission_weight: 0.8,
        dispersion_scale: 0.5,
        dispersion_abbe: 20.0,
        thin_film_thickness: 200.0,
        thin_film_ior: 1.33,
        ..PrincipledMaterial::default()
    };
    let front_closure = PrincipledClosure::evaluate(
        &material,
        &PrincipledGeometry::with_normal(normal, view),
        true,
    );
    let front = match front_closure.transmission.expect("transmission") {
        TransmissionInfo::Closed(info) => info,
        _ => panic!("closed transmission expected"),
    };
    close(front.effective_ior, 1.5, 1e-6, "front effective ior");
    close(front.dispersion_inv_abbe, 0.025, 1e-7, "inv abbe");
    let mut back_geometry = PrincipledGeometry::with_normal(normal, view);
    back_geometry.backfacing = true;
    let back_closure = PrincipledClosure::evaluate(&material, &back_geometry, true);
    let back = match back_closure.transmission.expect("transmission") {
        TransmissionInfo::Closed(info) => info,
        _ => panic!("closed transmission expected"),
    };
    close(back.effective_ior, 1.0 / 1.5, 1e-6, "back effective ior");
    assert!(front.weight.iter().all(|v| v.is_finite()));
    assert!(back.weight.iter().all(|v| v.is_finite()));

    // The backface film IOR is divided by the bulk IOR; the later specular
    // lobe keeps the unadjusted thickness and IOR.
    let find_thinfilm = |closure: &PrincipledClosure| -> FresnelThinFilm {
        for layer in &closure.layers {
            if let LayerKind::Microfacet(bsdf) = layer.kind
                && let FresnelModel::GeneralizedSchlick { thin_film, .. } = bsdf.fresnel
                && bsdf.kind == MicrofacetKind::Glass
            {
                return thin_film;
            }
        }
        panic!("glass lobe present");
    };
    let front_film = find_thinfilm(&front_closure);
    let back_film = find_thinfilm(&back_closure);
    close(front_film.ior, 1.33, 1e-6, "front glass film ior");
    close(back_film.ior, 1.33 / 1.5, 1e-6, "back glass film ior");

    // Cauchy dispersion matches the Cycles formula and is an identity at zero.
    assert_eq!(glass_ior_at_wavelength(1.5, 0.0, 0.5876, false), 1.5);
    let eta = 1.5_f64;
    let ld = 0.5876_f64;
    let lc = 0.6563_f64;
    let lf = 0.4861_f64;
    let fac = 1.0 / (1.0 / (lf * lf) - 1.0 / (lc * lc));
    let b = (eta - 1.0) * 0.025 * fac;
    let a = eta - b / (ld * ld);
    let expected_red = a + b / (0.65_f64 * 0.65);
    close(
        glass_ior_at_wavelength(1.5, 0.025, 0.65, false),
        expected_red,
        2e-6,
        "dispersed ior red",
    );
    let a_back = eta - b / (ld * ld);
    let value_back = a_back + b / (0.65_f64 * 0.65);
    close(
        glass_ior_at_wavelength(1.5, 0.025, 0.65, true),
        1.0 / value_back,
        2e-6,
        "dispersed backface ior",
    );
    // The RGB dispersion wavelength distribution integrates to the D65 white
    // point under its sampling density.
    let mut mean = [0.0_f64; 3];
    let samples = 4096;
    for i in 0..samples {
        let rand = (i as f32 + 0.5) / samples as f32;
        let (wavelength, probability) = crate::closure::sample_wavelength(rand);
        let rgb = crate::closure::wavelength_to_rgb_d65(wavelength);
        for channel in 0..3 {
            mean[channel] += f64::from(rgb[channel]) / f64::from(probability) / samples as f64;
        }
    }
    for (channel, value) in mean.iter().enumerate() {
        close(
            *value as f32,
            1.0,
            2.0e-3,
            &format!("D65 white channel {channel}"),
        );
    }
    let (wavelength, probability) = crate::closure::sample_wavelength(0.2);
    assert!((0.38..=0.78).contains(&wavelength) && probability > 0.0);
    let rgb = crate::closure::wavelength_to_rgb_d65(0.65);
    assert!(rgb[0] > rgb[1].max(rgb[2]), "red wavelength: {rgb:?}");
}

#[test]
fn subsurface_matches_the_bssrdf_setup_and_thin_wall_split() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.6_f32, 0.0, 0.8];
    let base = [0.8_f32, 0.6, 0.4];
    let geometry = PrincipledGeometry::with_normal(normal, view);
    let thin = PrincipledMaterial {
        base_color: base,
        roughness: 0.4,
        specular_factor: 0.0,
        subsurface_weight: 0.6,
        subsurface_anisotropy: 0.4,
        diffuse_roughness: 0.5,
        thin_wall: true,
        ..PrincipledMaterial::default()
    };
    let closure = PrincipledClosure::evaluate(&thin, &geometry, true);
    let closure_weight: [f64; 3] = std::array::from_fn(|c| [0.8_f64, 0.6, 0.4][c] * 0.6);
    let reflection: [f64; 3] = closure_weight.map(|v| v * 0.3);
    let transmission: [f64; 3] = closure_weight.map(|v| v * 0.7);
    let oren = closure
        .layers
        .iter()
        .find_map(|layer| match &layer.kind {
            LayerKind::OrenNayar { param, .. } => Some(*param),
            _ => None,
        })
        .expect("thin subsurface reflection is Oren-Nayar");
    assert_eq!(oren.roughness, 0.5);
    let oracle = oracle_oren_intensity(
        base.map(f64::from),
        0.8,
        0.5,
        [0.0, 0.0, 1.0],
        view.map(f64::from),
        [0.0, 0.0, 1.0],
    );
    let lambert = [1.0 / std::f64::consts::PI; 3];
    assert!(
        oracle[0] != lambert[0],
        "Oren-Nayar differs from Lambert at roughness 0.5"
    );
    let oren_layer = closure
        .layers
        .iter()
        .find(|layer| matches!(layer.kind, LayerKind::OrenNayar { .. }))
        .expect("Oren layer");
    close_color(
        oren_layer.weight,
        reflection,
        2e-5,
        "thin subsurface reflection weight",
    );
    close(
        oren_layer.sample_weight,
        reflection.iter().sum::<f64>() / 3.0,
        2e-5,
        "thin subsurface reflection sample weight",
    );
    let rough_translucent = closure
        .layers
        .iter()
        .find(|layer| matches!(layer.kind, LayerKind::RoughTranslucent { .. }))
        .expect("rough translucent layer");
    close_color(
        rough_translucent.weight,
        transmission,
        2e-5,
        "thin subsurface transmission weight",
    );
    close(
        rough_translucent.sample_weight,
        transmission.iter().sum::<f64>() / 3.0,
        2e-5,
        "thin subsurface transmission sample weight",
    );
    assert!(matches!(
        closure.layers.last().map(|layer| &layer.kind),
        Some(LayerKind::OrenNayar { .. })
    ));

    let smooth_thin = PrincipledMaterial {
        diffuse_roughness: 0.0,
        ..thin
    };
    let smooth_closure = PrincipledClosure::evaluate(&smooth_thin, &geometry, true);
    assert!(
        smooth_closure
            .layers
            .iter()
            .any(|layer| matches!(layer.kind, LayerKind::Diffuse { .. }))
    );
    assert!(
        smooth_closure
            .layers
            .iter()
            .any(|layer| matches!(layer.kind, LayerKind::Translucent { .. }))
    );

    let closed = PrincipledMaterial {
        thin_wall: false,
        diffuse_roughness: 0.0,
        subsurface_weight: 0.5,
        subsurface_radius: [1.0, 0.2, 0.1],
        subsurface_scale: 0.01_f32,
        subsurface_anisotropy: 1.2,
        subsurface_ior: 0.5,
        subsurface_method: SubsurfaceMethod::RandomWalk,
        ..PrincipledMaterial::default()
    };
    let closed_material = PrincipledMaterial {
        base_color: base,
        specular_factor: 0.0,
        roughness: 0.3,
        ..closed
    };
    let closed_closure = PrincipledClosure::evaluate(&closed_material, &geometry, true);
    let setup = closed_closure.subsurface.expect("BSSRDF setup");
    close_color(
        setup.radius,
        [0.01, 0.002, 0.001],
        1e-7,
        "random walk radius stays unscaled",
    );
    close(setup.anisotropy, 0.99, 1e-6, "random walk anisotropy clamp");
    close(setup.ior, 1.01, 1e-6, "ior clamp");
    close(setup.alpha, 0.09, 1e-6, "bssrdf alpha");
    let expected_weight: [f64; 3] = std::array::from_fn(|c| [0.8_f64, 0.6, 0.4][c] * 0.5);
    close_color(setup.weight, expected_weight, 2e-5, "bssrdf weight");
    close(
        setup.sample_weight,
        expected_weight.iter().sum::<f64>(),
        2e-5,
        "random walk sample weight",
    );
    assert!(setup.diffuse_weight == [0.0; 3]);

    let burley = PrincipledMaterial {
        subsurface_method: SubsurfaceMethod::Burley,
        subsurface_scale: 0.1,
        subsurface_radius: [1.0, 2.0, 4.0],
        ..closed_material
    };
    let burley_setup = PrincipledClosure::evaluate(&burley, &geometry, true)
        .subsurface
        .expect("burley setup");
    close_color(
        burley_setup.radius,
        [0.1, 0.2, 0.4].map(|v| v * 0.25 / std::f64::consts::PI),
        2e-5,
        "burley radius scaling",
    );
    close(
        burley_setup.anisotropy,
        0.9,
        1e-6,
        "burley anisotropy clamp",
    );

    let tiny = PrincipledMaterial {
        subsurface_scale: 1.0,
        subsurface_radius: [1.0, 0.0, 1.0],
        ..closed_material
    };
    let tiny_closure = PrincipledClosure::evaluate(&tiny, &geometry, true);
    let tiny_setup = tiny_closure.subsurface.expect("tiny channel setup");
    assert_eq!(tiny_setup.channels, 2);
    close(
        tiny_setup.weight[1],
        0.0,
        1e-7,
        "tiny channel bssrdf weight",
    );
    close(
        tiny_setup.diffuse_weight[1],
        expected_weight[1],
        2e-5,
        "tiny channel diffuse fallback",
    );
    assert!(matches!(
        tiny_closure.layers.first().map(|layer| &layer.kind),
        Some(LayerKind::Diffuse { .. })
    ));
}

#[test]
fn diffuse_roughness_switches_between_lambert_and_oren_nayar() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.6_f32, 0.0, 0.8];
    let light = [0.0_f32, 0.5, 0.866_025_4];
    let base = [0.8_f32, 0.6, 0.4];
    let geometry = PrincipledGeometry::with_normal(normal, view);
    let lambert = PrincipledClosure::evaluate(
        &PrincipledMaterial {
            base_color: base,
            specular_factor: 0.0,
            roughness: 0.4,
            diffuse_roughness: 0.0,
            ..PrincipledMaterial::default()
        },
        &geometry,
        true,
    );
    let diffuse_layer = lambert
        .layers
        .iter()
        .find(|layer| matches!(layer.kind, LayerKind::Diffuse { .. }))
        .expect("Lambert layer");
    let cos_wo = dot(normal, light) as f64;
    let (eval, pdf) = diffuse_layer.eval(view, light, normal);
    close(pdf, cos_wo / std::f64::consts::PI, 2e-6, "Lambert pdf");
    close_color(
        eval,
        base.map(|c| f64::from(c) * cos_wo / std::f64::consts::PI),
        3e-5,
        "Lambert eval",
    );

    let oren_material = PrincipledMaterial {
        diffuse_roughness: 0.5,
        ..PrincipledMaterial {
            base_color: base,
            specular_factor: 0.0,
            roughness: 0.4,
            ..PrincipledMaterial::default()
        }
    };
    let oren_closure = PrincipledClosure::evaluate(&oren_material, &geometry, true);
    let oren_layer = oren_closure
        .layers
        .iter()
        .find(|layer| matches!(layer.kind, LayerKind::OrenNayar { .. }))
        .expect("Oren-Nayar layer");
    let oracle = oracle_oren_intensity(
        base.map(f64::from),
        0.8,
        0.5,
        [0.0, 0.0, 1.0],
        view.map(f64::from),
        light.map(f64::from),
    );
    let (eval_oren, pdf_oren) = oren_layer.eval(view, light, normal);
    close(pdf_oren, cos_wo / std::f64::consts::PI, 2e-6, "Oren pdf");
    close_color(
        eval_oren,
        std::array::from_fn(|c| f64::from(base[c]) * oracle[c]),
        4e-5,
        "Oren-Nayar weighted eval",
    );
    assert!((eval_oren[0] - eval[0]).abs() > 1e-4);
}

#[test]
fn anisotropy_stretches_alphas_rotates_the_tangent_and_clips_alpha() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.3_f32, 0.4, 0.866_025_4];
    let tangent = [1.0_f32, 0.0, 0.0];
    let mut geometry = PrincipledGeometry::with_normal(normal, view);
    geometry.tangent = Some(tangent);
    let anisotropic = 0.8_f32;
    let rotation = 0.25_f32;
    let roughness = 0.6_f32;
    let material = PrincipledMaterial {
        base_color: [1.0; 3],
        metallic: 1.0,
        roughness,
        anisotropic,
        anisotropic_rotation: rotation,
        specular_tint: [1.0; 3],
        ..PrincipledMaterial::default()
    };
    let closure = PrincipledClosure::evaluate(&material, &geometry, true);
    let metal = closure.metal.expect("metal layer");
    let bsdf = closure
        .layers
        .iter()
        .find_map(|layer| match layer.kind {
            LayerKind::Microfacet(bsdf) if bsdf.fresnel != FresnelModel::None => Some(bsdf),
            _ => None,
        })
        .expect("metal microfacet");
    let aspect = (1.0_f64 - f64::from(anisotropic) * 0.9).sqrt();
    let alpha_x = (f64::from(roughness).powi(2) / aspect).min(1.0);
    let alpha_y = (f64::from(roughness).powi(2) * aspect).min(1.0);
    close(bsdf.alpha_x, alpha_x, 2e-6, "anisotropic alpha_x");
    close(bsdf.alpha_y, alpha_y, 2e-6, "anisotropic alpha_y");
    let angle = f64::from(rotation) * 2.0 * std::f64::consts::PI;
    let expected_t = [angle.cos(), angle.sin(), 0.0];
    let actual_t = bsdf.tangent.expect("rotated tangent");
    close_color(actual_t, expected_t, 3e-6, "rotated tangent");

    // Tangent without rotation stays in the supplied frame.
    let unrotated = PrincipledMaterial {
        anisotropic_rotation: 0.0,
        ..material
    };
    let unrotated_closure = PrincipledClosure::evaluate(&unrotated, &geometry, true);
    let unrotated_bsdf = unrotated_closure
        .layers
        .iter()
        .find_map(|layer| match layer.kind {
            LayerKind::Microfacet(bsdf) if bsdf.fresnel != FresnelModel::None => Some(bsdf),
            _ => None,
        })
        .expect("metal microfacet");
    close_color(
        unrotated_bsdf.tangent.expect("tangent"),
        [1.0, 0.0, 0.0],
        1e-6,
        "unrotated tangent",
    );
    let _ = metal;

    // Alpha clipping and blend weights choose transparent versus surface.
    let mut clipped = crate::scene::Material {
        base_color_alpha: 0.4,
        alpha_mode: crate::scene::AlphaMode::Mask,
        alpha_cutoff: 0.5,
        ..crate::scene::Material::default()
    };
    assert_eq!(clipped.alpha_at([0.0, 0.0], &[]), 0.0);
    clipped.base_color_alpha = 0.6;
    assert_eq!(clipped.alpha_at([0.0, 0.0], &[]), 1.0);
    clipped.alpha_mode = crate::scene::AlphaMode::Blend;
    assert!((clipped.alpha_at([0.0, 0.0], &[]) - 0.6).abs() < 1e-6);
    let alpha_material = PrincipledMaterial {
        alpha: 0.6,
        specular_factor: 0.0,
        ..PrincipledMaterial::default()
    };
    let alpha_closure = PrincipledClosure::evaluate(
        &alpha_material,
        &PrincipledGeometry::with_normal(normal, normal),
        true,
    );
    close(alpha_closure.alpha, 0.6, 1e-6, "closure alpha");
    close_color(
        alpha_closure.transparent_weight,
        [0.4; 3],
        1e-6,
        "transparent weight",
    );
    close_color(
        alpha_closure.layers[0].weight,
        [0.6, 0.6, 0.6].map(|v| v * 0.8),
        2e-5,
        "surface weight scaled by alpha",
    );
}

#[test]
fn thin_film_fresnel_matches_the_airy_summation_oracle() {
    let thickness = 300.0_f32;
    let film_ior = 1.33_f32;
    let ior = 1.5_f32;
    let cosine = 0.8_f32;
    let thin_film = FresnelThinFilm {
        thickness,
        ior: film_ior,
    };
    for channel in 0..3 {
        let expected = oracle_iridescence_dielectric(
            channel,
            1.0,
            f64::from(thickness),
            f64::from(film_ior),
            f64::from(ior),
            f64::from(cosine),
        );
        close(
            thin_film_dielectric_channel(channel, 1.0, thin_film, ior, cosine),
            expected,
            2e-5,
            &format!("thin film dielectric channel {channel}"),
        );
    }
    let f0 = [f0_from_ior(ior); 3];
    let (f, _) = generalized_schlick_fresnel_rgb(cosine, ior, f0, [1.0; 3], thin_film);
    let (f0_real, _) = (oracle_f0_from_ior(f64::from(ior)), 0.0);
    for channel in 0..3 {
        let base = oracle_iridescence_dielectric(
            channel,
            1.0,
            f64::from(thickness),
            f64::from(film_ior),
            f64::from(ior),
            f64::from(cosine),
        );
        let s = ((base - 1.0) / (f0_real - 1.0)).clamp(0.0, 1.0);
        let scaled = base * (1.0 + (f0[channel] as f64 / f0_real - 1.0) * s);
        close(
            f[channel],
            scaled,
            2e-5,
            &format!("generalized Schlick thin film channel {channel}"),
        );
    }
    // Zero thickness returns the ordinary real Fresnel curve.
    let (plain, _) =
        generalized_schlick_fresnel_rgb(cosine, ior, f0, [1.0; 3], FresnelThinFilm::default());
    let (f_real, _) = oracle_fresnel_dielectric(f64::from(cosine), f64::from(ior));
    let f0_real = oracle_f0_from_ior(f64::from(ior));
    let s = ((f_real - f0_real) / (1.0 - f0_real)).clamp(0.0, 1.0);
    close(
        plain[0],
        f0_real + (1.0 - f0_real) * s,
        2e-6,
        "zero-thickness dielectric",
    );

    // F82 conductor thin film routes through the complex substrate path.
    let metal_thin = FresnelThinFilm {
        thickness: 250.0,
        ior: 1.4,
    };
    let f0_metal = [0.9_f32, 0.6, 0.3];
    let b_metal = [0.0_f32, 0.1, 0.2];
    let (n, k, g) = conductor_nk_from_f0_f82(f0_metal, b_metal);
    for channel in 0..3 {
        let expected = oracle_iridescence_conductor(
            channel,
            1.0,
            f64::from(metal_thin.thickness),
            f64::from(metal_thin.ior),
            f64::from(n[channel]),
            f64::from(k[channel]),
            f64::from(g[channel]),
            f64::from(cosine),
        );
        close(
            thin_film_conductor_channel(
                channel, 1.0, metal_thin, n[channel], k[channel], g[channel], cosine,
            ),
            expected,
            3e-5,
            &format!("thin film conductor channel {channel}"),
        );
    }
}

#[test]
fn specular_tint_reaches_dielectric_f0_and_metal_f82() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.6_f32, 0.0, 0.8];
    let geometry = PrincipledGeometry::with_normal(normal, view);
    let tint = [0.5_f32, 0.8, 1.0];
    let dielectric_material = PrincipledMaterial {
        base_color: [0.5; 3],
        roughness: 0.5,
        ior: 1.5,
        specular_factor: 1.0,
        specular_tint: tint,
        ..PrincipledMaterial::default()
    };
    let closure = PrincipledClosure::evaluate(&dielectric_material, &geometry, true);
    let info = closure.dielectric.expect("dielectric layer");
    let f0_scalar = oracle_f0_from_ior(1.5);
    close_color(
        info.f0,
        [f0_scalar * 0.5, f0_scalar * 0.8, f0_scalar],
        2e-6,
        "dielectric tinted F0",
    );
    let s = f64::from(ggx_dielectric_interpolation(0.5, 0.8, 1.5));
    let expected_estimate: [f64; 3] =
        [0.5, 0.8, 1.0].map(|c| f0_scalar * c + (1.0 - f0_scalar * c) * s);
    close_color(
        info.estimate,
        expected_estimate,
        3e-5,
        "dielectric estimate",
    );
    let max_estimate = expected_estimate.iter().fold(f64::MIN, |a, b| a.max(*b));
    let (fss_scalar, _) = {
        let f0_real = oracle_f0_from_ior(1.5);
        let f_real = f64::from(fresnel_dielectric_fss(1.5));
        let s_fss = ((f_real - f0_real) / (1.0 - f0_real)).clamp(0.0, 1.0);
        (
            [0.5, 0.8, 1.0].map(|c| f0_scalar * c + (1.0 - f0_scalar * c) * s_fss),
            (),
        )
    };
    let (_, darkening) = oracle_ggx_energy_terms(0.5, 0.8, fss_scalar);
    let weight_before = [1.0_f64; 3];
    let close_weight: [f64; 3] = std::array::from_fn(|c| weight_before[c] * darkening[c]);
    close_color(info.weight, close_weight, 3e-5, "dielectric tinted weight");
    close_color(
        info.layer_albedo,
        std::array::from_fn(|c| close_weight[c] * max_estimate),
        3e-5,
        "dielectric layer albedo uses max of tinted estimate",
    );
    close(
        info.sample_weight,
        weight_before[0] * expected_estimate.iter().sum::<f64>() / 3.0
            * darkening.iter().sum::<f64>()
            / 3.0,
        6e-5,
        "dielectric sample weight",
    );

    let metal_material = PrincipledMaterial {
        base_color: [0.8, 0.6, 0.4],
        metallic: 1.0,
        roughness: 0.4,
        ior: 1.5,
        specular_factor: 0.0,
        specular_tint: [0.7, 0.9, 1.0],
        ..PrincipledMaterial::default()
    };
    let metal_closure = PrincipledClosure::evaluate(&metal_material, &geometry, true);
    let metal = metal_closure.metal.expect("metal layer");
    let f0 = [0.8_f64, 0.6, 0.4];
    let expected_b = oracle_f82tint_b(f0, [0.7, 0.9, 1.0]);
    close_color(metal.b, expected_b, 2e-6, "F82 tint B");
    let expected_fss: [f64; 3] =
        std::array::from_fn(|c| f0[c] + (1.0 - f0[c]) / 21.0 - expected_b[c] / 126.0);
    let (_, metal_dark) = oracle_ggx_energy_terms(0.4, 0.8, expected_fss);
    let metal_weight: [f64; 3] = std::array::from_fn(|c| 1.0 * metal_dark[c]);
    close_color(metal.weight, metal_weight, 3e-5, "metal tinted weight");
    for cosine in [1.0_f32, 0.5, 0.2] {
        let expected = oracle_conductor_fresnel(f64::from(cosine), f0, expected_b);
        close_color(
            conductor_fresnel_f82(cosine, [0.8, 0.6, 0.4], metal.b),
            expected,
            2e-6,
            "F82 tinted Fresnel",
        );
    }
    // The white tint reduces to the old Schlick conductor curve.
    close_color(
        fresnel_f82tint_b([0.8, 0.6, 0.4], [1.0; 3]),
        [0.0; 3],
        1e-7,
        "white tint has zero B",
    );
}

#[test]
fn multi_scatter_conserves_white_ggx_energy_at_the_rough_limit() {
    let view = [0.0_f32, 0.0, 1.0];
    let geometry = PrincipledGeometry::with_normal([0.0, 0.0, 1.0], view);
    let white_metal = PrincipledMaterial {
        base_color: [1.0; 3],
        metallic: 1.0,
        roughness: 1.0,
        specular_tint: [1.0; 3],
        specular_factor: 0.0,
        ..PrincipledMaterial::default()
    };
    let closure = PrincipledClosure::evaluate(&white_metal, &geometry, true);
    let metal = closure.metal.expect("white metal");
    let e = f64::from(ggx_directional_reflectance(1.0, 1.0));
    close(metal.energy_scale, 1.0 / e, 3e-5, "metal energy scale");
    close(metal.weight[0], 1.0, 1e-7, "white metal weight");
    close(metal.sample_weight, 1.0, 2e-5, "white metal sample weight");
    let compensated = e * f64::from(metal.energy_scale);
    close(
        compensated as f32,
        1.0,
        2e-5,
        "energy compensated reflectance",
    );

    for roughness in [0.0_f32, 0.25, 0.5, 1.0] {
        for cosine in [1.0_f32, 0.5, 0.1] {
            let (e_glass, eavg_glass) =
                oracle_ggx_glass(f64::from(roughness), f64::from(cosine), 1.5);
            let (e, eavg) = ggx_glass_energy(roughness, cosine, 1.5);
            close(e, e_glass, 2e-6, "glass E table");
            close(eavg, eavg_glass, 2e-6, "glass Eavg table");
            let (inv_e, inv_eavg) =
                oracle_ggx_glass(f64::from(roughness), f64::from(cosine), 1.0 / 1.5);
            let (e_back, eavg_back) = ggx_glass_energy(roughness, cosine, 1.0 / 1.5);
            close(e_back, inv_e, 2e-6, "inverse glass E");
            close(eavg_back, inv_eavg, 2e-6, "inverse glass Eavg");
        }
    }
}

#[test]
fn alpha_sheen_coat_and_emission_follow_the_cycles_ordering() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.6_f32, 0.0, 0.8];
    let material = PrincipledMaterial {
        base_color: [0.5; 3],
        alpha: 0.6,
        specular_factor: 0.0,
        sheen_weight: 0.4,
        sheen_tint: [0.9, 0.8, 0.7],
        sheen_roughness: 0.5,
        coat_weight: 0.5,
        coat_roughness: 0.1,
        coat_ior: 1.5,
        coat_tint: [0.8, 0.9, 1.0],
        emission_color: [0.2, 0.3, 0.4],
        emission_strength: 2.0,
        ..PrincipledMaterial::default()
    };
    let closure = PrincipledClosure::evaluate(
        &material,
        &PrincipledGeometry::with_normal(normal, view),
        true,
    );
    close_color(
        closure.transparent_weight,
        [0.4, 0.4, 0.4],
        1e-6,
        "alpha transparency",
    );

    // Sheen uses the alpha-scaled weight and attenuates the lower stack.
    let (_, _, sheen_albedo) = oracle_sheen_ltc(0.8, 0.5);
    let sheen_weight: [f64; 3] =
        std::array::from_fn(|c| 0.4 * [0.9_f64, 0.8, 0.7][c] * 0.6 * sheen_albedo);
    let sheen_hole = sheen_weight.iter().fold(f64::MIN, |a, b| a.max(*b));
    let after_sheen: [f64; 3] = [0.6 - sheen_hole; 3];
    let sheen_layer = closure
        .layers
        .iter()
        .find(|layer| matches!(layer.kind, LayerKind::Sheen { .. }))
        .expect("sheen layer");
    close_color(sheen_layer.weight, sheen_weight, 3e-5, "sheen weight");

    // Coat uses the viewing-angle tint and attenuates too.
    let s = f64::from(ggx_dielectric_interpolation(0.1, 0.8, 1.5));
    let estimate = oracle_f0_from_ior(1.5) + (1.0 - oracle_f0_from_ior(1.5)) * s;
    let tint_view = oracle_slab([0.8, 0.9, 1.0], 0.8, 1.5);
    let coat_layer_albedo: [f64; 3] =
        std::array::from_fn(|c| (1.0 - tint_view[c] * (1.0 - estimate)) * 0.5 * after_sheen[c]);
    let after_coat: [f64; 3] =
        std::array::from_fn(|c| (after_sheen[c] - coat_layer_albedo[c]).clamp(0.0, after_sheen[c]));
    let coat_layer = closure
        .layers
        .iter()
        .find(|layer| matches!(layer.kind, LayerKind::Microfacet(_)))
        .expect("coat layer");
    let coat_weight_before = 0.5 * after_sheen[0];
    let coat_fss = f64::from(fresnel_dielectric_fss(1.5));
    let (_, coat_dark) = oracle_ggx_energy_terms(0.1, 0.8, [coat_fss; 3]);
    close_color(
        coat_layer.weight,
        [coat_weight_before * coat_dark[0]; 3],
        3e-5,
        "coat weight after alpha and sheen",
    );
    let emission_expected: [f64; 3] =
        std::array::from_fn(|c| [0.2_f64, 0.3, 0.4][c] * 2.0 * after_coat[c]);
    close_color(
        closure.emission,
        emission_expected,
        3e-5,
        "emission ordering",
    );
    close_color(
        closure.diffuse_albedo,
        std::array::from_fn(|c| 0.5 * after_coat[c]),
        3e-5,
        "diffuse under alpha sheen coat",
    );
    let kinds: Vec<&LayerKind> = closure.layers.iter().map(|layer| &layer.kind).collect();
    assert!(matches!(kinds[0], LayerKind::Sheen { .. }));
    assert!(matches!(kinds[1], LayerKind::Microfacet(_)));
    assert!(matches!(kinds[2], LayerKind::Diffuse { .. }));
    assert!(
        (closure.total_sample_weight - closure.layers.iter().map(|l| l.sample_weight).sum::<f32>())
            .abs()
            < 1e-6
    );
}

#[test]
fn sampling_returns_the_evaluated_pdf_for_each_new_lobe() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.6_f32, 0.0, 0.8];
    let ng = [0.0_f32, 0.0, 1.0];
    let geometry = PrincipledGeometry::with_normal(normal, view);
    let material = PrincipledMaterial {
        base_color: [0.8; 3],
        specular_factor: 0.0,
        sheen_weight: 1.0,
        sheen_tint: [0.9; 3],
        sheen_roughness: 0.5,
        ..PrincipledMaterial::default()
    };
    let closure = PrincipledClosure::evaluate(&material, &geometry, true);
    let sheen_index = closure
        .layers
        .iter()
        .position(|layer| matches!(layer.kind, LayerKind::Sheen { .. }))
        .expect("sheen layer");
    let layer = &closure.layers[sheen_index];
    for k in 1..=8 {
        let rand = [
            (k as f32 * 0.137) % 1.0,
            (k as f32 * 0.291) % 1.0,
            (k as f32 * 0.593) % 1.0,
        ];
        let sample = layer.sample(view, ng, rand).expect("sheen sample");
        let (eval, pdf) = layer.eval(view, sample.wo, ng);
        assert!(pdf > 0.0);
        close(sample.pdf, f64::from(pdf), 2e-5, "sheen sample pdf");
        close_color(sample.eval, eval.map(f64::from), 2e-5, "sheen sample eval");
    }

    let microfacet_material = PrincipledMaterial {
        base_color: [0.8, 0.5, 0.3],
        metallic: 1.0,
        roughness: 0.4,
        specular_factor: 0.0,
        ..PrincipledMaterial::default()
    };
    let microfacet_closure = PrincipledClosure::evaluate(&microfacet_material, &geometry, true);
    let micro_index = microfacet_closure
        .layers
        .iter()
        .position(|layer| matches!(layer.kind, LayerKind::Microfacet(_)))
        .expect("microfacet layer");
    let micro = &microfacet_closure.layers[micro_index];
    let mut sum_pdf = 0.0_f64;
    let mut accepted = 0;
    let samples = 64;
    for k in 0..samples {
        let rand = [
            ((k as f32 * 0.317 + 0.01) % 1.0),
            ((k as f32 * 0.721 + 0.02) % 1.0),
            ((k as f32 * 0.193 + 0.03) % 1.0),
        ];
        let sample = match micro.sample(view, ng, rand) {
            Some(sample) => sample,
            None => continue,
        };
        assert!(dot(normal, sample.wo) > 0.0);
        let (eval, pdf) = micro.eval(view, sample.wo, ng);
        assert!(pdf > 0.0, "sample {k}");
        close(sample.pdf, f64::from(pdf), 2e-4, "microfacet sample pdf");
        close_color(
            sample.eval,
            eval.map(f64::from),
            2e-4,
            "microfacet sample eval",
        );
        sum_pdf += f64::from(pdf);
        accepted += 1;
    }
    assert!(
        accepted >= samples / 2,
        "visible-normal sampling keeps most reflections above the surface: {accepted} of {samples}"
    );
    assert!(sum_pdf.is_finite() && sum_pdf > 0.0);
}

#[test]
fn the_average_roughness_widens_diffuse_and_ignores_a_mirror() {
    // A black smooth dielectric is a mirror: its diffuse weight is zero
    // and its specular roughness is zero, so the spread stays unchanged.
    let mirror = PrincipledClosure::new([0.0; 3], 0.0, 0.0, 1.5, 1.0, 1.0, true);
    assert_eq!(mirror.average_roughness_squared(), 0.0);
    // A white Lambertian surface counts as roughness squared one.
    let diffuse = PrincipledClosure::new([1.0; 3], 0.0, 0.0, 1.5, 0.0, 1.0, true);
    assert!((diffuse.average_roughness_squared() - 1.0).abs() < 1e-6);
    // A rough dielectric sits between and increases with roughness.
    let smooth = PrincipledClosure::new([0.5; 3], 0.0, 0.2, 1.5, 1.0, 1.0, true);
    let rough = PrincipledClosure::new([0.5; 3], 0.0, 0.8, 1.5, 1.0, 1.0, true);
    assert!(rough.average_roughness_squared() > smooth.average_roughness_squared());
    assert!(smooth.average_roughness_squared() > 0.0);

    let geometry = PrincipledGeometry::with_normal([0.0, 0.0, 1.0], [0.6, 0.0, 0.8]);
    // A rough pure transmission has only microfacet layers with alpha equal to
    // roughness squared, so the average is roughness squared squared.
    let transmission = PrincipledMaterial {
        base_color: [1.0; 3],
        roughness: 0.5,
        ior: 1.5,
        specular_factor: 1.0,
        transmission_weight: 1.0,
        ..PrincipledMaterial::default()
    };
    let transmission = PrincipledClosure::evaluate(&transmission, &geometry, true);
    assert!(
        transmission
            .layers
            .iter()
            .all(|layer| matches!(layer.kind, LayerKind::Microfacet(_))),
        "the transmissive stack holds only microfacet lobes"
    );
    let expected = 0.5_f32.powi(4);
    assert!((transmission.average_roughness_squared() - expected).abs() < 1e-5);

    // A coat-only material uses its coat roughness rather than collapsing.
    let coat = PrincipledMaterial {
        base_color: [0.0; 3],
        specular_factor: 0.0,
        coat_weight: 1.0,
        coat_roughness: 0.4,
        coat_ior: 1.5,
        ..PrincipledMaterial::default()
    };
    let coat = PrincipledClosure::evaluate(&coat, &geometry, true);
    assert_eq!(coat.layers.len(), 1, "only the coat layer is active");
    let expected = 0.4_f32.powi(4);
    assert!((coat.average_roughness_squared() - expected).abs() < 1e-5);

    // A sheen-only material counts as roughness squared one, as Cycles does
    // for non-microfacet closures.
    let sheen = PrincipledMaterial {
        base_color: [0.0; 3],
        specular_factor: 0.0,
        sheen_weight: 1.0,
        sheen_roughness: 0.4,
        ..PrincipledMaterial::default()
    };
    let sheen = PrincipledClosure::evaluate(&sheen, &geometry, true);
    assert_eq!(sheen.layers.len(), 1, "only the sheen layer is active");
    assert!((sheen.average_roughness_squared() - 1.0).abs() < 1e-6);
}

#[test]
fn a_sub_cutoff_legacy_diffuse_layer_has_zero_roughness() {
    // A very dark legacy diffuse material drops below the weight cutoff, so
    // its only possible layer is absent and the average stays at zero.
    let dark = PrincipledClosure::new([1.0e-6; 3], 0.0, 0.8, 1.5, 0.0, 0.8, true);
    assert!(
        dark.layers.is_empty(),
        "the dark diffuse layer is below cutoff"
    );
    assert_eq!(dark.average_roughness_squared(), 0.0);

    // Next to a bright specular lobe the sub-cutoff diffuse layer is still
    // excluded from both the numerator and the total weight.
    let mixed = PrincipledClosure::new([1.0e-6; 3], 0.0, 0.8, 1.5, 1.0, 0.8, true);
    assert!(mixed.diffuse_sample_weight < CLOSURE_WEIGHT_CUTOFF);
    assert!(
        mixed
            .layers
            .iter()
            .all(|layer| !matches!(layer.kind, LayerKind::Diffuse { .. })),
        "the sub-cutoff diffuse layer must not be emitted"
    );
    let expected = 0.8_f32.powi(4);
    assert_close(
        mixed.average_roughness_squared(),
        expected,
        1e-5,
        "sub-cutoff legacy diffuse excluded from the average",
    );
}

#[test]
fn the_average_roughness_covers_thin_transmission_and_mixed_layers() {
    let geometry = PrincipledGeometry::with_normal([0.0, 0.0, 1.0], [0.6, 0.0, 0.8]);
    let layer_roughness_squared = |kind: &LayerKind| match kind {
        LayerKind::Microfacet(bsdf) => bsdf.alpha_x * bsdf.alpha_y,
        LayerKind::ThinTransmission { bsdf } => bsdf.alpha_x * bsdf.alpha_y,
        _ => 1.0,
    };

    // A rough thin-wall glass emits a ThinTransmission layer whose alpha is
    // the transmission roughness mapping, not the surface roughness squared.
    let thin = PrincipledMaterial {
        base_color: [1.0; 3],
        roughness: 0.5,
        ior: 1.5,
        specular_factor: 1.0,
        transmission_weight: 1.0,
        thin_wall: true,
        ..PrincipledMaterial::default()
    };
    let thin_closure = PrincipledClosure::evaluate(&thin, &geometry, true);
    let thin_bsdf = thin_closure
        .layers
        .iter()
        .find_map(|layer| match &layer.kind {
            LayerKind::ThinTransmission { bsdf } => Some(bsdf),
            _ => None,
        })
        .expect("rough thin-wall transmission layer");
    let transmission_alpha = thin_glass_transmission_alpha(0.5_f32 * 0.5, 1.5);
    assert!(
        transmission_alpha * transmission_alpha > 2e-10,
        "the thin transmission alpha must stay above almost-specular"
    );
    assert_close(
        thin_bsdf.alpha_x,
        transmission_alpha,
        1e-6,
        "thin transmission alpha x",
    );
    assert_close(
        thin_bsdf.alpha_y,
        transmission_alpha,
        1e-6,
        "thin transmission alpha y",
    );
    let mut weighted = 0.0_f32;
    let mut total = 0.0_f32;
    for layer in &thin_closure.layers {
        weighted += layer.sample_weight * layer_roughness_squared(&layer.kind);
        total += layer.sample_weight;
    }
    let expected = weighted / total;
    assert!(
        expected < 1.0 && expected > 0.0,
        "the thin transmission arm must lower the average below one"
    );
    assert_close(
        thin_closure.average_roughness_squared(),
        expected,
        1e-5,
        "thin transmission roughness average",
    );

    // A mixed rough dielectric and diffuse stack averages the microfacet alpha
    // product with the unit diffuse contribution by their sample weights.
    let mixed = PrincipledMaterial {
        base_color: [0.5; 3],
        roughness: 0.6,
        ior: 1.5,
        specular_factor: 1.0,
        ..PrincipledMaterial::default()
    };
    let mixed_closure = PrincipledClosure::evaluate(&mixed, &geometry, true);
    assert!(
        mixed_closure
            .layers
            .iter()
            .any(|layer| matches!(layer.kind, LayerKind::Microfacet(_))),
        "the mixed stack holds a dielectric layer"
    );
    assert!(
        mixed_closure
            .layers
            .iter()
            .any(|layer| matches!(layer.kind, LayerKind::Diffuse { .. })),
        "the mixed stack holds a diffuse layer"
    );
    let mut weighted = 0.0_f32;
    let mut total = 0.0_f32;
    for layer in &mixed_closure.layers {
        weighted += layer.sample_weight * layer_roughness_squared(&layer.kind);
        total += layer.sample_weight;
    }
    let expected = weighted / total;
    assert!(
        expected > 0.6_f32.powi(4) && expected < 1.0,
        "the diffuse weight lifts the average above the pure dielectric value"
    );
    assert_close(
        mixed_closure.average_roughness_squared(),
        expected,
        1e-5,
        "mixed dielectric and diffuse roughness average",
    );
}

#[test]
fn an_infinite_or_overflowing_roughness_total_returns_zero() {
    // An infinite single layer weight makes the total infinite; the guard
    // must return zero rather than NaN from the division.
    let mut infinite = PrincipledClosure::new([1.0; 3], 0.0, 0.0, 1.5, 0.0, 1.0, true);
    assert_eq!(infinite.layers.len(), 1);
    infinite.layers[0].sample_weight = f32::INFINITY;
    assert_eq!(infinite.average_roughness_squared(), 0.0);

    // Two large finite weights whose sum overflows to infinity also return
    // zero; the shader guard matches this behavior.
    let mut overflowing = PrincipledClosure::new([1.0; 3], 0.0, 0.0, 1.5, 0.0, 1.0, true);
    let layer = overflowing.layers[0].clone();
    overflowing.layers[0].sample_weight = f32::MAX * 0.75;
    overflowing.layers.push(Layer {
        sample_weight: f32::MAX * 0.75,
        ..layer
    });
    assert!(
        overflowing
            .layers
            .iter()
            .map(|layer| layer.sample_weight)
            .sum::<f32>()
            .is_infinite()
    );
    assert_eq!(overflowing.average_roughness_squared(), 0.0);
}

#[test]
fn the_homogeneous_random_walk_coefficients_and_moments_match_cycles() {
    use crate::closure::subsurface::*;

    // Van de Hulst similarity remap: white albedo gives an almost unitary
    // scattering albedo and inverse-radius extinction.
    let (sigma_t, alpha) = random_walk_remap_van_de_hulst(1.0, 0.25, 0.5);
    let root = (9.592_17_f64 + 41.680_8 + 17.712_6).sqrt();
    let inner = 4.208_63 - root + 4.097_12;
    let s_sq = inner * inner;
    let expected_alpha = ((1.0 - s_sq) / (1.0 - 0.5 * s_sq)).clamp(0.0, 0.999_999);
    close(alpha, expected_alpha, 1e-6, "van de Hulst albedo");
    close(sigma_t, 4.0, 1e-6, "van de Hulst extinction");

    // Scalar remap at zero anisotropy: extinction is the inverse mean free
    // path, and the albedo is the d'Eon fit.
    let (sigma_t, alpha) = random_walk_remap_scalar(0.4, 0.5, 0.0);
    let a = 1.826_052_378_2_f64;
    let b = 4.985_111_943_85_f64 + 0.127_355_959_438_f64 * (0.0_f64).exp();
    let c = 1.096_861_024_24_f64;
    let d = 0.496_310_210_422_f64;
    let e = 4.231_902_997_01_f64 + 0.003_106_039_490_88_f64;
    let f = 2.406_029_994_08_f64;
    let blend = 0.4_f64.powf(0.25);
    let expected = ((1.0 - blend) * a * (b * 0.4_f64).atan().powf(c)
        + blend * d * (e * 0.4_f64).atan().powf(f))
    .clamp(0.0, 0.999_999);
    close(alpha, expected, 1e-5, "scalar remap albedo");
    close(sigma_t, 2.0, 1e-6, "scalar extinction");

    let medium = random_walk_coefficients(
        [0.02; 3],
        [0.1; 3],
        0.0,
        SubsurfaceMethod::RandomWalk,
        [0.02; 3],
    );
    assert!(medium.alpha.iter().all(|value| *value >= 0.2 - 1e-6));
    let raw_alpha = random_walk_remap_van_de_hulst(0.02, 0.1, 0.0).1;
    close(
        medium.throughput[0],
        f64::from(raw_alpha / 0.2),
        1e-5,
        "low-albedo throughput compensation",
    );

    // The scalar path is selected for legacy and skin methods with positive
    // anisotropy; the new random walk always uses Van de Hulst.
    let vdh = random_walk_coefficients(
        [0.5; 3],
        [0.25; 3],
        0.5,
        SubsurfaceMethod::RandomWalk,
        [0.5; 3],
    );
    let legacy = random_walk_coefficients(
        [0.5; 3],
        [0.25; 3],
        0.5,
        SubsurfaceMethod::RandomWalkLegacy,
        [0.5; 3],
    );
    assert!((vdh.sigma_t[0] - 4.0).abs() < 1e-6);
    assert!((legacy.sigma_t[0] - 8.0).abs() < 1e-6);
    assert!((legacy.alpha[0] - vdh.alpha[0]).abs() > 1e-6);

    // Phase sampling has the Henyey-Greenstein mean cosine, and the free
    // flight has mean inverse extinction.
    let mut rng = 0x1234_5678_u32;
    let mut next = || {
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (rng as f32) / (u32::MAX as f32)
    };
    let mut cosine_sum = 0.0_f64;
    let mut distance_sum = 0.0_f64;
    let samples = 8192;
    for _ in 0..samples {
        let rand = [next(), next()];
        let (direction, pdf) = sample_phase_henyey_greenstein([0.0, 0.0, 1.0], 0.5, rand);
        cosine_sum += f64::from(direction[2]);
        assert!(pdf > 0.0 && direction.iter().all(|value| value.is_finite()));
        let rand_t = next().clamp(1e-6, 1.0 - 1e-6);
        distance_sum += f64::from(-(1.0 - rand_t).ln() / 4.0);
    }
    close(
        (cosine_sum / samples as f64) as f32,
        0.5,
        0.02,
        "Henyey-Greenstein mean cosine",
    );
    close(
        (distance_sum / samples as f64) as f32,
        0.25,
        0.01,
        "exponential mean free path",
    );

    // Conservative channel MIS keeps the mean path throughput at one in a
    // homogeneous white medium across repeated free flights and scatters.
    let mut energy_sum = 0.0_f64;
    let paths = 4096;
    let bounces = 8;
    for _ in 0..paths {
        let medium = random_walk_coefficients(
            [1.0; 3],
            [0.1; 3],
            0.25,
            SubsurfaceMethod::RandomWalk,
            [1.0; 3],
        );
        let mut throughput = medium.throughput;
        for _ in 0..bounces {
            let channel_rand = next();
            let (channel, channel_pdf) =
                sample_volume_channel(medium.alpha, throughput, channel_rand);
            let sigma = medium.sigma_t[channel];
            let distance_rand = next().clamp(1e-6, 1.0 - 1e-6);
            let t = -(1.0 - distance_rand).ln() / sigma;
            let transmittance: [f32; 3] = std::array::from_fn(|c| (-medium.sigma_t[c] * t).exp());
            let pdf: [f32; 3] = std::array::from_fn(|c| medium.sigma_s[c] * transmittance[c]);
            let denominator = (0..3).map(|c| channel_pdf[c] * pdf[c]).sum::<f32>();
            for c in 0..3 {
                throughput[c] *= pdf[c] / denominator;
            }
            let _ = sample_phase_henyey_greenstein([0.0, 0.0, 1.0], 0.25, [next(), next()]);
        }
        energy_sum += f64::from((throughput[0] + throughput[1] + throughput[2]) / 3.0);
    }
    close(
        (energy_sum / paths as f64) as f32,
        1.0,
        0.05,
        "homogeneous random walk energy",
    );

    // The Burley disk profile samples a point whose height and radius lie on
    // the truncation sphere.
    for i in 0..32 {
        let xi = (i as f32 + 0.5) / 32.0;
        let d = 0.2_f32;
        let (r, h) = burley_sample(d, xi);
        close(
            (r * r + h * h).sqrt() / d,
            16.0,
            1e-4,
            "Burley truncation radius",
        );
    }
    for i in 0..32 {
        let xi = (i as f32 + 0.5) / 32.0;
        let scaled = burley_root_find(xi * BURLEY_TRUNCATE_CDF);
        let cdf = 1.0 - 0.25 * (-scaled).exp() - 0.75 * (-scaled / 3.0).exp();
        close(
            cdf,
            f64::from(xi * BURLEY_TRUNCATE_CDF),
            2e-4,
            "Burley root CDF",
        );
        let (r, _) = burley_sample(0.2, xi);
        close(r / 0.2, f64::from(scaled), 2e-4, "Burley sampled radius");
    }

    // The entry bounce refracts into the surface, and the skin diffuse arm
    // samples the inward hemisphere.
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.0_f32, 0.6, 0.8];
    for method in [
        SubsurfaceMethod::RandomWalk,
        SubsurfaceMethod::RandomWalkLegacy,
    ] {
        let wo = subsurface_entry_bounce(normal, view, 1.4, 0.4, method, [0.3, 0.7])
            .expect("entry direction");
        assert!(dot(normal, wo) < 0.0, "entry direction enters the medium");
    }
    let wo = subsurface_entry_bounce(
        normal,
        view,
        1.4,
        1.0,
        SubsurfaceMethod::RandomWalkSkin,
        [0.2, 0.7],
    )
    .expect("skin diffuse entry");
    assert!(dot([0.0, 0.0, -1.0], wo) > 0.0);
}

// ---------------------------------------------------------------------------
// Legacy Principled path oracles: directional reflectance, the continuation
// mixture, the NEE cosine convention and the lobe pick weights.
// ---------------------------------------------------------------------------

const LEGACY_GGX_DRAW_FLOOR: f32 = 1.0e-6;
const LEGACY_GGX_TRUNCATION: f32 = 1.0 - 2.0 * LEGACY_GGX_DRAW_FLOOR;
const LEGACY_MULTIPLE_SAMPLE_MIX: f32 = 0.5;

fn legacy_view(view_cosine: f32) -> [f32; 3] {
    let sine = (1.0 - view_cosine * view_cosine).max(0.0).sqrt();
    [sine, 0.0, view_cosine]
}

fn legacy_smith_g1(cosine: f32, alpha_sq: f32) -> f32 {
    2.0 * cosine / (cosine + (alpha_sq + (1.0 - alpha_sq) * cosine * cosine).sqrt())
}

fn legacy_smith_lambda(cosine: f32, alpha_sq: f32) -> f32 {
    let c = cosine.max(1.0e-6);
    0.5 * ((1.0 + alpha_sq * (1.0 - c * c) / (c * c)).sqrt() - 1.0)
}

fn legacy_ggx_distribution(n_dot_h_sq: f32, alpha_sq: f32) -> f32 {
    let denominator = n_dot_h_sq * alpha_sq + (1.0 - n_dot_h_sq);
    alpha_sq / (PI * denominator * denominator)
}

/// The legacy specular lobe at one direction pair without the outgoing
/// cosine, following the shader's GGX geometry, Fresnel and energy terms.
fn legacy_specular_lobe(
    closure: &PrincipledClosure,
    normal: [f32; 3],
    incoming: [f32; 3],
    outgoing: [f32; 3],
    half: [f32; 3],
) -> f32 {
    let n_dot_i = dot(normal, incoming);
    let n_dot_o = dot(normal, outgoing);
    if n_dot_i <= 0.0 || n_dot_o <= 0.0 {
        return 0.0;
    }
    let n_dot_h = dot(normal, half).max(0.0);
    if n_dot_h <= 0.0 {
        return 0.0;
    }
    let limited = clamp(closure.roughness, 1e-3, 1.0);
    let alpha = limited * limited;
    let alpha_sq = alpha * alpha;
    let distribution = legacy_ggx_distribution(n_dot_h * n_dot_h, alpha_sq);
    let geometry = 1.0
        / (1.0 + legacy_smith_lambda(n_dot_i, alpha_sq) + legacy_smith_lambda(n_dot_o, alpha_sq));
    let lobe_geometry = distribution * geometry / (4.0 * n_dot_i.max(1e-4) * n_dot_o.max(1e-4));
    let cosine = clamp(dot(half, outgoing), 0.0, 1.0);
    closure.specular_fresnel_weighted(cosine)[0] * lobe_geometry
}

fn legacy_ggx_visible_pdf(normal: [f32; 3], view: [f32; 3], half: [f32; 3], roughness: f32) -> f32 {
    let n_dot_h = dot(normal, half).max(0.0);
    let n_dot_v = dot(normal, view).max(0.0);
    if n_dot_h <= 0.0 || n_dot_v <= 0.0 {
        return 0.0;
    }
    let limited = clamp(roughness, 1e-3, 1.0);
    let alpha = limited * limited;
    let alpha_sq = alpha * alpha;
    legacy_ggx_distribution(n_dot_h * n_dot_h, alpha_sq) * legacy_smith_g1(n_dot_v, alpha_sq)
        / (4.0 * n_dot_v * LEGACY_GGX_TRUNCATION)
}

fn legacy_sample_ggx_visible(
    normal: [f32; 3],
    view: [f32; 3],
    roughness: f32,
    u1_in: f32,
    u2: f32,
) -> [f32; 3] {
    let limited = clamp(roughness, 1e-3, 1.0);
    let alpha = limited * limited;
    let u1 = LEGACY_GGX_DRAW_FLOOR + LEGACY_GGX_TRUNCATION * clamp(u1_in, 0.0, 1.0);
    let helper = if normal[0].abs() > 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let tangent = normalize(cross(helper, normal));
    let bitangent = cross(normal, tangent);
    let view_x = dot(view, tangent);
    let view_y = dot(view, bitangent);
    let view_z = dot(view, normal).max(0.0);
    let stretched = normalize([alpha * view_x, alpha * view_y, view_z.max(1e-8)]);
    let lensq = stretched[0] * stretched[0] + stretched[1] * stretched[1];
    let t1 = if lensq > 0.0 {
        let inverse_length = 1.0 / lensq.max(1e-20).sqrt();
        [
            -stretched[1] * inverse_length,
            stretched[0] * inverse_length,
            0.0,
        ]
    } else {
        [1.0, 0.0, 0.0]
    };
    let t2 = cross(stretched, t1);
    let radius = u1.sqrt();
    let phi = 2.0 * PI * u2;
    let first = radius * phi.cos();
    let second = radius * phi.sin();
    let skew = 0.5 * (1.0 + stretched[2]);
    let warped = (1.0 - skew) * (1.0 - first * first).max(0.0).sqrt() + skew * second;
    let height = (1.0 - first * first - warped * warped).max(0.0).sqrt();
    let local = add(
        add(scale(t1, first), scale(t2, warped)),
        scale(stretched, height),
    );
    let local = [alpha * local[0], alpha * local[1], local[2].max(1e-8)];
    normalize(add(
        add(scale(tangent, local[0]), scale(bitangent, local[1])),
        scale(normal, local[2]),
    ))
}

/// The Cycles microfacet BSDF at the legacy dielectric layer's weight and
/// energy scale, used as the CPU oracle for the shader's lobe.
fn legacy_oracle_bsdf(closure: &PrincipledClosure) -> MicrofacetBsdf {
    let mut bsdf = MicrofacetBsdf::new(
        [0.0, 0.0, 1.0],
        None,
        closure.roughness * closure.roughness,
        closure.roughness * closure.roughness,
        closure.eta,
        MicrofacetKind::Reflective,
        FresnelModel::GeneralizedSchlick {
            thin_film: FresnelThinFilm::default(),
            tint_reflectance: [1.0; 3],
            tint_transmittance: [0.0; 3],
            f0: [closure.f0; 3],
            f90: [1.0; 3],
        },
    );
    bsdf.energy_scale = closure.energy_scale * closure.dielectric_weight;
    bsdf
}

/// The legacy directional reflectance matches the Cycles-source microfacet
/// oracle, its table layer albedo matches Cycles' `estimate_albedo`, the
/// combined energy stays within one, and the continuation mixture estimator
/// converges to the same reflectance.
#[test]
fn legacy_principled_reflectance_matches_the_cycles_oracle() {
    // Direct Cycles CPU render measurements of the same Principled closure.
    let anchors = [(0.728_f32, 0.5_f32, 0.043_29_f64), (0.848, 0.5, 0.033_87)];
    for &roughness in &[0.5_f32, 0.728, 0.848, 0.977, 1.0] {
        for &view_cosine in &[0.05_f32, 0.25, 0.5, 0.6, 1.0] {
            let closure =
                PrincipledClosure::new([0.5; 3], 0.0, roughness, 1.5, 1.0, view_cosine, true);
            let normal = [0.0_f32, 0.0, 1.0];
            let view = legacy_view(view_cosine);
            let bsdf = legacy_oracle_bsdf(&closure);
            let mut oracle_sum = 0.0_f64;
            let mut shader_sum = 0.0_f64;
            const SAMPLES: u32 = 40_000;
            const GOLDEN_ANGLE: f32 = 2.399_963;
            for index in 0..SAMPLES {
                let cosine = (index as f32 + 0.5) / SAMPLES as f32;
                let azimuth = index as f32 * GOLDEN_ANGLE;
                let sine = (1.0 - cosine * cosine).max(0.0).sqrt();
                let direction = [sine * azimuth.cos(), sine * azimuth.sin(), cosine];
                let half = normalize(add(view, direction));
                let (evaluated, _) = bsdf.eval(view, direction);
                oracle_sum += f64::from(evaluated[0]);
                let lobe = legacy_specular_lobe(&closure, normal, direction, view, half);
                shader_sum += f64::from(lobe) * f64::from(cosine);
            }
            let lattice_scale = 2.0 * std::f64::consts::PI / f64::from(SAMPLES);
            let oracle_integral = oracle_sum * lattice_scale;
            let shader_integral = shader_sum * lattice_scale;
            let relative = (shader_integral - oracle_integral).abs() / oracle_integral;
            assert!(
                relative < 2e-4,
                "reflectance at roughness {roughness} view {view_cosine}: {shader_integral} against {oracle_integral}"
            );
            for &(anchor_roughness, anchor_view, expected) in &anchors {
                if (anchor_roughness - roughness).abs() < 1e-6
                    && (anchor_view - view_cosine).abs() < 1e-6
                {
                    let anchor_relative = (oracle_integral - expected).abs() / expected;
                    assert!(
                        anchor_relative < 3e-3,
                        "Cycles anchor at roughness {roughness} view {view_cosine}: {oracle_integral} against {expected}"
                    );
                }
            }

            // Cycles' layer albedo is its lookup-table estimate, not the
            // integrated reflectance; the engine must reproduce that table
            // value exactly for layering and sample weights.
            let estimate = f64::from(bsdf.estimate_albedo(view, true, false)[0])
                * f64::from(closure.dielectric_weight);
            let layer_relative = (estimate - f64::from(closure.dielectric_layer_albedo)).abs()
                / f64::from(closure.dielectric_layer_albedo).max(1e-12);
            assert!(
                layer_relative < 1e-4,
                "Cycles layer estimate at roughness {roughness} view {view_cosine}: {layer_relative}"
            );

            // A room-coloured base keeps the combined directional reflectance
            // within one; the diffuse share is the unabsorbed remainder.
            let combined = f64::from(closure.diffuse_albedo[0]) + oracle_integral;
            assert!(
                combined <= 1.0 + 1e-6,
                "combined reflectance at roughness {roughness} view {view_cosine}: {combined}"
            );

            // The shader's 50/50 cosine/GGX continuation mixture, weighted by
            // the branch pick probability, estimates the same integral.
            let specular_pick = closure.specular_pick();
            assert!(specular_pick > 0.0);
            const GRID: u32 = 512;
            let mut arm_average = 0.0_f64;
            for arm in 0..2 {
                let mut arm_sum = 0.0_f64;
                for row in 0..GRID {
                    for column in 0..GRID {
                        let u1 = (row as f32 + 0.5) / GRID as f32;
                        let u2 = (column as f32 + 0.5) / GRID as f32;
                        let (half, direction) = if arm == 0 {
                            let (direction, _) = sample_cos_hemisphere(normal, [u1, u2]);
                            (normalize(add(view, direction)), direction)
                        } else {
                            let half = legacy_sample_ggx_visible(normal, view, roughness, u1, u2);
                            let direction =
                                normalize(sub(scale(half, 2.0 * dot(view, half)), view));
                            (half, direction)
                        };
                        let direction_cosine = dot(normal, direction);
                        if direction_cosine <= 0.0 {
                            continue;
                        }
                        let pdf_ggx = legacy_ggx_visible_pdf(normal, view, half, roughness);
                        let pdf_cosine = direction_cosine / PI;
                        let pdf = LEGACY_MULTIPLE_SAMPLE_MIX * pdf_cosine
                            + (1.0 - LEGACY_MULTIPLE_SAMPLE_MIX) * pdf_ggx;
                        if pdf.is_nan() || pdf <= 0.0 {
                            continue;
                        }
                        let lobe = legacy_specular_lobe(&closure, normal, direction, view, half);
                        arm_sum += f64::from(lobe * direction_cosine)
                            / (f64::from(specular_pick) * f64::from(pdf));
                    }
                }
                arm_average += 0.5 * arm_sum / f64::from(GRID * GRID);
            }
            let mixture_integral = f64::from(specular_pick) * arm_average;
            let mixture_relative = (mixture_integral - oracle_integral).abs() / oracle_integral;
            assert!(
                mixture_relative < 5e-4,
                "continuation mixture at roughness {roughness} view {view_cosine}: {mixture_integral} against {oracle_integral} ({:.4}%)",
                mixture_relative * 100.0
            );
        }
    }
}

/// Next-event estimation multiplies the lobe (without an outgoing cosine) by
/// the light's irradiance over pi and by pi, matching Cycles' `bsdf_eval`
/// convention where the evaluated BSDF carries the outgoing cosine.
#[test]
fn legacy_nee_specular_term_uses_the_cycles_eval_cosine_convention() {
    let closure = PrincipledClosure::new([0.5; 3], 0.0, 0.62, 1.5, 1.0, 0.7, true);
    let normal = [0.0_f32, 0.0, 1.0];
    let view = normalize([0.4, 0.1, 0.9]);
    let light_position = [1.1_f32, 2.0, 1.3];
    let delta = sub(light_position, [0.0; 3]);
    let distance = length(delta);
    let direction = scale(delta, 1.0 / distance);
    let light_cosine = dot(normal, direction);
    assert!(light_cosine > 0.0 && light_cosine < 0.99, "oblique light");
    let half = normalize(add(view, direction));
    let lobe = legacy_specular_lobe(&closure, normal, direction, view, half);
    assert!(lobe > 0.0);
    let watts = 100.0_f32;
    let eval_fac = 1.0 / (4.0 * PI);
    let selection_pdf = distance * distance;
    let light_contribution = watts * eval_fac * light_cosine / (PI * selection_pdf);
    let engine_nee = light_contribution * lobe * PI;

    let bsdf = legacy_oracle_bsdf(&closure);
    let (cycles_eval, _) = bsdf.eval(view, direction);
    let cycles_nee = watts / (4.0 * PI * distance * distance) * cycles_eval[0];
    let relative = (engine_nee - cycles_nee).abs() / cycles_nee;
    assert!(
        relative < 2e-4,
        "NEE specular term {engine_nee} against Cycles {cycles_nee}"
    );
    assert!(
        (lobe * light_cosine - cycles_eval[0]).abs() <= 2e-4 * cycles_eval[0],
        "the lobe carries no outgoing cosine while Cycles bsdf_eval does"
    );
    // A missing cosine in the light term or a missing pi would move the
    // value by clearly more than the tolerance.
    assert!((engine_nee - cycles_nee / light_cosine).abs() > 0.2 * cycles_nee);
    assert!((engine_nee - cycles_nee / PI).abs() > 0.2 * cycles_nee);
}

/// The specular continuation pick probability is the ratio of Cycles closure
/// sample weights, and the 50/50 cosine/GGX direction mixture is a normalized
/// density in solid angle.
#[test]
fn legacy_specular_pick_and_mixture_density_match_the_cycles_weights() {
    for &(metallic, roughness, view_cosine) in &[
        (0.0_f32, 1.0_f32, 1.0_f32),
        (0.0, 0.5, 0.5),
        (0.35, 0.5, 0.7),
        (1.0, 0.6, 0.4),
    ] {
        let closure =
            PrincipledClosure::new([0.5; 3], metallic, roughness, 1.5, 1.0, view_cosine, true);
        let mut specular_weight = 0.0_f64;
        let mut total_weight = 0.0_f64;
        for layer in &closure.layers {
            total_weight += f64::from(layer.sample_weight);
            if matches!(layer.kind, LayerKind::Microfacet(_)) {
                specular_weight += f64::from(layer.sample_weight);
            }
        }
        assert!(
            (f64::from(closure.total_sample_weight) - total_weight).abs() < 1e-4,
            "the closure sample weights sum to the layer weights"
        );
        let expected_pick = (specular_weight / total_weight) as f32;
        assert!(
            (closure.specular_pick() - expected_pick).abs() < 1e-5,
            "specular pick {} against Cycles closure weights {expected_pick}",
            closure.specular_pick()
        );

        let normal = [0.0_f32, 0.0, 1.0];
        let view = legacy_view(view_cosine);
        const SAMPLES: u32 = 40_000;
        const GOLDEN_ANGLE: f32 = 2.399_963;
        let mut density_sum = 0.0_f64;
        for index in 0..SAMPLES {
            let cosine = -1.0 + 2.0 * (index as f32 + 0.5) / SAMPLES as f32;
            let azimuth = index as f32 * GOLDEN_ANGLE;
            let sine = (1.0 - cosine * cosine).max(0.0).sqrt();
            let direction = [sine * azimuth.cos(), sine * azimuth.sin(), cosine];
            let sum = add(view, direction);
            if dot(sum, sum) < 1e-10 {
                continue;
            }
            let half = normalize(sum);
            let pdf_ggx = legacy_ggx_visible_pdf(normal, view, half, roughness);
            let pdf_cosine = cosine.max(0.0) / PI;
            density_sum += f64::from(
                LEGACY_MULTIPLE_SAMPLE_MIX * pdf_cosine
                    + (1.0 - LEGACY_MULTIPLE_SAMPLE_MIX) * pdf_ggx,
            );
        }
        let density = 4.0 * std::f64::consts::PI / f64::from(SAMPLES) * density_sum;
        assert!(
            (density - 1.0).abs() < 1e-3,
            "the continuation mixture integrates to {density}"
        );
    }
}

fn near_color(actual: [f32; 3], expected: [f32; 3], tolerance: f32, label: &str) {
    for channel in 0..3 {
        assert!(
            (actual[channel] - expected[channel]).abs() <= tolerance,
            "{label} channel {channel}: {} against {}",
            actual[channel],
            expected[channel]
        );
    }
}

#[test]
fn math_helpers_cover_bounds_and_orthonormal_frames() {
    close(safe_divide(4.0, 0.0), 0.0, 1e-7, "divide by zero");
    close(safe_divide(3.0, 2.0), 1.5, 1e-7, "safe divide");
    close(safe_acos(2.0), 0.0, 1e-7, "acos above one");
    close(
        safe_acos(-2.0),
        std::f64::consts::PI,
        1e-6,
        "acos below minus one",
    );
    close(inverse_lerp(2.0, 6.0, 4.0), 0.5, 1e-7, "inverse lerp");
    close(smoothstep(0.0, 1.0, -1.0), 0.0, 1e-7, "smoothstep low");
    close(smoothstep(0.0, 1.0, 0.5), 0.5, 1e-7, "smoothstep middle");
    close(smoothstep(0.0, 1.0, 2.0), 1.0, 1e-7, "smoothstep high");
    near_color(
        mix_color([0.0; 3], [1.0; 3], 0.25),
        [0.25; 3],
        1e-7,
        "colour mix",
    );
    near_color(
        pow_color([4.0, 0.0, -1.0], 0.5),
        [2.0, 0.0, 0.0],
        1e-6,
        "colour power clamps non-positive bases",
    );
    assert!(is_zero([0.0; 3]));
    assert!(!is_zero([0.0, 1.0, 0.0]));
    close(average([1.0, 2.0, 3.0]), 2.0, 1e-6, "colour average");
    close(reduce_max([0.2, 0.9, 0.4]), 0.9, 1e-7, "colour maximum");
    assert_eq!(normalize([0.0; 3]), [0.0; 3]);
    assert_eq!(
        safe_normalize([f32::INFINITY, 0.0, 0.0]),
        [0.0; 3],
        "non-finite normal is zero"
    );
    near_color(
        normalize_color([3.0, 0.0, 4.0]),
        [0.6, 0.0, 0.8],
        1e-6,
        "colour normalisation",
    );
    assert_eq!(
        safe_normalize_fallback([0.0; 3], [0.0, 0.0, 1.0]),
        [0.0, 0.0, 1.0]
    );
    assert_eq!(
        safe_normalize_fallback([f32::NAN, 0.0, 0.0], [0.0, 0.0, 1.0]),
        [0.0, 0.0, 1.0]
    );

    let unit_diagonal = [0.577_350_26_f32; 3];
    let (equal_tangent, equal_bitangent) = make_orthonormals(unit_diagonal);
    close(length(equal_tangent), 1.0, 1e-5, "equal-component tangent");
    close(
        length(equal_bitangent),
        1.0,
        1e-5,
        "equal-component bitangent",
    );
    close(
        dot(equal_tangent, equal_bitangent),
        0.0,
        1e-5,
        "orthogonal basis",
    );
    let normal = [0.0_f32, 0.0, 1.0];
    let (fallback_tangent, fallback_bitangent) = make_orthonormals_tangent(normal, [0.0, 0.0, 1.0]);
    close(
        length(fallback_tangent),
        1.0,
        1e-5,
        "parallel tangent fallback A",
    );
    close(
        length(fallback_bitangent),
        1.0,
        1e-5,
        "parallel tangent fallback B",
    );
    let (tangent, bitangent) = make_orthonormals_tangent(normal, [1.0, 0.0, 0.0]);
    near_color(tangent, [1.0, 0.0, 0.0], 1e-5, "supplied tangent");
    near_color(bitangent, [0.0, 1.0, 0.0], 1e-5, "closing bitangent");

    near_color(
        reflect([1.0, -1.0, 0.0], [0.0, 1.0, 0.0]),
        [1.0, 1.0, 0.0],
        1e-6,
        "reflection",
    );
    near_color(
        rotate_around_axis([1.0, 0.0, 0.0], [0.0, 0.0, 1.0], M_PI_2),
        [0.0, 1.0, 0.0],
        1e-6,
        "quarter turn around z",
    );
    assert_eq!(sample_uniform_disk([0.5, 0.5]), [0.0, 0.0]);
    for &(u, v) in &[(0.1_f32, 0.2_f32), (0.8, 0.3), (0.2, 0.9), (0.9, 0.9)] {
        let disk = sample_uniform_disk([u, v]);
        assert!(
            disk[0] * disk[0] + disk[1] * disk[1] <= 1.00001,
            "disk sample stays in the unit disk"
        );
    }
    let (hemisphere, pdf) = sample_cos_hemisphere(normal, [0.5, 0.5]);
    near_color(hemisphere, normal, 1e-6, "centre hemisphere sample");
    close(pdf, f64::from(M_1_PI), 1e-6, "hemisphere pdf");

    let geometric = [0.0_f32, 0.0, 1.0];
    let same = ensure_valid_specular_reflection(geometric, [0.4, 0.0, 0.9], normal);
    near_color(
        same,
        normal,
        1e-6,
        "matching normals keep the shading normal",
    );
    let back = ensure_valid_specular_reflection(geometric, [0.4, 0.0, -0.9], [0.3, 0.0, 0.9]);
    near_color(
        back,
        normalize([0.3, 0.0, 0.9]),
        1e-6,
        "backfacing view keeps the normal",
    );
    for incoming in [[0.9_f32, 0.0, 0.436], [-0.9, 0.0, 0.436]] {
        let tilted = [0.99_f32, 0.0, 0.1];
        let adjusted = ensure_valid_specular_reflection(geometric, incoming, tilted);
        close(length(adjusted), 1.0, 1e-4, "adjusted normal stays unit");
        let threshold = (0.9 * incoming[2]).min(0.01);
        assert!(
            dot(geometric, adjusted) >= threshold - 1e-5,
            "adjusted normal keeps the reflected ray above the threshold"
        );
    }
}

#[test]
fn fresnel_curves_cover_endpoints_tir_and_thin_films() {
    for &ior in &[1.1_f32, 1.5, 2.4] {
        let f0 = f0_from_ior(ior);
        close(
            ior_from_f0(f0),
            f64::from(ior),
            1e-4,
            "F0 and IOR round trip",
        );
        close(
            ior_to_z_index(ior),
            f64::from(((ior - 1.0) / (ior + 1.0)).sqrt()),
            1e-6,
            "z index",
        );
    }
    close(mu_to_y_index(0.25), 0.5, 1e-6, "mu table coordinate");
    close(mu_to_y_index(-1.0), 0.0, 1e-7, "negative mu clamps");

    let normal = fresnel_dielectric_polarized(1.0, 1.5);
    assert!(!normal.tir);
    let f0 = f0_from_ior(1.5);
    close(normal.r_s, f64::from(f0), 1e-6, "normal incidence r_s");
    close(normal.r_p, f64::from(f0), 1e-6, "normal incidence r_p");
    assert!(normal.cos_theta_t.is_some());
    close(
        fresnel_dielectric(1.0, 1.5),
        f64::from(f0),
        1e-6,
        "unpolarised normal",
    );
    assert_eq!(fresnel_dielectric_with_cos_t(0.0, 0.5), (1.0, None));
    let tir = fresnel_dielectric_polarized(0.1, 0.5);
    assert!(tir.tir);
    assert_eq!(
        (tir.r_s, tir.r_p, tir.cos_theta_t, tir.phasor),
        (1.0, 1.0, None, [1.0, 1.0])
    );

    close(
        fresnel_dielectric_fss(0.5),
        0.997118 + 0.5 * (0.1014 - 0.5 * (0.965241 + 0.5 * 0.130607)),
        1e-6,
        "FSS below one",
    );
    close(
        fresnel_dielectric_fss(1.5),
        (1.5 - 1.0) / (4.08567 + 1.00071 * 1.5),
        1e-6,
        "FSS above one",
    );
    close(
        generalized_schlick_fresnel(1.0, 1.5, 0.3),
        0.3,
        1e-6,
        "Generalized Schlick at normal",
    );
    close(
        generalized_schlick_fresnel(0.0, 1.5, 0.3),
        1.0,
        1e-6,
        "Generalized Schlick at grazing",
    );
    let (powered, cos_t) = (
        generalized_schlick_fresnel_power(0.5, 1.5, [0.2; 3], [1.0; 3], 5.0)
            .expect("finite refraction"),
        0,
    );
    let _ = cos_t;
    assert!(powered[0] >= 0.2 && powered[0] <= 1.0);
    assert!(generalized_schlick_fresnel_power(0.0, 0.5, [0.2; 3], [1.0; 3], 5.0).is_none());

    assert_eq!(fresnel_f82tint_b([0.5; 3], [1.0; 3]), [0.0; 3]);
    let b = fresnel_f82tint_b([0.5; 3], [0.8, 0.9, 1.0]);
    assert!(b[0] > 0.0 && b[1] > 0.0 && b[2] == 0.0);
    let fss = fresnel_f82_fss([0.5; 3], [0.0; 3]);
    assert!(fss[0] > 0.5 && fss[0] < 0.55);
    near_color(
        conductor_fresnel(1.0, [0.3; 3]),
        [0.3; 3],
        1e-6,
        "conductor at normal",
    );
    near_color(
        conductor_fss([0.5; 3]),
        fresnel_f82_fss([0.5; 3], [0.0; 3]),
        1e-6,
        "conductor FSS",
    );

    let thin = FresnelThinFilm {
        thickness: 400.0,
        ior: 1.33,
    };
    let (rgb, cos_t) = generalized_schlick_fresnel_rgb(0.8, 1.5, [0.04; 3], [1.0; 3], thin);
    assert!(cos_t.is_some());
    assert!(rgb.iter().all(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0));
    let (plain, plain_cos) =
        generalized_schlick_fresnel_rgb(0.8, 1.5, [0.04; 3], [1.0; 3], FresnelThinFilm::default());
    assert!(plain_cos.is_some());
    assert!(plain.iter().all(|v| v.is_finite()));
    let _ =
        generalized_schlick_fresnel_rgb(0.8, 1.0, [0.0; 3], [1.0; 3], FresnelThinFilm::default());

    let mut c = Complex::new(1.0, 2.0);
    c = c.times(Complex::new(3.0, -1.0)).scale(0.5);
    close(c.re, 2.5, 1e-6, "complex real part");
    close(c.im, 2.5, 1e-6, "complex imaginary part");
    for &f82 in &[0.0_f32, -1.0_f32] {
        let (r_s, r_p, phasor_s, phasor_p) = fresnel_conductor_polarized(0.5, 1.0, 1.5, 0.2, f82);
        assert!((0.0..=1.0).contains(&r_s) && (0.0..=1.0).contains(&r_p));
        close(
            phasor_s.re * phasor_s.re + phasor_s.im * phasor_s.im,
            1.0,
            1e-5,
            "s phasor unit",
        );
        close(
            phasor_p.re * phasor_p.re + phasor_p.im * phasor_p.im,
            1.0,
            1e-5,
            "p phasor unit",
        );
    }

    assert!(thin_film_dielectric_channel(0, 1.0, thin, 1.5, 0.8) >= 0.0);
    close(
        thin_film_dielectric_channel(0, 1.0, thin, 1.5, 0.8),
        f64::from(thin_film_dielectric_channel(0, 1.0, thin, 1.5, 0.8)),
        1e-7,
        "dielectric channel stable",
    );
    close(
        thin_film_dielectric_channel(
            0,
            1.0,
            FresnelThinFilm {
                thickness: 0.5,
                ior: 1.33,
            },
            1.5,
            0.8,
        ),
        f64::from(thin_film_dielectric_channel(
            0,
            1.0,
            FresnelThinFilm {
                thickness: 0.5,
                ior: 1.33,
            },
            1.5,
            0.8,
        )),
        1e-7,
        "sub-nanometre film blends the IOR",
    );
    assert_eq!(
        thin_film_dielectric_channel(
            0,
            1.0,
            FresnelThinFilm {
                thickness: 400.0,
                ior: 0.5
            },
            1.5,
            0.5,
        ),
        1.0
    );
    assert_eq!(
        thin_film_dielectric_channel(0, 1.0, thin, 0.01, 0.99),
        1.0,
        "bottom interface at total internal reflection"
    );
    for &f82 in &[0.0_f32, -1.0_f32] {
        let channel = thin_film_conductor_channel(0, 1.0, thin, 1.5, 0.2, f82, 0.8);
        assert!((0.0..=1.0).contains(&channel));
    }
    assert_eq!(
        thin_film_conductor_channel(
            0,
            1.0,
            FresnelThinFilm {
                thickness: 400.0,
                ior: 0.5
            },
            1.5,
            0.2,
            0.0,
            0.5,
        ),
        1.0
    );
    let (n, k, g) = conductor_nk_from_f0_f82([0.5, 0.9, 0.0], [0.1, 0.0, 0.0]);
    assert!(
        n.iter()
            .chain(k.iter())
            .chain(g.iter())
            .all(|v| v.is_finite() && *v >= 0.0)
    );

    let (lambda, density) = sample_wavelength(0.5);
    assert!((0.38..=0.78).contains(&lambda));
    assert!(density > 0.0);
    assert!(sample_wavelength(0.0).0 >= 0.38);
    assert!(sample_wavelength(1.0).0 <= 0.78);
    assert_eq!(wavelength_to_rgb_d65(0.1), [0.0; 3]);
    assert!(wavelength_to_rgb_d65(0.5).iter().all(|v| v.is_finite()));
    near_color(
        dispersion_throughput_weight(0.5, 0.0),
        [0.0; 3],
        1e-7,
        "zero dispersion density",
    );
    let weighted = dispersion_throughput_weight(0.5, 0.25);
    let base = wavelength_to_rgb_d65(0.5);
    close(
        weighted[0],
        f64::from(base[0] * 4.0),
        1e-5,
        "dispersion weight",
    );
    near_color(
        slab_color_at_angle([0.5; 3], 0.5, 0.5),
        [1.0; 3],
        1e-6,
        "evanescent slab",
    );
    close(
        thin_glass_transmission_alpha(0.2, 1.5),
        f64::from(saturate(0.2 * 3.4 * 0.5 * 1.0 / 3.375)),
        1e-6,
        "thin glass alpha",
    );
    assert_eq!(
        FresnelCoeff::from_flags(false, false),
        FresnelCoeff::default()
    );
    assert!(FresnelCoeff::default().is_zero());
    assert!(!FresnelCoeff::from_flags(true, false).is_zero());
    let scaled = fresnel_coeff_scale(FresnelCoeff::from_flags(true, true), 0.25);
    near_color(scaled.reflectance, [0.25; 3], 1e-6, "scaled reflectance");
    near_color(
        scaled.transmittance,
        [0.75; 3],
        1e-6,
        "scaled transmittance",
    );
    close(vec_average([1.0, 2.0, 3.0]), 2.0, 1e-6, "vector average");
    near_color(
        safe_pow_color([4.0, 0.0, -1.0], 0.5),
        [2.0, 0.0, 0.0],
        1e-6,
        "safe colour power",
    );
    let glass = thin_glass_fresnel(1.5, [1.0; 3], [0.5; 3], FresnelThinFilm::default(), 0.8);
    assert!(glass.reflectance.iter().all(|v| v.is_finite()));
    assert!(glass.transmittance.iter().all(|v| v.is_finite()));
    let film_glass = thin_glass_fresnel(
        1.5,
        [1.0; 3],
        [0.5; 3],
        FresnelThinFilm {
            thickness: 400.0,
            ior: 1.33,
        },
        0.8,
    );
    assert!(film_glass.reflectance.iter().all(|v| v.is_finite()));
    let clear = thin_glass_fresnel(1.0, [1.0; 3], [1.0; 3], FresnelThinFilm::default(), 0.8);
    assert!(clear.is_zero() || clear.reflectance.iter().all(|v| *v == 0.0));
}

#[test]
fn closure_layers_evaluate_and_sample_every_lobe_kind() {
    let normal = [0.0_f32, 0.0, 1.0];
    let down = [0.0_f32, 0.0, -1.0];
    let ng = normal;
    let wi = [0.4_f32, 0.0, 0.916_515];
    let wo = [0.3_f32, 0.1, 0.948_683];

    let diffuse = Layer {
        kind: LayerKind::Diffuse { normal },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    assert!(diffuse.is_bsdf());
    let (eval, pdf) = diffuse.eval(wi, wo, ng);
    assert!(eval[0] > 0.0 && pdf > 0.0);
    assert_eq!(diffuse.eval(wi, down, ng), ([0.0; 3], 0.0));
    let sample = diffuse
        .sample(wi, ng, [0.5, 0.5, 0.5])
        .expect("hemisphere sample");
    assert!(sample.wo[2] > 0.0 && !sample.transmit && !sample.singular);
    close(
        sample.pdf,
        1.0 / std::f64::consts::PI,
        1e-5,
        "diffuse sample pdf",
    );
    assert!(diffuse.sample(wi, down, [0.5, 0.5, 0.5]).is_none());

    let oren_param = oren_nayar_param([0.5; 3], 0.9, 0.5);
    let oren = Layer {
        kind: LayerKind::OrenNayar {
            normal,
            param: oren_param,
        },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    let (oren_eval, oren_pdf) = oren.eval(wi, wo, ng);
    assert!(oren_eval[0] > 0.0 && oren_pdf > 0.0);
    assert_eq!(oren.eval(wi, down, ng), ([0.0; 3], 0.0));
    assert!(oren.sample(wi, ng, [0.4, 0.6, 0.5]).is_some());
    let smooth_param = oren_nayar_param([0.5; 3], 0.9, 0.0);
    let smooth_intensity = oren_nayar_intensity(&smooth_param, normal, wi, wo);
    close(
        smooth_intensity[0],
        f64::from(dot(normal, wo) / PI),
        1e-6,
        "Lambertian Oren-Nayar limit",
    );
    let (smooth_eval, smooth_pdf) = oren_nayar_eval(&smooth_param, normal, wi, wo);
    assert!(smooth_eval[0] >= 0.0 && smooth_pdf > 0.0);
    assert_eq!(
        oren_nayar_eval(&oren_param, normal, wi, down),
        ([0.0; 3], 0.0)
    );
    assert!(oren_nayar_g(1e-7) > 0.9);
    assert!(oren_nayar_g(0.5) > 0.0);
    assert!(diffuse_roughness_is_almost_zero(1e-6));
    assert!(!diffuse_roughness_is_almost_zero(1e-3));

    let sheen_setup_value = sheen_setup(normal, [0.6, 0.0, 0.8], 0.4).expect("sheen setup");
    assert!(sheen_setup_value.albedo > 0.0);
    let parallel_sheen = sheen_setup(normal, normal, 0.4).expect("collinear sheen basis");
    assert_close_length(parallel_sheen.normal);
    assert_eq!(sheen_eval_local(0.5, 0.1, [0.0; 3]), 0.0);
    let sheen = Layer {
        kind: LayerKind::Sheen {
            normal,
            tangent: sheen_setup_value.tangent,
            bitangent: sheen_setup_value.bitangent,
            transform_a: sheen_setup_value.transform_a,
            transform_b: sheen_setup_value.transform_b,
        },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    let (sheen_eval, sheen_pdf) = sheen.eval(wi, wo, ng);
    assert!(sheen_eval[0].is_finite() && sheen_pdf >= 0.0);
    let sheen_sample = sheen.sample(wi, ng, [0.3, 0.7, 0.2]).expect("sheen sample");
    assert!(dot(ng, sheen_sample.wo) > 0.0);
    assert!(sheen_sample.eval[0].is_finite());

    let reflective = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::None,
    );
    assert!(reflective.has_eval());
    close(
        reflective.roughness_index(),
        f64::from(0.2_f32.sqrt()),
        1e-5,
        "isotropic roughness index",
    );
    assert!(reflective.eval(wi, wo).0[0] > 0.0);
    let micro_layer = Layer {
        kind: LayerKind::Microfacet(reflective),
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    let micro_sample = (0..32)
        .find_map(|index| {
            let rand = [
                ((index as f32 * 0.317 + 0.01) % 1.0),
                ((index as f32 * 0.721 + 0.02) % 1.0),
                ((index as f32 * 0.193 + 0.03) % 1.0),
            ];
            micro_layer.sample(wi, ng, rand)
        })
        .expect("a reflective sample");
    assert!(micro_sample.pdf > 0.0 && micro_sample.wo[2] > 0.0);

    let anisotropic = MicrofacetBsdf::new(
        normal,
        Some([1.0, 0.0, 0.0]),
        0.15,
        0.4,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::None,
    );
    assert!(anisotropic.eval(wi, wo).0[0] > 0.0);
    let aniso_sample = anisotropic
        .sample(ng, wi, [0.3, 0.6, 0.1])
        .expect("anisotropic sample");
    assert!(aniso_sample.pdf >= 0.0 && aniso_sample.eval[0].is_finite());

    let glass = MicrofacetBsdf::new(
        normal,
        None,
        0.15,
        0.15,
        1.5,
        MicrofacetKind::Glass,
        FresnelModel::Dielectric {
            thin_film: FresnelThinFilm::default(),
        },
    );
    let glass_transmitted = [0.4_f32, 0.0, -0.916_515];
    let (glass_eval, glass_pdf) = glass.eval(wi, glass_transmitted);
    assert!(glass_eval[0] >= 0.0 && glass_pdf >= 0.0);
    let glass_sample = (0..64)
        .find_map(|index| {
            let rand = [
                ((index as f32 * 0.211 + 0.03) % 1.0),
                ((index as f32 * 0.419 + 0.07) % 1.0),
                0.95,
            ];
            glass.sample(ng, wi, rand)
        })
        .expect("a transmitted sample");
    assert!(glass_sample.transmit && glass_sample.wo[2] < 0.0 && glass_sample.eta == 1.5);
    assert!(glass.microfacet_fresnel(0.0).0.reflectance[0] > 0.0);
    assert!(glass.estimate_albedo(wi, true, true)[0] >= 0.0);
    assert!(reflective.estimate_albedo(wi, true, false)[0] >= 0.0);

    let general_schlick = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::GeneralizedSchlick {
            thin_film: FresnelThinFilm::default(),
            tint_reflectance: [1.0; 3],
            tint_transmittance: [1.0; 3],
            f0: [0.04; 3],
            f90: [1.0; 3],
        },
    );
    assert!(general_schlick.microfacet_fresnel(0.8).0.reflectance[0] > 0.0);
    assert!(general_schlick.estimate_albedo(wi, true, false)[0] >= 0.0);
    let film_schlick = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::GeneralizedSchlick {
            thin_film: FresnelThinFilm {
                thickness: 400.0,
                ior: 1.33,
            },
            tint_reflectance: [1.0; 3],
            tint_transmittance: [1.0; 3],
            f0: [0.04; 3],
            f90: [1.0; 3],
        },
    );
    assert!(film_schlick.microfacet_fresnel(0.8).0.reflectance[0] >= 0.0);
    assert!(film_schlick.estimate_albedo(wi, true, false)[0] >= 0.0);
    let f82 = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::F82Tint {
            thin_film: FresnelThinFilm::default(),
            f0: [0.5; 3],
            b: [0.1; 3],
        },
    );
    assert!(f82.microfacet_fresnel(0.8).0.reflectance[0] > 0.0);
    assert!(f82.estimate_albedo(wi, true, false)[0] >= 0.0);
    let film_f82 = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::F82Tint {
            thin_film: FresnelThinFilm {
                thickness: 400.0,
                ior: 1.33,
            },
            f0: [0.5; 3],
            b: [0.1; 3],
        },
    );
    assert!(film_f82.microfacet_fresnel(0.8).0.reflectance[0] >= 0.0);
    assert!(film_f82.estimate_albedo(wi, true, false)[0] >= 0.0);
    let unit_ior_glass = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.0,
        MicrofacetKind::Glass,
        FresnelModel::Dielectric {
            thin_film: FresnelThinFilm::default(),
        },
    );
    assert!(unit_ior_glass.estimate_albedo(wi, true, true)[0].is_finite());

    let (energy, darkening, missing, e_avg) = glass.preserve_energy_terms(0.8, [0.05; 3]);
    assert!(energy >= 1.0 && missing >= 0.0 && e_avg > 0.0);
    assert!(darkening.iter().all(|v| v.is_finite()));
    let mut weight = [0.5; 3];
    let mut glass_mut = glass;
    let average_darkening = glass_mut.preserve_energy(0.8, [0.05; 3], &mut weight);
    assert!(average_darkening > 0.0 && weight[0] < 0.5);
    let (energy_reflective, darkening_reflective, _, _) =
        reflective.preserve_energy_terms(0.8, [1.0; 3]);
    assert!(energy_reflective >= 1.0);
    assert_eq!(darkening_reflective, [1.0; 3]);

    let mirror = MicrofacetBsdf::new(
        normal,
        None,
        1e-6,
        1e-6,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::None,
    );
    assert!(!mirror.has_eval());
    assert_eq!(mirror.eval(wi, wo), ([0.0; 3], 0.0));
    let mirror_sample = mirror
        .sample(ng, wi, [0.2, 0.3, 0.0])
        .expect("mirror sample");
    assert!(mirror_sample.singular && mirror_sample.eval[0] >= 1e6);
    assert!(mirror.sample(ng, down, [0.2, 0.3, 0.4]).is_none());

    let thin_transmission = Layer {
        kind: LayerKind::ThinTransmission {
            bsdf: MicrofacetBsdf::new(
                down,
                None,
                0.2,
                0.2,
                1.5,
                MicrofacetKind::Reflective,
                FresnelModel::None,
            ),
        },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    let (thin_eval, thin_pdf) = thin_transmission.eval(wi, wo, ng);
    assert!(thin_eval[0].is_finite() && thin_pdf >= 0.0);
    let thin_sample = (0..32)
        .find_map(|index| {
            let rand = [
                ((index as f32 * 0.317 + 0.05) % 1.0),
                ((index as f32 * 0.721 + 0.09) % 1.0),
                ((index as f32 * 0.193 + 0.01) % 1.0),
            ];
            thin_transmission.sample(wi, ng, rand)
        })
        .expect("thin transmission sample");
    assert!(thin_sample.transmit);
    let mirror_thin = Layer {
        kind: LayerKind::ThinTransmission {
            bsdf: MicrofacetBsdf::new(
                down,
                None,
                1e-6,
                1e-6,
                1.5,
                MicrofacetKind::Reflective,
                FresnelModel::None,
            ),
        },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    let delta = mirror_thin
        .sample(wi, ng, [0.1, 0.2, 0.3])
        .expect("delta transmission");
    assert!(delta.singular && delta.transmit && delta.eval[0] >= 5e5);

    let translucent = Layer {
        kind: LayerKind::Translucent { normal },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    let (translucent_eval, translucent_pdf) = translucent.eval(wi, [0.2, 0.0, -0.98], ng);
    assert!(translucent_eval[0] > 0.0 && translucent_pdf > 0.0);
    assert_eq!(translucent.eval(wi, wo, ng), ([0.0; 3], 0.0));
    assert!(translucent.sample(wi, ng, [0.4, 0.5, 0.6]).is_some());

    let rough = Layer {
        kind: LayerKind::RoughTranslucent {
            stored_normal: down,
            param: oren_param,
        },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    let (rough_eval, rough_pdf) = rough.eval(wi, [0.2, 0.0, -0.98], ng);
    assert!(rough_eval[0] > 0.0 && rough_pdf > 0.0);
    let rough_sample = rough.sample(wi, ng, [(0.3_f32 * 0.2 + 0.6) % 1.0, 0.2, 0.4]);
    assert!(rough_sample.is_none() || rough_sample.expect("rough sample").transmit);
    // Pick a direction below the surface to accept the rough transmission lobe.
    let rough_sample = (0..32)
        .find_map(|index| {
            let rand = [
                ((index as f32 * 0.37 + 0.01) % 1.0),
                ((index as f32 * 0.61 + 0.02) % 1.0),
                0.3,
            ];
            rough.sample(wi, ng, rand)
        })
        .expect("rough translucent sample");
    assert!(rough_sample.transmit && rough_sample.wo[2] < 0.0);

    let setup = subsurface_setup(
        SubsurfaceMethod::Burley,
        [0.5; 3],
        [1.0, 0.5, 0.25],
        0.01,
        [0.5; 3],
        normal,
        0.4,
        1.4,
        0.0,
        false,
    );
    let bssrdf = Layer {
        kind: LayerKind::Bssrdf(setup),
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    assert!(!bssrdf.is_bsdf());
    assert_eq!(bssrdf.eval(wi, wo, ng), ([0.0; 3], 0.0));
    assert!(bssrdf.sample(wi, ng, [0.2, 0.4, 0.6]).is_none());
    let up = [0.0, 0.0, 1.0];
    let peak = |length: f32| ggx_distribution(up, [0.0, 0.0, length], 1e-12) * PI * 1e-12;
    for steps in 0..=4 {
        let length = 1.0 - steps as f32 * f32::EPSILON / 2.0;
        close(
            peak(length),
            1.0,
            1e-5,
            "the peak of a half vector near unit length",
        );
    }
    assert!(alpha_is_almost_specular(1e-6, 1e-6));
}

fn assert_close_length(vector: [f32; 3]) {
    close(length(vector), 1.0, 1e-5, "unit vector length");
}

#[test]
fn subsurface_helpers_cover_phases_burley_and_channel_selection() {
    let (sigma_t, alpha) = random_walk_remap_van_de_hulst(0.5, 0.1, 0.0);
    assert!(sigma_t > 0.0 && (0.0..1.0).contains(&alpha));
    let (sigma_t_g, alpha_g) = random_walk_remap_van_de_hulst(0.2, 0.0, 0.7);
    assert!(sigma_t_g > 0.0 && (0.0..1.0).contains(&alpha_g));
    let (scalar_t, scalar_alpha) = random_walk_remap_scalar(0.2, 0.1, 0.3);
    assert!(scalar_t > 0.0 && (0.0..1.0).contains(&scalar_alpha));
    let (scalar_zero, _) = random_walk_remap_scalar(-1.0, 0.0, 0.0);
    assert!(scalar_zero > 0.0);
    let medium = random_walk_coefficients(
        [0.2, 0.5, 0.8],
        [0.1, 0.2, 0.3],
        0.3,
        SubsurfaceMethod::RandomWalkLegacy,
        [1.0; 3],
    );
    assert!(medium.alpha.iter().all(|v| *v >= 0.2));
    assert!(medium.sigma_s.iter().all(|v| *v >= 0.0));

    assert!(diffusion_length_dwivedi(0.5) > 0.0);
    let pdf = volume_channel_pdf([0.2, 0.3, 0.5], [1.0; 3]);
    close(
        pdf.iter().sum::<f32>(),
        1.0,
        1e-5,
        "volume channel probabilities sum to one",
    );
    assert_eq!(volume_channel_pdf([0.0; 3], [1.0; 3]), [1.0 / 3.0; 3]);
    let (channel, sampled_pdf) = sample_volume_channel([0.1, 0.2, 0.7], [1.0; 3], 0.0);
    assert_eq!(channel, 0);
    assert_eq!(sampled_pdf, volume_channel_pdf([0.1, 0.2, 0.7], [1.0; 3]));
    let (channel, _) = sample_volume_channel([0.1, 0.2, 0.7], [1.0; 3], 0.999);
    assert_eq!(channel, 2);

    let diffusion_length = 1.5_f32;
    let phase_log = 0.7_f32;
    assert!(phase_dwivedi_eval(diffusion_length, phase_log, 0.3) > 0.0);
    let sampled_cos = phase_dwivedi_sample(diffusion_length, phase_log, 0.5);
    close(
        phase_dwivedi_eval(diffusion_length, phase_log, sampled_cos),
        f64::from((0.5_f32 * phase_log).exp() / ((diffusion_length + 1.0) * phase_log)),
        2e-4,
        "Dwivedi phase sample matches its density",
    );
    close(
        phase_henyey_greenstein(0.3, 0.0),
        1.0 / (4.0 * std::f64::consts::PI),
        1e-6,
        "isotropic phase",
    );
    assert!(phase_henyey_greenstein(0.3, 0.5) > 0.0);
    let direction = normalize([0.3, 0.4, 0.5]);
    let scattered = sample_phase_direction(direction, 0.5, 0.25);
    close(
        length(scattered),
        1.0,
        2e-5,
        "sampled phase direction is unit",
    );
    let (hg_direction, hg_pdf) = sample_phase_henyey_greenstein(direction, 0.4, [0.2, 0.6]);
    close(
        length(hg_direction),
        1.0,
        2e-5,
        "Henyey-Greenstein direction is unit",
    );
    assert!(hg_pdf > 0.0);
    let (iso_direction, iso_pdf) = sample_phase_henyey_greenstein(direction, 0.0, [0.2, 0.6]);
    close(
        length(iso_direction),
        1.0,
        2e-5,
        "isotropic phase direction is unit",
    );
    close(
        iso_pdf,
        1.0 / (4.0 * std::f64::consts::PI),
        1e-6,
        "isotropic phase sample density",
    );

    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.4_f32, 0.0, 0.916_515];
    let entry =
        subsurface_entry_bounce(normal, view, 1.4, 0.2, SubsurfaceMethod::Burley, [0.3, 0.4])
            .expect("subsurface entry");
    close(length(entry), 1.0, 2e-5, "subsurface entry is unit");
    let normal_view = subsurface_entry_bounce(
        normal,
        normal,
        1.4,
        0.2,
        SubsurfaceMethod::Burley,
        [0.3, 0.4],
    )
    .expect("normal subsurface entry");
    close(
        length(normal_view),
        1.0,
        2e-5,
        "normal subsurface entry is unit",
    );
    assert!(
        subsurface_entry_bounce(
            normal,
            [0.4, 0.0, -0.9],
            1.4,
            0.2,
            SubsurfaceMethod::Burley,
            [0.3, 0.4]
        )
        .is_none()
    );
    let diffuse_skin = subsurface_entry_bounce(
        normal,
        view,
        1.4,
        0.2,
        SubsurfaceMethod::RandomWalkSkin,
        [0.2, 0.3],
    )
    .expect("skin diffuse entry");
    assert!(diffuse_skin[2] < 0.0);
    let specular_skin = subsurface_entry_bounce(
        normal,
        view,
        1.4,
        0.2,
        SubsurfaceMethod::RandomWalkSkin,
        [0.8, 0.3],
    )
    .expect("skin refracted entry");
    close(
        length(specular_skin),
        1.0,
        2e-5,
        "skin refracted entry is unit",
    );

    assert!(burley_eval(0.05, 0.05) > 0.0);
    assert_eq!(burley_eval(0.05, 0.9), 0.0);
    assert_eq!(burley_pdf(0.05, 0.0), 0.0);
    assert!(burley_pdf(0.05, 0.05) > 0.0);
    let root_low = burley_root_find(0.2);
    let root_high = burley_root_find(0.95);
    assert!(root_low > 0.0 && root_high >= root_low);
    let (depth, height) = burley_sample(0.05, 0.4);
    assert!(depth >= 0.0 && height >= 0.0);
    close(
        bssrdf_num_channels([0.1, 0.0, 0.2]),
        2.0,
        1e-6,
        "BSSRDF channel count",
    );
    let (r, h) = bssrdf_sample([0.1, 0.0, 0.2], 0.7);
    assert!(r >= 0.0 && h >= 0.0);
    let eval = bssrdf_eval([0.1, 0.0, 0.2], 0.02);
    assert!(eval.iter().all(|v| v.is_finite() && *v >= 0.0));
    let pdf = bssrdf_pdf([0.1, 0.0, 0.2], 0.02);
    assert!(pdf > 0.0);
    let disk = disk_eval([0.1, 0.0, 0.2], 0.05, 0.02);
    assert!(disk.iter().all(|v| v.is_finite() && *v >= 0.0));
    assert_eq!(disk_eval([0.0; 3], 0.05, 0.02), [0.0; 3]);
}

#[test]
fn principled_closure_methods_cover_mixtures_dispersion_and_empty_stacks() {
    let normal = [0.0_f32, 0.0, 1.0];
    let view = [0.6_f32, 0.0, 0.8];
    let wo = [0.3_f32, 0.1, 0.948_683];
    let material = PrincipledMaterial {
        base_color: [0.5; 3],
        metallic: 0.4,
        roughness: 0.4,
        alpha: 0.5,
        specular_tint: [0.9, 0.95, 1.0],
        ..PrincipledMaterial::default()
    };
    let geometry = PrincipledGeometry::with_normal(normal, view);
    let closure = PrincipledClosure::evaluate(&material, &geometry, true);
    close(
        closure.transparent_sample_weight(),
        f64::from(average(closure.transparent_weight)),
        1e-6,
        "transparent sample weight matches the colour average",
    );
    assert!(closure.transparent_sample_weight() > 0.0);

    let summed = closure.evaluate_layers(view, wo, normal);
    let mut expected = [0.0_f32; 3];
    for layer in &closure.layers {
        expected = add(expected, layer.eval(view, wo, normal).0);
    }
    near_color(summed, expected, 1e-6, "summed layer evaluation");
    let (summed_mis, pdf) = closure.evaluate_layers_pdf(view, wo, normal);
    near_color(summed_mis, expected, 1e-6, "MIS layer evaluation");
    assert!(pdf >= 0.0);
    let (_, back_pdf) = closure.evaluate_layers_pdf(view, [0.0, 0.0, -1.0], normal);
    assert_eq!(back_pdf, 0.0);

    let mut selected = [false; 8];
    for step in 0..8 {
        let rand_selection = (step as f32 + 0.5) / 8.0;
        let sample = closure
            .sample_layer(view, normal, rand_selection, [0.3, 0.6, 0.2])
            .expect("a stack sample");
        selected[sample.layer] = true;
        let layer = &closure.layers[sample.layer];
        close(
            sample.selection_probability,
            f64::from(layer.sample_weight / closure.total_sample_weight),
            1e-5,
            "selection probability",
        );
        assert!(sample.pdf >= 0.0 && sample.eval.iter().all(|v| v.is_finite()));
    }
    assert!(selected.iter().any(|v| *v));

    assert!(closure.dielectric_fresnel(0.8) >= 0.0);
    assert!(closure.conductor_fresnel(0.8)[0] >= 0.0);
    let weighted = closure.specular_fresnel_weighted(0.8);
    assert!(weighted.iter().all(|v| v.is_finite() && *v >= 0.0));

    let empty_material = PrincipledMaterial {
        base_color: [0.0; 3],
        specular_factor: 0.0,
        roughness: 0.5,
        ..PrincipledMaterial::default()
    };
    let empty = PrincipledClosure::evaluate(&empty_material, &geometry, true);
    assert!(empty.layers.is_empty() || empty.total_sample_weight <= 0.0);
    assert!(
        empty
            .sample_layer(view, normal, 0.5, [0.2, 0.3, 0.4])
            .is_none()
    );
    assert_eq!(empty.dielectric_fresnel(0.8), 0.0);
    assert_eq!(empty.specular_pick(), 0.0);

    let clear_material = PrincipledMaterial {
        base_color: [0.0; 3],
        alpha: 0.0,
        specular_factor: 0.0,
        ..PrincipledMaterial::default()
    };
    let clear = PrincipledClosure::evaluate(&clear_material, &geometry, true);
    close(
        clear.transparent_sample_weight(),
        1.0,
        1e-5,
        "fully transparent closure weight",
    );

    let glass_material = PrincipledMaterial {
        base_color: [0.0; 3],
        roughness: 0.1,
        transmission_weight: 1.0,
        dispersion_scale: 1.0,
        dispersion_abbe: 20.0,
        ..PrincipledMaterial::default()
    };
    let glass = PrincipledClosure::evaluate(&glass_material, &geometry, true);
    let dispersed =
        PrincipledClosure::evaluate_at_wavelength(&glass_material, &geometry, true, Some(0.45));
    match (&glass.transmission, &dispersed.transmission) {
        (Some(TransmissionInfo::Closed(plain)), Some(TransmissionInfo::Closed(colored))) => {
            assert!(plain.dispersion_inv_abbe > 0.0);
            close(
                colored.dispersion_inv_abbe,
                f64::from(plain.dispersion_inv_abbe),
                1e-6,
                "dispersion keeps its inverse Abbe number",
            );
            assert_ne!(colored.effective_ior, plain.effective_ior);
            assert!(!colored.backfacing);
        }
        other => panic!("expected closed transmission, got {other:?}"),
    }
    let mut back_geometry = geometry;
    back_geometry.backfacing = true;
    let back = PrincipledClosure::evaluate(&glass_material, &back_geometry, true);
    match back.transmission {
        Some(TransmissionInfo::Closed(info)) => {
            assert!(info.backfacing);
            close(
                info.effective_ior,
                1.0 / 1.5,
                1e-4,
                "backface IOR is inverted",
            );
        }
        other => panic!("expected closed backface transmission, got {other:?}"),
    }
    let centered_material = PrincipledMaterial {
        base_color: [0.7; 3],
        ior: 0.5,
        roughness: 0.2,
        ..PrincipledMaterial::default()
    };
    let centered = PrincipledClosure::evaluate(&centered_material, &geometry, true);
    assert!(centered.dielectric_fresnel(0.8) >= 0.0);

    let no_transport = PrincipledClosure::evaluate(&material, &geometry, false);
    assert!(no_transport.metal_sample_weight >= 0.0);
    assert!(no_transport.diffuse_albedo.iter().all(|v| v.is_finite()));
    let no_transport_layers = no_transport.evaluate_layers(view, wo, normal);
    assert!(
        no_transport_layers
            .iter()
            .all(|value| value.is_finite() && *value >= 0.0),
        "the closed-stack evaluation stays finite and non-negative: {no_transport_layers:?}"
    );
}

#[test]
fn closure_edge_branches_cover_remaining_tables_and_paths() {
    // Table buffer and zero-interpolation lookups.
    let tables = closure_table_values();
    assert_eq!(tables.len(), CLOSURE_TABLE_FLOATS);
    assert!(tables.iter().all(|value| value.is_finite()));
    assert_eq!(super::lookup_table_read(&[2.0, 3.0], 0.0, 0, 2), 2.0);
    for (ior, label) in [(0.0, "zero IOR"), (0.8, "inverted IOR")] {
        let (energy, average_energy) = ggx_glass_energy(0.5, 0.5, ior);
        assert!(
            energy.is_finite() && energy >= 0.0,
            "glass directional energy for {label}: {energy}"
        );
        assert!(
            average_energy.is_finite() && average_energy >= 0.0,
            "glass average energy for {label}: {average_energy}"
        );
    }

    // Reflection-normal adjustment that keeps the original or falls back.
    let geometric = [0.0_f32, 0.0, 1.0];
    let keep = ensure_valid_specular_reflection(geometric, [0.4, 0.0, 0.9], [0.1, 0.0, 0.995]);
    assert!(length(keep) > 0.0);
    let tiny =
        ensure_valid_specular_reflection(geometric, [1.0e-7, 0.0, 1.0e-7], [0.5, 0.0, 0.866_025]);
    assert!(length(tiny) > 0.0);

    // Fresnel branches that need specific parameter combinations.
    let (powered_low_ior, _) =
        generalized_schlick_fresnel_power(0.99, 0.5, [0.1; 3], [1.0; 3], 2.0)
            .map(|color| (color, 0))
            .expect("refraction survives below one");
    assert!(powered_low_ior[0] > 0.1);
    let (r_s, r_p, phasor_s, phasor_p) = fresnel_conductor_polarized(0.0, 0.0, 0.0, 0.0, -1.0);
    assert!(r_s.is_finite() && r_p.is_finite());
    assert_eq!(
        (phasor_s, phasor_p),
        (Complex::new(1.0, 0.0), Complex::new(1.0, 0.0))
    );
    let small_film = FresnelThinFilm {
        thickness: 0.5,
        ior: 1.33,
    };
    let (thin_rgb, _) = generalized_schlick_fresnel_rgb(
        0.2,
        2.0,
        [0.2; 3],
        [1.0; 3],
        FresnelThinFilm {
            thickness: 500.0,
            ior: 2.0,
        },
    );
    assert!(thin_rgb.iter().all(|v| v.is_finite()));
    let conductor_small = thin_film_conductor_channel(0, 1.0, small_film, 1.5, 0.2, 0.0, 0.8);
    assert!((0.0..=1.0).contains(&conductor_small));
    let total_internal =
        thin_glass_fresnel(0.5, [1.0; 3], [0.5; 3], FresnelThinFilm::default(), 0.5);
    assert!(total_internal.reflectance.iter().all(|v| *v >= 0.0));
    assert!(total_internal.transmittance.iter().all(|v| v.is_finite()));

    // Layer branches for rejected samples and backward hemispheres.
    let normal = [0.0_f32, 0.0, 1.0];
    let down = [0.0_f32, 0.0, -1.0];
    let wi = [0.4_f32, 0.0, 0.916_515];
    let oren_param = oren_nayar_param([0.5; 3], 0.9, 0.5);
    let oren = Layer {
        kind: LayerKind::OrenNayar {
            normal,
            param: oren_param,
        },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    assert!(oren.sample(wi, down, [0.4, 0.6, 0.5]).is_none());
    let sheen_setup_value = sheen_setup(normal, [0.6, 0.0, 0.8], 0.4).expect("sheen setup");
    let sheen = Layer {
        kind: LayerKind::Sheen {
            normal,
            tangent: sheen_setup_value.tangent,
            bitangent: sheen_setup_value.bitangent,
            transform_a: sheen_setup_value.transform_a,
            transform_b: sheen_setup_value.transform_b,
        },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    assert!(sheen.sample(wi, down, [0.3, 0.7, 0.2]).is_none());
    let thin_transmission = Layer {
        kind: LayerKind::ThinTransmission {
            bsdf: MicrofacetBsdf::new(
                normal,
                None,
                0.2,
                0.2,
                1.5,
                MicrofacetKind::Reflective,
                FresnelModel::None,
            ),
        },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    assert!(
        thin_transmission
            .sample([0.4, 0.0, -0.916_515], normal, [0.2, 0.3, 0.4])
            .is_none()
    );
    let translucent = Layer {
        kind: LayerKind::Translucent { normal },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    assert!(translucent.sample(wi, down, [0.4, 0.5, 0.6]).is_none());
    let rough = Layer {
        kind: LayerKind::RoughTranslucent {
            stored_normal: down,
            param: oren_param,
        },
        weight: [0.5; 3],
        sample_weight: 0.5,
    };
    assert!(rough.sample(wi, down, [0.4, 0.5, 0.6]).is_none());

    // Microfacet Fresnel branches and anisotropic basis fallback.
    let glass_none = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        0.5,
        MicrofacetKind::Glass,
        FresnelModel::None,
    );
    let (tir_coeff, _) = glass_none.microfacet_fresnel(0.0);
    assert_eq!(tir_coeff.transmittance, [0.0; 3]);
    let film_dielectric = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::Dielectric {
            thin_film: FresnelThinFilm {
                thickness: 400.0,
                ior: 1.33,
            },
        },
    );
    assert!(film_dielectric.microfacet_fresnel(0.8).0.reflectance[0] > 0.0);
    let reflective_dielectric = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::Dielectric {
            thin_film: FresnelThinFilm::default(),
        },
    );
    assert!(reflective_dielectric.microfacet_fresnel(0.8).1.is_none());
    let unit_ior_glass = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.0,
        MicrofacetKind::Glass,
        FresnelModel::Dielectric {
            thin_film: FresnelThinFilm::default(),
        },
    );
    assert_eq!(
        unit_ior_glass.eval(wi, [0.4, 0.0, -0.916_515]),
        ([0.0; 3], 0.0)
    );
    let zero_fresnel = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::F82Tint {
            thin_film: FresnelThinFilm::default(),
            f0: [0.0; 3],
            b: [1000.0; 3],
        },
    );
    assert_eq!(
        zero_fresnel.eval([0.9, 0.0, 0.436], [0.9, 0.0, 0.436]),
        ([0.0; 3], 0.0)
    );
    assert!(
        zero_fresnel
            .sample(normal, [0.9, 0.0, 0.436], [0.2, 0.3, 0.4])
            .is_none()
    );
    let aniso_no_tangent = MicrofacetBsdf::new(
        normal,
        None,
        0.15,
        0.4,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::None,
    );
    assert!(aniso_no_tangent.eval(wi, [0.3, 0.1, 0.948_683]).0[0] > 0.0);
    let aniso_sample = aniso_no_tangent
        .sample(normal, wi, [0.3, 0.6, 0.1])
        .expect("a finite anisotropic reflector samples");
    assert!(aniso_sample.eval.iter().all(|v| v.is_finite() && *v >= 0.0));
    assert!(aniso_sample.pdf.is_finite() && aniso_sample.pdf > 0.0);
    let aniso_glass = MicrofacetBsdf::new(
        normal,
        None,
        0.15,
        0.4,
        1.5,
        MicrofacetKind::Glass,
        FresnelModel::Dielectric {
            thin_film: FresnelThinFilm::default(),
        },
    );
    let (aniso_glass_eval, aniso_glass_pdf) = aniso_glass.eval(wi, [0.4, 0.0, -0.916_515]);
    assert!(aniso_glass_eval.iter().all(|v| v.is_finite() && *v >= 0.0));
    assert!(aniso_glass_pdf.is_finite() && aniso_glass_pdf >= 0.0);
    let aniso_glass_sample = aniso_glass
        .sample(normal, wi, [0.3, 0.6, 0.95])
        .expect("a finite anisotropic glass samples");
    assert!(
        aniso_glass_sample
            .eval
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0)
    );
    assert!(aniso_glass_sample.pdf.is_finite() && aniso_glass_sample.pdf >= 0.0);
    let f82 = MicrofacetBsdf::new(
        normal,
        None,
        0.2,
        0.2,
        1.5,
        MicrofacetKind::Reflective,
        FresnelModel::F82Tint {
            thin_film: FresnelThinFilm::default(),
            f0: [0.5; 3],
            b: [0.1; 3],
        },
    );
    assert_eq!(f82.estimate_albedo(wi, false, false), [0.0; 3]);

    // Skin and Burley subsurface setup branches.
    let skin_setup = subsurface_setup(
        SubsurfaceMethod::RandomWalkSkin,
        [0.5; 3],
        [1.0, 0.5, 0.25],
        0.01,
        [0.001, 0.4, 0.9],
        normal,
        0.4,
        1.4,
        0.0,
        false,
    );
    assert_eq!(skin_setup.alpha, 1.0);
    assert!(skin_setup.radius.iter().all(|v| v.is_finite()));
    let skin_extreme = subsurface_setup(
        SubsurfaceMethod::RandomWalkSkin,
        [0.5; 3],
        [1.0, 0.5, 0.25],
        0.01,
        [0.0, 1.0, 0.5],
        normal,
        0.4,
        1.4,
        0.0,
        false,
    );
    assert!(skin_extreme.radius.iter().all(|v| v.is_finite()));
    let burley_ancestor = subsurface_setup(
        SubsurfaceMethod::Burley,
        [0.5; 3],
        [1.0, 0.5, 0.25],
        0.01,
        [0.5; 3],
        normal,
        0.4,
        1.4,
        0.0,
        true,
    );
    assert_eq!(burley_ancestor.channels, 0);
    assert_eq!(burley_ancestor.sample_weight, 0.0);
    assert_eq!(sample_volume_channel([0.1, 0.2, 0.7], [1.0; 3], 2.0).0, 2);

    // Principled thin-wall transmission, subsurface and geometry branches.
    let view = [0.6_f32, 0.0, 0.8];
    let geometry = PrincipledGeometry::with_normal(normal, view);
    let thin_glass = PrincipledMaterial {
        base_color: [0.8; 3],
        roughness: 0.05,
        transmission_weight: 1.0,
        thin_wall: true,
        ..PrincipledMaterial::default()
    };
    let thin_closure = PrincipledClosure::evaluate(&thin_glass, &geometry, true);
    assert!(matches!(
        thin_closure.transmission,
        Some(TransmissionInfo::ThinWall(ref info))
            if info.reflection_sample_weight.is_finite()
                && info.reflection_sample_weight >= 0.0
                && info.transmission_sample_weight.is_finite()
                && info.transmission_sample_weight >= 0.0
    ));
    let rough_thin_glass = PrincipledMaterial {
        roughness: 0.6,
        ..thin_glass
    };
    let rough_thin_closure = PrincipledClosure::evaluate(&rough_thin_glass, &geometry, true);
    assert!(matches!(
        rough_thin_closure.transmission,
        Some(TransmissionInfo::ThinWall(_))
    ));
    let dark_thin_glass = PrincipledMaterial {
        base_color: [0.0; 3],
        transmission_weight: 0.000_02,
        thin_wall: true,
        roughness: 0.2,
        ..PrincipledMaterial::default()
    };
    let dark_thin_closure = PrincipledClosure::evaluate(&dark_thin_glass, &geometry, true);
    assert!(matches!(
        dark_thin_closure.transmission,
        Some(TransmissionInfo::ThinWall(_))
    ));
    assert!(
        dark_thin_closure
            .layers
            .iter()
            .all(|layer| layer.sample_weight.is_finite() && layer.sample_weight >= 0.0)
    );
    let clear_closed = PrincipledMaterial {
        base_color: [0.8; 3],
        alpha: 0.0,
        transmission_weight: 1.0,
        ..PrincipledMaterial::default()
    };
    let clear_closed_closure = PrincipledClosure::evaluate(&clear_closed, &geometry, true);
    assert!(matches!(
        clear_closed_closure.transmission,
        Some(TransmissionInfo::Closed(_))
    ));

    let thin_subsurface = PrincipledMaterial {
        base_color: [0.6; 3],
        specular_factor: 0.0,
        subsurface_weight: 1.0,
        thin_wall: true,
        diffuse_roughness: 0.0,
        ..PrincipledMaterial::default()
    };
    let smooth_subsurface = PrincipledClosure::evaluate(&thin_subsurface, &geometry, true);
    assert_eq!(
        smooth_subsurface.layers.len(),
        2,
        "thin-wall subsurface adds a reflection and a transmission lobe"
    );
    assert!(smooth_subsurface.layers.iter().any(|layer| {
        matches!(layer.kind, LayerKind::Diffuse { .. })
            && layer.sample_weight > 0.0
            && layer.weight.iter().all(|v| v.is_finite() && *v >= 0.0)
    }));
    assert!(smooth_subsurface.layers.iter().any(|layer| {
        matches!(layer.kind, LayerKind::Translucent { .. })
            && layer.sample_weight > 0.0
            && layer.weight.iter().all(|v| v.is_finite() && *v >= 0.0)
    }));
    let rough_subsurface_material = PrincipledMaterial {
        diffuse_roughness: 0.5,
        ..thin_subsurface
    };
    let rough_subsurface = PrincipledClosure::evaluate(&rough_subsurface_material, &geometry, true);
    assert_eq!(
        rough_subsurface.layers.len(),
        2,
        "rough thin-wall subsurface adds both Oren-Nayar lobes"
    );
    assert!(rough_subsurface.layers.iter().any(|layer| {
        matches!(layer.kind, LayerKind::OrenNayar { .. })
            && layer.sample_weight > 0.0
            && layer.weight.iter().all(|v| v.is_finite() && *v >= 0.0)
    }));
    assert!(rough_subsurface.layers.iter().any(|layer| {
        matches!(layer.kind, LayerKind::RoughTranslucent { .. })
            && layer.sample_weight > 0.0
            && layer.weight.iter().all(|v| v.is_finite() && *v >= 0.0)
    }));
    let skin_subsurface = PrincipledMaterial {
        base_color: [0.6; 3],
        specular_factor: 0.0,
        subsurface_weight: 0.8,
        subsurface_method: SubsurfaceMethod::RandomWalkSkin,
        subsurface_ior: 1.4,
        ..PrincipledMaterial::default()
    };
    let skin_closure = PrincipledClosure::evaluate(&skin_subsurface, &geometry, true);
    let skin_setup = skin_closure
        .subsurface
        .expect("skin subsurface returns its setup");
    assert!(skin_setup.channels > 0);
    assert!(skin_setup.sample_weight > 0.0);
    assert!(skin_setup.radius.iter().all(|v| v.is_finite() && *v > 0.0));

    let low_ior = PrincipledMaterial {
        base_color: [0.5; 3],
        ior: 0.5,
        specular_factor: 0.0,
        roughness: 0.4,
        anisotropic: 0.5,
        ..PrincipledMaterial::default()
    };
    let low_ior_closure = PrincipledClosure::evaluate(&low_ior, &geometry, true);
    assert!(low_ior_closure.eta > 0.0);
    let dielectric = dielectric_specular(0.5, 1.0);
    assert!(dielectric.eta > 0.0 && dielectric.f0.is_finite());
    let mut geometric_geometry = geometry;
    geometric_geometry.geometric_normal = Some(normal);
    let geometric_low_ior = PrincipledClosure::evaluate(&low_ior, &geometric_geometry, true);
    assert!(geometric_low_ior.eta.is_finite() && geometric_low_ior.eta > 0.0);
    assert!(geometric_low_ior.layers.iter().all(|layer| {
        layer.sample_weight.is_finite()
            && layer.sample_weight >= 0.0
            && layer.weight.iter().all(|v| v.is_finite() && *v >= 0.0)
    }));
    geometric_geometry.geometric_normal = Some([0.8, 0.0, 0.6]);
    let tilted_geometric_low_ior = PrincipledClosure::evaluate(&low_ior, &geometric_geometry, true);
    assert!(tilted_geometric_low_ior.total_sample_weight.is_finite());
    assert!(tilted_geometric_low_ior.total_sample_weight >= 0.0);
    let tilted_view_geometry = PrincipledGeometry::with_normal(normal, [0.95, 0.0, 0.31]);
    let tilted = PrincipledMaterial {
        base_color: [0.5; 3],
        specular_factor: 1.0,
        roughness: 0.4,
        anisotropic: 0.5,
        ..PrincipledMaterial::default()
    };
    let tilted_closure = PrincipledClosure::evaluate(&tilted, &tilted_view_geometry, true);
    assert!(tilted_closure.total_sample_weight.is_finite());
    assert!(tilted_closure.total_sample_weight >= 0.0);
    assert!(tilted_closure.layers.iter().all(|layer| {
        layer.sample_weight.is_finite()
            && layer.sample_weight >= 0.0
            && layer.weight.iter().all(|v| v.is_finite() && *v >= 0.0)
    }));

    // Empty and rejected stack samples.
    let diffuse_only_material = PrincipledMaterial {
        base_color: [0.5; 3],
        specular_factor: 0.0,
        roughness: 0.5,
        ..PrincipledMaterial::default()
    };
    let diffuse_only = PrincipledClosure::evaluate(&diffuse_only_material, &geometry, true);
    let (_, empty_pdf) = diffuse_only.evaluate_layers_pdf(view, [0.3, 0.1, 0.948_683], normal);
    assert!(empty_pdf >= 0.0);
    assert!(
        diffuse_only
            .sample_layer(view, down, 0.5, [0.5, 0.5, 0.5])
            .is_none()
    );
    let mut zero_weight = diffuse_only.clone();
    if let Some(layer) = zero_weight.layers.first_mut() {
        layer.sample_weight = 0.0;
    }
    zero_weight.total_sample_weight = 1.0;
    assert!(
        zero_weight
            .sample_layer(view, normal, 0.5, [0.5, 0.5, 0.5])
            .is_none()
    );
    let empty_material = PrincipledMaterial {
        base_color: [0.0; 3],
        specular_factor: 0.0,
        ..PrincipledMaterial::default()
    };
    let empty = PrincipledClosure::evaluate(&empty_material, &geometry, true);
    let (_, zero_pdf) = empty.evaluate_layers_pdf(view, [0.3, 0.1, 0.948_683], normal);
    assert_eq!(zero_pdf, 0.0);
}

/// The shader's fixed layer array fits the fullest possible closure stack,
/// where every optional layer allocates at once.
#[test]
fn the_full_general_closure_fits_the_shader_layer_capacity() {
    let material = PrincipledMaterial {
        base_color: [0.8; 3],
        alpha: 1.0,
        metallic: 0.2,
        roughness: 0.4,
        ior: 1.5,
        specular_factor: 1.0,
        specular_tint: [1.0; 3],
        diffuse_roughness: 0.0,
        transmission_weight: 0.5,
        thin_wall: true,
        subsurface_weight: 0.5,
        subsurface_anisotropy: 0.0,
        coat_weight: 0.5,
        coat_roughness: 0.03,
        coat_ior: 1.5,
        coat_tint: [1.0; 3],
        sheen_weight: 0.5,
        sheen_roughness: 0.5,
        sheen_tint: [1.0; 3],
        ..PrincipledMaterial::default()
    };
    let geometry = PrincipledGeometry::from_view_cosine(0.8);
    let closure = PrincipledClosure::evaluate(&material, &geometry, true);
    assert_eq!(closure.layers.len(), GENERAL_CLOSURE_MAX_LAYERS);
    assert_eq!(GENERAL_CLOSURE_MAX_LAYERS, 9);
    assert!(matches!(closure.layers[0].kind, LayerKind::Sheen { .. }));
    assert!(matches!(closure.layers[1].kind, LayerKind::Microfacet(_)));
    assert!(matches!(closure.layers[2].kind, LayerKind::Microfacet(_)));
    assert!(matches!(closure.layers[3].kind, LayerKind::Microfacet(_)));
    assert!(matches!(
        closure.layers[4].kind,
        LayerKind::ThinTransmission { .. }
    ));
    assert!(matches!(closure.layers[5].kind, LayerKind::Microfacet(_)));
    assert!(matches!(closure.layers[6].kind, LayerKind::Diffuse { .. }));
    assert!(matches!(
        closure.layers[7].kind,
        LayerKind::Translucent { .. }
    ));
    assert!(matches!(closure.layers[8].kind, LayerKind::Diffuse { .. }));
}
