//! One file's diff, as `git diff` prints it (ADR 0010).

use std::io::Read as _;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use cairn_diff::{DIFF_ARGS, DiffHighlighter};
use cairn_write::{Git, Invocation, JobClass, StartGate, Stop};

use crate::scheduler::JobContext;
use crate::{
    DiffAnswer, DiffBody, DiffLine, DiffRequest, DiffSource, FileDiff, Hunk, LineKind, RepoPath,
    Sides, TextDiff,
};

/// A diff of more lines than this isn't shown: [`DiffBody::TooLarge`]. Lists of data and lock
/// files get this long, and nobody reads them line by line.
const MAX_LINES: usize = 100_000;
/// The same for a user who wants to see it anyway. Further down, a row's place on screen would no
/// longer be exact to the pixel.
const MAX_LINES_UNLIMITED: usize = 500_000;
/// A file bigger than this isn't highlighted, nor shown as a picture, and one in the working tree
/// isn't blamed.
pub(crate) const MAX_CONTENT: u64 = 16 * 1024 * 1024;
/// An untracked file bigger than this isn't read, not even to count its lines.
const MAX_UNTRACKED: u64 = 128 * 1024 * 1024;
/// How a picture's name ends, for the formats `app` can decode. Not SVG: it is text, and can name
/// other files to load.
const PICTURES: [&str; 8] = ["png", "jpg", "jpeg", "jfif", "gif", "webp", "bmp", "ico"];
/// How many lines get their colours before the rest: more than a screen.
const FIRST_LINES: usize = 150;

/// How long a diff waits for the colours of its first lines before it is shown without them.
const COLOURS_BY: Duration = Duration::from_millis(40);

/// What a diff is read under: a Read Job's stop, or a Local write Job's gate.
pub(crate) enum Under<'a> {
    Read(&'a Stop),
    Write(&'a StartGate),
}

/// Reads the diff `request` names. Hands `publish` the diff with its first lines coloured, and
/// before that without colours if those take long; the last answer is returned, not published.
pub(crate) fn read(
    path: &Path,
    job: &JobContext,
    request: &DiffRequest,
    publish: &mut dyn FnMut(DiffAnswer),
) -> Result<DiffAnswer, String> {
    let under = Under::Read(job.cli_stop());
    let answer = |diff: Option<FileDiff>| DiffAnswer {
        request: request.clone(),
        diff: diff.map(Arc::new),
        picture: None,
    };
    let Some(mut diff) = file_diff(path, request, &under)? else {
        return Ok(answer(None));
    };
    if matches!(diff.body, DiffBody::Binary { .. }) && is_picture(&request.path) {
        let picture = match contents(path, request, &diff, &under) {
            (Some(old), Some(new)) => {
                let side = |content: Vec<u8>, path: &Option<RepoPath>| {
                    path.is_some().then(|| Arc::from(content))
                };
                Some(Sides {
                    old: side(old, &diff.old_path),
                    new: side(new, &diff.new_path),
                })
            }
            _ => None,
        };
        return Ok(DiffAnswer {
            picture,
            ..answer(Some(diff))
        });
    }
    let DiffBody::Text(text) = &mut diff.body else {
        return Ok(answer(Some(diff)));
    };
    cairn_diff::mark_changes(text);
    let (Some(old), Some(new)) = contents(path, request, &diff, &under) else {
        return Ok(answer(Some(diff)));
    };
    let stop = || !job.is_current();
    let Some(mut highlighter) = DiffHighlighter::new(&diff, old, new) else {
        return Ok(answer(Some(diff)));
    };
    let DiffBody::Text(text) = &diff.body else {
        unreachable!("only text gets this far");
    };
    let coloured = |highlights| {
        let mut diff = diff.clone();
        if let DiffBody::Text(text) = &mut diff.body {
            text.highlights = Some(Arc::new(highlights));
        }
        answer(Some(diff))
    };
    // The first file of a language Cairn has no reader of its own for can take a while, as its
    // syntax loads (ADR 0014).
    let first = std::thread::scope(|scope| {
        let (done, ready) = mpsc::channel();
        let highlighter = &highlighter;
        scope.spawn(move || done.send(highlighter.first(text, 0..FIRST_LINES, &stop)));
        ready.recv_timeout(COLOURS_BY).or_else(|_| {
            publish(answer(Some(diff.clone())));
            ready.recv()
        })
    });
    if let Ok(first) = first {
        publish(coloured(first));
    }
    match highlighter.hunks(text, &stop) {
        Some(all) => Ok(coloured(all)),
        // Superseded: nobody sees this one.
        None => Ok(answer(None)),
    }
}

/// The diff `request` names, uncoloured, or `None` when its sides are the same.
pub(crate) fn file_diff(
    workdir: &Path,
    request: &DiffRequest,
    under: &Under,
) -> Result<Option<FileDiff>, String> {
    if request.source == DiffSource::Untracked {
        return untracked(workdir, request).map(Some);
    }
    let context = format!("--unified={}", request.context);
    let mut args: Vec<&str> = match &request.source {
        DiffSource::Unstaged => vec!["diff"],
        DiffSource::Staged => vec!["diff", "--cached"],
        // Without a parent to name, `--root` compares with nothing. A merge is compared with
        // its first parent, as its list of files is.
        DiffSource::Commit(_) => vec!["diff-tree", "-r", "--root", "--no-commit-id", "-m"],
        DiffSource::Between { .. } => vec!["diff-tree", "-r"],
        DiffSource::Untracked => unreachable!("read above"),
    };
    args.extend(DIFF_ARGS);
    args.push(&context);
    if request.ignore_whitespace {
        args.push("--ignore-all-space");
    }
    match &request.source {
        DiffSource::Commit(id) => args.extend(["--first-parent", id.as_str()]),
        DiffSource::Between { from, to } => args.extend([from.as_str(), to.as_str()]),
        _ => {}
    }
    args.push("--");
    let paths = [Some(&request.path), request.from.as_ref()];
    let invocation = Invocation::new(JobClass::Read, workdir)
        .arg("--literal-pathspecs")
        .args(args)
        .args(paths.into_iter().flatten().map(os_path));
    let out = run(invocation, under)?;
    let files = cairn_diff::parse_limited(&out, most_lines(request)).map_err(|e| e.to_string())?;
    // A file that became a symlink prints as a deletion and then an addition: the addition is
    // shown. git answers for `from` too, and for what is in a directory of this name, and neither
    // is this file.
    let path = Some(&request.path);
    let is_now = |diff: &&FileDiff| diff.new_path.as_ref() == path;
    let was = |diff: &&FileDiff| diff.new_path.is_none() && diff.old_path.as_ref() == path;
    let found = files.iter().find(is_now);
    Ok(found.or_else(|| files.iter().find(was)).cloned())
}

fn most_lines(request: &DiffRequest) -> usize {
    if request.unlimited {
        MAX_LINES_UNLIMITED
    } else {
        MAX_LINES
    }
}

fn is_picture(path: &RepoPath) -> bool {
    let name = path.as_bytes().rsplit(|b| *b == b'/').next();
    let name = String::from_utf8_lossy(name.unwrap_or_default()).to_lowercase();
    name.rsplit_once('.')
        .is_some_and(|(_, end)| PICTURES.contains(&end))
}

/// An untracked file as wholly added, as `git add` would store it. git compares a file
/// with nothing only through `--no-index`, which no longer runs in the repository, so whether
/// it converts line endings depends on its version.
fn untracked(workdir: &Path, request: &DiffRequest) -> Result<FileDiff, String> {
    let path = &request.path;
    let file = workdir.join(os_path(path));
    let said = |e: std::io::Error| format!("couldn't read {path}: {e}");
    let metadata = std::fs::symlink_metadata(&file).map_err(said)?;
    let (mode, content) = if metadata.is_symlink() {
        let target = std::fs::read_link(&file).map_err(said)?;
        ("120000", target.into_os_string().into_encoded_bytes())
    } else if metadata.len() > MAX_UNTRACKED {
        let body = if starts_binary(&file).map_err(said)? {
            DiffBody::Binary {
                old_size: None,
                new_size: Some(metadata.len()),
            }
        } else {
            DiffBody::TooLarge { lines: 0 }
        };
        return Ok(added(path, "100644", body));
    } else {
        let content = std::fs::read(&file).map_err(said)?;
        let stored =
            cairn_read::Repo::open(workdir).and_then(|repo| repo.as_stored(path, &content));
        let stored = stored.unwrap_or_else(|error| {
            tracing::warn!(%error, "couldn't convert an untracked file; showing it as it is");
            content
        });
        (
            if executable(&metadata) {
                "100755"
            } else {
                "100644"
            },
            stored,
        )
    };
    let body = if is_binary(&content) {
        DiffBody::Binary {
            old_size: None,
            new_size: Some(content.len() as u64),
        }
    } else if content.is_empty() {
        DiffBody::Empty
    } else {
        all_added(&content, most_lines(request))
    };
    Ok(added(path, mode, body))
}

/// How much of a file git reads to decide whether it is binary.
const SNIFFED: usize = 8000;

/// As git decides it, by a NUL near the start.
fn is_binary(content: &[u8]) -> bool {
    content[..content.len().min(SNIFFED)].contains(&0)
}

fn starts_binary(file: &Path) -> std::io::Result<bool> {
    let mut start = Vec::new();
    let mut file = std::fs::File::open(file)?.take(SNIFFED as u64);
    file.read_to_end(&mut start)?;
    Ok(is_binary(&start))
}

fn executable(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.permissions().mode() & 0o100 != 0
    }
    // git for Windows leaves `core.fileMode` off.
    #[cfg(not(unix))]
    {
        let _ = metadata;
        false
    }
}

fn added(path: &RepoPath, mode: &str, body: DiffBody) -> FileDiff {
    FileDiff {
        old_path: None,
        new_path: Some(path.clone()),
        old_mode: None,
        new_mode: Some(mode.to_owned()),
        body,
    }
}

fn all_added(content: &[u8], most: usize) -> DiffBody {
    let count =
        content.iter().filter(|&&b| b == b'\n').count() + usize::from(!content.ends_with(b"\n"));
    if count > most {
        return DiffBody::TooLarge { lines: count };
    }
    let lines: Vec<DiffLine> = content
        .split_inclusive(|&b| b == b'\n')
        .zip(1..)
        .map(|(line, number)| DiffLine {
            kind: LineKind::Added,
            old_number: None,
            new_number: Some(number),
            content: line.to_vec(),
            no_newline: !line.ends_with(b"\n"),
            changed: Vec::new(),
        })
        .collect();
    DiffBody::Text(TextDiff {
        hunks: vec![Hunk {
            old_start: 0,
            old_lines: 0,
            new_start: 1,
            new_lines: lines.len() as u32,
            section: String::new(),
            lines,
        }],
        highlights: None,
    })
}

/// Each side's content, for colours only: empty where the file isn't there, and `None` when it
/// can't be read or is too big, which leaves the diff without colours.
fn contents(
    workdir: &Path,
    request: &DiffRequest,
    diff: &FileDiff,
    under: &Under,
) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let blob = |at: String, path: &Option<RepoPath>| {
        let Some(path) = path else {
            return Some(Vec::new());
        };
        let mut name = std::ffi::OsString::from(at);
        name.push(os_path(path));
        run(
            Invocation::new(JobClass::Read, workdir)
                .args(["cat-file", "blob"])
                .arg(name),
            under,
        )
        .ok()
        .filter(|content| content.len() as u64 <= MAX_CONTENT)
    };
    let on_disk = |path: &Option<RepoPath>| {
        let Some(path) = path else {
            return Some(Vec::new());
        };
        let file = workdir.join(os_path(path));
        let metadata = std::fs::symlink_metadata(&file).ok()?;
        (metadata.is_file() && metadata.len() <= MAX_CONTENT)
            .then(|| std::fs::read(file).ok())
            .flatten()
    };
    let (old, new) = (&diff.old_path, &diff.new_path);
    // Both at once: each blob is a git of its own.
    std::thread::scope(|scope| {
        let old = scope.spawn(|| match &request.source {
            DiffSource::Unstaged => blob(":".to_owned(), old),
            DiffSource::Staged => blob("HEAD:".to_owned(), old),
            DiffSource::Untracked => Some(Vec::new()),
            DiffSource::Commit(id) => blob(format!("{id}^:"), old),
            DiffSource::Between { from, .. } => blob(format!("{from}:"), old),
        });
        let new = match &request.source {
            DiffSource::Unstaged | DiffSource::Untracked => on_disk(new),
            DiffSource::Staged => blob(":".to_owned(), new),
            DiffSource::Commit(id) => blob(format!("{id}:"), new),
            DiffSource::Between { to, .. } => blob(format!("{to}:"), new),
        };
        (old.join().expect("reading a blob doesn't panic"), new)
    })
}

fn run(invocation: Invocation, under: &Under) -> Result<Vec<u8>, String> {
    let invocation = match under {
        Under::Read(stop) => invocation.stop_on(stop),
        Under::Write(gate) => invocation.through(gate),
    };
    Git::shared()
        .map_err(|e| e.to_string())?
        .run(&invocation)
        .and_then(|out| out.success())
        .map(|out| out.stdout)
        .map_err(|e| e.to_string())
}

/// A path as the operating system takes it.
pub(crate) fn os_path(path: &RepoPath) -> std::ffi::OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(path.as_bytes().to_vec())
    }
    // git for Windows keeps paths as UTF-8.
    #[cfg(not(unix))]
    path.to_str_lossy().into_owned().into()
}
