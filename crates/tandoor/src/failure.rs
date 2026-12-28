//! A failure as data: a stable code, the names at fault and a remedy.
//!
//! [`BakeError`]'s text says what went wrong. An [`ErrorReport`] adds what a
//! program needs to act on it, so no caller reads names out of the text.

use serde::Serialize;
use tandoor_core::audit_faults::AuditFaultKind;
use tandoor_core::bake::BakeError as DescriptionError;
use tandoor_core::scene::{NameRole, SceneError, UnknownName};

use crate::BakeError;

/// One failure, for people and for programs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorReport {
    /// A stable name for the kind of failure.
    pub code: &'static str,
    /// What went wrong, for people.
    pub message: String,
    /// The page at fault, when one page is.
    pub page: Option<String>,
    /// The nodes at fault.
    pub nodes: Vec<String>,
    /// The materials at fault.
    pub materials: Vec<String>,
    /// What to change, when it is known.
    pub fix: Option<String>,
}

impl ErrorReport {
    /// A failure with no names and no remedy.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            page: None,
            nodes: Vec::new(),
            materials: Vec::new(),
            fix: None,
        }
    }

    fn page(mut self, page: &str) -> Self {
        self.page = Some(page.to_owned());
        self
    }

    fn node(mut self, node: &str) -> Self {
        self.nodes.push(node.to_owned());
        self
    }

    fn material(mut self, material: &str) -> Self {
        self.materials.push(material.to_owned());
        self
    }

    /// The same failure with a remedy.
    pub fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    fn description(source: Option<&DescriptionError>, message: String) -> Self {
        let report = |code| Self::new(code, message);
        match source {
            Some(DescriptionError::Read { .. }) => report("description_unreadable"),
            Some(DescriptionError::Parse { misspelling, .. }) => {
                let report = report("description_syntax");
                match misspelling {
                    Some(word) => report.fix(replacement(&word.nearest, &word.name)),
                    None => report,
                }
            }
            Some(DescriptionError::InvalidWithUnknown { unknown, .. }) => {
                let mut report = report("description_invalid");
                let mut fixes = Vec::new();
                for field in unknown {
                    if let Some(nearest) = &field.nearest {
                        push_new(&mut fixes, replacement(nearest, &field.name));
                    }
                }
                if !fixes.is_empty() {
                    report.fix = Some(fixes.join("; "));
                }
                report
            }
            _ => report("description_invalid"),
        }
    }

    fn scene(source: Option<&SceneError>, message: String) -> Self {
        let report = |code| Self::new(code, message.clone());
        match source {
            Some(SceneError::Gltf { .. } | SceneError::Resource { .. }) => {
                report("scene_unreadable")
            }
            Some(SceneError::Hierarchy { node, .. } | SceneError::MeshData { node, .. }) => {
                report("scene_invalid").node(node)
            }
            Some(SceneError::UnknownNames { names }) => Self::unknown_names(names, message),
            Some(SceneError::MissingLightUv { name, uv_set }) => {
                report("missing_light_uv").node(name).fix(format!(
                    "add light-map coordinates to {name} as TEXCOORD_{uv_set}, or set the page's uvSet to a set it has"
                ))
            }
            Some(SceneError::MissingMaterialUv { node, name, .. }) => report("missing_material_uv")
                .node(node)
                .material(name)
                .fix(format!("add texture coordinates to {node} as TEXCOORD_0")),
            Some(SceneError::TextureUvSet { name, nodes, .. }) => {
                let mut report = report("material_uv_set").material(name);
                report.nodes.clone_from(nodes);
                report.fix("give the material's textures TEXCOORD_0 and the light map TEXCOORD_1")
            }
            Some(SceneError::UnsupportedTextureUvSet { name, .. }) => report("material_uv_set")
                .material(name)
                .fix("point the material's textures at TEXCOORD_0"),
            Some(
                SceneError::MissingImage { name, .. } | SceneError::MissingTexture { name, .. },
            ) => report("scene_invalid").material(name),
            Some(SceneError::NoPositions { mesh } | SceneError::NoMaterial { mesh }) => {
                report("scene_invalid").node(mesh)
            }
            _ => report("scene_invalid"),
        }
    }

    fn unknown_names(names: &[UnknownName], message: String) -> Self {
        let mut report = Self::new("unknown_name", message);
        let mut pages: Vec<&String> = names.iter().filter_map(|name| name.page.as_ref()).collect();
        pages.dedup();
        if let [page] = pages[..] {
            report = report.page(page);
        }
        for name in names {
            let list = if name.role == NameRole::Material {
                &mut report.materials
            } else {
                &mut report.nodes
            };
            push_new(list, name.name.clone());
        }
        let mut fixes = Vec::new();
        for name in names {
            if let Some(nearest) = &name.nearest {
                push_new(&mut fixes, replacement(nearest, &name.name));
            }
        }
        if !fixes.is_empty() {
            report.fix = Some(fixes.join("; "));
        }
        report
    }

    fn audit(faults: &[crate::AuditFault], message: String) -> Self {
        let mut report = Self::new("audit_failed", message);
        let mut fixes = Vec::new();
        for fault in faults {
            let fix = match fault.kind {
                AuditFaultKind::Overlap => "give each chart its own area in the light-map UV set",
                AuditFaultKind::Margin => {
                    "move the charts further apart, or lower the page's chartMarginTexels if the consumer samples no wider"
                }
                AuditFaultKind::NoArea => {
                    "unwrap the flat triangles into the light-map UV set, or delete them"
                }
            };
            push_new(&mut fixes, fix);
            for node in &fault.nodes {
                push_new(&mut report.nodes, node.clone());
            }
            for material in &fault.materials {
                push_new(&mut report.materials, material.clone());
            }
        }
        report.fix(fixes.join("; "))
    }
}

fn replacement(right: &str, wrong: &str) -> String {
    format!("use {right} in place of {wrong}")
}

fn push_new<T: PartialEq>(list: &mut Vec<T>, value: T) {
    if !list.contains(&value) {
        list.push(value);
    }
}

impl From<&BakeError> for ErrorReport {
    fn from(error: &BakeError) -> Self {
        let report = |code| Self::new(code, error.to_string());
        match error {
            BakeError::Description { source, .. } => {
                Self::description(source.downcast_ref(), error.to_string())
            }
            BakeError::Scene { source, .. } => {
                Self::scene(source.downcast_ref(), error.to_string())
            }
            BakeError::SceneFile { .. } => {
                report("scene_unreadable").fix("correct scene.file in the bake description")
            }
            BakeError::SceneFileMismatch { description, .. } => {
                report("scene_mismatch").fix(format!("pass {description}"))
            }
            BakeError::Raster { .. } => report("raster_failed"),
            BakeError::Read { .. } => report("file_unreadable"),
            BakeError::Exr { .. } | BakeError::Write { .. } | BakeError::Manifest { .. } => {
                report("write_failed")
            }
            BakeError::PageOutOfRange { count, .. } => {
                report("unknown_page").fix(format!("use an index from 0 to {}", count - 1))
            }
            BakeError::PageNotFound { nearest, .. } => {
                let report = report("unknown_page");
                match nearest {
                    Some(nearest) => report.fix(format!("use page {nearest}")),
                    None => report,
                }
            }
            BakeError::InvalidPageIndex { .. } => report("unknown_page"),
            BakeError::OutputExists { .. } => {
                report("output_exists").fix("pass --force to replace it, or choose another output")
            }
            BakeError::OutputOfAnotherPage { .. } => report("output_of_another_page")
                .fix("write this page to another folder or another file name"),
            BakeError::DiagnosticPathCollision { .. }
            | BakeError::OutputSymlinkChain { .. }
            | BakeError::ReservedOutputName { .. }
            | BakeError::OutputName { .. } => report("invalid_output"),
            BakeError::OutputLocked { .. } => {
                report("output_locked").fix("wait for the other run to end, then run again")
            }
            BakeError::OutputNotLockable { .. } => report("output_not_lockable").fix(
                "write to a folder that you can change, on a disk with file locks, then copy the files",
            ),
            BakeError::OutputKept { original, .. } => Self {
                message: error.to_string(),
                ..Self::from(original.as_ref())
            }
            .fix("move each kept file to its own name"),
            BakeError::OutputPartial { .. } => report("output_partial"),
            BakeError::OutputCleanup { original, .. } => Self {
                message: error.to_string(),
                ..Self::from(original.as_ref())
            },
            BakeError::InvalidFootprintShare
            | BakeError::ZeroSamples
            | BakeError::InvalidRows { .. }
            | BakeError::InvalidSize { .. } => report("invalid_option"),
            BakeError::RowsOutOfRange { page, .. } => report("invalid_option").page(page),
            BakeError::NoDirectionSpec => {
                report("no_direction").fix("add a direction request that names its lights")
            }
            BakeError::NoLights => report("no_lights").fix("add a light to the description"),
            BakeError::PageHasNoLights { page } => report("no_lights")
                .page(page)
                .fix("name a group that holds a light in the page's lightGroups"),
            BakeError::EmptyPage { page } => report("empty_page")
                .page(page)
                .fix("check the page's targets and its uvSet"),
            BakeError::MissingTargetChart { page, target, node } => report("missing_chart")
                .page(page)
                .node(node)
                .fix(format!("give {target} a larger chart, or bake a larger page")),
            BakeError::Audit { page, faults } => {
                Self::audit(faults, error.to_string()).page(page)
            }
            BakeError::FootprintBand { page, .. } => {
                report("footprint_failed").page(page).fix(FOOTPRINT_FIX)
            }
            BakeError::FootprintTargetBand { page, node, .. } => report("footprint_failed")
                .page(page)
                .node(node)
                .fix(FOOTPRINT_FIX),
            BakeError::MissingFootprintDistance => report("gpu_failed"),
            BakeError::NonFiniteRadiance { page, .. } => report("non_finite_radiance").page(page),
            BakeError::NoAdapter => report("no_adapter")
                .fix("install a Vulkan, Metal or DirectX 12 driver; a software one is enough with --software"),
            BakeError::NoRayQuery { .. } => report("no_ray_query").fix("pass --software"),
            BakeError::NoStructures { .. } | BakeError::Gpu { .. } => report("gpu_failed"),
            BakeError::Cancelled => report("cancelled"),
        }
    }
}

impl From<BakeError> for ErrorReport {
    fn from(error: BakeError) -> Self {
        Self::from(&error)
    }
}

impl From<BakeError> for Box<ErrorReport> {
    fn from(error: BakeError) -> Self {
        Self::new(ErrorReport::from(&error))
    }
}

const FOOTPRINT_FIX: &str =
    "make the light-map chart cover the whole surface, with every visible triangle inside it";

#[cfg(test)]
mod tests {
    use tandoor_core::bake::BakeDescription;

    use super::*;
    use crate::AuditFault;

    fn io() -> std::io::Error {
        std::io::Error::other("detail")
    }

    fn text(value: &str) -> String {
        value.to_owned()
    }

    fn footprint(target: Option<&str>) -> BakeError {
        match target {
            None => BakeError::FootprintBand {
                page: text("hall"),
                checked: 10,
                beyond: 5,
                share_percent: 50.0,
                band_texels: 8.0,
                ring: 8,
                loaded: 2048,
                epsilon: 1e-6,
            },
            Some(target) => BakeError::FootprintTargetBand {
                page: text("hall"),
                target: format!("{target}-1"),
                node: text(target),
                checked: 100,
                beyond: 50,
                share_percent: 50.0,
                band_texels: 8.0,
                epsilon: 1e-3,
                min_hits: 16,
            },
        }
    }

    #[test]
    fn every_failure_has_its_code() {
        let gpu = || BakeError::gpu(anyhow::anyhow!("lost"));
        let not_lockable = || BakeError::OutputNotLockable {
            folder: text("a"),
            source: io(),
        };
        let cases = [
            (BakeError::description(io()), "description_invalid"),
            (BakeError::scene(io()), "scene_invalid"),
            (
                BakeError::SceneFile {
                    path: text("a.glb"),
                    source: io(),
                },
                "scene_unreadable",
            ),
            (
                BakeError::SceneFileMismatch {
                    description: text("a.glb"),
                    provided: text("b.glb"),
                },
                "scene_mismatch",
            ),
            (BakeError::raster(io()), "raster_failed"),
            (
                BakeError::Read {
                    path: text("a"),
                    source: io(),
                },
                "file_unreadable",
            ),
            (BakeError::exr(io()), "write_failed"),
            (
                BakeError::Write {
                    path: text("a"),
                    source: io(),
                },
                "write_failed",
            ),
            (BakeError::manifest(io()), "write_failed"),
            (not_lockable(), "output_not_lockable"),
            (
                BakeError::OutputKept {
                    original: Box::new(BakeError::OutputLocked { folder: text("a") }),
                    files: text("the radiance file a/b.exr as a/c"),
                },
                "output_locked",
            ),
            (
                BakeError::PageOutOfRange { index: 3, count: 2 },
                "unknown_page",
            ),
            (
                BakeError::InvalidPageIndex {
                    selector: text("99999999999999999999"),
                },
                "unknown_page",
            ),
            (
                BakeError::OutputExists { paths: text("a") },
                "output_exists",
            ),
            (
                BakeError::OutputOfAnotherPage {
                    path: text("a"),
                    owner: text("hall"),
                },
                "output_of_another_page",
            ),
            (
                BakeError::DiagnosticPathCollision {
                    first: text("a"),
                    second: text("b"),
                },
                "invalid_output",
            ),
            (
                BakeError::OutputSymlinkChain {
                    path: text("a"),
                    max: 8,
                },
                "invalid_output",
            ),
            (BakeError::OutputName { path: text("a") }, "invalid_output"),
            (
                BakeError::OutputPartial { message: text("a") },
                "output_partial",
            ),
            (BakeError::InvalidFootprintShare, "invalid_option"),
            (BakeError::ZeroSamples, "invalid_option"),
            (
                BakeError::InvalidRows { start: 2, end: 1 },
                "invalid_option",
            ),
            (BakeError::InvalidSize { field: "a size" }, "invalid_option"),
            (BakeError::NoDirectionSpec, "no_direction"),
            (BakeError::NoLights, "no_lights"),
            (BakeError::MissingFootprintDistance, "gpu_failed"),
            (BakeError::NoAdapter, "no_adapter"),
            (
                BakeError::NoRayQuery {
                    detail: text("a gpu"),
                },
                "no_ray_query",
            ),
            (BakeError::NoStructures { detail: text("a") }, "gpu_failed"),
            (gpu(), "gpu_failed"),
            (BakeError::Cancelled, "cancelled"),
        ];
        for (error, code) in cases {
            let report = ErrorReport::from(&error);
            assert_eq!(report.code, code, "{error:?}");
            assert_eq!(report.message, error.to_string());
            assert_eq!(report.page, None, "{error:?}");
        }
    }

    #[test]
    fn a_page_failure_names_its_page_and_target() {
        let page = || text("hall");
        let cases = [
            (
                BakeError::RowsOutOfRange {
                    page: page(),
                    start: 0,
                    end: 9,
                    height: 4,
                },
                "invalid_option",
                None,
            ),
            (
                BakeError::PageHasNoLights { page: page() },
                "no_lights",
                None,
            ),
            (BakeError::EmptyPage { page: page() }, "empty_page", None),
            (
                BakeError::MissingTargetChart {
                    page: page(),
                    target: text("lamp-1"),
                    node: text("lamp"),
                },
                "missing_chart",
                Some("lamp"),
            ),
            (footprint(None), "footprint_failed", None),
            (footprint(Some("lamp")), "footprint_failed", Some("lamp")),
            (
                BakeError::NonFiniteRadiance {
                    page: page(),
                    texels: 1,
                    details: text("texel 1"),
                },
                "non_finite_radiance",
                None,
            ),
        ];
        for (error, code, node) in cases {
            let report = ErrorReport::from(error);
            assert_eq!(report.code, code);
            assert_eq!(report.page.as_deref(), Some("hall"), "{code}");
            assert_eq!(report.nodes.first().map(String::as_str), node, "{code}");
        }
    }

    #[test]
    fn finished_files_without_a_lock_are_named_with_a_remedy() {
        let report = ErrorReport::from(BakeError::OutputKept {
            original: Box::new(BakeError::OutputNotLockable {
                folder: text("out"),
                source: io(),
            }),
            files: text("the radiance file out/a.exr as out/.a"),
        });
        assert_eq!(report.code, "output_not_lockable");
        assert_eq!(
            report.message,
            "could not lock the output folder out: detail; the finished files are kept: the radiance file out/a.exr as out/.a"
        );
        assert_eq!(
            report.fix.as_deref(),
            Some("move each kept file to its own name")
        );
    }

    #[test]
    fn a_misspelt_page_suggests_the_nearest() {
        let not_found = |nearest: Option<&str>| {
            ErrorReport::from(BakeError::PageNotFound {
                name: text("hal"),
                names: text("hall, attic"),
                nearest: nearest.map(text),
            })
        };
        assert_eq!(
            not_found(Some("hall")).fix.as_deref(),
            Some("use page hall")
        );
        assert_eq!(not_found(None).fix, None);
    }

    #[test]
    fn a_cleanup_failure_keeps_the_first_failures_code() {
        let report = ErrorReport::from(BakeError::OutputCleanup {
            original: Box::new(BakeError::exr(io())),
            cleanup: text("could not remove x"),
        });
        assert_eq!(report.code, "write_failed");
        assert!(report.message.contains("could not remove x"));
    }

    #[test]
    fn a_description_failure_says_how_far_the_file_was_read() {
        let missing = std::env::temp_dir().join("tandoor-failure-missing.json");
        let error = BakeDescription::load(&missing).expect_err("no file");
        let report = ErrorReport::from(BakeError::description(error));
        assert_eq!(report.code, "description_unreadable");

        let broken = std::env::temp_dir().join(format!(
            "tandoor-failure-broken-{}.json",
            std::process::id()
        ));
        std::fs::write(&broken, b"{").expect("write the file");
        let error = BakeDescription::load(&broken).expect_err("not JSON");
        let _ = std::fs::remove_file(&broken);
        let report = ErrorReport::from(BakeError::description(error));
        assert_eq!(report.code, "description_syntax");
    }

    #[test]
    fn a_misspelt_field_that_breaks_the_description_has_a_fix() {
        let folder = crate::test_folder("failure-fields");
        let path = folder.join("bake.json");
        let fix = |text: &str| {
            std::fs::write(&path, text).expect("write the file");
            let error = BakeDescription::load(&path).expect_err("a broken description");
            let report = ErrorReport::from(BakeError::description(error));
            (report.code, report.fix)
        };
        let page = r#""name": "hall", "width": 8, "height": 8"#;
        let invalid = format!(
            r#"{{"schemaVersion": 0, "scene": {{"file": "a"}}, "page": [{{{page}, "targets": ["a"]}}]}}"#
        );
        assert_eq!(
            fix(&invalid),
            (
                "description_invalid",
                Some(text("use pages in place of page"))
            )
        );
        let refused = format!(
            r#"{{"schemaVersion": 0, "scene": {{"file": "a"}}, "pages": [{{{page}, "target": ["a"]}}]}}"#
        );
        assert_eq!(
            fix(&refused),
            (
                "description_syntax",
                Some(text("use targets in place of target"))
            )
        );
        assert_eq!(
            fix(r#"{"schemaVersion": 0, "scen": {"file": "a"}}"#),
            (
                "description_syntax",
                Some(text("use scene in place of scen"))
            )
        );
        assert_eq!(fix("{}"), ("description_syntax", None));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_scene_failure_names_its_nodes_and_materials() {
        use tandoor_core::scene::TextureKind;

        let names = |list: &[&str]| list.iter().map(|name| text(name)).collect::<Vec<_>>();
        let cases = [
            (
                SceneError::MissingLightUv {
                    name: text("floor"),
                    uv_set: 1,
                },
                "missing_light_uv",
                names(&["floor"]),
                names(&[]),
            ),
            (
                SceneError::MissingMaterialUv {
                    mesh: text("floor-1"),
                    node: text("floor"),
                    name: text("oak"),
                },
                "missing_material_uv",
                names(&["floor"]),
                names(&["oak"]),
            ),
            (
                SceneError::TextureUvSet {
                    material: 0,
                    name: text("oak"),
                    texture: TextureKind::BaseColor,
                    uv_set: 1,
                    nodes: names(&["floor", "stairs"]),
                },
                "material_uv_set",
                names(&["floor", "stairs"]),
                names(&["oak"]),
            ),
            (
                SceneError::UnsupportedTextureUvSet {
                    material: 0,
                    name: text("oak"),
                    texture: TextureKind::BaseColor,
                    uv_set: 2,
                },
                "material_uv_set",
                names(&[]),
                names(&["oak"]),
            ),
        ];
        for (error, code, nodes, materials) in cases {
            let report = ErrorReport::from(BakeError::scene(error));
            assert_eq!(report.code, code);
            assert_eq!(report.nodes, nodes, "{code}");
            assert_eq!(report.materials, materials, "{code}");
            assert!(report.fix.is_some(), "{code} has a remedy");
        }

        let bare = |error| ErrorReport::from(BakeError::scene(error));
        let image = bare(SceneError::MissingImage {
            name: text("oak"),
            image: 3,
        });
        assert_eq!(
            (image.code, image.materials),
            ("scene_invalid", names(&["oak"]))
        );
        let mesh = bare(SceneError::NoPositions {
            mesh: text("floor"),
        });
        assert_eq!(
            (mesh.code, mesh.nodes),
            ("scene_invalid", names(&["floor"]))
        );
        assert_eq!(bare(SceneError::NoScene).code, "scene_invalid");
    }

    #[test]
    fn an_audit_failure_lists_each_name_once_and_a_remedy_for_each_kind() {
        let fault = |kind, node: &str| AuditFault {
            kind,
            message: format!("{node} is wrong"),
            nodes: vec![text("floor"), text(node)],
            materials: vec![text("oak")],
        };
        let mut faults = vec![
            fault(AuditFaultKind::Overlap, "wall"),
            fault(AuditFaultKind::Overlap, "door"),
            fault(AuditFaultKind::Margin, "wall"),
            fault(AuditFaultKind::NoArea, "wall"),
        ];
        faults.extend((0..20).map(|_| fault(AuditFaultKind::Overlap, "wall")));
        let report = ErrorReport::from(BakeError::Audit {
            page: text("hall"),
            faults,
        });
        assert_eq!(report.code, "audit_failed");
        assert_eq!(report.page.as_deref(), Some("hall"));
        assert_eq!(report.nodes, ["floor", "wall", "door"]);
        assert_eq!(report.materials, ["oak"]);
        assert_eq!(report.fix.expect("a remedy").split("; ").count(), 3);
        assert!(
            report.message.ends_with("\n  and 8 more"),
            "{}",
            report.message
        );
    }
}
