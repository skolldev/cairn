//! On which line a comment is.
//!
//! The API says where a comment was when it was written, and newer servers say it of the commit that
//! line comes from, not of the pull request's head. What always tells is the piece of the diff kept
//! with the comment: it ends on the commented line, so its last line's number is the comment's in
//! the commit that was reviewed, and its text finds the line again in a later one. Forgejo's page
//! does the same with `git blame --reverse`, which its API doesn't.

/// The side a comment is on, as a diff marks the lines the other side doesn't have.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Old,
    New,
}

/// The lines of one side of a comment's piece of the diff.
pub(super) struct Hunk<'a> {
    /// The number of the last one, which is the commented one.
    pub last: u32,
    /// The first of them starts the piece.
    lines: Vec<&'a str>,
}

impl<'a> Hunk<'a> {
    /// `None` when the server kept none, as for a comment on a commit that was gone.
    pub(super) fn read(diff: &'a str, mark: Mark) -> Option<Self> {
        let (header, body) = diff.split_once('\n')?;
        let start = match mark {
            Mark::Old => header.split_once('-')?.1,
            Mark::New => header.split_once('+')?.1,
        };
        let start = start.split([',', ' ']).next()?.parse::<u32>().ok()?;
        let others = match mark {
            Mark::Old => '+',
            Mark::New => '-',
        };
        // The header's own count is that of the whole hunk, of which this may be the beginning.
        let lines: Vec<&str> = (body.split('\n'))
            .filter(|line| !line.starts_with([others, '\\']))
            .map(|line| line.get(1..).unwrap_or(""))
            .map(ending)
            .collect();
        Some(Self {
            last: start
                .checked_add(u32::try_from(lines.len()).ok()?)?
                .checked_sub(1)?,
            lines,
        })
    }

    /// The last of the commented lines in `file`, a later version, if they are still there. Of
    /// equal ones, the one in the same surroundings, and then the nearest.
    pub(super) fn find(&self, commented: usize, file: &str) -> Option<u32> {
        let (context, wanted) = self
            .lines
            .split_at(self.lines.len().checked_sub(commented.max(1))?);
        let file: Vec<&str> = file.split('\n').map(ending).collect();
        let telling = |line: &&str| line.chars().filter(|c| c.is_alphanumeric()).count() > 1;
        let told = wanted.iter().any(telling);
        let found = file.windows(wanted.len()).enumerate();
        let found = found.filter(|(_, lines)| *lines == wanted);
        let found = found.map(|(at, _)| {
            let above = file[..at].iter().rev().zip(context.iter().rev());
            let same = above.take_while(|(now, then)| now == then).count();
            (same, u32::try_from(at + wanted.len()).unwrap_or(u32::MAX))
        });
        let found = found.filter(|(same, _)| told || (*same > 0 && *same == context.len()));
        let best =
            found.max_by_key(|(same, last)| (*same, std::cmp::Reverse(last.abs_diff(self.last))));
        best.map(|(_, last)| last)
    }
}

fn ending(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// Decodes what `/contents` holds a file in. What isn't text is no file with lines.
pub(super) fn unbase64(coded: &str) -> Option<String> {
    let mut out = Vec::with_capacity(coded.len() / 4 * 3);
    let (mut held, mut bits) = (0u32, 0);
    for byte in coded.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => return None,
        };
        held = (held << 6 | u32::from(value)) & 0xffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits & 0xff) as u8);
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One from codeberg.org, whose comment's `position` is 76.
    const HUNK: &str =
        "@@ -74,3 +74,3 @@\n <div>\n \t<a>\n-\t\t<i class=\"blue\">\n+\t\t<i class=\"go\">";

    #[test]
    fn a_hunk_ends_on_the_commented_line_of_either_side() {
        assert_eq!(Hunk::read(HUNK, Mark::New).unwrap().last, 76);
        let old = "@@ -8,40 +8,41 @@ fn main() {\n one\n+two\n-three\n\\ No newline at end of file";
        assert_eq!(Hunk::read(old, Mark::Old).unwrap().last, 9);
        assert!(Hunk::read("", Mark::New).is_none());
    }

    #[test]
    fn a_line_is_found_again_by_its_text_and_its_surroundings() {
        let hunk = Hunk::read(HUNK, Mark::New).unwrap();
        let line = "\t\t<i class=\"go\">";
        let file = format!("{line}\n<div>\r\n\t<a>\r\n{line}\r\n\n{line}\n");
        assert_eq!(hunk.find(1, &file), Some(4));
        assert_eq!(hunk.find(3, &file), Some(4));
        assert_eq!(hunk.find(1, "<div>\n\t<a>\n\t\t<i class=\"blue\">\n"), None);
        // A bracket alone is everywhere.
        let bracket = Hunk::read("@@ -1,2 +1,2 @@\n one\n+}", Mark::New).unwrap();
        assert_eq!(bracket.find(1, "two\n}\n"), None);
        assert_eq!(bracket.find(1, "two\none\n}\n"), Some(3));
    }

    #[test]
    fn base64_comes_back_as_text() {
        use crate::http::base64;
        for text in ["", "a", "ab", "abc", "zwölf\nLinien\n"] {
            assert_eq!(unbase64(&base64(text.as_bytes())).as_deref(), Some(text));
        }
    }
}
