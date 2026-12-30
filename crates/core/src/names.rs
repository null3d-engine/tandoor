//! Names that people type: the nearest match for a misspelt one, and lists.

/// The most names a message lists before it counts the rest.
const LIST_LIMIT: usize = 8;

/// The shortest name that may differ from its suggestion by a letter.
///
/// Two shorter names are more often two things than one misspelt.
const TYPO_LENGTH: usize = 4;

/// The one candidate that `name` is most likely a typo of.
///
/// A candidate that differs only in letter case or separators is a match. Any
/// other may differ by a third of the name's letters, and must hold the same
/// numbers, because `wall_1` and `wall_10` are two walls. Two equally close
/// candidates give none: the answer would be a guess.
///
/// A caller leaves out the candidates that the list with the name already
/// holds.
pub fn nearest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let wanted = letters(name);
    let length = wanted.chars().count();
    let limit = if length < TYPO_LENGTH {
        0
    } else {
        (length / 3).max(1)
    };
    let mut best: Option<(usize, &str)> = None;
    let mut tied = false;
    for candidate in candidates {
        let other = letters(candidate);
        let distance = strsim::damerau_levenshtein(&wanted, &other);
        if candidate == name || distance > limit || numbers(name) != numbers(candidate) {
            continue;
        }
        match best {
            Some((closest, held)) if distance == closest => tied |= held != candidate,
            Some((closest, _)) if distance > closest => {}
            _ => {
                best = Some((distance, candidate));
                tied = false;
            }
        }
    }
    best.filter(|_| !tied).map(|(_, candidate)| candidate)
}

/// A name in lower case and without its separators.
fn letters(name: &str) -> String {
    name.chars()
        .filter(|character| !matches!(character, ' ' | '_' | '-' | '.'))
        .flat_map(char::to_lowercase)
        .collect()
}

/// The runs of digits in a name.
fn numbers(name: &str) -> Vec<&str> {
    name.split(|character: char| !character.is_ascii_digit())
        .filter(|run| !run.is_empty())
        .collect()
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
    fn a_tie_finds_nothing() {
        assert_eq!(nearest("lamp_c", ["lamp_b", "lamp_a"]), None);
        assert_eq!(
            nearest("lamp_c", ["lamp_b", "lamp_a", "lamp_C"]),
            Some("lamp_C")
        );
        assert_eq!(nearest("flor", ["floor", "floor"]), Some("floor"));
    }

    #[test]
    fn another_number_is_another_thing() {
        assert_eq!(nearest("wall_10", ["wall_1", "wall_2"]), None);
        assert_eq!(nearest("wal_10", ["wall_1", "wall_10"]), Some("wall_10"));
    }

    #[test]
    fn a_short_name_matches_only_in_case_and_separators() {
        assert_eq!(nearest("a", ["b"]), None);
        assert_eq!(nearest("bed", ["bad"]), None);
        assert_eq!(nearest("L-1", ["l_1"]), Some("l_1"));
        assert_eq!(nearest("wall left", ["wall_left"]), Some("wall_left"));
    }

    #[test]
    fn a_long_list_counts_the_rest() {
        assert_eq!(list(&["a", "b"]), "a, b");
        let names: Vec<String> = (0..10).map(|index| index.to_string()).collect();
        assert_eq!(list(&names), "0, 1, 2, 3, 4, 5, 6, 7 and 2 more");
        assert_eq!(list(&names[..8]), "0, 1, 2, 3, 4, 5, 6, 7");
    }

    #[test]
    fn a_name_may_differ_by_a_third_of_its_letters() {
        assert_eq!(nearest("ceilng", ["ceilings"]), Some("ceilings"));
        assert_eq!(nearest("ceilng", ["ceilingss"]), None);
    }

    #[test]
    fn the_closer_candidate_wins_in_any_order() {
        for candidates in [["ceiling", "ceilings"], ["ceilings", "ceiling"]] {
            assert_eq!(nearest("ceilng", candidates), Some("ceiling"));
        }
    }
}
