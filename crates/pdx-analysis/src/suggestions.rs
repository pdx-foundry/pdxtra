/// The closest spelling within two edits, breaking ties by spelling.
pub(crate) fn nearest<'a>(
    name: &str,
    candidates: impl Iterator<Item = &'a String>,
) -> Option<&'a String> {
    candidates
        .filter_map(|candidate| Some((distance(name, candidate)?, candidate)))
        .min()
        .map(|(_, candidate)| candidate)
}

// Retain the checker's byte-length filter. Edits themselves operate on
// characters, just like strsim::levenshtein.
pub(crate) fn distance(name: &str, candidate: &str) -> Option<u8> {
    if name.len().abs_diff(candidate.len()) > 2 {
        return None;
    }
    let Some(first) = edits(name, candidate) else {
        return Some(0);
    };
    if first.iter().any(|(a, b)| a == b) {
        return Some(1);
    }
    first
        .into_iter()
        .filter_map(|(a, b)| edits(a, b))
        .flatten()
        .any(|(a, b)| a == b)
        .then_some(2)
}

// At the first mismatch an optimal edit can only replace, delete or insert
// one character. Two edits leave at most nine pairs of suffixes to compare.
fn edits<'a, 'b>(a: &'a str, b: &'b str) -> Option<[(&'a str, &'b str); 3]> {
    let mut left = a.chars();
    let mut right = b.chars();
    loop {
        let (a, b) = (left.as_str(), right.as_str());
        match (left.next(), right.next()) {
            (None, None) => return None,
            (x, y) if x == y => continue,
            _ => {
                return Some([
                    (left.as_str(), right.as_str()),
                    (left.as_str(), b),
                    (a, right.as_str()),
                ]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_preserve_the_byte_filter_and_character_distance() {
        let mut words = vec![String::new()];
        for _ in 0..4 {
            let more: Vec<_> = words
                .iter()
                .flat_map(|word| ["a", "b", "é", "星"].map(|c| format!("{word}{c}")))
                .collect();
            words.extend(more);
            words.sort();
            words.dedup();
        }
        for name in &words {
            for candidate in &words {
                let edits = strsim::levenshtein(name, candidate);
                let expected = (name.len().abs_diff(candidate.len()) <= 2 && edits <= 2)
                    .then_some(edits as u8);
                assert_eq!(
                    distance(name, candidate),
                    expected,
                    "{name:?} -> {candidate:?}"
                );
            }
        }
    }

    #[test]
    fn rank_by_distance_then_spelling_across_sources() {
        let names = ["tag_b", "tag_a", "ta", "tag_xx"].map(String::from);
        assert_eq!(nearest("tag_x", names.iter()), Some(&names[1]));
        assert_eq!(nearest("tag_xy", names.iter()), Some(&names[3]));
        assert_eq!(nearest("other", names.iter()), None);
    }
}
