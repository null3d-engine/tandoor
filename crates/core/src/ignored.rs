//! The glTF inputs that a bake does not read and that would change its light.
//!
//! An input is reported only when it can matter: the material is on a traced
//! mesh, the input has an effect at its value, no override in the description
//! replaces it, and the settings trace the light it would change.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value};

use crate::bake::{BakeDescription, MaterialOverride, Settings};
use crate::names;
use crate::scene::{AlphaMode, Material, Scene, SceneSource, node_name};

/// One input that the bake leaves out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredInput {
    /// A stable name for the kind of input.
    pub code: &'static str,
    /// The input, what the bake does instead, and where it applies.
    pub message: String,
    /// The materials that carry the input.
    pub materials: Vec<String>,
    /// The nodes that carry the input or use its material.
    pub nodes: Vec<String>,
}

/// Every input of a loaded scene that the bake leaves out and that matters.
///
/// `scene` is the flattened form of `source` with the description's material
/// overrides applied.
pub fn ignored_inputs(
    source: &SceneSource,
    scene: &Scene,
    description: &BakeDescription,
) -> Vec<IgnoredInput> {
    let nodes: HashMap<u32, gltf::Node<'_>> = source
        .document
        .nodes()
        .map(|node| (node.index() as u32, node))
        .collect();
    let mut found = material_inputs(source, scene, description, &nodes);
    found.extend(vertex_colours(source, scene, description, &nodes));
    found.extend(node_inputs(scene, &nodes));
    found.extend(undeclared_lights(source, description));
    found
}

/// A material's ignored inputs, each with every node that uses the material.
fn material_inputs(
    source: &SceneSource,
    scene: &Scene,
    description: &BakeDescription,
    nodes: &HashMap<u32, gltf::Node<'_>>,
) -> Vec<IgnoredInput> {
    let mut users: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for mesh in &scene.meshes {
        let name = node_name(&nodes[&mesh.group]);
        let used_by = users.entry(mesh.material).or_default();
        if !used_by.contains(&name) {
            used_by.push(name);
        }
    }
    let mut found = Vec::new();
    for (gltf, material) in source.document.materials().zip(&scene.materials) {
        let Some(used_by) = gltf.index().and_then(|index| users.get(&index)) else {
            continue;
        };
        let case = MaterialCase {
            gltf,
            material,
            overrides: description.materials.get(&material.name),
            settings: &description.settings,
        };
        for (code, text) in case.ignored() {
            found.push(IgnoredInput {
                code,
                message: format!(
                    "material {}: {text} (used by {})",
                    material.name,
                    names::list(used_by)
                ),
                materials: vec![material.name.clone()],
                nodes: used_by.clone(),
            });
        }
    }
    found
}

/// What decides whether one material's ignored inputs matter.
struct MaterialCase<'a> {
    gltf: gltf::Material<'a>,
    /// The material after the description's overrides.
    material: &'a Material,
    overrides: Option<&'a MaterialOverride>,
    settings: &'a Settings,
}

impl MaterialCase<'_> {
    /// The code and the text of each ignored input that matters here.
    fn ignored(&self) -> Vec<(&'static str, &'static str)> {
        [
            (
                self.has_normal_map(),
                "ignored_normal_texture",
                "normalTexture is not read, so its bumps do not bend the light",
            ),
            (
                self.has_coat_normal_map(),
                "ignored_coat_normal_texture",
                "clearcoatNormalTexture is not read, so the coat stays smooth",
            ),
            (
                self.has_anisotropy_map(),
                "ignored_anisotropy_texture",
                "anisotropyTexture is not read, so one strength and direction apply everywhere",
            ),
            (
                self.has_iridescence_map(),
                "ignored_iridescence_texture",
                "the KHR_materials_iridescence textures are not read, so one film applies everywhere",
            ),
            (
                self.has_partial_iridescence(),
                "ignored_iridescence_factor",
                "an iridescenceFactor between 0 and 1 is read as 1",
            ),
            (
                self.has_volume_absorption(),
                "ignored_volume",
                "KHR_materials_volume is not read, so the glass absorbs no light",
            ),
            (
                self.has_strong_dispersion(),
                "ignored_dispersion",
                "a KHR_materials_dispersion value above 1 is read as 1",
            ),
            (
                self.number(
                    "KHR_materials_diffuse_transmission",
                    "diffuseTransmissionFactor",
                    0.0,
                ) > 0.0,
                "ignored_diffuse_transmission",
                "KHR_materials_diffuse_transmission is not read, so no diffuse light passes through",
            ),
            (
                self.extension("KHR_materials_pbrSpecularGlossiness")
                    .is_some(),
                "ignored_specular_glossiness",
                "KHR_materials_pbrSpecularGlossiness is not read, so the metallic-roughness values apply",
            ),
            (
                self.extension("KHR_materials_unlit").is_some(),
                "ignored_unlit",
                "KHR_materials_unlit is not read, so the surface reflects light as a lit material",
            ),
        ]
        .into_iter()
        .filter(|(matters, ..)| *matters)
        .map(|(_, code, text)| (code, text))
        .collect()
    }

    fn extension(&self, name: &str) -> Option<&Map<String, Value>> {
        self.gltf.extensions()?.get(name)?.as_object()
    }

    fn number(&self, extension: &str, field: &str, default: f64) -> f64 {
        self.extension(extension)
            .and_then(|object| object.get(field))
            .and_then(Value::as_f64)
            .unwrap_or(default)
    }

    /// True when a path may go on through this material's glass.
    fn refracts(&self) -> bool {
        self.settings.specular_transport
            && self.settings.glossy_bounces > 0
            && self.material.transmission_weight > 0.0
            && !self.material.thin_wall
    }

    fn has_normal_map(&self) -> bool {
        self.material.normal.is_none()
            && self
                .gltf
                .normal_texture()
                .is_some_and(|texture| texture.scale() != 0.0)
    }

    fn has_coat_normal_map(&self) -> bool {
        self.settings.specular_transport
            && self.material.coat_weight > 0.0
            && self.material.coat_normal.is_none()
            && self
                .extension("KHR_materials_clearcoat")
                .and_then(|coat| coat.get("clearcoatNormalTexture"))
                .is_some_and(|texture| texture.get("scale").and_then(Value::as_f64) != Some(0.0))
    }

    fn has_anisotropy_map(&self) -> bool {
        self.settings.specular_transport
            && self.material.anisotropic > 0.0
            && self
                .overrides
                .is_none_or(|overrides| overrides.anisotropic.is_none())
            && self
                .extension("KHR_materials_anisotropy")
                .is_some_and(|anisotropy| anisotropy.contains_key("anisotropyTexture"))
    }

    /// True when the glTF's own film applies: the settings trace it and the
    /// description names no thickness in its place.
    fn has_gltf_film(&self) -> bool {
        self.settings.specular_transport
            && self.material.thin_film_thickness > 0.0
            && self
                .overrides
                .is_none_or(|overrides| overrides.thin_film_thickness.is_none())
    }

    fn has_iridescence_map(&self) -> bool {
        self.has_gltf_film()
            && self
                .extension("KHR_materials_iridescence")
                .is_some_and(|film| {
                    film.contains_key("iridescenceTexture")
                        || film.contains_key("iridescenceThicknessTexture")
                })
    }

    fn has_partial_iridescence(&self) -> bool {
        self.has_gltf_film()
            && self.number("KHR_materials_iridescence", "iridescenceFactor", 0.0) < 1.0
    }

    fn has_volume_absorption(&self) -> bool {
        const VOLUME: &str = "KHR_materials_volume";
        let absorbs = self
            .extension(VOLUME)
            .and_then(|volume| volume.get("attenuationColor"))
            .and_then(Value::as_array)
            .is_some_and(|colour| {
                colour
                    .iter()
                    .filter_map(Value::as_f64)
                    .any(|channel| channel < 1.0)
            });
        self.refracts()
            && absorbs
            && self.number(VOLUME, "thicknessFactor", 0.0) > 0.0
            && self
                .number(VOLUME, "attenuationDistance", f64::INFINITY)
                .is_finite()
    }

    fn has_strong_dispersion(&self) -> bool {
        self.refracts()
            && self
                .overrides
                .is_none_or(|overrides| overrides.transmission_dispersion_scale.is_none())
            && self.number("KHR_materials_dispersion", "dispersion", 0.0) > 1.0
    }
}

/// The meshes whose vertex colours would tint their material.
fn vertex_colours(
    source: &SceneSource,
    scene: &Scene,
    description: &BakeDescription,
    nodes: &HashMap<u32, gltf::Node<'_>>,
) -> Vec<IgnoredInput> {
    let mut tinted: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for node in scene_nodes(scene, nodes) {
        let Some(mesh) = node.mesh() else { continue };
        for primitive in mesh.primitives() {
            let Some(index) = primitive.material().index() else {
                continue;
            };
            let material = &scene.materials[index];
            let replaced = description
                .materials
                .get(&material.name)
                .is_some_and(|overrides| overrides.base_color.is_some());
            let reader = primitive.reader(|buffer| Some(&source.buffers[buffer.index()]));
            let Some(mut colours) = reader.read_colors(0).map(|colours| colours.into_rgba_f32())
            else {
                continue;
            };
            let reads_alpha = material.alpha_mode != AlphaMode::Opaque;
            let tints = colours.any(|colour| {
                colour[..3].iter().any(|channel| *channel != 1.0)
                    || (reads_alpha && colour[3] != 1.0)
            });
            let name = node_name(node);
            let named = tinted.entry(index).or_default();
            if tints && !replaced && !named.contains(&name) {
                named.push(name);
            }
        }
    }
    tinted
        .into_iter()
        .filter(|(_, used_by)| !used_by.is_empty())
        .map(|(index, used_by)| {
            let material = &scene.materials[index].name;
            IgnoredInput {
                code: "ignored_vertex_colour",
                message: format!(
                    "material {material}: the vertex colours (COLOR_0) of {} are not read, so they do not tint the light",
                    names::list(&used_by)
                ),
                materials: vec![material.clone()],
                nodes: used_by,
            }
        })
        .collect()
}

/// The traced nodes that ask for a shape or a visibility the bake leaves out.
fn node_inputs(scene: &Scene, nodes: &HashMap<u32, gltf::Node<'_>>) -> Vec<IgnoredInput> {
    let mut parents: HashMap<u32, u32> = HashMap::new();
    for (&index, node) in nodes {
        for child in node.children() {
            parents.insert(child.index() as u32, index);
        }
    }
    let hidden = |node: &gltf::Node<'_>| {
        let mut current = Some(node.index() as u32);
        while let Some(index) = current {
            if hides(&nodes[&index]) {
                return true;
            }
            current = parents.get(&index).copied();
        }
        false
    };
    let traced = scene_nodes(scene, nodes);
    let report = |code, text: &str, applies: &dyn Fn(&gltf::Node<'_>) -> bool| {
        let named: Vec<String> = traced
            .iter()
            .filter(|node| applies(node))
            .map(|node| node_name(node))
            .collect();
        (!named.is_empty()).then(|| IgnoredInput {
            code,
            message: format!("{text}: {}", names::list(&named)),
            materials: Vec::new(),
            nodes: named,
        })
    };
    [
        report(
            "ignored_skin",
            "a skin is not applied; the mesh bakes in its bind pose",
            &|node| node.skin().is_some(),
        ),
        report(
            "ignored_morph_weights",
            "morph weights are not applied; the mesh bakes in its base shape",
            &has_morph_weights,
        ),
        report(
            "ignored_instances",
            "EXT_mesh_gpu_instancing is not read; one copy of the mesh is traced",
            &|node| node.extension_value("EXT_mesh_gpu_instancing").is_some(),
        ),
        report(
            "ignored_visibility",
            "KHR_node_visibility is not read; the hidden mesh is traced",
            &hidden,
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn hides(node: &gltf::Node<'_>) -> bool {
    node.extension_value("KHR_node_visibility")
        .and_then(|visibility| visibility.get("visible"))
        .and_then(Value::as_bool)
        == Some(false)
}

/// True when the node's morph weights, or else its mesh's, move a vertex.
fn has_morph_weights(node: &gltf::Node<'_>) -> bool {
    node.weights()
        .or_else(|| node.mesh().and_then(|mesh| mesh.weights()))
        .is_some_and(|weights| weights.iter().any(|weight| *weight != 0.0))
}

/// The glTF lights that the description does not list.
///
/// The description is the whole light rig, so such a light adds nothing.
fn undeclared_lights(source: &SceneSource, description: &BakeDescription) -> Option<IgnoredInput> {
    let declared = |name: &str| description.lights.iter().any(|light| light.name == name);
    let missing: Vec<String> = source
        .placements()
        .filter_map(|(node, _)| Some((node.light()?, node)))
        .filter(|(light, _)| light.intensity() > 0.0)
        .filter(|(light, node)| {
            !light.name().is_some_and(declared) && !node.name().is_some_and(declared)
        })
        .map(|(light, node)| {
            node.name()
                .or(light.name())
                .map_or_else(|| format!("light-{}", light.index()), str::to_owned)
        })
        .collect();
    (!missing.is_empty()).then(|| IgnoredInput {
        code: "ignored_scene_light",
        message: format!(
            "the bake traces only the description's lights; it does not list these lights of the glTF: {}",
            names::list(&missing)
        ),
        materials: Vec::new(),
        nodes: missing,
    })
}

/// The nodes of the flattened meshes, each once and in mesh order.
fn scene_nodes<'a, 'b>(
    scene: &Scene,
    nodes: &'b HashMap<u32, gltf::Node<'a>>,
) -> Vec<&'b gltf::Node<'a>> {
    let mut groups: Vec<u32> = scene.meshes.iter().map(|mesh| mesh.group).collect();
    groups.dedup();
    groups.iter().map(|group| &nodes[group]).collect()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use serde_json::json;

    use super::*;

    /// The ignored inputs of the analytic scene after an edit of its glTF and
    /// one of its description. The settings start with glossy paths on.
    fn ignored(
        edit_scene: impl FnOnce(&mut Value),
        edit_description: impl FnOnce(&mut Value),
    ) -> Vec<IgnoredInput> {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/analytic");
        let folder: PathBuf = std::env::temp_dir().join(format!(
            "tandoor-ignored-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&folder).expect("the temporary folder");
        std::fs::copy(fixture.join("analytic.bin"), folder.join("analytic.bin"))
            .expect("copy the buffer");
        let read = |name: &str| -> Value {
            let text = std::fs::read_to_string(fixture.join(name)).expect("the fixture");
            serde_json::from_str(&text).expect("the fixture's JSON")
        };
        let mut gltf = read("analytic.gltf");
        gltf["images"] = json!([{ "uri": "bumps.png" }]);
        gltf["textures"] = json!([{ "source": 0 }]);
        edit_scene(&mut gltf);
        std::fs::write(folder.join("analytic.gltf"), gltf.to_string()).expect("write the scene");
        let mut bake = read("analytic.bake.json");
        bake["settings"] = json!({ "samples": 1, "glossyBounces": 4 });
        edit_description(&mut bake);
        std::fs::write(folder.join("bake.json"), bake.to_string()).expect("write the bake");

        let description =
            BakeDescription::load(folder.join("bake.json")).expect("a valid description");
        let source = SceneSource::open(folder.join("analytic.gltf")).expect("the scene");
        let scene = Scene::from_source(&source, &description.pages[0], &description.materials)
            .expect("the flattened scene");
        let _ = std::fs::remove_dir_all(&folder);
        ignored_inputs(&source, &scene, &description)
    }

    fn codes(found: &[IgnoredInput]) -> Vec<&'static str> {
        found.iter().map(|input| input.code).collect()
    }

    /// The codes for a scene whose one material has the given extensions.
    fn material_codes(
        extensions: Value,
        edit_description: impl FnOnce(&mut Value),
    ) -> Vec<&'static str> {
        codes(&ignored(
            |gltf| gltf["materials"][0]["extensions"] = extensions,
            edit_description,
        ))
    }

    fn unchanged(_: &mut Value) {}

    #[test]
    fn a_plain_scene_has_nothing_to_report() {
        assert_eq!(ignored(unchanged, unchanged), []);
    }

    #[test]
    fn a_normal_map_names_its_material_and_nodes() {
        let with_map = |scale: f64| {
            move |gltf: &mut Value| {
                gltf["materials"][0]["normalTexture"] = json!({ "index": 0, "scale": scale });
            }
        };
        let found = ignored(with_map(1.0), unchanged);
        assert_eq!(codes(&found), ["ignored_normal_texture"]);
        assert_eq!(found[0].materials, ["white"]);
        assert_eq!(found[0].nodes, ["floor"]);
        assert_eq!(
            found[0].message,
            "material white: normalTexture is not read, so its bumps do not bend the light (used by floor)"
        );

        assert_eq!(
            ignored(with_map(0.0), unchanged),
            [],
            "a zero scale is flat"
        );
        assert_eq!(
            ignored(with_map(1.0), |bake| {
                bake["materials"] = json!({ "white": { "normal": [0.0, 1.0, 0.0] } });
            }),
            [],
            "the description's normal replaces the map"
        );
    }

    #[test]
    fn an_override_answers_for_every_material_with_its_name() {
        let found = ignored(
            |gltf| {
                gltf["materials"][0]["normalTexture"] = json!({ "index": 0 });
                let white = gltf["materials"][0].clone();
                gltf["materials"] = json!([white, white]);
                gltf["meshes"][0]["primitives"][0]["material"] = json!(1);
            },
            |bake| bake["materials"] = json!({ "white": { "normal": [0.0, 1.0, 0.0] } }),
        );
        assert_eq!(found, []);
    }

    #[test]
    fn an_unused_material_is_not_reported() {
        let found = ignored(
            |gltf| {
                gltf["materials"]
                    .as_array_mut()
                    .expect("materials")
                    .push(json!({ "name": "spare", "normalTexture": { "index": 0 } }));
            },
            unchanged,
        );
        assert_eq!(found, []);
    }

    #[test]
    fn a_coat_normal_map_matters_under_a_coat() {
        let coat = |factor: f64, scale: f64| {
            json!({ "KHR_materials_clearcoat": {
                "clearcoatFactor": factor,
                "clearcoatNormalTexture": { "index": 0, "scale": scale },
            }})
        };
        assert_eq!(
            material_codes(coat(1.0, 1.0), unchanged),
            ["ignored_coat_normal_texture"]
        );
        assert!(material_codes(coat(0.0, 1.0), unchanged).is_empty());
        assert!(material_codes(coat(1.0, 0.0), unchanged).is_empty());
        assert!(
            material_codes(coat(1.0, 1.0), |bake| {
                bake["settings"]["specularTransport"] = json!(false);
            })
            .is_empty(),
            "no coat is traced without specular transport"
        );
    }

    #[test]
    fn an_anisotropy_map_matters_at_a_strength_above_zero() {
        let anisotropy = |strength: f64| {
            json!({ "KHR_materials_anisotropy": {
                "anisotropyStrength": strength,
                "anisotropyTexture": { "index": 0 },
            }})
        };
        assert_eq!(
            material_codes(anisotropy(0.5), unchanged),
            ["ignored_anisotropy_texture"]
        );
        assert!(material_codes(anisotropy(0.0), unchanged).is_empty());
        let replaced = material_codes(anisotropy(0.5), |bake| {
            bake["materials"] = json!({ "white": { "anisotropic": 0.3 } });
        });
        assert!(replaced.is_empty(), "the description's strength applies");
    }

    #[test]
    fn a_film_reports_its_maps_and_its_partial_factor() {
        let film = json!({ "KHR_materials_iridescence": {
            "iridescenceFactor": 0.5,
            "iridescenceThicknessTexture": { "index": 0 },
        }});
        assert_eq!(
            material_codes(film.clone(), unchanged),
            ["ignored_iridescence_texture", "ignored_iridescence_factor"]
        );
        assert!(
            material_codes(film, |bake| {
                bake["materials"] = json!({ "white": { "thinFilmThickness": 300.0 } });
            })
            .is_empty(),
            "the description's film replaces the glTF's"
        );
        let full = json!({ "KHR_materials_iridescence": { "iridescenceFactor": 1.0 } });
        assert!(material_codes(full, unchanged).is_empty());
    }

    #[test]
    fn a_volume_matters_when_light_goes_through_absorbing_glass() {
        let glass = |colour: Value, thickness: f64| {
            json!({
                "KHR_materials_transmission": { "transmissionFactor": 1.0 },
                "KHR_materials_volume": {
                    "thicknessFactor": thickness,
                    "attenuationColor": colour,
                    "attenuationDistance": 0.1,
                },
            })
        };
        let green = json!([0.2, 0.9, 0.3]);
        assert_eq!(
            material_codes(glass(green.clone(), 0.5), unchanged),
            ["ignored_volume"]
        );
        assert!(material_codes(glass(json!([1.0, 1.0, 1.0]), 0.5), unchanged).is_empty());
        assert!(
            material_codes(glass(green.clone(), 0.0), unchanged).is_empty(),
            "a zero thickness has no volume"
        );
        assert!(
            material_codes(glass(green.clone(), 0.5), |bake| {
                bake["settings"]["glossyBounces"] = json!(0);
            })
            .is_empty(),
            "no path goes on through the glass"
        );
        assert!(
            material_codes(glass(green, 0.5), |bake| {
                bake["materials"] = json!({ "white": { "thinWall": true } });
            })
            .is_empty(),
            "a thin wall has no inside"
        );
    }

    #[test]
    fn a_dispersion_above_one_is_reported() {
        let glass = |dispersion: f64| {
            json!({
                "KHR_materials_transmission": { "transmissionFactor": 1.0 },
                "KHR_materials_dispersion": { "dispersion": dispersion },
            })
        };
        assert_eq!(
            material_codes(glass(2.0), unchanged),
            ["ignored_dispersion"]
        );
        assert!(material_codes(glass(1.0), unchanged).is_empty());
    }

    #[test]
    fn the_unread_material_models_are_reported() {
        assert_eq!(
            material_codes(
                json!({
                    "KHR_materials_diffuse_transmission": { "diffuseTransmissionFactor": 0.4 },
                    "KHR_materials_pbrSpecularGlossiness": {},
                    "KHR_materials_unlit": {},
                }),
                unchanged
            ),
            [
                "ignored_diffuse_transmission",
                "ignored_specular_glossiness",
                "ignored_unlit"
            ]
        );
    }

    #[test]
    fn vertex_colours_are_reported_unless_replaced() {
        // The positions stand in for colours that are not all white.
        let tint = |gltf: &mut Value| {
            gltf["meshes"][0]["primitives"][0]["attributes"]["COLOR_0"] = json!(0);
        };
        let found = ignored(tint, unchanged);
        assert_eq!(codes(&found), ["ignored_vertex_colour"]);
        assert_eq!(found[0].materials, ["white"]);
        assert_eq!(found[0].nodes, ["floor"]);
        assert_eq!(
            ignored(tint, |bake| {
                bake["materials"] = json!({ "white": { "baseColor": [0.5, 0.5, 0.5] } });
            }),
            []
        );
    }

    #[test]
    fn a_skin_a_morph_and_instances_are_reported() {
        let found = ignored(
            |gltf| {
                gltf["skins"] = json!([{ "joints": [0] }]);
                gltf["nodes"][0]["skin"] = json!(0);
                gltf["nodes"][0]["weights"] = json!([0.0, 0.5]);
                gltf["nodes"][0]["extensions"] = json!({
                    "EXT_mesh_gpu_instancing": { "attributes": {} }
                });
            },
            unchanged,
        );
        assert_eq!(
            codes(&found),
            ["ignored_skin", "ignored_morph_weights", "ignored_instances"]
        );
        assert!(found.iter().all(|input| input.nodes == ["floor"]));

        let at_rest = ignored(
            |gltf| gltf["nodes"][0]["weights"] = json!([0.0, 0.0]),
            unchanged,
        );
        assert_eq!(at_rest, []);
    }

    #[test]
    fn a_hidden_parent_hides_the_mesh() {
        let with_parent = |visible: bool| {
            move |gltf: &mut Value| {
                gltf["nodes"].as_array_mut().expect("nodes").push(json!({
                    "name": "group",
                    "children": [0],
                    "extensions": { "KHR_node_visibility": { "visible": visible } },
                }));
                gltf["scenes"][0]["nodes"] = json!([1]);
            }
        };
        let found = ignored(with_parent(false), unchanged);
        assert_eq!(codes(&found), ["ignored_visibility"]);
        assert_eq!(found[0].nodes, ["floor"]);
        assert_eq!(ignored(with_parent(true), unchanged), []);
    }

    #[test]
    fn a_scene_light_that_the_description_leaves_out_is_reported() {
        let with_light = |name: &str, intensity: f64| {
            let name = name.to_owned();
            move |gltf: &mut Value| {
                gltf["extensions"] = json!({ "KHR_lights_punctual": {
                    "lights": [{ "type": "point", "intensity": intensity }]
                }});
                gltf["nodes"].as_array_mut().expect("nodes").push(json!({
                    "name": name,
                    "extensions": { "KHR_lights_punctual": { "light": 0 } },
                }));
                gltf["scenes"][0]["nodes"] = json!([0, 1]);
            }
        };
        let found = ignored(with_light("window", 5.0), unchanged);
        assert_eq!(codes(&found), ["ignored_scene_light"]);
        assert_eq!(found[0].nodes, ["window"]);
        assert_eq!(ignored(with_light("window", 0.0), unchanged), []);
        assert_eq!(
            ignored(with_light("lamp", 5.0), unchanged),
            [],
            "the description lists this light"
        );
    }

    #[test]
    fn a_volume_without_transmission_is_solid() {
        let volume = json!({ "KHR_materials_volume": {
            "thicknessFactor": 0.5,
            "attenuationColor": [0.2, 0.9, 0.3],
            "attenuationDistance": 0.1,
        }});
        assert!(material_codes(volume, unchanged).is_empty());
    }

    /// A vertex's alpha matters only to a material that reads alpha.
    #[test]
    fn a_vertex_alpha_matters_to_a_material_with_coverage() {
        let white = |alpha: &'static str, mode: &'static str| {
            move |gltf: &mut Value| {
                let mut push = |list: &str, item: Value| {
                    let items = gltf[list].as_array_mut().expect(list);
                    items.push(item);
                    items.len() - 1
                };
                let uri = format!("data:application/octet-stream;base64,{alpha}");
                let buffer = push("buffers", json!({ "uri": uri, "byteLength": 16 }));
                let view = push("bufferViews", json!({ "buffer": buffer, "byteLength": 16 }));
                let colours = push(
                    "accessors",
                    json!({
                        "bufferView": view,
                        "componentType": 5121,
                        "normalized": true,
                        "count": 4,
                        "type": "VEC4",
                    }),
                );
                gltf["meshes"][0]["primitives"][0]["attributes"]["COLOR_0"] = json!(colours);
                gltf["materials"][0]["alphaMode"] = json!(mode);
            }
        };
        // Four white vertices with an alpha of 255, and of 128.
        let (full, half) = ("/////////////////////w==", "////gP///4D///+A////gA==");
        for (alpha, mode, reported) in [
            (full, "OPAQUE", false),
            (half, "OPAQUE", false),
            (full, "BLEND", false),
            (half, "BLEND", true),
        ] {
            let found = codes(&ignored(white(alpha, mode), unchanged));
            assert_eq!(
                found == ["ignored_vertex_colour"],
                reported,
                "{alpha} {mode}"
            );
            assert_eq!(found.is_empty(), !reported, "{found:?}");
        }
    }
}
