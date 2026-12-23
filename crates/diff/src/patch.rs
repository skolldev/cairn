//! Cuts the patch for part of a diff, for `git apply` to stage, unstage or discard.

use std::collections::{BTreeMap, BTreeSet};

use cairn_core::RepoPath;

use crate::model::{DiffBody, DiffLine, FileDiff, Hunk, LineKind};
use crate::parse::{print_header, print_line};
use crate::words::split_rows;

/// The mode git gives a submodule.
const SUBMODULE: &str = "160000";

/// Which part of a file's diff to act on. Indexes are positions in
/// [`TextDiff::hunks`](crate::TextDiff::hunks) and [`Hunk::lines`]. A context line or an index
/// past the end selects nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// All of it, with the change of mode or name, if there is one.
    File,
    Hunks(BTreeSet<usize>),
    /// Lines by hunk.
    Lines(BTreeMap<usize, BTreeSet<usize>>),
}

impl Selection {
    fn has(&self, hunk: usize, line: usize) -> bool {
        match self {
            Selection::File => true,
            Selection::Hunks(hunks) => hunks.contains(&hunk),
            Selection::Lines(lines) => lines.get(&hunk).is_some_and(|lines| lines.contains(&line)),
        }
    }
}

/// What a patch is for, which decides which side of the diff it has to match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Puts the selection of an Unstaged file's diff (`git diff`) into the index.
    Stage,
    /// Takes the selection of a Staged file's diff (`git diff --cached`) out of the index.
    Unstage,
    /// Takes the selection of an Unstaged file's diff out of the working tree. What was there is
    /// lost.
    Discard,
}

impl Direction {
    /// The git command that applies a patch of this direction, given the patch on stdin and run
    /// at the top of the working tree.
    ///
    /// - `--unidiff-zero`: a user with `diff.context=0` has hunks without context, which git
    ///   otherwise refuses.
    /// - `--whitespace=nowarn` and `--no-ignore-whitespace` overrule `apply.whitespace=fix` and
    ///   `apply.ignoreWhitespace`, which would write other bytes than the user selected.
    ///
    /// Nothing about line endings is needed: the diff and the index both hold the content as git
    /// stores it, and for Discard `git apply` itself converts the file on its way in and out. So a
    /// file with CRLF under `core.autocrlf` keeps it. Discarding a part therefore writes the whole
    /// file as a checkout would: a file whose line endings are mixed, or not the ones a checkout
    /// gives it, ends up with a checkout's.
    pub fn apply_args(self) -> &'static [&'static str] {
        match self {
            Direction::Stage => &[
                "apply",
                "--cached",
                "--unidiff-zero",
                "--whitespace=nowarn",
                "--no-ignore-whitespace",
            ],
            Direction::Unstage => &[
                "apply",
                "--cached",
                "--reverse",
                "--unidiff-zero",
                "--whitespace=nowarn",
                "--no-ignore-whitespace",
            ],
            Direction::Discard => &[
                "apply",
                "--reverse",
                "--unidiff-zero",
                "--whitespace=nowarn",
                "--no-ignore-whitespace",
            ],
        }
    }

    fn reverse(self) -> bool {
        self != Direction::Stage
    }
}

/// The patch that does `direction` to the selected part of `diff`, for
/// [`Direction::apply_args`]. Patches of several files can be joined into one.
///
/// `None` when no patch does it: nothing that changed is selected, or the file isn't text (a
/// binary file or a conflict goes through `git add`, `git restore` and `git rm`, whole). Neither
/// can a patch discard a submodule's commit, which `git submodule update` does.
///
/// Two different names are taken for a rename, since [`DIFF_ARGS`](crate::DIFF_ARGS) never finds
/// copies.
///
/// `git apply` looks for a hunk elsewhere in the file when it isn't where the patch says, so a
/// patch from an old diff can land on the wrong lines without an error. Before running it, read
/// the diff again and check that it still [prints](crate::print) the same.
///
/// What comes out, beyond the lines themselves:
/// - A new file is created with the selected lines alone, and a deleted one comes back with them
///   alone. Once every line is selected, the file itself is created, deleted or brought back.
/// - A change of mode goes along only with [`Selection::File`]. So does a new name, except that
///   staging lines of a renamed file stages the name too: there is no other file to put them in.
/// - Within a run of removed and added lines, a line stays next to the one [`split_rows`] shows
///   it beside. Staging only the first added line of a rewritten block puts it in the first
///   line's place, not after the whole block.
/// - A line that git marked `\ No newline at end of file` gets a line ending if the selection
///   leaves another line after it.
pub fn patch(diff: &FileDiff, selection: &Selection, direction: Direction) -> Option<Vec<u8>> {
    if is_submodule(diff) {
        return submodule_patch(diff, selection, direction);
    }
    let reverse = direction.reverse();
    let whole = selection == &Selection::File || selects_all(diff, selection);
    let hunks = match &diff.body {
        DiffBody::Text(text) => {
            let mut hunks = Vec::new();
            // How much longer the file is after the selected hunks above.
            let mut grown = 0;
            for (index, hunk) in text.hunks.iter().enumerate() {
                if let Some(hunk) =
                    cut_hunk(hunk, reverse, &mut grown, |line| selection.has(index, line))
                {
                    hunks.push(hunk);
                }
            }
            if hunks.is_empty() {
                return None;
            }
            hunks
        }
        DiffBody::Empty if whole => Vec::new(),
        _ => return None,
    };

    let mut out = Vec::new();
    let as_file = selection == &Selection::File;
    header(&mut out, diff, whole, as_file, reverse)?;
    for hunk in &hunks {
        print_header(&mut out, hunk);
        for line in &hunk.lines {
            print_line(&mut out, line.kind, &line.content, line.no_newline);
        }
    }
    Some(out)
}

/// Whether every changed line of a text diff is selected.
fn selects_all(diff: &FileDiff, selection: &Selection) -> bool {
    let DiffBody::Text(text) = &diff.body else {
        return false;
    };
    text.hunks.iter().enumerate().all(|(h, hunk)| {
        hunk.lines
            .iter()
            .enumerate()
            .all(|(l, line)| line.kind == LineKind::Context || selection.has(h, l))
    })
}

/// Writes everything above the hunks. `None` if the patch would then do nothing. `whole` is
/// whether every changed line is selected, and `as_file` whether the file itself is.
fn header(
    out: &mut Vec<u8>,
    diff: &FileDiff,
    whole: bool,
    as_file: bool,
    reverse: bool,
) -> Option<()> {
    let text = matches!(diff.body, DiffBody::Text(_));
    let mut line = |parts: &[&[u8]]| {
        for part in parts {
            out.extend_from_slice(part);
        }
        out.push(b'\n');
    };
    let mode = |mode: &Option<String>| mode.clone().unwrap_or_else(|| "100644".to_owned());
    let (old, new) = match (&diff.old_path, &diff.new_path) {
        (None, None) => return None,
        // A patch creates the file unless the index or working tree has it and keeps some of it,
        // which is when lines come out of a new file. The other way round for a deleted one.
        (None, Some(path)) if whole || !reverse => (None, Some(path)),
        (Some(path), None) if whole || reverse => (Some(path), None),
        (None, Some(path)) | (Some(path), None) => (Some(path), Some(path)),
        (Some(old), Some(new)) if old != new && (as_file || !reverse) => (Some(old), Some(new)),
        (Some(_), Some(new)) => (Some(new), Some(new)),
    };
    let either = old.or(new)?;
    line(&[
        b"diff --git ",
        &quote("a/", old.unwrap_or(either)),
        b" ",
        &quote("b/", new.unwrap_or(either)),
    ]);
    match (old, new) {
        (None, _) => line(&[b"new file mode ", mode(&diff.new_mode).as_bytes()]),
        (_, None) => line(&[b"deleted file mode ", mode(&diff.old_mode).as_bytes()]),
        (Some(old), Some(new)) => {
            let modes = diff.old_mode.as_ref().zip(diff.new_mode.as_ref());
            let modes = modes.filter(|(old, new)| as_file && old != new);
            if let Some((old_mode, new_mode)) = modes {
                line(&[b"old mode ", old_mode.as_bytes()]);
                line(&[b"new mode ", new_mode.as_bytes()]);
            }
            if old != new {
                line(&[b"rename from ", &quote("", old)]);
                line(&[b"rename to ", &quote("", new)]);
            } else if !text && modes.is_none() {
                return None;
            }
        }
    }
    if text {
        match old {
            Some(path) => line(&[b"--- ", &quote("a/", path)]),
            None => line(&[b"--- /dev/null"]),
        }
        match new {
            Some(path) => line(&[b"+++ ", &quote("b/", path)]),
            None => line(&[b"+++ /dev/null"]),
        }
    }
    Some(())
}

/// The path as `git apply` reads it back, quoted whenever it holds anything but plain characters.
fn quote(prefix: &str, path: &RepoPath) -> Vec<u8> {
    let path = path.as_bytes();
    let plain = |b: &u8| b.is_ascii_graphic() && !b"\"\\".contains(b);
    if path.iter().all(plain) {
        return [prefix.as_bytes(), path].concat();
    }
    let mut out = format!("\"{prefix}").into_bytes();
    for &byte in path {
        match byte {
            b' ' => out.push(byte),
            _ if plain(&byte) => out.push(byte),
            _ => out.extend_from_slice(format!("\\{byte:03o}").as_bytes()),
        }
    }
    out.push(b'"');
    out
}

/// The part of `hunk` that `selected` picks, or `None` if it picks nothing.
///
/// A patch has a side `git apply` must find (the old one, or the new one in reverse) and a side
/// it leaves behind. A line that isn't selected stays as context if it is on the first, and goes
/// if it is on the second.
fn cut_hunk(
    hunk: &Hunk,
    reverse: bool,
    grown: &mut i64,
    selected: impl Fn(usize) -> bool,
) -> Option<Hunk> {
    // The kinds of the line only the found side has, and of the one only the other side has.
    let (goes, comes) = if reverse {
        (LineKind::Added, LineKind::Removed)
    } else {
        (LineKind::Removed, LineKind::Added)
    };

    let mut lines: Vec<DiffLine> = Vec::with_capacity(hunk.lines.len());
    let mut any = false;
    for row in split_rows(hunk) {
        // Both sides of a context row are the same line.
        let right = row.right.filter(|_| row.left != row.right);
        for index in [row.left, right].into_iter().flatten() {
            let line = &hunk.lines[index];
            let kind = if line.kind == LineKind::Context {
                LineKind::Context
            } else if selected(index) {
                any = true;
                line.kind
            } else if line.kind == goes {
                LineKind::Context
            } else {
                continue;
            };
            lines.push(DiffLine {
                kind,
                old_number: None,
                new_number: None,
                content: line.content.clone(),
                no_newline: line.no_newline,
                changed: Vec::new(),
            });
        }
    }
    if !any {
        return None;
    }

    // On the side left behind, only the last line can do without a line ending.
    let last = lines.iter().rposition(|line| line.kind != goes);
    let ending: &[u8] = match hunk.lines.iter().find(|line| !line.no_newline) {
        Some(line) if line.content.ends_with(b"\r\n") => b"\r\n",
        _ => b"\n",
    };
    for index in (0..last.unwrap_or(0)).rev() {
        if !lines[index].no_newline || lines[index].kind == goes {
            continue;
        }
        let mut ended = lines[index].clone();
        ended.content.extend_from_slice(ending);
        ended.no_newline = false;
        ended.kind = comes;
        if lines[index].kind == LineKind::Context {
            lines[index].kind = goes;
            lines.insert(index + 1, ended);
        } else {
            lines[index] = ended;
        }
    }

    let count = |without| lines.iter().filter(|line| line.kind != without).count() as u32;
    let mut cut = Hunk {
        old_start: 0,
        old_lines: count(LineKind::Added),
        new_start: 0,
        new_lines: count(LineKind::Removed),
        section: String::new(),
        lines: removed_first(lines),
    };
    // How many lines are above the hunk on each side. git numbers an empty range by the line
    // before it, and any other by its first line.
    let above = |start: u32, lines: u32| i64::from(start) - i64::from(lines > 0);
    let found_start = |above: i64, lines: u32| (above + i64::from(lines > 0)) as u32;
    // `git apply` looks for the hunk where the side it leaves behind says, and takes an empty range
    // for any other. Numbered git's way, a hunk that only removes would be looked for one line
    // early, where a line like the removed one may be.
    let left_start = |above: i64, lines: u32| match above {
        0 if lines == 0 => 0,
        _ => (above + 1) as u32,
    };
    if reverse {
        let above = above(hunk.new_start, hunk.new_lines);
        cut.new_start = found_start(above, cut.new_lines);
        cut.old_start = left_start(above - *grown, cut.old_lines);
    } else {
        let above = above(hunk.old_start, hunk.old_lines);
        cut.old_start = found_start(above, cut.old_lines);
        cut.new_start = left_start(above + *grown, cut.new_lines);
    }
    *grown += i64::from(cut.new_lines) - i64::from(cut.old_lines);
    Some(cut)
}

/// Puts the removed lines between two context lines before the added ones, as git prints them.
/// Neither side changes.
fn removed_first(lines: Vec<DiffLine>) -> Vec<DiffLine> {
    let mut out = Vec::with_capacity(lines.len());
    let mut added = Vec::new();
    for line in lines {
        match line.kind {
            LineKind::Added => added.push(line),
            LineKind::Removed => out.push(line),
            LineKind::Context => {
                out.append(&mut added);
                out.push(line);
            }
        }
    }
    out.append(&mut added);
    out
}

fn is_submodule(diff: &FileDiff) -> bool {
    [&diff.old_mode, &diff.new_mode]
        .into_iter()
        .any(|mode| mode.as_deref() == Some(SUBMODULE))
}

/// A submodule is one commit id, so it has no parts: any selection is all of it.
fn submodule_patch(
    diff: &FileDiff,
    selection: &Selection,
    direction: Direction,
) -> Option<Vec<u8>> {
    let DiffBody::Text(text) = &diff.body else {
        return None;
    };
    let picked = |(h, hunk): (usize, &Hunk)| {
        let mut lines = hunk.lines.iter().enumerate();
        lines.any(|(l, line)| line.kind != LineKind::Context && selection.has(h, l))
    };
    if direction == Direction::Discard || !text.hunks.iter().enumerate().any(picked) {
        return None;
    }
    // Changes inside the submodule show as a `-dirty` commit id, which the index can't hold.
    let commit = |kind| {
        let mut lines = text.hunks.iter().flat_map(|hunk| &hunk.lines);
        let line = lines.find(|line| line.kind == kind)?;
        let line = line.content.strip_suffix(b"\n").unwrap_or(&line.content);
        Some(line.strip_suffix(b"-dirty").unwrap_or(line).to_vec())
    };
    let (old, new) = (commit(LineKind::Removed), commit(LineKind::Added));
    if old == new {
        return None;
    }
    let mut out = Vec::new();
    header(&mut out, diff, true, true, direction.reverse())?;
    if diff.old_mode == diff.new_mode {
        // Only the mode tells `git apply` that this is a submodule.
        let names = out.iter().position(|&b| b == b'\n')? + 1;
        let modes = format!("old mode {SUBMODULE}\nnew mode {SUBMODULE}\n");
        out.splice(names..names, modes.into_bytes());
    }
    let lines = |line: &Option<Vec<u8>>| u32::from(line.is_some());
    print_header(
        &mut out,
        &Hunk {
            old_start: lines(&old),
            old_lines: lines(&old),
            new_start: lines(&new),
            new_lines: lines(&new),
            section: String::new(),
            lines: Vec::new(),
        },
    );
    for (kind, line) in [(LineKind::Removed, old), (LineKind::Added, new)] {
        if let Some(mut line) = line {
            line.push(b'\n');
            print_line(&mut out, kind, &line, false);
        }
    }
    Some(out)
}
