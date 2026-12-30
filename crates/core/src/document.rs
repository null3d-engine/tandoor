//! A bake description's text, and the members of it that this crate does not
//! know.
//!
//! The scene, the pages, the material overrides and the settings refuse an
//! unknown member. Elsewhere it does not stop a bake: a pipeline may keep its own
//! notes in the document. It is reported with the nearest known name, because it
//! may also be a misspelt one.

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
            let given = serde_json::from_str(text).unwrap_or_default();
            let misspelling = misspelling(&error.to_string(), &ignored, &given);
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
    Some(UnknownField {
        path: written(path),
        name: name.clone(),
        nearest: nearest.map(str::to_owned),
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
/// serde quotes a missing member's name, and an unknown name before the
/// accepted ones. A missing member is misspelt when an ignored one is close to
/// it. An unknown member is not a misspelling of one that stands beside it.
fn misspelling(message: &str, ignored: &[Vec<Step>], given: &Value) -> Option<Misspelling> {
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
    if message.starts_with("unknown field") || message.starts_with("unknown variant") {
        let free = quoted.filter(|known| !stand_together(given, named, known));
        return names::nearest(named, free).map(|nearest| Misspelling {
            name: named.to_owned(),
            nearest: nearest.to_owned(),
        });
    }
    None
}

/// True when an object of the value holds both members.
fn stand_together(value: &Value, first: &str, second: &str) -> bool {
    match value {
        Value::Object(members) => {
            (members.contains_key(first) && members.contains_key(second))
                || members
                    .values()
                    .any(|member| stand_together(member, first, second))
        }
        Value::Array(items) => items.iter().any(|item| stand_together(item, first, second)),
        _ => false,
    }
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

    type Pick = fn(&mut Value) -> &mut Value;

    #[test]
    fn an_unknown_member_of_an_open_object_is_listed() {
        let cases: [(Pick, &str, &str, &str); 4] = [
            (|value| value, "source", "source", "sources"),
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
        ];
        for (pick, name, path, nearest) in cases {
            let found = unknown(|value| pick(value)[name] = json!(1));
            assert_eq!(found.len(), 1, "{path}: {found:?}");
            assert_eq!(found[0].path, path);
            assert_eq!(found[0].name, name);
            assert_eq!(found[0].nearest.as_deref().unwrap_or_default(), nearest);
        }
    }

    /// The parse error after an edit of the document, and its misspelt word.
    fn fault(edit: impl FnOnce(&mut Value)) -> (String, Option<(String, String)>) {
        let mut document = document();
        edit(&mut document);
        let (error, misspelling) = parse(&document.to_string()).expect_err("a fault");
        (
            error.to_string(),
            misspelling.map(|word| (word.name, word.nearest)),
        )
    }

    #[test]
    fn an_unknown_member_of_a_closed_object_is_an_error() {
        let cases: [(Pick, &str, Option<&str>); 6] = [
            (|value| &mut value["scene"], "unitScal", Some("unitScale")),
            (|value| &mut value["pages"][1], "blokers", Some("blockers")),
            (
                |value| &mut value["materials"]["oak"],
                "roughnes",
                Some("roughness"),
            ),
            (|value| &mut value["settings"], "sample", Some("samples")),
            (|value| &mut value["settings"], "note", None),
            (|value| &mut value["settings"], SCHEMA_MEMBER, None),
        ];
        for (pick, name, nearest) in cases {
            let (message, word) = fault(|value| pick(value)[name] = json!(1));
            assert!(
                message.starts_with(&format!("unknown field `{name}`")),
                "{message}"
            );
            assert_eq!(
                word,
                nearest.map(|nearest| (name.to_owned(), nearest.to_owned()))
            );
        }
        let (_, word) = fault(|value| value["settings"] = json!({ "samples": 4, "sample": 8 }));
        assert_eq!(word, None, "the object already holds samples");
    }

    #[test]
    fn a_member_that_is_already_there_is_not_suggested() {
        let found = unknown(|value| {
            value["direction"] = json!({ "rangeCut": true, "rangecut": false });
        });
        assert_eq!(found[0].nearest, None);
        assert_eq!(found[0].to_string(), "unknown field direction.rangecut");
    }

    #[test]
    fn an_error_names_the_misspelt_word() {
        let (message, word) = fault(|value| {
            let light = value["lights"][0].as_object_mut().expect("the light");
            let watts = light.remove("watts").expect("the power");
            light.insert("wats".to_owned(), watts);
        });
        assert!(message.starts_with("missing field `watts`"), "{message}");
        assert_eq!(word, Some(("wats".to_owned(), "watts".to_owned())));

        let (_, word) = fault(|value| value["lights"][0]["kind"] = json!("spott"));
        assert_eq!(word, Some(("spott".to_owned(), "spot".to_owned())));
        let (_, word) = fault(|value| value["lights"][0]["watts"] = json!("bright"));
        assert_eq!(word, None);
        let mut trailing = document().to_string();
        trailing.push('}');
        parse(&trailing).expect_err("text after the document");
    }

    #[test]
    fn a_member_of_a_listed_object_is_not_suggested_beside_itself() {
        let (message, word) = fault(|value| value["pages"][1]["target"] = json!(["floor"]));
        assert!(message.starts_with("unknown field `target`"), "{message}");
        assert_eq!(word, None, "the page already holds targets");
    }
}
