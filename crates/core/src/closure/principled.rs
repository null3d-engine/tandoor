//! The Cycles Principled BSDF closure stack and its layer weights.

use super::fresnel::{
    FresnelCoeff, FresnelThinFilm, conductor_fresnel_f82, f0_from_ior, fresnel_dielectric_fss,
    fresnel_f82_fss, fresnel_f82tint_b, generalized_schlick_fresnel, ior_from_f0,
    slab_color_at_angle, thin_glass_fresnel, thin_glass_transmission_alpha,
};
use super::lobes::*;
use super::math::{
    Color, add, average, clamp, dot, ensure_valid_specular_reflection, length_squared,
    make_orthonormals, max_color, min_color, mix3, mul, one_minus_color, reduce_max,
    rotate_around_axis, safe_divide, safe_normalize_fallback, safe_sqrt, saturate, scale, sub,
};
use super::{CLOSURE_WEIGHT_CUTOFF, THINFILM_THICKNESS_CUTOFF, ggx_energy_terms};

/// The Principled BSDF's material inputs, after texture sampling. The values
/// follow Blender's Principled BSDF socket defaults and glTF's extension
/// defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrincipledMaterial {
    pub base_color: Color,
    pub alpha: f32,
    pub metallic: f32,
    pub roughness: f32,
    pub ior: f32,
    /// The glTF `specularFactor`, or twice the Blender `Specular IOR Level`.
    pub specular_factor: f32,
    pub specular_tint: Color,
    pub diffuse_roughness: f32,
    pub anisotropic: f32,
    pub anisotropic_rotation: f32,
    pub transmission_weight: f32,
    /// `Transmission Dispersion Scale` (glTF dispersion converted by the
    /// importer).
    pub dispersion_scale: f32,
    /// `Transmission Dispersion Abbe Number`.
    pub dispersion_abbe: f32,
    pub thin_wall: bool,
    pub subsurface_weight: f32,
    pub subsurface_radius: Color,
    pub subsurface_scale: f32,
    pub subsurface_anisotropy: f32,
    pub subsurface_ior: f32,
    pub subsurface_method: SubsurfaceMethod,
    pub coat_weight: f32,
    pub coat_roughness: f32,
    pub coat_ior: f32,
    pub coat_tint: Color,
    pub sheen_weight: f32,
    pub sheen_roughness: f32,
    pub sheen_tint: Color,
    pub thin_film_thickness: f32,
    pub thin_film_ior: f32,
    pub emission_color: Color,
    pub emission_strength: f32,
}

impl Default for PrincipledMaterial {
    fn default() -> Self {
        Self {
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
        }
    }
}

impl PrincipledMaterial {
    /// The legacy constructor used by the reference-scene closure.
    pub fn legacy(
        base: [f32; 3],
        metallic: f32,
        roughness: f32,
        ior: f32,
        specular_factor: f32,
    ) -> Self {
        Self {
            base_color: base,
            metallic,
            roughness,
            ior,
            specular_factor,
            ..Self::default()
        }
    }
}

/// The surface geometry at a shading point. `view` points from the surface
/// toward the previous path vertex, and `geometric_normal` is the face normal
/// used for `ensure_valid_specular_reflection` when it differs from `normal`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrincipledGeometry {
    pub normal: [f32; 3],
    pub geometric_normal: Option<[f32; 3]>,
    pub tangent: Option<[f32; 3]>,
    pub coat_normal: Option<[f32; 3]>,
    pub view: [f32; 3],
    pub backfacing: bool,
}

impl PrincipledGeometry {
    /// A geometry with the normal along +Z and a view direction at the given
    /// cosine. Used by the legacy closure constructor.
    pub fn from_view_cosine(view_cosine: f32) -> Self {
        let c = clamp(view_cosine, 0.0, 1.0);
        let s = (1.0 - c * c).max(0.0).sqrt();
        Self {
            normal: [0.0, 0.0, 1.0],
            geometric_normal: None,
            tangent: None,
            coat_normal: None,
            view: [s, 0.0, c],
            backfacing: false,
        }
    }

    pub fn with_normal(normal: [f32; 3], view: [f32; 3]) -> Self {
        Self {
            normal: safe_normalize_fallback(normal, [0.0, 0.0, 1.0]),
            geometric_normal: None,
            tangent: None,
            coat_normal: None,
            view: safe_normalize_fallback(view, [0.0, 0.0, 1.0]),
            backfacing: false,
        }
    }
}

/// The thin-wall transmission's layer weights.
#[derive(Debug, Clone, Copy)]
pub struct ThinWallTransmissionInfo {
    pub fresnel: FresnelCoeff,
    pub reflection_weight: Color,
    pub reflection_sample_weight: f32,
    pub transmission_weight: Color,
    pub transmission_sample_weight: f32,
    pub transmission_alpha: f32,
    pub transparent_weight: Color,
}

/// The closed transmission's layer weights.
#[derive(Debug, Clone, Copy)]
pub struct ClosedTransmissionInfo {
    pub weight: Color,
    pub sample_weight: f32,
    pub effective_ior: f32,
    pub dispersion_inv_abbe: f32,
    pub backfacing: bool,
    pub energy_scale: f32,
}

#[derive(Debug, Clone, Copy)]
pub enum TransmissionInfo {
    ThinWall(ThinWallTransmissionInfo),
    Closed(ClosedTransmissionInfo),
}

#[derive(Debug, Clone, Copy)]
pub struct SheenInfo {
    pub ltc: SheenLtc,
    pub weight: Color,
    pub sample_weight: f32,
    pub layer_albedo: Color,
}

#[derive(Debug, Clone, Copy)]
pub struct CoatInfo {
    pub normal: [f32; 3],
    pub ior: f32,
    pub roughness: f32,
    pub tint: Color,
    pub weight: Color,
    pub sample_weight: f32,
    pub layer_albedo: Color,
    pub energy_scale: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct MetalInfo {
    pub weight: Color,
    pub sample_weight: f32,
    pub f0: Color,
    pub b: Color,
    pub estimate: Color,
    pub energy_scale: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct DielectricInfo {
    pub eta: f32,
    pub f0: Color,
    pub weight: Color,
    pub sample_weight: f32,
    pub estimate: Color,
    pub layer_albedo: Color,
    pub energy_scale: f32,
}

/// The selected closure sample from the full stack.
#[derive(Debug, Clone, Copy)]
pub struct StackSample {
    pub layer: usize,
    pub wo: [f32; 3],
    pub eval: Color,
    pub pdf: f32,
    pub selection_probability: f32,
    pub eta: f32,
    pub transmit: bool,
    pub singular: bool,
}

/// The Principled BSDF closure at one view direction.
///
/// The legacy summary fields describe the dielectric/metal/diffuse path used
/// by the reference scene. `layers` holds every active Cycles closure in
/// allocation order for the general model, except that the diffuse part of a
/// subsurface layer stands before its volume part. The transparent and emission
/// weights are reported separately.
#[derive(Debug, Clone)]
pub struct PrincipledClosure {
    /// The saturated surface roughness.
    pub roughness: f32,
    /// The dielectric lobe's effective IOR.
    pub eta: f32,
    /// The dielectric lobe's normal-incidence reflectance.
    pub f0: f32,
    /// True when the dielectric specular lobe exists.
    pub has_dielectric: bool,
    /// The dielectric lobe's darkened closure weight, before energy scaling.
    pub dielectric_weight: f32,
    /// The metal lobe's darkened closure weight per channel.
    pub metal_weight: [f32; 3],
    /// The metal lobe's projected normal-incidence reflectance.
    pub metal_f0: [f32; 3],
    /// The shared white GGX energy-compensation scale.
    pub energy_scale: f32,
    /// The diffuse closure's albedo (its weighted closure colour).
    pub diffuse_albedo: [f32; 3],
    /// The estimated specular reflectance at this view, for light selection.
    pub specular_energy: [f32; 3],
    /// The estimated albedo of the dielectric specular layer.
    pub dielectric_layer_albedo: f32,
    /// The sample weight of the diffuse closure.
    pub diffuse_sample_weight: f32,
    /// The sample weight of the dielectric specular closure.
    pub dielectric_sample_weight: f32,
    /// The sample weight of the metal closure.
    pub metal_sample_weight: f32,

    /// The clamped surface alpha.
    pub alpha: f32,
    /// The transparent closure weight; includes alpha transparency and the
    /// smooth thin-wall glass transparent lobe.
    pub transparent_weight: Color,
    /// The emission *weight*, already attenuated by alpha, sheen and coat.
    pub emission: Color,
    /// Every active BSDF/BSSRDF closure, in the order above.
    pub layers: Vec<Layer>,
    /// The sum of all layer sample weights.
    pub total_sample_weight: f32,
    /// The F82-Tint edge-tint term for the metal lobe.
    pub metal_f82_b: Color,
    pub sheen: Option<SheenInfo>,
    pub coat: Option<CoatInfo>,
    pub metal: Option<MetalInfo>,
    pub dielectric: Option<DielectricInfo>,
    pub transmission: Option<TransmissionInfo>,
    pub subsurface: Option<SubsurfaceSetup>,
    /// The sheen- and coat-attenuated weight passed to the main closure stack.
    pub stack_weight: Color,
}

impl PrincipledClosure {
    /// Build the legacy closure summary at a view cosine.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        base: [f32; 3],
        metallic: f32,
        roughness: f32,
        ior: f32,
        specular_factor: f32,
        view_cosine: f32,
        specular_transport: bool,
    ) -> Self {
        let material = PrincipledMaterial::legacy(base, metallic, roughness, ior, specular_factor);
        let geometry = PrincipledGeometry::from_view_cosine(view_cosine);
        Self::evaluate(&material, &geometry, specular_transport)
    }

    /// Build the complete Cycles Principled closure stack at a hit.
    pub fn evaluate(
        material: &PrincipledMaterial,
        geometry: &PrincipledGeometry,
        specular_transport: bool,
    ) -> Self {
        Self::evaluate_at_wavelength(material, geometry, specular_transport, None)
    }

    /// Build the closure stack at one sampled dispersion wavelength, if the
    /// path has entered RGB dispersion mode.
    #[allow(clippy::collapsible_if, clippy::too_many_arguments)]
    pub fn evaluate_at_wavelength(
        material: &PrincipledMaterial,
        geometry: &PrincipledGeometry,
        specular_transport: bool,
        wavelength_um: Option<f32>,
    ) -> Self {
        let normal = safe_normalize_fallback(geometry.normal, [0.0, 0.0, 1.0]);
        let view = safe_normalize_fallback(geometry.view, [0.0, 0.0, 1.0]);
        let view_cosine_raw = dot(normal, view);
        let view_cosine = clamp(view_cosine_raw, 0.0, 1.0);
        let roughness = saturate(material.roughness);
        let alpha = saturate(material.alpha);
        let base_color = max_color(material.base_color, [0.0; 3]);
        let clamped_base_color = min_color(base_color, [1.0; 3]);
        let metal_f0 = clamped_base_color;
        let specular_tint = max_color(material.specular_tint, [0.0; 3]);
        let (legacy_energy_scale, _) = ggx_energy_terms(roughness, view_cosine);
        let specular = dielectric_specular(material.ior, material.specular_factor);

        let mut closure = PrincipledClosure {
            roughness,
            eta: specular.eta,
            f0: specular.f0,
            has_dielectric: false,
            dielectric_weight: 0.0,
            metal_weight: [0.0; 3],
            metal_f0,
            energy_scale: legacy_energy_scale,
            diffuse_albedo: [0.0; 3],
            specular_energy: [0.0; 3],
            dielectric_layer_albedo: 0.0,
            diffuse_sample_weight: 0.0,
            dielectric_sample_weight: 0.0,
            metal_sample_weight: 0.0,
            alpha,
            transparent_weight: [0.0; 3],
            emission: [0.0; 3],
            layers: Vec::new(),
            total_sample_weight: 0.0,
            metal_f82_b: [0.0; 3],
            sheen: None,
            coat: None,
            metal: None,
            dielectric: None,
            transmission: None,
            subsurface: None,
            stack_weight: [0.0; 3],
        };

        // Alpha transparency: Cycles allocates the transparent BSDF at
        // weight * (1 - alpha) when its sample weight passes the cutoff and
        // scales the upper surface weight by alpha.
        if alpha < 1.0 {
            let transparent = 1.0 - alpha;
            if transparent >= CLOSURE_WEIGHT_CUTOFF {
                closure.transparent_weight = [transparent; 3];
            }
        }
        let mut weight: Color = [alpha; 3];

        // First layer: sheen, attenuated by its LTC albedo.
        let coat_weight_raw = material.coat_weight.max(0.0);
        let sheen_weight_raw = material.sheen_weight.max(0.0);
        if specular_transport && sheen_weight_raw > CLOSURE_WEIGHT_CUTOFF {
            let sheen_tint = max_color(material.sheen_tint, [0.0; 3]);
            let sheen_roughness = saturate(material.sheen_roughness);
            let coat_normal =
                safe_normalize_fallback(geometry.coat_normal.unwrap_or(normal), normal);
            let sheen_normal = safe_normalize_fallback(
                mix3(normal, coat_normal, saturate(coat_weight_raw)),
                normal,
            );
            let closure_weight = mul(scale(sheen_tint, sheen_weight_raw), weight);
            if average(closure_weight) >= CLOSURE_WEIGHT_CUTOFF {
                if let Some(ltc) = sheen_setup(sheen_normal, view, sheen_roughness) {
                    let layer_weight = scale(closure_weight, ltc.albedo);
                    let sample_weight = average(layer_weight);
                    let layer_albedo = [reduce_max(layer_weight); 3];
                    weight = clamp_color(sub(weight, layer_albedo), weight);
                    closure.layers.push(Layer {
                        kind: LayerKind::Sheen {
                            normal: ltc.normal,
                            tangent: ltc.tangent,
                            bitangent: ltc.bitangent,
                            transform_a: ltc.transform_a,
                            transform_b: ltc.transform_b,
                        },
                        weight: layer_weight,
                        sample_weight,
                    });
                    closure.sheen = Some(SheenInfo {
                        ltc,
                        weight: layer_weight,
                        sample_weight,
                        layer_albedo,
                    });
                }
            }
        }

        // Second layer: coat. Its albedo includes the viewing-angle Beer-Lambert
        // tint absorption and attenuates every lower layer.
        if specular_transport && coat_weight_raw > CLOSURE_WEIGHT_CUTOFF {
            let coat_tint = max_color(material.coat_tint, [0.0; 3]);
            let coat_ior = material.coat_ior.max(1.0);
            let coat_normal =
                safe_normalize_fallback(geometry.coat_normal.unwrap_or(normal), normal);
            let coat_normal = valid_reflection_normal(geometry, coat_normal);
            let coat_roughness = saturate(material.coat_roughness);
            let coat_weight_before = scale(weight, coat_weight_raw);
            let tint_at_view = if coat_tint != [1.0; 3] {
                let cos_ni = dot(view, coat_normal);
                slab_color_at_angle(coat_tint, cos_ni, coat_ior)
            } else {
                coat_tint
            };
            let mut bsdf = MicrofacetBsdf::new(
                coat_normal,
                None,
                coat_roughness * coat_roughness,
                coat_roughness * coat_roughness,
                coat_ior,
                MicrofacetKind::Reflective,
                FresnelModel::Dielectric {
                    thin_film: FresnelThinFilm::default(),
                },
            );
            let cos_ni = dot(coat_normal, view);
            let mut estimate_albedo = [0.0; 3];
            let mut closure_weight = [0.0; 3];
            let mut sample_weight = 0.0;
            if average(coat_weight_before) >= CLOSURE_WEIGHT_CUTOFF {
                let estimate = bsdf.estimate_albedo(view, true, true);
                let initial_sample_weight = average(coat_weight_before);
                let fss = [fresnel_dielectric_fss(coat_ior); 3];
                let mut preserved_weight = coat_weight_before;
                let darkening_average = bsdf.preserve_energy(cos_ni, fss, &mut preserved_weight);
                closure_weight = preserved_weight;
                sample_weight = initial_sample_weight * average(estimate) * darkening_average;
                estimate_albedo = estimate;
                closure.layers.push(Layer {
                    kind: LayerKind::Microfacet(bsdf),
                    weight: closure_weight,
                    sample_weight,
                });
            }
            let layer_albedo = mul(
                sub(
                    [1.0; 3],
                    mul(tint_at_view, one_minus_color(estimate_albedo)),
                ),
                coat_weight_before,
            );
            weight = clamp_color(sub(weight, layer_albedo), weight);
            closure.coat = Some(CoatInfo {
                normal: coat_normal,
                ior: coat_ior,
                roughness: coat_roughness,
                tint: tint_at_view,
                weight: closure_weight,
                sample_weight,
                layer_albedo,
                energy_scale: bsdf.energy_scale,
            });
        }

        // Emission is attenuated by alpha, sheen and coat.
        let raw_emission = scale(material.emission_color, material.emission_strength);
        let emission = if raw_emission != [0.0; 3] {
            mul(raw_emission, weight)
        } else {
            [0.0; 3]
        };
        closure.emission = emission;

        let valid_normal = valid_reflection_normal(geometry, normal);
        let anisotropic = saturate(material.anisotropic);
        let thinfilm_thickness = material.thin_film_thickness;
        let thinfilm_ior = if thinfilm_thickness > THINFILM_THICKNESS_CUTOFF {
            material.thin_film_ior.max(1e-5)
        } else {
            0.0
        };
        let thinfilm = FresnelThinFilm {
            thickness: thinfilm_thickness,
            ior: thinfilm_ior,
        };
        let mut alpha_x = roughness * roughness;
        let mut alpha_y = roughness * roughness;
        let mut tangent: Option<[f32; 3]> = None;
        if anisotropic > 0.0 {
            let mut t = geometry
                .tangent
                .unwrap_or_else(|| make_orthonormals(normal).0);
            let aspect = (1.0 - anisotropic * 0.9).max(0.0).sqrt();
            alpha_x /= aspect;
            alpha_y *= aspect;
            if material.anisotropic_rotation != 0.0 {
                t = rotate_around_axis(
                    t,
                    normal,
                    material.anisotropic_rotation * std::f32::consts::TAU,
                );
            }
            tangent = Some(t);
        }
        alpha_x = saturate(alpha_x);
        alpha_y = saturate(alpha_y);

        // Metallic component.
        let metallic = saturate(material.metallic);
        let mut metal_estimate = [0.0; 3];
        if metallic > CLOSURE_WEIGHT_CUTOFF {
            if specular_transport {
                let metal_weight_before = scale(weight, metallic);
                if average(metal_weight_before) >= CLOSURE_WEIGHT_CUTOFF {
                    let f82_tint = min_color(specular_tint, [1.0; 3]);
                    let b = fresnel_f82tint_b(clamped_base_color, f82_tint);
                    closure.metal_f82_b = b;
                    let mut bsdf = MicrofacetBsdf::new(
                        valid_normal,
                        tangent,
                        alpha_x,
                        alpha_y,
                        1.0,
                        MicrofacetKind::Reflective,
                        FresnelModel::F82Tint {
                            thin_film: thinfilm,
                            f0: clamped_base_color,
                            b,
                        },
                    );
                    let cos_ni = dot(valid_normal, view);
                    let estimate = bsdf.estimate_albedo(view, true, false);
                    let initial_sample_weight = average(metal_weight_before);
                    let mut preserved_weight = metal_weight_before;
                    let fss = fresnel_f82_fss(clamped_base_color, b);
                    let darkening_average =
                        bsdf.preserve_energy(cos_ni, fss, &mut preserved_weight);
                    let sample_weight =
                        initial_sample_weight * average(estimate) * darkening_average;
                    closure.layers.push(Layer {
                        kind: LayerKind::Microfacet(bsdf),
                        weight: preserved_weight,
                        sample_weight,
                    });
                    closure.metal_weight = preserved_weight;
                    closure.metal_sample_weight = sample_weight;
                    closure.metal_f0 = clamped_base_color;
                    closure.metal = Some(MetalInfo {
                        weight: preserved_weight,
                        sample_weight,
                        f0: clamped_base_color,
                        b,
                        estimate,
                        energy_scale: bsdf.energy_scale,
                    });
                    metal_estimate = estimate;
                }
            }
            weight = scale(weight, 1.0 - metallic);
        }

        // Transmission component.
        let transmission_weight = saturate(material.transmission_weight);
        if transmission_weight > CLOSURE_WEIGHT_CUTOFF {
            if specular_transport {
                let trans_weight_spectrum = scale(weight, transmission_weight);
                let cos_theta_i = dot(valid_normal, view);
                if material.thin_wall {
                    let fresnel = thin_glass_fresnel(
                        material.ior.max(1e-5),
                        specular_tint,
                        clamped_base_color,
                        thinfilm,
                        cos_theta_i,
                    );
                    let reflection_closure_weight = mul(fresnel.reflectance, trans_weight_spectrum);
                    let reflection_sample_weight;
                    let mut reflected_weight = reflection_closure_weight;
                    if average(reflection_closure_weight) >= CLOSURE_WEIGHT_CUTOFF {
                        let mut bsdf = MicrofacetBsdf::new(
                            valid_normal,
                            None,
                            roughness * roughness,
                            roughness * roughness,
                            1.0,
                            MicrofacetKind::Reflective,
                            FresnelModel::None,
                        );
                        let initial = average(reflection_closure_weight);
                        let darkening =
                            bsdf.preserve_energy(cos_theta_i, specular_tint, &mut reflected_weight);
                        reflection_sample_weight = initial * darkening;
                        closure.layers.push(Layer {
                            kind: LayerKind::Microfacet(bsdf),
                            weight: reflected_weight,
                            sample_weight: reflection_sample_weight,
                        });
                    } else {
                        reflection_sample_weight = 0.0;
                    }
                    let transmission_closure_weight =
                        mul(fresnel.transmittance, trans_weight_spectrum);
                    let transmission_alpha = thin_glass_transmission_alpha(
                        roughness * roughness,
                        material.ior.max(1e-5),
                    );
                    let mut transmission_sample_weight = 0.0;
                    let mut effective_transmission_weight = transmission_closure_weight;
                    let mut transparent_extra = [0.0; 3];
                    if alpha_is_almost_specular(transmission_alpha, transmission_alpha) {
                        // Non-camera smooth thin glass adds a transparent
                        // closure carrying its transmittance.
                        if average(transmission_closure_weight) >= CLOSURE_WEIGHT_CUTOFF {
                            transparent_extra = transmission_closure_weight;
                            closure.transparent_weight =
                                add(closure.transparent_weight, transparent_extra);
                        }
                    } else if average(transmission_closure_weight) >= CLOSURE_WEIGHT_CUTOFF {
                        let mut bsdf = MicrofacetBsdf::new(
                            scale(valid_normal, -1.0),
                            None,
                            transmission_alpha,
                            transmission_alpha,
                            1.0,
                            MicrofacetKind::Reflective,
                            FresnelModel::None,
                        );
                        let initial = average(transmission_closure_weight);
                        // Fss = one: preserve energy without darkening.
                        let (energy_scale, darkening, _, _) =
                            bsdf.preserve_energy_terms(cos_theta_i, [1.0; 3]);
                        let _ = darkening;
                        bsdf.energy_scale = energy_scale;
                        transmission_sample_weight = initial;
                        closure.layers.push(Layer {
                            kind: LayerKind::ThinTransmission { bsdf },
                            weight: transmission_closure_weight,
                            sample_weight: transmission_sample_weight,
                        });
                    }
                    closure.transmission =
                        Some(TransmissionInfo::ThinWall(ThinWallTransmissionInfo {
                            fresnel,
                            reflection_weight: reflected_weight,
                            reflection_sample_weight,
                            transmission_weight: effective_transmission_weight,
                            transmission_sample_weight,
                            transmission_alpha,
                            transparent_weight: transparent_extra,
                        }));
                    let _ = &mut effective_transmission_weight;
                } else {
                    let backfacing = geometry.backfacing;
                    let dispersion_scale = saturate(material.dispersion_scale);
                    let abbe_number = material.dispersion_abbe.max(0.0);
                    let inv_abbe = safe_divide(dispersion_scale, abbe_number);
                    let original_ior = material.ior.max(1e-5);
                    let effective_ior = match wavelength_um {
                        Some(wavelength) => super::fresnel::glass_ior_at_wavelength(
                            original_ior,
                            inv_abbe,
                            wavelength,
                            backfacing,
                        ),
                        None if backfacing => 1.0 / original_ior,
                        None => original_ior,
                    };
                    let glass_film_ior = if backfacing {
                        thinfilm_ior * effective_ior
                    } else {
                        thinfilm_ior
                    };
                    let glass_thinfilm = FresnelThinFilm {
                        thickness: thinfilm.thickness,
                        ior: glass_film_ior,
                    };
                    let f0 = scale(specular_tint, f0_from_ior(original_ior));
                    let trans_tint = clamped_base_color.map(safe_sqrt);
                    let mut bsdf = MicrofacetBsdf::new(
                        valid_normal,
                        tangent,
                        alpha_x,
                        alpha_y,
                        effective_ior,
                        MicrofacetKind::Glass,
                        FresnelModel::GeneralizedSchlick {
                            thin_film: glass_thinfilm,
                            tint_reflectance: [1.0; 3],
                            tint_transmittance: trans_tint,
                            f0,
                            f90: [1.0; 3],
                        },
                    );
                    let initial_sample_weight = average(trans_weight_spectrum);
                    if initial_sample_weight >= CLOSURE_WEIGHT_CUTOFF {
                        let estimate = bsdf.estimate_albedo(view, true, true);
                        let fss = if trans_tint == [0.0; 3] {
                            let f0_real = f0_from_ior(effective_ior);
                            let s = saturate(
                                (fresnel_dielectric_fss(effective_ior) - f0_real) / (1.0 - f0_real),
                            );
                            std::array::from_fn(|channel| f0[channel] + (1.0 - f0[channel]) * s)
                        } else {
                            trans_tint
                        };
                        let mut preserved_weight = trans_weight_spectrum;
                        let cos_ni = dot(valid_normal, view);
                        let darkening_average =
                            bsdf.preserve_energy(cos_ni, fss, &mut preserved_weight);
                        let sample_weight =
                            initial_sample_weight * average(estimate) * darkening_average;
                        closure.layers.push(Layer {
                            kind: LayerKind::Microfacet(bsdf),
                            weight: preserved_weight,
                            sample_weight,
                        });
                        closure.transmission =
                            Some(TransmissionInfo::Closed(ClosedTransmissionInfo {
                                weight: preserved_weight,
                                sample_weight,
                                effective_ior,
                                dispersion_inv_abbe: inv_abbe,
                                backfacing,
                                energy_scale: bsdf.energy_scale,
                            }));
                    } else {
                        closure.transmission =
                            Some(TransmissionInfo::Closed(ClosedTransmissionInfo {
                                weight: [0.0; 3],
                                sample_weight: 0.0,
                                effective_ior,
                                dispersion_inv_abbe: inv_abbe,
                                backfacing,
                                energy_scale: 1.0,
                            }));
                    }
                }
            }
            weight = scale(weight, 1.0 - transmission_weight);
        }

        // Dielectric specular component.
        let specular_ior_level = (0.5 * material.specular_factor).max(0.0);
        let mut eta = material.ior.max(1e-5);
        let mut f0_scalar = f0_from_ior(eta);
        if specular_ior_level != 0.5 {
            f0_scalar *= 2.0 * specular_ior_level;
            eta = ior_from_f0(f0_scalar);
            if material.ior < 1.0 {
                eta = 1.0 / eta;
            }
        }
        let f0_tinted = scale(specular_tint, f0_scalar);
        closure.eta = eta;
        closure.f0 = f0_scalar;
        let active_dielectric = eta != 1.0 || thinfilm_thickness > THINFILM_THICKNESS_CUTOFF;
        if specular_transport && active_dielectric {
            if average(weight) >= CLOSURE_WEIGHT_CUTOFF {
                let mut bsdf = MicrofacetBsdf::new(
                    valid_normal,
                    tangent,
                    alpha_x,
                    alpha_y,
                    eta,
                    MicrofacetKind::Reflective,
                    FresnelModel::GeneralizedSchlick {
                        thin_film: thinfilm,
                        tint_reflectance: [1.0; 3],
                        tint_transmittance: [0.0; 3],
                        f0: f0_tinted,
                        f90: [1.0; 3],
                    },
                );
                let estimate = bsdf.estimate_albedo(view, true, false);
                let initial_sample_weight = average(weight);
                let sample_weight_before_preserve = initial_sample_weight * average(estimate);
                let fss = {
                    let f0_real = f0_from_ior(eta);
                    let denominator = 1.0 - f0_real;
                    let s = if denominator != 0.0 {
                        saturate((fresnel_dielectric_fss(eta) - f0_real) / denominator)
                    } else {
                        0.0
                    };
                    std::array::from_fn(|channel| {
                        f0_tinted[channel] + (1.0 - f0_tinted[channel]) * s
                    })
                };
                let mut closure_weight = weight;
                let cos_ni = dot(valid_normal, view);
                let darkening_average = bsdf.preserve_energy(cos_ni, fss, &mut closure_weight);
                let sample_weight = sample_weight_before_preserve * darkening_average;
                let layer_albedo = scale(closure_weight, reduce_max(estimate));
                closure.has_dielectric = true;
                closure.dielectric_weight = average(closure_weight);
                closure.dielectric_layer_albedo = average(layer_albedo);
                closure.dielectric_sample_weight = sample_weight;
                closure.layers.push(Layer {
                    kind: LayerKind::Microfacet(bsdf),
                    weight: closure_weight,
                    sample_weight,
                });
                closure.dielectric = Some(DielectricInfo {
                    eta,
                    f0: f0_tinted,
                    weight: closure_weight,
                    sample_weight,
                    estimate,
                    layer_albedo,
                    energy_scale: bsdf.energy_scale,
                });
                weight = clamp_color(sub(weight, layer_albedo), weight);
            }
        }

        // Subsurface component: thin-wall diffuse/translucent lobes or the
        // BSSRDF setup. The random-walk volume transport lives in the
        // integrator; this closure exposes its exact setup weights.
        let subsurface_weight = saturate(material.subsurface_weight);
        if subsurface_weight > CLOSURE_WEIGHT_CUTOFF {
            let anisotropy = material.subsurface_anisotropy;
            let closure_weight = mul(clamped_base_color, scale(weight, subsurface_weight));
            if material.thin_wall {
                let diffuse_roughness = saturate(material.diffuse_roughness);
                let reflection_weight = scale(closure_weight, saturate(0.5 * (1.0 - anisotropy)));
                let transmission_weight = scale(closure_weight, saturate(0.5 * (1.0 + anisotropy)));
                if average(reflection_weight) >= CLOSURE_WEIGHT_CUTOFF
                    || average(transmission_weight) >= CLOSURE_WEIGHT_CUTOFF
                {
                    if diffuse_roughness_is_almost_zero(diffuse_roughness) {
                        if average(reflection_weight) >= CLOSURE_WEIGHT_CUTOFF {
                            closure.layers.push(Layer {
                                kind: LayerKind::Diffuse { normal },
                                weight: reflection_weight,
                                sample_weight: average(reflection_weight),
                            });
                        }
                        if average(transmission_weight) >= CLOSURE_WEIGHT_CUTOFF {
                            closure.layers.push(Layer {
                                kind: LayerKind::Translucent { normal },
                                weight: transmission_weight,
                                sample_weight: average(transmission_weight),
                            });
                        }
                    } else {
                        let param = oren_nayar_param(
                            clamped_base_color,
                            dot(normal, view),
                            diffuse_roughness,
                        );
                        if average(reflection_weight) >= CLOSURE_WEIGHT_CUTOFF {
                            closure.layers.push(Layer {
                                kind: LayerKind::OrenNayar { normal, param },
                                weight: reflection_weight,
                                sample_weight: average(reflection_weight),
                            });
                        }
                        if average(transmission_weight) >= CLOSURE_WEIGHT_CUTOFF {
                            closure.layers.push(Layer {
                                kind: LayerKind::RoughTranslucent {
                                    stored_normal: scale(normal, -1.0),
                                    param,
                                },
                                weight: transmission_weight,
                                sample_weight: average(transmission_weight),
                            });
                        }
                    }
                }
            } else {
                let ior_for_subsurface =
                    if material.subsurface_method == SubsurfaceMethod::RandomWalkSkin {
                        material.subsurface_ior
                    } else {
                        eta
                    };
                let setup = subsurface_setup(
                    material.subsurface_method,
                    closure_weight,
                    material.subsurface_radius,
                    material.subsurface_scale,
                    clamped_base_color,
                    valid_normal,
                    roughness,
                    ior_for_subsurface,
                    anisotropy,
                    false,
                );
                if setup.channels < 3 && average(setup.diffuse_weight) >= CLOSURE_WEIGHT_CUTOFF {
                    closure.layers.push(Layer {
                        kind: LayerKind::Diffuse {
                            normal: setup.normal,
                        },
                        weight: setup.diffuse_weight,
                        sample_weight: average(setup.diffuse_weight),
                    });
                }
                if setup.channels > 0 && setup.sample_weight >= CLOSURE_WEIGHT_CUTOFF {
                    closure.layers.push(Layer {
                        kind: LayerKind::Bssrdf(setup),
                        weight: setup.weight,
                        sample_weight: setup.sample_weight,
                    });
                }
                closure.subsurface = Some(setup);
            }
        }

        // Diffuse component.
        let diffuse_roughness = saturate(material.diffuse_roughness);
        let diffuse_weight = mul(base_color, scale(weight, 1.0 - subsurface_weight));
        if diffuse_roughness_is_almost_zero(diffuse_roughness) {
            if average(diffuse_weight) >= CLOSURE_WEIGHT_CUTOFF {
                closure.layers.push(Layer {
                    kind: LayerKind::Diffuse { normal },
                    weight: diffuse_weight,
                    sample_weight: average(diffuse_weight),
                });
            }
        } else {
            let param = oren_nayar_param(base_color, dot(normal, view), diffuse_roughness);
            if average(diffuse_weight) >= CLOSURE_WEIGHT_CUTOFF {
                closure.layers.push(Layer {
                    kind: LayerKind::OrenNayar { normal, param },
                    weight: diffuse_weight,
                    sample_weight: average(diffuse_weight),
                });
            }
        }
        closure.diffuse_albedo = diffuse_weight;
        closure.diffuse_sample_weight = average(diffuse_weight);
        closure.stack_weight = weight;
        closure.specular_energy = add(
            [closure.dielectric_layer_albedo; 3],
            mul(closure.metal_weight, metal_estimate),
        );
        closure.total_sample_weight = closure.layers.iter().map(|layer| layer.sample_weight).sum();
        closure
    }

    /// The dielectric Fresnel reflectance at one half-vector cosine.
    pub fn dielectric_fresnel(&self, cosine: f32) -> f32 {
        if !self.has_dielectric {
            return 0.0;
        }
        generalized_schlick_fresnel(cosine, self.eta, self.f0)
    }

    /// The conductor Fresnel reflectance at one half-vector cosine.
    pub fn conductor_fresnel(&self, cosine: f32) -> Color {
        conductor_fresnel_f82(cosine, self.metal_f0, self.metal_f82_b)
    }

    /// The combined specular reflectance weight at a reflection half vector,
    /// using the legacy summary fields.
    pub fn specular_fresnel_weighted(&self, cosine: f32) -> Color {
        let dielectric = self.dielectric_weight * self.dielectric_fresnel(cosine);
        let conductor = self.conductor_fresnel(cosine);
        std::array::from_fn(|channel| {
            self.energy_scale * (dielectric + self.metal_weight[channel] * conductor[channel])
        })
    }

    /// The probability of choosing a specular continuation under the legacy
    /// two-lobe mixture.
    pub fn specular_pick(&self) -> f32 {
        let specular = self.dielectric_sample_weight + self.metal_sample_weight;
        let total = self.diffuse_sample_weight + specular;
        if total > 0.0 {
            (specular / total).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// The sample-weighted roughness squared used to widen ray differentials.
    ///
    /// Each active closure layer contributes its sample weight times its
    /// roughness squared: the alpha product for the microfacet and thin-wall
    /// transmission layers, and one for every other kind, matching Cycles'
    /// `bsdf_get_specular_roughness_squared`. A mirror or smooth specular
    /// surface therefore leaves the direction spread unchanged while a rough
    /// or diffuse surface widens it.
    pub fn average_roughness_squared(&self) -> f32 {
        let mut sum = 0.0_f32;
        let mut total = 0.0_f32;
        for layer in &self.layers {
            let roughness_squared = match &layer.kind {
                LayerKind::Microfacet(bsdf) => bsdf.alpha_x * bsdf.alpha_y,
                LayerKind::ThinTransmission { bsdf } => bsdf.alpha_x * bsdf.alpha_y,
                _ => 1.0,
            };
            sum += layer.sample_weight * roughness_squared;
            total += layer.sample_weight;
        }
        if !total.is_finite() || total <= 0.0 {
            return 0.0;
        }
        sum / total
    }

    /// Evaluate every active BSDF closure at `wo` and return the weighted,
    /// summed evaluation (Cycles' `bsdf_eval` convention, including the
    /// outgoing cosine).
    pub fn evaluate_layers(&self, wi: [f32; 3], wo: [f32; 3], ng: [f32; 3]) -> Color {
        let mut total = [0.0_f32; 3];
        for layer in &self.layers {
            let (eval, _) = layer.eval(wi, wo, ng);
            total = add(total, eval);
        }
        total
    }

    /// The summed weighted evaluation and the selection-weighted pdf for a
    /// direction, following the Cycles one-sample MIS mixture.
    pub fn evaluate_layers_pdf(&self, wi: [f32; 3], wo: [f32; 3], ng: [f32; 3]) -> (Color, f32) {
        let mut total = [0.0_f32; 3];
        let mut sum_pdf = 0.0;
        let mut sum_weight = 0.0;
        for layer in &self.layers {
            let (eval, pdf) = layer.eval(wi, wo, ng);
            total = add(total, eval);
            if pdf != 0.0 {
                sum_pdf += pdf * layer.sample_weight;
            }
            sum_weight += layer.sample_weight;
        }
        let pdf = if sum_weight > 0.0 {
            sum_pdf / sum_weight
        } else {
            0.0
        };
        (total, pdf)
    }

    /// Select a closure by its sample weight and sample a direction from it.
    ///
    /// `rand_selection` picks the closure; `rand_direction` feeds the lobe's
    /// sampler in Cycles' order. Transparent and emission weights are carried
    /// separately, matching the engine's main path estimator.
    pub fn sample_layer(
        &self,
        wi: [f32; 3],
        ng: [f32; 3],
        rand_selection: f32,
        rand_direction: [f32; 3],
    ) -> Option<StackSample> {
        if self.layers.is_empty() || self.total_sample_weight <= 0.0 {
            return None;
        }
        let target = clamp(rand_selection, 0.0, 0.999_999) * self.total_sample_weight;
        let mut partial = 0.0;
        let mut chosen = self.layers.len() - 1;
        for (index, layer) in self.layers.iter().enumerate() {
            partial += layer.sample_weight;
            if target < partial {
                chosen = index;
                break;
            }
        }
        let layer = &self.layers[chosen];
        if layer.sample_weight <= 0.0 {
            return None;
        }
        let sample = layer.sample(wi, ng, rand_direction)?;
        Some(StackSample {
            layer: chosen,
            wo: sample.wo,
            eval: sample.eval,
            pdf: sample.pdf,
            selection_probability: layer.sample_weight / self.total_sample_weight,
            eta: sample.eta,
            transmit: sample.transmit,
            singular: sample.singular,
        })
    }

    /// The transparent BSDF's sample weight, or zero when it is below the
    /// closure cutoff. The spectrum weight is carried in `transparent_weight`.
    pub fn transparent_sample_weight(&self) -> f32 {
        average(self.transparent_weight)
    }
}

fn clamp_color(value: Color, upper: Color) -> Color {
    std::array::from_fn(|channel| value[channel].min(upper[channel].max(0.0)).max(0.0))
}

fn valid_reflection_normal(geometry: &PrincipledGeometry, normal: [f32; 3]) -> [f32; 3] {
    match geometry.geometric_normal {
        Some(geometric) => {
            if length_squared(sub(geometric, normal)) < 1e-12 {
                normal
            } else {
                ensure_valid_specular_reflection(geometric, geometry.view, normal)
            }
        }
        None => normal,
    }
}

/// The dielectric specular closure parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DielectricSpecular {
    /// The effective index of refraction after the specular factor mapping.
    pub eta: f32,
    /// The projected normal-incidence reflectance F0, clamped to [0, 1].
    pub f0: f32,
    /// The average Fresnel used for energy compensation.
    pub fss: f32,
    /// True when the specular lobe exists.
    pub present: bool,
}

/// Compute the dielectric specular parameters from the material's IOR and
/// glTF specular factor.
pub fn dielectric_specular(ior: f32, specular_factor: f32) -> DielectricSpecular {
    let ior = ior.max(1e-5);
    let level = (0.5 * specular_factor).max(0.0);
    let mut eta = ior;
    let mut f0 = f0_from_ior(eta);
    if level != 0.5 {
        f0 *= 2.0 * level;
        eta = ior_from_f0(f0);
        if ior < 1.0 {
            eta = 1.0 / eta;
        }
    }
    let f0 = f0.clamp(0.0, 1.0);
    let f0_real = f0_from_ior(eta);
    let fss_real = fresnel_dielectric_fss(eta);
    let s = ((fss_real - f0_real) / (1.0 - f0_real)).clamp(0.0, 1.0);
    let fss = f0 + (1.0 - f0) * s;
    DielectricSpecular {
        eta,
        f0,
        fss,
        present: eta != 1.0,
    }
}
