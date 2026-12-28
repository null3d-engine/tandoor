//! Page selection from a bake description.

use std::path::Path;

use tandoor_core::bake::BakeDescription;

use crate::BakeError;

/// How a caller names the page to bake.
///
/// [`FromSelector`](PageSelection::from_selector) parses the command line's
/// grammar: an all-digit value is an index, and every other value is a name.
/// A library caller can name a page whose name is all digits with
/// [`Name`](PageSelection::Name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageSelection {
    /// A zero-based page index.
    Index(usize),
    /// A page name.
    Name(String),
}

impl PageSelection {
    /// Parse a selector: an all-digit value is an index, anything else is a
    /// name.
    pub fn from_selector(selector: &str) -> Result<Self, BakeError> {
        if !selector.is_empty() && selector.bytes().all(|byte| byte.is_ascii_digit()) {
            return selector.parse::<usize>().map(Self::Index).map_err(|_| {
                BakeError::InvalidPageIndex {
                    selector: selector.to_owned(),
                }
            });
        }
        Ok(Self::Name(selector.to_owned()))
    }
}

/// Resolve a page selector to its zero-based index.
///
/// An all-digit selector is an index; every other selector is a page name. An
/// all-digit page name cannot be selected by name. A name that the description
/// does not hold reports the names it does hold.
pub fn page_index(description: impl AsRef<Path>, selector: &str) -> Result<usize, BakeError> {
    let description = BakeDescription::load(description).map_err(BakeError::description)?;
    resolve_selector(&description, selector)
}

/// Resolve the command line's selector against a loaded description.
pub(crate) fn resolve_selector(
    description: &BakeDescription,
    selector: &str,
) -> Result<usize, BakeError> {
    match PageSelection::from_selector(selector)? {
        PageSelection::Index(index) => check_index(description, index),
        PageSelection::Name(name) => resolve_name(description, &name),
    }
}

/// Resolve a page name against a loaded description.
pub(crate) fn resolve_name(description: &BakeDescription, name: &str) -> Result<usize, BakeError> {
    if let Some(index) = description.pages.iter().position(|page| page.name == name) {
        return Ok(index);
    }
    let names: Vec<&str> = description
        .pages
        .iter()
        .map(|page| page.name.as_str())
        .collect();
    Err(BakeError::PageNotFound {
        name: name.to_owned(),
        nearest: tandoor_core::names::nearest(name, names.iter().copied()).map(str::to_owned),
        names: names.join(", "),
    })
}

/// Refuse an index that the description does not hold.
pub(crate) fn check_index(description: &BakeDescription, index: usize) -> Result<usize, BakeError> {
    if index < description.pages.len() {
        Ok(index)
    } else {
        Err(BakeError::PageOutOfRange {
            index,
            count: description.pages.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    fn analytic() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/analytic/analytic.bake.json")
    }

    fn temp_json(tag: &str, contents: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "tandoor-page-{tag}-{}-{}.json",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::write(&path, contents).expect("write the description");
        path
    }

    /// The analytic description with its page name replaced.
    fn renamed_analytic(name: &str, tag: &str) -> std::path::PathBuf {
        let text = std::fs::read_to_string(analytic()).expect("the fixture");
        let mut value: serde_json::Value = serde_json::from_str(&text).expect("the fixture JSON");
        value["pages"][0]["name"] = serde_json::Value::String(name.to_owned());
        temp_json(tag, &serde_json::to_string(&value).expect("JSON"))
    }

    #[test]
    fn an_all_digit_selector_is_a_bound_checked_index() {
        for selector in ["7", "007"] {
            let error = page_index(analytic(), selector).expect_err("an out-of-range index");
            assert!(
                matches!(error, BakeError::PageOutOfRange { index: 7, count: 1 }),
                "the error for {selector} is {error}"
            );
        }
    }

    #[test]
    fn a_name_selector_resolves_to_the_page_index() {
        assert_eq!(
            page_index(analytic(), "analytic").expect("the page name"),
            0
        );
    }

    #[test]
    fn a_decimal_selector_is_a_name_not_an_index() {
        let error = page_index(analytic(), "1.5").expect_err("not an index");
        assert_eq!(
            error.to_string(),
            "no page named 1.5; an index is all digits; the description names: analytic"
        );
    }

    #[test]
    fn a_signed_selector_is_a_name_not_an_index() {
        for selector in ["-1", "+7"] {
            let error =
                page_index(analytic(), selector).expect_err("a signed value is not an index");
            assert_eq!(
                error.to_string(),
                format!(
                    "no page named {selector}; an index is all digits; the description names: analytic"
                )
            );
        }
    }

    #[test]
    fn a_digit_named_page_cannot_be_selected_by_name() {
        let path = renamed_analytic("7", "digits");
        let error = page_index(&path, "7").expect_err("an out-of-range index");
        assert_eq!(
            error.to_string(),
            "page 7 does not exist; the description has 1 page(s)"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_library_caller_can_name_a_digit_named_page() {
        let path = renamed_analytic("7", "digit-name");
        let description = BakeDescription::load(&path).expect("the description");
        assert_eq!(
            resolve_name(&description, "7").expect("the page name"),
            0,
            "a library caller selecting by name reaches the page"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_selector_grammar_is_an_index_or_a_name() {
        assert_eq!(
            PageSelection::from_selector("7").expect("an index"),
            PageSelection::Index(7)
        );
        for name in ["1.5", "-1", "+7", "analytic"] {
            assert_eq!(
                PageSelection::from_selector(name).expect("a name"),
                PageSelection::Name(name.to_owned())
            );
        }
    }

    #[test]
    fn an_unknown_name_lists_the_pages() {
        let error = page_index(analytic(), "missing").expect_err("an unknown page");
        assert_eq!(
            error.to_string(),
            "no page named missing; an index is all digits; the description names: analytic"
        );
    }

    #[test]
    fn an_unreadable_description_is_an_error() {
        let error = page_index("missing.json", "analytic").expect_err("a missing file");
        assert!(
            error.to_string().contains("could not read"),
            "the error is {error}"
        );
    }
}
