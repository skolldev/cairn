//! How well a few typed letters name something: every letter in order, the closer together and
//! the nearer the starts of words the better.

/// A match: a higher score is a better one, and `at` are the byte offsets of the letters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub score: i32,
    pub at: Vec<usize>,
}

const LETTER: i32 = 1;
/// The letter follows the one before it. More than [`START`], so that a piece of a word beats the
/// first letters of several.
const RUN: i32 = 14;
/// The letter starts a word.
const START: i32 = 10;
/// The letter starts the text.
const FIRST: i32 = 6;

/// Matches `typed` against `text`, whatever the case. Spaces in `typed` only separate its parts.
/// Everything matches nothing typed.
pub fn find(typed: &str, text: &str) -> Option<Match> {
    let wanted: Vec<char> = typed
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(fold)
        .collect();
    let letters: Vec<(usize, char)> = text.char_indices().collect();
    let count = letters.len();
    if wanted.is_empty() {
        return Some(Match {
            score: 0,
            at: Vec::new(),
        });
    }
    if wanted.len() > count {
        return None;
    }
    let starts: Vec<bool> = (0..count)
        .map(|i| {
            let before = i.checked_sub(1).map(|i| letters[i].1);
            before.is_none_or(|before| {
                !before.is_alphanumeric() || (before.is_lowercase() && letters[i].1.is_uppercase())
            })
        })
        .collect();
    // best[i][j]: the best score with letter `i` of `wanted` at `j`, and where the one before is.
    let mut best: Vec<Vec<Option<(i32, usize)>>> = Vec::with_capacity(wanted.len());
    for (i, wanted) in wanted.iter().enumerate() {
        let mut row = vec![None; count];
        // The best end of the letters so far that isn't right before `j`.
        let mut earlier: Option<(i32, usize)> = None;
        for j in 0..count {
            if i > 0
                && j >= 2
                && let Some((score, _)) = best[i - 1][j - 2]
                && earlier.is_none_or(|(best, _)| score > best)
            {
                earlier = Some((score, j - 2));
            }
            if fold(letters[j].1) != *wanted {
                continue;
            }
            let own = LETTER + if starts[j] { START } else { 0 } + if j == 0 { FIRST } else { 0 };
            let from = if i == 0 {
                Some((0, j))
            } else {
                let run = j
                    .checked_sub(1)
                    .and_then(|k| best[i - 1][k].map(|(score, _)| (score + RUN, k)));
                match (run, earlier) {
                    (Some(run), Some(jump)) => Some(if run.0 >= jump.0 { run } else { jump }),
                    (run, jump) => run.or(jump),
                }
            };
            row[j] = from.map(|(score, k)| (score + own, k));
        }
        best.push(row);
    }
    let (mut j, score) = best
        .last()?
        .iter()
        .enumerate()
        .filter_map(|(j, cell)| cell.map(|(score, _)| (j, score)))
        .rev()
        .max_by_key(|(_, score)| *score)?;
    let mut at = Vec::with_capacity(wanted.len());
    for row in best.iter().rev() {
        at.push(letters[j].0);
        j = row[j].map_or(j, |(_, before)| before);
    }
    at.reverse();
    // Of two equal matches, the shorter text has less besides.
    Some(Match {
        score: score * 4 - count.min(200) as i32 / 8,
        at,
    })
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

#[cfg(test)]
mod tests {
    use super::find;

    /// `texts` that match, the best first.
    fn ranked<'a>(typed: &str, texts: &[&'a str]) -> Vec<&'a str> {
        let mut found: Vec<_> = texts
            .iter()
            .filter_map(|text| Some((find(typed, text)?.score, *text)))
            .collect();
        found.sort_by_key(|(score, _)| -score);
        found.into_iter().map(|(_, text)| text).collect()
    }

    #[test]
    fn the_starts_of_words_beat_letters_inside_them() {
        assert_eq!(
            ranked("cb", &["Clean obsolete", "Feedback", "Create branch…"])[0],
            "Create branch…"
        );
        assert_eq!(
            ranked("fix", &["feature/refixing", "feature/idx", "fix/login"]),
            ["fix/login", "feature/refixing", "feature/idx"]
        );
    }

    #[test]
    fn a_whole_word_beats_its_letters_spread_out() {
        assert_eq!(
            ranked("push", &["Pull upstream hash", "Push"]),
            ["Push", "Pull upstream hash"]
        );
    }

    #[test]
    fn letters_out_of_order_or_missing_do_not_match() {
        assert_eq!(find("hsup", "push"), None);
        assert_eq!(find("pushx", "push"), None);
        assert!(find("", "push").is_some());
    }

    #[test]
    fn the_letters_it_points_at_are_the_typed_ones_in_any_script() {
        let text = "wip/Größe-ändern";
        let found = find("gröä", text).unwrap();
        let letters: String = found
            .at
            .iter()
            .map(|at| text[*at..].chars().next().unwrap())
            .collect();
        assert_eq!(letters, "Gröä");
    }
}
