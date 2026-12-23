//! Reads git's patch output into the model.

use std::fmt;

use cairn_core::RepoPath;

use crate::model::{DiffBody, DiffLine, FileDiff, Hunk, LineKind, TextDiff};

/// What `git diff` and `git diff-tree` must be run with for [`parse`] to read them, whatever the
/// user's config says. Apart from renames they choose the format only, so the hunks stay the
/// ones the user's git computes.
///
/// `diff.submodule` has a flag of its own here, since `log` and `diff` print no patch at all.
/// `--find-renames` is there for the same reason as in the Staged list: Cairn shows renames
/// whatever `diff.renames` says, and never copies.
///
/// `git diff-tree` also needs `--no-commit-id` when it is given a single commit.
pub const DIFF_ARGS: &[&str] = &[
    "--patch",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--full-index",
    "--submodule=short",
    "--find-renames",
    "--no-relative",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// Something in the patch isn't what git prints with [`DIFF_ARGS`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// The line of the patch, from 1.
    pub line: usize,
    pub reason: &'static str,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "couldn't read git's diff at line {}: {}",
            self.line, self.reason
        )
    }
}

impl std::error::Error for ParseError {}

/// Reads every file of a patch git printed with [`DIFF_ARGS`], in git's order.
///
/// A path whose type changed (a file that became a symlink) comes back as two files, a deletion
/// and then an addition, because git prints it so.
pub fn parse(patch: &[u8]) -> Result<Vec<FileDiff>, ParseError> {
    parse_limited(patch, usize::MAX)
}

/// [`parse`], giving a file whose hunks hold more than `max_lines` lines the body
/// [`DiffBody::TooLarge`]. Its lines are counted without being kept.
pub fn parse_limited(patch: &[u8], max_lines: usize) -> Result<Vec<FileDiff>, ParseError> {
    let mut input = Input {
        rest: patch,
        line: 0,
    };
    let mut files = Vec::new();
    while let Some(line) = input.next() {
        if let Some(names) = line.strip_prefix(b"diff --git ") {
            files.push(file(&mut input, names, max_lines)?);
        } else if let Some(name) = line
            .strip_prefix(b"diff --cc ")
            .or_else(|| line.strip_prefix(b"diff --combined "))
        {
            files.push(combined(&mut input, name)?);
        } else if let Some(name) = line.strip_prefix(b"* Unmerged path ") {
            let path = RepoPath::new(name);
            files.push(FileDiff {
                old_path: Some(path.clone()),
                new_path: Some(path),
                old_mode: None,
                new_mode: None,
                body: DiffBody::Combined { text: Vec::new() },
            });
        } else if !line.is_empty() {
            return Err(input.error("expected the start of a file's diff"));
        }
    }
    Ok(files)
}

/// The patch by lines, with where it is for errors.
struct Input<'a> {
    rest: &'a [u8],
    line: usize,
}

impl<'a> Input<'a> {
    fn error(&self, reason: &'static str) -> ParseError {
        ParseError {
            line: self.line,
            reason,
        }
    }

    /// The next line without its `\n`.
    fn next(&mut self) -> Option<&'a [u8]> {
        let line = self.peek()?;
        self.rest = &self.rest[(line.len() + 1).min(self.rest.len())..];
        self.line += 1;
        Some(line)
    }

    fn peek(&self) -> Option<&'a [u8]> {
        if self.rest.is_empty() {
            return None;
        }
        let end = newline(self.rest).unwrap_or(self.rest.len());
        Some(&self.rest[..end])
    }

    fn at_next_file(&self) -> bool {
        const STARTS: [&[u8]; 4] = [
            b"diff --git ",
            b"diff --cc ",
            b"diff --combined ",
            b"* Unmerged path ",
        ];
        STARTS.iter().any(|start| self.rest.starts_with(start))
    }
}

fn newline(bytes: &[u8]) -> Option<usize> {
    bytes.iter().position(|&b| b == b'\n')
}

/// One file, after its `diff --git` line.
fn file(input: &mut Input, names: &[u8], max_lines: usize) -> Result<FileDiff, ParseError> {
    let mut old_path = header_names(names);
    let mut new_path = old_path.clone();
    let mut old_mode = None;
    let mut new_mode = None;
    let mut is_new = false;
    let mut is_deleted = false;
    let mut body = DiffBody::Empty;

    while let Some(line) = input.peek() {
        if input.at_next_file() || line.is_empty() {
            break;
        }
        if line.starts_with(b"@@ -") {
            body = hunks(input, max_lines)?;
            break;
        }
        input.next();
        if let Some(mode) = line.strip_prefix(b"old mode ") {
            old_mode = Some(text(mode));
        } else if let Some(mode) = line.strip_prefix(b"new mode ") {
            new_mode = Some(text(mode));
        } else if let Some(mode) = line.strip_prefix(b"new file mode ") {
            is_new = true;
            new_mode = Some(text(mode));
        } else if let Some(mode) = line.strip_prefix(b"deleted file mode ") {
            is_deleted = true;
            old_mode = Some(text(mode));
        } else if let Some(path) = line
            .strip_prefix(b"rename from ")
            .or_else(|| line.strip_prefix(b"copy from "))
        {
            old_path = Some(whole_path(input, path)?);
        } else if let Some(path) = line
            .strip_prefix(b"rename to ")
            .or_else(|| line.strip_prefix(b"copy to "))
        {
            new_path = Some(whole_path(input, path)?);
        } else if let Some(ids) = line.strip_prefix(b"index ") {
            // The mode is here only when both sides have the same one.
            if let Some(space) = ids.iter().position(|&b| b == b' ') {
                let mode = text(&ids[space + 1..]);
                old_mode = Some(mode.clone());
                new_mode = Some(mode);
            }
        } else if let Some(path) = line.strip_prefix(b"--- ") {
            if let Some(path) = side_path(input, path)? {
                old_path = Some(path);
            }
        } else if let Some(path) = line.strip_prefix(b"+++ ") {
            if let Some(path) = side_path(input, path)? {
                new_path = Some(path);
            }
        } else if line.starts_with(b"Binary files ") {
            body = DiffBody::Binary {
                old_size: None,
                new_size: None,
            };
        } else if line == b"GIT binary patch" {
            body = binary_patch(input);
            break;
        } else if !(line.starts_with(b"similarity index ")
            || line.starts_with(b"dissimilarity index "))
        {
            return Err(input.error("unknown header line"));
        }
    }

    if is_new {
        old_path = None;
    }
    if is_deleted {
        new_path = None;
    }
    if (old_path.is_none() && !is_new) || (new_path.is_none() && !is_deleted) {
        return Err(input.error("the file's name is missing"));
    }
    Ok(FileDiff {
        old_path,
        new_path,
        old_mode,
        new_mode,
        body,
    })
}

/// Both paths of `a/old b/new` when they are the same. When they aren't, git prints them again in
/// other headers, and unquoted ones can't be told apart here.
fn header_names(names: &[u8]) -> Option<RepoPath> {
    let (old, new) = if names.starts_with(b"\"") {
        let (old, rest) = unquote(names)?;
        let (new, _) = unquote(rest.strip_prefix(b" ")?)?;
        (old, new)
    } else {
        let middle = names.len() / 2;
        if names.get(middle) != Some(&b' ') {
            return None;
        }
        (names[..middle].to_vec(), names[middle + 1..].to_vec())
    };
    let old = old.strip_prefix(b"a/")?;
    let new = new.strip_prefix(b"b/")?;
    (old == new).then(|| RepoPath::new(old))
}

/// The path of a `---` or `+++` line, `None` for `/dev/null`.
fn side_path(input: &Input, name: &[u8]) -> Result<Option<RepoPath>, ParseError> {
    if name == b"/dev/null" {
        return Ok(None);
    }
    // git ends a name that holds a space with a tab, so that `patch` can find the end.
    let name = name.strip_suffix(b"\t").unwrap_or(name);
    let path = whole_path(input, name)?;
    match path.as_bytes() {
        [b'a' | b'b', b'/', path @ ..] => Ok(Some(RepoPath::new(path))),
        _ => Err(input.error("a path without the a/ or b/ prefix")),
    }
}

/// A path that is the whole of `name`, quoted or not.
fn whole_path(input: &Input, name: &[u8]) -> Result<RepoPath, ParseError> {
    path_of(name).ok_or_else(|| input.error("a badly quoted path"))
}

/// The path git printed as `name`, on a line that has nothing else after it: as it is, or
/// quoted where `core.quotePath` or the characters in it ask for that. `None` if it is badly
/// quoted.
pub fn path_of(name: &[u8]) -> Option<RepoPath> {
    if !name.starts_with(b"\"") {
        return Some(RepoPath::new(name));
    }
    match unquote(name)? {
        (path, b"") => Some(RepoPath::new(path)),
        _ => None,
    }
}

/// Undoes git's C-style quoting (`quote.c`) at the start of `name`, returning the path and what
/// follows the closing quote.
fn unquote(name: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let mut rest = name.strip_prefix(b"\"")?;
    let mut path = Vec::with_capacity(rest.len());
    loop {
        let (&byte, after) = rest.split_first()?;
        rest = after;
        match byte {
            b'"' => return Some((path, rest)),
            b'\\' => {
                let (&escape, after) = rest.split_first()?;
                rest = after;
                path.push(match escape {
                    b'a' => 7,
                    b'b' => 8,
                    b't' => b'\t',
                    b'n' => b'\n',
                    b'v' => 11,
                    b'f' => 12,
                    b'r' => b'\r',
                    b'"' | b'\\' => escape,
                    b'0'..=b'3' => {
                        let [a @ b'0'..=b'7', b @ b'0'..=b'7', after @ ..] = rest else {
                            return None;
                        };
                        rest = after;
                        ((escape - b'0') << 6) | ((a - b'0') << 3) | (b - b'0')
                    }
                    _ => return None,
                });
            }
            _ => path.push(byte),
        }
    }
}

/// The hunks of one file, up to the first line that isn't part of one.
fn hunks(input: &mut Input, max_lines: usize) -> Result<DiffBody, ParseError> {
    let mut hunks = Vec::new();
    let mut lines = 0;
    while input.rest.starts_with(b"@@ -") {
        let header = input.next().unwrap_or_default();
        let mut hunk =
            hunk_header(header).ok_or_else(|| input.error("a badly formed hunk header"))?;
        let mut old = (hunk.old_start, hunk.old_lines);
        let mut new = (hunk.new_start, hunk.new_lines);
        while old.1 > 0 || new.1 > 0 {
            let line = input
                .next()
                .ok_or_else(|| input.error("the diff ends inside a hunk"))?;
            let (kind, content) = match line {
                [b' ', content @ ..] => (LineKind::Context, content),
                [b'+', content @ ..] => (LineKind::Added, content),
                [b'-', content @ ..] => (LineKind::Removed, content),
                // How `diff.suppressBlankEmpty` prints an empty context line.
                [] => (LineKind::Context, line),
                _ => return Err(input.error("a hunk line without its mark")),
            };
            let old_number = match kind {
                LineKind::Added => None,
                _ => Some(take(&mut old).ok_or_else(|| input.error("too many old lines"))?),
            };
            let new_number = match kind {
                LineKind::Removed => None,
                _ => Some(take(&mut new).ok_or_else(|| input.error("too many new lines"))?),
            };
            let no_newline = input.rest.starts_with(b"\\ ");
            if no_newline {
                input.next();
            }
            lines += 1;
            if lines > max_lines {
                hunks = Vec::new();
                hunk.lines = Vec::new();
                continue;
            }
            let mut bytes = Vec::with_capacity(content.len() + 1);
            bytes.extend_from_slice(content);
            if !no_newline {
                bytes.push(b'\n');
            }
            hunk.lines.push(DiffLine {
                kind,
                old_number,
                new_number,
                content: bytes,
                no_newline,
                changed: Vec::new(),
            });
        }
        if lines <= max_lines {
            hunks.push(hunk);
        }
    }
    Ok(if lines > max_lines {
        DiffBody::TooLarge { lines }
    } else {
        DiffBody::Text(TextDiff {
            hunks,
            highlights: None,
        })
    })
}

/// The next line number of one side of a hunk, given `(next, how many are left)`.
fn take(side: &mut (u32, u32)) -> Option<u32> {
    let number = side.0;
    side.1 = side.1.checked_sub(1)?;
    side.0 = number.checked_add(1)?;
    Some(number)
}

/// `@@ -1,2 +3,4 @@ section`, where a count of 1 is left out.
fn hunk_header(line: &[u8]) -> Option<Hunk> {
    fn number(rest: &mut &[u8]) -> Option<u32> {
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let number = std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()?;
        *rest = &rest[digits..];
        Some(number)
    }
    fn range(rest: &mut &[u8]) -> Option<(u32, u32)> {
        let start = number(rest)?;
        let Some(after) = rest.strip_prefix(b",") else {
            return Some((start, 1));
        };
        *rest = after;
        Some((start, number(rest)?))
    }
    let mut rest = line.strip_prefix(b"@@ -")?;
    let (old_start, old_lines) = range(&mut rest)?;
    rest = rest.strip_prefix(b" +")?;
    let (new_start, new_lines) = range(&mut rest)?;
    rest = rest.strip_prefix(b" @@")?;
    Some(Hunk {
        old_start,
        old_lines,
        new_start,
        new_lines,
        section: text(rest.strip_prefix(b" ").unwrap_or(rest)),
        lines: Vec::new(),
    })
}

/// What `--binary` prints: the new content, then the old. Only a `literal` says how big it is.
fn binary_patch(input: &mut Input) -> DiffBody {
    let mut sizes = Vec::new();
    while !input.at_next_file() {
        let Some(line) = input.next() else { break };
        if let Some(size) = line.strip_prefix(b"literal ") {
            sizes.push(text(size).parse().ok());
        } else if line.starts_with(b"delta ") {
            sizes.push(None);
        }
    }
    let mut sizes = sizes.into_iter();
    let new_size = sizes.next().flatten();
    DiffBody::Binary {
        old_size: sizes.next().flatten(),
        new_size,
    }
}

/// A combined diff, after its `diff --cc` line.
fn combined(input: &mut Input, name: &[u8]) -> Result<FileDiff, ParseError> {
    let path = whole_path(input, name)?;
    let mut file = FileDiff {
        old_path: Some(path.clone()),
        new_path: Some(path),
        old_mode: None,
        new_mode: None,
        body: DiffBody::Empty,
    };
    while let Some(line) = input.peek() {
        if line.starts_with(b"@@@") || input.at_next_file() || line.is_empty() {
            break;
        }
        if let Some(mode) = line.strip_prefix(b"new file mode ") {
            file.old_path = None;
            file.new_mode = Some(text(mode));
        } else if line.starts_with(b"deleted file mode ") {
            file.new_path = None;
        } else if let Some(modes) = line.strip_prefix(b"mode ") {
            // `mode <parent>,<parent>..<result>`.
            if let Some(dots) = modes.windows(2).position(|pair| pair == b"..") {
                file.new_mode = Some(text(&modes[dots + 2..]));
            }
        }
        input.next();
    }
    // Every line of a combined hunk starts with a mark, so none looks like the next file.
    let start = input.rest;
    while !input.at_next_file() && input.next().is_some() {}
    let text = start[..start.len() - input.rest.len()].to_vec();
    file.body = DiffBody::Combined { text };
    Ok(file)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `diff`'s hunks as git prints them, headers and all, or nothing for a body without hunks.
/// What [`parse`] read comes back byte for byte, except a [`section`](Hunk::section) that
/// isn't UTF-8 and the space `diff.suppressBlankEmpty` leaves out.
pub fn print(diff: &FileDiff) -> Vec<u8> {
    let mut out = Vec::new();
    if let DiffBody::Text(text) = &diff.body {
        for hunk in &text.hunks {
            print_header(&mut out, hunk);
            for line in &hunk.lines {
                print_line(&mut out, line.kind, &line.content, line.no_newline);
            }
        }
    }
    out
}

pub(crate) fn print_header(out: &mut Vec<u8>, hunk: &Hunk) {
    let mut range = |mark: &str, start: u32, lines: u32| {
        out.extend_from_slice(format!("{mark}{start}").as_bytes());
        if lines != 1 {
            out.extend_from_slice(format!(",{lines}").as_bytes());
        }
    };
    range("@@ -", hunk.old_start, hunk.old_lines);
    range(" +", hunk.new_start, hunk.new_lines);
    out.extend_from_slice(b" @@");
    if !hunk.section.is_empty() {
        out.push(b' ');
        out.extend_from_slice(hunk.section.as_bytes());
    }
    out.push(b'\n');
}

pub(crate) fn print_line(out: &mut Vec<u8>, kind: LineKind, content: &[u8], no_newline: bool) {
    out.push(match kind {
        LineKind::Context => b' ',
        LineKind::Added => b'+',
        LineKind::Removed => b'-',
    });
    out.extend_from_slice(content);
    if no_newline {
        out.extend_from_slice(b"\n\\ No newline at end of file\n");
    }
}
