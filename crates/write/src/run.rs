//! One git invocation in, git's exit status and output back.

use std::borrow::Cow;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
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
    /// Only looks at the repository. Passes `--no-optional-locks` and
    /// `diff.autoRefreshIndex=false`, so it never takes a lock.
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
    sequence_editor: Option<&'static str>,
    asks_nobody: bool,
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
            sequence_editor: None,
            asks_nobody: false,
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

    /// Has `editor` write the todo list of this `git rebase -i`, which git otherwise carries out
    /// as it made it. `editor` is a command for git's own sh, which gets the list's path as its
    /// argument. Like every editor here it must never wait for anyone, so it is part of the
    /// program and not the user's.
    pub fn sequence_editor(mut self, editor: &'static str) -> Self {
        self.sequence_editor = Some(editor);
        self
    }

    /// Has neither git nor Git Credential Manager ask for a username or password, not even through
    /// an askpass or a setting of the user's own, which every other run keeps (ADR 0008). For a
    /// question to the credential helpers that the user doesn't know is being asked.
    pub fn asks_nobody(mut self) -> Self {
        self.asks_nobody = true;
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
        let child = self.start(invocation, invocation.stop.as_ref())?;
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let status = self.listen(
            child,
            invocation,
            invocation.stop.as_ref(),
            |piece| match piece {
                Piece::Out(bytes) => stdout.extend_from_slice(&bytes),
                Piece::Err(bytes) => {
                    on_stderr(&bytes);
                    stderr.extend_from_slice(&bytes);
                }
            },
        )?;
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

    /// Runs git and hands `on_stdout` each piece of stdout as git writes it, for output too
    /// long to wait for. Breaking ends git at once, as a success: the caller has what it
    /// wanted. Otherwise a non-zero exit is [`RunError::Failed`].
    ///
    /// Since the caller can end git, a [`JobClass::LocalWrite`] invocation is refused with
    /// [`RunError::NotStoppable`].
    pub fn run_reading(
        &self,
        invocation: &Invocation,
        mut on_stdout: impl FnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<(), RunError> {
        if invocation.class == JobClass::LocalWrite {
            return Err(RunError::NotStoppable {
                class: invocation.class,
            });
        }
        let stop = invocation.stop.clone().unwrap_or_default();
        let child = self.start(invocation, Some(&stop))?;
        let pid = child.id();
        let (mut enough, mut stderr) = (false, Vec::new());
        let status = self.listen(child, invocation, Some(&stop), |piece| match piece {
            Piece::Err(bytes) => stderr.extend_from_slice(&bytes),
            // What git writes after a break is read and dropped, until it has gone.
            Piece::Out(bytes) => {
                if !enough && on_stdout(&bytes).is_break() {
                    enough = true;
                    stop.end(pid);
                }
            }
        })?;
        if enough || status.success() {
            Ok(())
        } else if stop.reached_git() {
            Err(RunError::Stopped { stderr })
        } else {
            Err(RunError::Failed { status, stderr })
        }
    }

    /// Hands `each` what git writes as it comes, until git has ended, and returns how it did.
    fn listen(
        &self,
        mut child: Child,
        invocation: &Invocation,
        stop: Option<&Stop>,
        mut each: impl FnMut(Piece),
    ) -> Result<ExitStatus, RunError> {
        let pid = child.id();
        let (send, pieces) = mpsc::sync_channel(16);
        let stdin = child.stdin.take().zip(invocation.stdin.clone());
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        // Threads of their own, so that a large patch can't deadlock against a full output pipe.
        // Not joined, because a pipe that something else holds open ends when that does.
        let errors = send.clone();
        let threads = [
            thread("git-stdout", move || read(stdout, &send, Piece::Out)),
            thread("git-stderr", move || read(stderr, &errors, Piece::Err)),
            match stdin {
                Some((mut pipe, bytes)) => thread("git-stdin", move || {
                    // git may exit before reading everything, for example on a bad option.
                    // Its exit status and stderr say why; a broken pipe adds nothing.
                    let _ = pipe.write_all(&bytes);
                }),
                None => Ok(()),
            },
        ];
        let mut failed = threads.into_iter().find_map(Result::err);
        let mut exited: Option<(ExitStatus, Instant)> = None;
        loop {
            match pieces.recv_timeout(SILENCE) {
                Ok(Ok(piece)) => each(piece),
                Ok(Err(e)) => failed = failed.or(Some(e)),
                // Both pipes have ended.
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => match exited {
                    // Whatever git wrote was in the pipes when it exited, and has been read.
                    Some(_) => break,
                    None => {
                        let status = ended(&mut child, stop);
                        exited = status.map(|status| (status, Instant::now()));
                    }
                },
            }
            if exited.is_some_and(|(_, at)| at.elapsed() > LAST_WORDS) {
                break;
            }
        }
        drop(pieces);
        if let Some(stop) = stop {
            stop.finished(pid);
        }
        // Always wait, even when reading failed: git is never left running unwatched.
        let status = match exited {
            Some((status, _)) => status,
            None => child.wait().map_err(|e| self.spawn_error(e))?,
        };
        match failed {
            Some(e) => Err(self.spawn_error(e)),
            None => Ok(status),
        }
    }

    /// Starts git for `invocation` with every pipe open, where `stop` can reach it.
    fn start(&self, invocation: &Invocation, stop: Option<&Stop>) -> Result<Child, RunError> {
        #[cfg(windows)]
        check_windows_repo_path(&invocation.repo)?;
        if stop.is_some() && invocation.class == JobClass::LocalWrite {
            return Err(RunError::NotStoppable {
                class: invocation.class,
            });
        }

        let mut cmd = git_command(self.path());
        cmd.arg("-C")
            .arg(&invocation.repo)
            .args(["-c", "core.longpaths=true", "--no-pager"]);
        if invocation.class == JobClass::Read {
            // In a partial clone a read fetches what isn't there, and Git Credential Manager would
            // open a window for that, out of nowhere.
            cmd.args(["--no-optional-locks", "-c", "credential.interactive=false"]);
            // `git diff` refreshes the index through `index.lock` whatever `--no-optional-locks`
            // says, and a write that starts meanwhile fails on the lock.
            cmd.args(["-c", "diff.autoRefreshIndex=false"]);
        }
        if let Some(editor) = invocation.sequence_editor {
            cmd.env("GIT_SEQUENCE_EDITOR", editor);
        }
        if invocation.asks_nobody {
            // An empty askpass is none, and keeps git from trying the next one. The manager takes
            // its variable before `credential.interactive`, so a user's `always` would win.
            cmd.env("GIT_ASKPASS", "").env("GCM_INTERACTIVE", "false");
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
        if stop.is_some() {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let spawned = match (stop, &invocation.gate) {
            (Some(stop), _) => match stop.spawn_unless_stopped(|| spawn(&mut cmd)) {
                Some(spawned) => spawned,
                None => return Err(RunError::Stopped { stderr: Vec::new() }),
            },
            (None, Some(gate)) => match gate.spawn_unless_closed(|| spawn(&mut cmd)) {
                Some(spawned) => spawned,
                None => return Err(RunError::GateClosed),
            },
            (None, None) => spawn(&mut cmd),
        };
        spawned.map_err(|e| self.spawn_error(e))
    }

    fn spawn_error(&self, e: io::Error) -> RunError {
        RunError::Spawn {
            path: self.path().to_owned(),
            source: Arc::new(e),
        }
    }
}

/// Starts `cmd`, one at a time on macOS. Its pipes are open to every process started in the
/// moment before they are marked close-on-exec, because macOS has no `pipe2`. A git that lives
/// long, as one waiting on a hook or a remote does, would then hold open the output of
/// another that has ended, and whoever reads that would wait for both (#116). Linux makes
/// pipes and marks them in one step, and Rust's own lock does this on Windows.
fn spawn(cmd: &mut Command) -> io::Result<Child> {
    #[cfg(target_os = "macos")]
    let _one_at_a_time = {
        static SPAWNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        SPAWNING.lock().unwrap_or_else(|e| e.into_inner())
    };
    cmd.spawn()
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
}

fn thread(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let named = std::thread::Builder::new().name(name.to_owned());
    named.spawn(run).map(drop)
}

/// Sends what comes out of `pipe`, to its end. When nobody listens any more it reads on: whoever
/// holds the pipe would block on a full one, or die of a closed one.
fn read(mut pipe: impl Read, pieces: &SyncSender<io::Result<Piece>>, piece: fn(Vec<u8>) -> Piece) {
    let mut chunk = vec![0u8; 32 * 1024];
    loop {
        let sent = match pipe.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => pieces.send(Ok(piece(chunk[..n].to_vec()))),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => pieces.send(Err(e)),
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
