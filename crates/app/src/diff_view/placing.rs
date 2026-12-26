//! Finding the lines a review's comments are on, by what they say.

use cairn_forge::LineSide;
use cairn_repo::{DiffSource, Oid, RepoPath};

use super::document::Side;
use super::{DiffView, text};

fn side(side: LineSide) -> Side {
    match side {
        LineSide::Old => Side::Old,
        LineSide::New => Side::New,
    }
}

impl DiffView {
    /// Whether this file is on screen as it is between these two commits.
    pub fn shows_between(&self, path: &RepoPath, base: &Oid, head: &Oid) -> bool {
        let shown = self.shown.as_ref().filter(|_| self.is_current());
        shown.is_some_and(|shown| {
            let between = matches!(&shown.request.source, DiffSource::Between { from, to }
                if from == base && to == head);
            between && shown.request.path == *path
        })
    }

    /// Every line on one side of the diff, by its number.
    fn side_lines(&self, on: LineSide) -> Vec<(u32, String)> {
        let Some(document) = self.document() else {
            return Vec::new();
        };
        let lines = document.rows.iter().filter_map(|row| {
            let line = document.line(row.on(side(on))?);
            let number = match on {
                LineSide::Old => line.old_number,
                LineSide::New => line.new_number,
            };
            let text = String::from_utf8_lossy(text::body(&line.content)).into_owned();
            Some((number?, text))
        });
        lines.collect()
    }

    /// What lines `first` to `last` say, if the diff has them all.
    pub fn lines_say(&self, on: LineSide, first: u32, last: u32) -> Option<String> {
        let lines = self.side_lines(on);
        let own: Vec<&str> = (lines.iter())
            .filter(|(number, _)| (first..=last).contains(number))
            .map(|(_, text)| text.as_str())
            .collect();
        (own.len() as u32 == last + 1 - first).then(|| own.join("\n"))
    }

    /// Where the lines that say `text` begin, the nearest to `near` if they are there more than
    /// once. A line that says next to nothing, such as `}`, is only known when it is the only one.
    pub fn find_lines(&self, on: LineSide, text: &str, near: u32) -> Option<u32> {
        let lines = self.side_lines(on);
        let wanted: Vec<&str> = text.split('\n').collect();
        let found: Vec<u32> = (lines.windows(wanted.len()))
            .filter(|window| {
                let together = window[window.len() - 1].0 - window[0].0 + 1;
                together as usize == wanted.len() && window.iter().map(|(_, text)| text).eq(&wanted)
            })
            .map(|window| window[0].0)
            .collect();
        let telling = text.chars().filter(|c| c.is_alphanumeric()).count() > 2;
        (found.iter().copied())
            .min_by_key(|number| number.abs_diff(near))
            .filter(|_| telling || found.len() == 1)
    }
}
