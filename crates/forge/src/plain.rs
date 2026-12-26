//! What a forge says in one line, with nothing in it that Cairn would trip over. Whoever may open a
//! pull request writes its title, and many forges take any character there.

use std::time::{SystemTime, UNIX_EPOCH};

use cairn_core::Oid;

use crate::{Choices, Comment, Details, Happened, Person, Pull};

/// Now, in seconds since 1970.
pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs() as i64)
}

/// A moment as all three write it, in seconds since 1970. An unset one is the year 1, or nothing.
pub fn time(text: &str) -> Option<i64> {
    let at: jiff::Timestamp = text.parse().ok()?;
    Some(at.as_second()).filter(|at| *at > 0)
}

/// A whole commit id, or `None`: it goes to git, and is cut short to be shown.
pub fn oid(hex: &str) -> Option<Oid> {
    let whole = matches!(hex.len(), 40 | 64) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    whole.then(|| Oid::from_hex(hex.to_ascii_lowercase()))
}

/// Makes `text` the one line it is shown as. A line break would draw a second line over what is
/// below, and a mark that turns the direction round has text read as something it isn't. Branches'
/// names are left as they are, since git goes by them, and Markdown has lines of its own.
fn line(text: &mut String) {
    let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    let turns = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    if text.contains(|c| breaks(c) || turns(c)) {
        text.retain(|c| !turns(c));
        *text = text.replace(breaks, " ");
    }
}

fn person(person: &mut Person) {
    line(&mut person.name);
}

pub fn pull(pull: &mut Pull) {
    line(&mut pull.title);
    person(&mut pull.author);
    pull.labels.iter_mut().for_each(|own| line(&mut own.name));
    (pull.reviewers.iter_mut()).for_each(|own| person(&mut own.person));
}

pub fn details(details: &mut Details) {
    let said = |comment: &mut Comment| person(&mut comment.author);
    pull(&mut details.pull);
    details.blocked.iter_mut().for_each(line);
    for commit in &mut details.commits {
        line(&mut commit.subject);
        line(&mut commit.author);
    }
    for check in &mut details.checks {
        line(&mut check.name);
        check.summary.iter_mut().for_each(line);
    }
    let comments = details.threads.iter_mut().flat_map(|own| &mut own.comments);
    comments.for_each(said);
    for event in &mut details.timeline {
        person(&mut event.who);
        match &mut event.what {
            Happened::Commented(comment) => said(comment),
            Happened::AskedForReview(asked) => person(asked),
            Happened::Renamed { from, to } => [from, to].into_iter().for_each(line),
            _ => {}
        }
    }
}

pub fn choices(choices: &mut Choices) {
    choices.reviewers.iter_mut().for_each(person);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_one_line_that_reads_in_the_order_it_is_written() {
        for (written, shown) in [
            ("Fix the crane", "Fix the crane"),
            ("Fix\nReady to merge\r\u{2028}", "Fix Ready to merge  "),
            (
                "Take out \u{202e}gnihton\u{202c}\u{2066}",
                "Take out gnihton",
            ),
            // Words in a script that is read from the right need no mark, and may have this one.
            ("תיקון\u{200f} 7", "תיקון\u{200f} 7"),
        ] {
            let mut text = written.to_owned();
            line(&mut text);
            assert_eq!(text, shown);
        }
    }

    #[test]
    fn a_commit_id_is_whole_or_none() {
        let whole = "0123456789ABCDEF0123456789abcdef01234567";
        assert_eq!(oid(whole).unwrap().as_str(), whole.to_lowercase());
        // Cut short to be shown, the second would end the app: eight bytes in are half a letter.
        for other in [
            "0123456",
            &"é".repeat(20),
            &format!("--output={whole}")[..40],
        ] {
            assert_eq!(oid(other), None, "{other}");
        }
    }
}
