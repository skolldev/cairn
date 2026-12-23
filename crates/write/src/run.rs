//! One git invocation in, git's exit status and output back.

use std::borrow::Cow;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

#[cfg(windows)]
use crate::MAX_WINDOWS_REPO_PATH;
use crate::{Git, RunError, StartGate, Stop, git_command};

/// How long the runner listens to silence before it looks whether git has exited.
const SILENCE: Duration = Duration::from_millis(200);
/// How long it listens after git has exited, to output that doesn't end.
const LAST_WORDS: Duration = Duration::from_secs(5);

/// What a Job is, as far as spawning git goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobClass {
    /// Only looks at the repository. Passes `--no-optional-locks`, so it never takes a lock.
    Read,
    /// Changes the local repository.
    LocalWrite,
    /// Talks to a remote.
    Network,
}

/// One run of git: where, with what arguments and stdin, and for which class of Job.
///
/// Commit messages and patches belong in [`stdin`](Self::stdin), never in arguments, so
/// that no character in them can be read as an option or mangled by a shell.
#[derive(Debug, Clone)]
pub struct Invocation {
    class: JobClass,
    repo: PathBuf,
    args: Vec<OsString>,
    stdin: Option<Arc<Vec<u8>>>,
    stop: Option<Stop>,
    gate: Option<StartGate>,
}

impl Invocation {
    pub fn new(class: JobClass, repo: impl Into<PathBuf>) -> Self {
        Self {
            class,
            repo: repo.into(),
            args: Vec::new(),
            stdin: None,
            stop: None,
            gate: None,
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I>(mut self, args: I) -> Self
    where
        I: IntoIterator,
        I::Item: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Bytes written to git's stdin. Without this, git's stdin is empty.
    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(Arc::new(bytes.into()));
        self
    }

    /// Lets `stop` end this run. A [`JobClass::LocalWrite`] invocation can't be stopped
    /// (ADR 0002): it is refused with [`RunError::NotStoppable`] before git starts.
    pub fn stop_on(mut self, stop: &Stop) -> Self {
        self.stop = Some(stop.clone());
        self
    }

    /// Starts git only while `gate` is open. Every Local write Job passes through the Repo
    /// service's gate, so that none starts once a Force quit has decided to exit.
    pub fn through(mut self, gate: &StartGate) -> Self {
        self.gate = Some(gate.clone());
        self
    }
}

/// What git did: its exit status, its stdout, and its stderr exactly as written.
#[derive(Debug, Clone)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    /// The NUL-terminated records of `-z` output, without the terminators. Paths come back
    /// as git stored them, never octal-escaped, whatever `core.quotepath` says.
    pub fn records(&self) -> impl Iterator<Item = &[u8]> {
        let body = self.stdout.strip_suffix(b"\0").unwrap_or(&self.stdout);
        // Empty output holds no records, not one empty one.
        let records = (!body.is_empty()).then(|| body.split(|&b| b == 0));
        records.into_iter().flatten()
    }

    /// stderr as text, for showing to the user. Invalid UTF-8 is replaced, nothing else.
    pub fn stderr_text(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.stderr)
    }

    /// This output if git exited 0, otherwise [`RunError::Failed`] carrying git's stderr.
    pub fn success(self) -> Result<Output, RunError> {
        if self.status.success() {
            Ok(self)
        } else {
            Err(RunError::Failed {
                status: self.status,
                stderr: self.stderr,
            })
        }
    }
}

impl Git {
    /// Runs git once and waits for it. A non-zero exit is not an error here: it comes back in
    /// [`Output::status`], and [`Output::success`] turns it into one.
    pub fn run(&self, invocation: &Invocation) -> Result<Output, RunError> {
        self.run_streaming(invocation, |_| {})
    }

    /// Like [`run`](Self::run), and also hands `on_stderr` each piece of stderr as git
    /// writes it, so that hook output and progress can be shown while git runs. Hooks write
    /// to git's stderr, their stdout included. The returned [`Output::stderr`] still holds
    /// all of it.
    ///
    /// It returns once git has exited, as a terminal does, though something git started goes on
    /// and holds its output open: a server that a hook leaves in the background, or the
    /// connection `ssh` keeps for the next fetch under `ControlPersist`.
    pub fn run_streaming(
        &self,
        invocation: &Invocation,
        mut on_stderr: impl FnMut(&[u8]),
    ) -> Result<Output, RunError> {
        #[cfg(windows)]
        check_windows_repo_path(&invocation.repo)?;
        if invocation.stop.is_some() && invocation.class == JobClass::LocalWrite {
            return Err(RunError::NotStoppable {
                class: invocation.class,
            });
        }

        let mut cmd = git_command(self.path());
        cmd.arg("-C")
            .arg(&invocation.repo)
            .args(["-c", "core.longpaths=true", "--no-pager"]);
        if invocation.class == JobClass::Read {
            cmd.arg("--no-optional-locks");
        }
        cmd.args(&invocation.args)
            .stdin(if invocation.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // A stoppable git leads its own process group, so that stopping it reaches the
        // processes it starts too.
        #[cfg(unix)]
        if invocation.stop.is_some() {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let spawn_error = |e: io::Error| RunError::Spawn {
            path: self.path().to_owned(),
            source: Arc::new(e),
        };
        let spawned = match (&invocation.stop, &invocation.gate) {
            (Some(stop), _) => match stop.spawn_unless_stopped(|| cmd.spawn()) {
                Some(spawned) => spawned,
                None => return Err(RunError::Stopped { stderr: Vec::new() }),
            },
            (None, Some(gate)) => match gate.spawn_unless_closed(|| cmd.spawn()) {
                Some(spawned) => spawned,
                None => return Err(RunError::GateClosed),
            },
            (None, None) => cmd.spawn(),
        };
        let mut child = spawned.map_err(spawn_error)?;
        let (send, pieces) = mpsc::sync_channel(16);
        let stdin = child.stdin.take().zip(invocation.stdin.clone());
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        // Threads of their own, so that a large patch can't deadlock against a full output pipe.
        // Not joined, because a pipe that something else holds open ends when that does.
        let errors = send.clone();
        let threads = [
            spawn("git-stdout", move || read(stdout, &send, Piece::Out)),
            spawn("git-stderr", move || read(stderr, &errors, Piece::Err)),
            match stdin {
                Some((mut pipe, bytes)) => spawn("git-stdin", move || {
                    // git may exit before reading everything, for example on a bad option.
                    // Its exit status and stderr say why; a broken pipe adds nothing.
                    let _ = pipe.write_all(&bytes);
                }),
                None => Ok(()),
            },
        ];
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut failed = threads.into_iter().find_map(Result::err);
        let mut exited: Option<(ExitStatus, Instant)> = None;
        loop {
            match pieces.recv_timeout(SILENCE) {
                Ok(Piece::Out(bytes)) => stdout.extend_from_slice(&bytes),
                Ok(Piece::Err(bytes)) => {
                    on_stderr(&bytes);
                    stderr.extend_from_slice(&bytes);
                }
                Ok(Piece::Failed(e)) => failed = failed.or(Some(e)),
                // Both pipes have ended.
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => match exited {
                    // Whatever git wrote was in the pipes when it exited, and has been read.
                    Some(_) => break,
                    None => {
                        let status = ended(&mut child, invocation.stop.as_ref());
                        exited = status.map(|status| (status, Instant::now()));
                    }
                },
            }
            if exited.is_some_and(|(_, at)| at.elapsed() > LAST_WORDS) {
                break;
            }
        }
        drop(pieces);
        if let Some(stop) = &invocation.stop {
            stop.finished();
        }
        // Always wait, even when reading failed: git is never left running unwatched.
        let status = match exited {
            Some((status, _)) => status,
            None => child.wait().map_err(spawn_error)?,
        };
        if let Some(e) = failed {
            return Err(spawn_error(e));
        }
        // A git that ended on its own before the stop reached it reports its own outcome.
        if !status.success() && invocation.stop.as_ref().is_some_and(Stop::reached_git) {
            return Err(RunError::Stopped { stderr });
        }
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }
}

/// git's exit status, if it has exited. One that was asked to stop is waited for to the end of its
/// pipes instead: until then the [`Stop`] can still reach what git started.
fn ended(child: &mut Child, stop: Option<&Stop>) -> Option<ExitStatus> {
    match stop {
        Some(stop) => stop.reap_unless_stopped(child),
        // An error here comes back from the wait at the end.
        None => child.try_wait().ok().flatten(),
    }
}

/// What a pipe of git's gave.
enum Piece {
    Out(Vec<u8>),
    Err(Vec<u8>),
    Failed(io::Error),
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let named = std::thread::Builder::new().name(name.to_owned());
    named.spawn(run).map(drop)
}

/// Sends what comes out of `pipe`, to its end. When nobody listens any more it reads on: whoever
/// holds the pipe would block on a full one, or die of a closed one.
fn read(mut pipe: impl Read, pieces: &SyncSender<Piece>, piece: fn(Vec<u8>) -> Piece) {
    let mut chunk = vec![0u8; 32 * 1024];
    loop {
        let sent = match pipe.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => pieces.send(piece(chunk[..n].to_vec())),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => pieces.send(Piece::Failed(e)),
        };
        if sent.is_err() {
            break;
        }
    }
    let _ = io::copy(&mut pipe, &mut io::sink());
}

#[cfg(windows)]
fn check_windows_repo_path(repo: &std::path::Path) -> Result<(), RunError> {
    use std::os::windows::ffi::OsStrExt;
    let absolute = std::path::absolute(repo).unwrap_or_else(|_| repo.to_owned());
    let chars = absolute.as_os_str().encode_wide().count();
    if chars > MAX_WINDOWS_REPO_PATH {
        return Err(RunError::RepoPathTooLong {
            path: absolute,
            chars,
        });
    }
    Ok(())
}
