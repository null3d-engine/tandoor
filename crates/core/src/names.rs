//! Names that people type: the nearest match for a misspelt one, and lists.

/// The most names a message lists before it counts the rest.
const LIST_LIMIT: usize = 8;

/// The candidate closest to `name`, when one is close enough to be a typo.
///
/// Letter case does not count. A name may differ by a third of its length, and
/// always by one letter. The first of two equally close candidates wins, so
/// the answer follows the candidates' order.
pub fn nearest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let wanted = name.to_lowercase();
    let limit = (wanted.chars().count() / 3).max(1);
    candidates
        .into_iter()
        .filter(|candidate| *candidate != name)
        .map(|candidate| {
            let distance = strsim::damerau_levenshtein(&wanted, &candidate.to_lowercase());
            (distance, candidate)
        })
        .filter(|(distance, _)| *distance <= limit)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

/// The end of a message that names the nearest candidate, or nothing.
pub fn did_you_mean<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> String {
    nearest(name, candidates)
        .map(|candidate| format!(" (did you mean {candidate}?)"))
        .unwrap_or_default()
}

/// Join names for a message, and count the ones past the first eight.
pub fn list<S: AsRef<str>>(names: &[S]) -> String {
    let shown: Vec<&str> = names.iter().take(LIST_LIMIT).map(AsRef::as_ref).collect();
    let text = shown.join(", ");
    match names.len().checked_sub(LIST_LIMIT) {
        Some(hidden) if hidden > 0 => format!("{text} and {hidden} more"),
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typo_finds_the_nearest_name() {
        let names = ["wall_left", "floor", "ceiling"];
        assert_eq!(nearest("flor", names), Some("floor"));
        assert_eq!(nearest("Floor", names), Some("floor"));
        assert_eq!(nearest("wall_letf", names), Some("wall_left"));
        assert_eq!(did_you_mean("flor", names), " (did you mean floor?)");
    }

    #[test]
    fn an_unrelated_name_finds_nothing() {
        assert_eq!(nearest("sofa", ["floor", "ceiling"]), None);
        assert_eq!(nearest("a", ["bcd"]), None);
        assert_eq!(did_you_mean("sofa", ["floor"]), "");
    }

    #[test]
    fn a_tie_takes_the_first_candidate() {
        assert_eq!(nearest("lamp_c", ["lamp_b", "lamp_a"]), Some("lamp_b"));
    }

    #[test]
    fn a_long_list_counts_the_rest() {
        assert_eq!(list(&["a", "b"]), "a, b");
        let names: Vec<String> = (0..10).map(|index| index.to_string()).collect();
        assert_eq!(list(&names), "0, 1, 2, 3, 4, 5, 6, 7 and 2 more");
        assert_eq!(list(&names[..8]), "0, 1, 2, 3, 4, 5, 6, 7");
    }
}
