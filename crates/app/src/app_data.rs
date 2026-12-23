//! Cairn's own files, in the user's app-data folder: settings, the session, the recent
//! repositories and unsent commit messages. All are small text files, written whole on one thread so that the UI never
//! waits for a disk.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

/// How long an exit waits for the last writes. A disk that takes longer loses them.
const FLUSH: Duration = Duration::from_secs(if cfg!(test) { 30 } else { 2 });

/// The folder they live in: `Cairn` in the OS's app-data folder.
pub fn dir() -> Option<PathBuf> {
    let dir = if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    }?;
    Some(dir.join("Cairn"))
}

/// The file's text, or `None` if there is none or it can't be read. Bytes that aren't UTF-8 come
/// back as `U+FFFD`, so that one of them doesn't cost the user the whole file.
pub fn read(file: &Path) -> Option<String> {
    match std::fs::read(file) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            Some(match text.strip_prefix('\u{feff}') {
                Some(rest) => rest.to_owned(),
                None => text,
            })
        }
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                tracing::warn!(file = %file.display(), error = %e, "not read");
            }
            None
        }
    }
}

enum Request {
    Write { file: PathBuf, text: String },
    CopyAside { file: PathBuf },
    Remove { file: PathBuf },
    KeepNewest { folder: PathBuf, most: usize },
    Flush(mpsc::Sender<()>),
}

fn writer() -> mpsc::Sender<Request> {
    static WRITER: OnceLock<Mutex<mpsc::Sender<Request>>> = OnceLock::new();
    WRITER
        .get_or_init(|| {
            let (send, requests) = mpsc::channel();
            std::thread::Builder::new()
                .name("app-data".into())
                .spawn(move || {
                    while let Ok(first) = requests.recv() {
                        let waiting: Vec<Request> =
                            std::iter::once(first).chain(requests.try_iter()).collect();
                        // A drag asks for one write a frame, and only the last matters.
                        let mut waiting = waiting.into_iter().peekable();
                        while let Some(request) = waiting.next() {
                            let replaced = matches!(
                                (&request, waiting.peek()),
                                (Request::Write { file, .. }, Some(Request::Write { file: next, .. }))
                                    if file == next
                            );
                            if !replaced {
                                run(request);
                            }
                        }
                    }
                })
                .expect("start the app-data thread");
            Mutex::new(send)
        })
        .lock()
        .unwrap()
        .clone()
}

fn run(request: Request) {
    match request {
        Request::Write { file, text } => {
            if let Err(e) = replace(&file, &text) {
                tracing::warn!(file = %file.display(), error = %e, "not saved");
            }
        }
        Request::CopyAside { file } => {
            if let Err(e) = std::fs::copy(&file, aside(&file)) {
                tracing::warn!(file = %file.display(), error = %e, "damaged file not kept");
            }
        }
        Request::Remove { file } => match std::fs::remove_file(&file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                tracing::warn!(file = %file.display(), error = %e, "not removed");
            }
            _ => {}
        },
        Request::KeepNewest { folder, most } => {
            if let Err(e) = remove_oldest(&folder, most) {
                tracing::warn!(folder = %folder.display(), error = %e, "old files not removed");
            }
        }
        Request::Flush(done) => {
            let _ = done.send(());
        }
    }
}

/// Saves `text` as `file`, soon. Writes happen in the order they were asked for, and a failure
/// is only logged: what the user changed still holds until Cairn exits.
pub fn write(file: &Path, text: String) {
    let _ = writer().send(Request::Write {
        file: file.to_owned(),
        text,
    });
}

/// Removes `file`, soon, if it is there.
pub fn remove(file: &Path) {
    let _ = writer().send(Request::Remove {
        file: file.to_owned(),
    });
}

/// Removes the files of `folder` that were written longest ago, until there are no more than
/// `most`.
pub fn keep_newest(folder: &Path, most: usize) {
    let _ = writer().send(Request::KeepNewest {
        folder: folder.to_owned(),
        most,
    });
}

fn remove_oldest(folder: &Path, most: usize) -> io::Result<()> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        files.push((entry.metadata()?.modified()?, entry.path()));
    }
    files.sort();
    let extra = files.len().saturating_sub(most);
    for (_, file) in files.into_iter().take(extra) {
        std::fs::remove_file(file)?;
    }
    Ok(())
}

/// Copies a damaged file beside itself before the next write replaces it, so that what the user
/// wrote in it by hand isn't lost.
pub fn keep_aside(file: &Path) {
    let _ = writer().send(Request::CopyAside {
        file: file.to_owned(),
    });
}

/// Where [`keep_aside`] puts it.
pub fn aside(file: &Path) -> PathBuf {
    let mut name = file.file_name().unwrap_or_default().to_owned();
    name.push(".damaged");
    file.with_file_name(name)
}

/// Waits until everything asked for so far is on disk: the last thing before Cairn exits.
pub fn flush() {
    let (done, finished) = mpsc::channel();
    if writer().send(Request::Flush(done)).is_ok() {
        let _ = finished.recv_timeout(FLUSH);
    }
}

/// Writes beside the file and renames over it, so a crash midway leaves the old file rather than
/// half of the new one. On disk before the rename is, or a power cut can leave an empty file.
fn replace(file: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut partial = file.file_name().unwrap_or_default().to_owned();
    partial.push(".partial");
    let partial = file.with_file_name(partial);
    let mut new = std::fs::File::create(&partial)?;
    new.write_all(text.as_bytes())?;
    new.sync_all()?;
    // Closed first: Windows moves no open file.
    drop(new);
    std::fs::rename(&partial, file)
}
