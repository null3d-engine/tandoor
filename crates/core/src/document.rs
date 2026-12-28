//! A bake description's text, and the members of it that this crate does not
//! know.
//!
//! An unknown member does not stop a bake: a pipeline may keep its own notes
//! in the document, and a newer description may hold more than this crate
//! reads. It is reported with the nearest known name, because it may also be a
//! misspelt setting.

use serde_ignored::Path;
use serde_json::Value;

use crate::bake::BakeDescription;
use crate::names;

/// The member that names the document's JSON schema for an editor.
const SCHEMA_MEMBER: &str = "$schema";

/// A member of a bake description that nothing reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownField {
    /// Where the member is, such as `pages[0].targts`.
    pub path: String,
    /// The member's own name.
    pub name: String,
    /// The known member that it is most likely a misspelling of. None when the
    /// object already holds that one.
    pub nearest: Option<String>,
    /// The page that holds the member.
    pub page: Option<String>,
    /// The material whose override holds the member.
    pub material: Option<String>,
}

impl std::fmt::Display for UnknownField {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "unknown field {}", self.path)?;
        if let Some(nearest) = &self.nearest {
            write!(formatter, " (did you mean {nearest}?)")?;
        }
        Ok(())
    }
}

/// A word of a document that cannot be right, and the one it should be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Misspelling {
    pub name: String,
    pub nearest: String,
}

/// Parse a description and list the members that nothing reads.
pub(crate) fn parse(
    text: &str,
) -> Result<(BakeDescription, Vec<UnknownField>), (serde_json::Error, Option<Misspelling>)> {
    let mut ignored: Vec<Vec<Step>> = Vec::new();
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let parsed: Result<BakeDescription, _> =
        serde_ignored::deserialize(&mut deserializer, |path| ignored.push(steps(&path)))
            .and_then(|value| deserializer.end().map(|()| value));
    let description = match parsed {
        Ok(description) => description,
        Err(error) => {
            let misspelling = misspelling(&error.to_string(), &ignored);
            return Err((error, misspelling));
        }
    };
    if ignored.is_empty() {
        return Ok((description, Vec::new()));
    }
    // The written form of what was read holds every known member. The text
    // holds the members that are already there.
    let known = serde_json::to_value(&description).unwrap_or_default();
    let given: Value = serde_json::from_str(text).unwrap_or_default();
    let unknown = ignored
        .iter()
        .filter_map(|path| unknown_field(path, &known, &given))
        .collect();
    Ok((description, unknown))
}

/// One step from the document's root towards a member.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Member(String),
    Item(usize),
}

fn steps(path: &Path<'_>) -> Vec<Step> {
    match path {
        Path::Root => Vec::new(),
        Path::Seq { parent, index } => {
            let mut before = steps(parent);
            before.push(Step::Item(*index));
            before
        }
        Path::Map { parent, key } => {
            let mut before = steps(parent);
            before.push(Step::Member(key.clone()));
            before
        }
        Path::Some { parent }
        | Path::NewtypeStruct { parent }
        | Path::NewtypeVariant { parent } => steps(parent),
    }
}

/// The value that a path leads to.
fn follow<'a>(root: &'a Value, path: &[Step]) -> Option<&'a Value> {
    path.iter().try_fold(root, |value, step| match step {
        Step::Member(name) => value.get(name),
        Step::Item(index) => value.get(index),
    })
}

fn unknown_field(path: &[Step], known: &Value, given: &Value) -> Option<UnknownField> {
    let (Step::Member(name), parent) = path.split_last()? else {
        return None;
    };
    if parent.is_empty() && name == SCHEMA_MEMBER {
        return None;
    }
    let held = follow(given, parent).and_then(Value::as_object);
    let nearest = follow(known, parent)
        .and_then(Value::as_object)
        .and_then(|members| {
            let free = members
                .keys()
                .map(String::as_str)
                .filter(|member| held.is_none_or(|held| !held.contains_key(*member)));
            names::nearest(name, free)
        });
    let page = match parent {
        [Step::Member(list), item @ Step::Item(_), ..] if list == "pages" => {
            follow(known, &[Step::Member(list.clone()), item.clone()])
                .and_then(|page| page["name"].as_str())
        }
        _ => None,
    };
    let material = match parent {
        [Step::Member(list), Step::Member(material)] if list == "materials" => Some(material),
        _ => None,
    };
    Some(UnknownField {
        path: written(path),
        name: name.clone(),
        nearest: nearest.map(str::to_owned),
        page: page.map(str::to_owned),
        material: material.cloned(),
    })
}

/// A path as people write it.
fn written(path: &[Step]) -> String {
    let mut text = String::new();
    for step in path {
        match step {
            Step::Member(name) => {
                if !text.is_empty() {
                    text.push('.');
                }
                text.push_str(name);
            }
            Step::Item(index) => text.push_str(&format!("[{index}]")),
        }
    }
    text
}

/// The misspelt word behind a parse error, when there is one.
///
/// serde quotes a missing member's name, and an unknown variant's name before
/// the accepted ones. A missing member is misspelt when an ignored one is
/// close to it.
fn misspelling(message: &str, ignored: &[Vec<Step>]) -> Option<Misspelling> {
    let mut quoted = message.split('`').skip(1).step_by(2);
    let named = quoted.next()?;
    if message.starts_with("missing field") {
        let given = ignored.iter().filter_map(|path| match path.last() {
            Some(Step::Member(name)) => Some(name.as_str()),
            _ => None,
        });
        return names::nearest(named, given).map(|name| Misspelling {
            name: name.to_owned(),
            nearest: named.to_owned(),
        });
    }
    if message.starts_with("unknown variant") {
        return names::nearest(named, quoted).map(|nearest| Misspelling {
            name: named.to_owned(),
            nearest: nearest.to_owned(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn document() -> Value {
        json!({
            "schemaVersion": 0,
            "scene": { "file": "room.glb" },
            "pages": [
                { "name": "hall", "width": 8, "height": 8, "targets": ["floor"] },
                { "name": "room", "width": 8, "height": 8, "targets": ["floor"] }
            ],
            "lights": [{ "name": "lamp", "kind": "point", "watts": 5.0, "position": [0.0, 1.0, 0.0] }],
            "groups": [{ "name": "all", "mode": "indirect" }],
            "direction": {},
            "materials": { "oak": {} },
            "settings": {}
        })
    }

    /// The unknown members after an edit of the document.
    fn unknown(edit: impl FnOnce(&mut Value)) -> Vec<UnknownField> {
        let mut document = document();
        edit(&mut document);
        parse(&document.to_string()).expect("the document").1
    }

    #[test]
    fn a_known_document_has_no_unknown_member() {
        assert_eq!(unknown(|_| {}), []);
        assert_eq!(
            unknown(|value| {
                value["$schema"] = json!("../bake-description.schema.json");
                value["materials"]["oak"]["transmissionDispersionAbbe"] = json!(20.0);
                value["pages"][0]["chartMarginTexels"] = json!({ "8": 1.0 });
            }),
            [],
            "the schema's address, an older name and a map's own keys are known"
        );
    }

    #[test]
    fn an_unknown_member_is_found_in_every_object() {
        type Pick = fn(&mut Value) -> &mut Value;
        let cases: [(Pick, &str, &str, &str); 8] = [
            (|value| value, "source", "source", "sources"),
            (
                |value| &mut value["scene"],
                "unitScal",
                "scene.unitScal",
                "unitScale",
            ),
            (
                |value| &mut value["pages"][1],
                "blokers",
                "pages[1].blokers",
                "blockers",
            ),
            (
                |value| &mut value["lights"][0],
                "radus",
                "lights[0].radus",
                "radius",
            ),
            (
                |value| &mut value["groups"][0],
                "note",
                "groups[0].note",
                "",
            ),
            (
                |value| &mut value["direction"],
                "range_cut",
                "direction.range_cut",
                "rangeCut",
            ),
            (
                |value| &mut value["materials"]["oak"],
                "roughnes",
                "materials.oak.roughnes",
                "roughness",
            ),
            (
                |value| &mut value["settings"],
                "sample",
                "settings.sample",
                "samples",
            ),
        ];
        for (pick, name, path, nearest) in cases {
            let found = unknown(|value| pick(value)[name] = json!(1));
            assert_eq!(found.len(), 1, "{path}: {found:?}");
            assert_eq!(found[0].path, path);
            assert_eq!(found[0].name, name);
            assert_eq!(found[0].nearest.as_deref().unwrap_or_default(), nearest);
            assert_eq!(
                found[0].page.as_deref(),
                path.starts_with("pages").then_some("room")
            );
            assert_eq!(
                found[0].material.as_deref(),
                path.starts_with("materials").then_some("oak")
            );
        }
    }

    #[test]
    fn a_chart_margin_typo_is_found() {
        for name in ["chartMarginsTexels", "chart_margin_texels"] {
            let found = unknown(|value| value["pages"][0][name] = json!({ "4096": 7.5 }));
            assert_eq!(found.len(), 1, "{name}: {found:?}");
            assert_eq!(found[0].path, format!("pages[0].{name}"));
        }
    }

    #[test]
    fn a_member_that_is_already_there_is_not_suggested() {
        let found = unknown(|value| {
            value["settings"] = json!({ "samples": 4, "sample": 8 });
        });
        assert_eq!(found[0].nearest, None);
        assert_eq!(found[0].to_string(), "unknown field settings.sample");
    }

    #[test]
    fn an_error_names_the_misspelt_word() {
        let misspelt = |edit: &dyn Fn(&mut Value)| {
            let mut document = document();
            edit(&mut document);
            let (error, misspelling) = parse(&document.to_string()).expect_err("a fault");
            (
                error.to_string(),
                misspelling.map(|word| (word.name, word.nearest)),
            )
        };
        let (message, word) = misspelt(&|value| {
            let light = value["lights"][0].as_object_mut().expect("the light");
            let watts = light.remove("watts").expect("the power");
            light.insert("wats".to_owned(), watts);
        });
        assert!(message.starts_with("missing field `watts`"), "{message}");
        assert_eq!(word, Some(("wats".to_owned(), "watts".to_owned())));

        let (_, word) = misspelt(&|value| value["lights"][0]["kind"] = json!("spott"));
        assert_eq!(word, Some(("spott".to_owned(), "spot".to_owned())));
        let (_, word) = misspelt(&|value| value["lights"][0]["watts"] = json!("bright"));
        assert_eq!(word, None);
        let mut trailing = document().to_string();
        trailing.push('}');
        parse(&trailing).expect_err("text after the document");
    }
}
