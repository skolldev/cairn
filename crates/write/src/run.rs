//! One git invocation in, git's exit status and output back.

use std::borrow::Cow;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::Arc;

#[cfg(windows)]
use crate::MAX_WINDOWS_REPO_PATH;
use crate::{Git, RunError, StartGate, Stop, git_command};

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
    stdin: Option<Vec<u8>>,
    stop: Option<Stop>,
    gate: Option<StartGate>,
    sequence_editor: Option<&'static str>,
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
        self.stdin = Some(bytes.into());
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
    pub fn run_streaming(
        &self,
        invocation: &Invocation,
        mut on_stderr: impl FnMut(&[u8]),
    ) -> Result<Output, RunError> {
        let mut child = self.start(invocation, invocation.stop.as_ref())?;
        let pid = child.id();
        let pipe = child.stdin.take();
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        // Feed stdin and drain stdout from their own threads while this one reads stderr, so
        // a large patch can't deadlock against a full output pipe.
        let read = std::thread::scope(|scope| {
            feed(scope, pipe, invocation);
            let stdout = scope.spawn(move || {
                let mut bytes = Vec::new();
                stdout.read_to_end(&mut bytes).map(|_| bytes)
            });
            let mut err = Vec::new();
            let stderr_read = read_chunks(&mut stderr, |chunk| {
                on_stderr(chunk);
                err.extend_from_slice(chunk);
            });
            let out = stdout.join().expect("the stdout reader doesn't panic");
            stderr_read.and(out).map(|out| (out, err))
        });
        if let Some(stop) = &invocation.stop {
            stop.finished(pid);
        }
        // Always wait, even when reading failed: git is never left running unwatched.
        let status = child.wait().map_err(|e| self.spawn_error(e))?;
        let (stdout, stderr) = read.map_err(|e| self.spawn_error(e))?;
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
        let mut child = self.start(invocation, Some(&stop))?;
        let pid = child.id();
        let pipe = child.stdin.take();
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let mut enough = false;
        let read = std::thread::scope(|scope| {
            feed(scope, pipe, invocation);
            let stderr = scope.spawn(move || {
                let mut bytes = Vec::new();
                stderr.read_to_end(&mut bytes).map(|_| bytes)
            });
            // What git writes after a break is read and dropped, until it has gone.
            let stdout_read = read_chunks(&mut stdout, |chunk| {
                if !enough && on_stdout(chunk).is_break() {
                    enough = true;
                    stop.end(pid);
                }
            });
            let err = stderr.join().expect("the stderr reader doesn't panic");
            stdout_read.and(err)
        });
        stop.finished(pid);
        let status = child.wait().map_err(|e| self.spawn_error(e))?;
        let stderr = read.map_err(|e| self.spawn_error(e))?;
        if enough || status.success() {
            Ok(())
        } else if stop.reached_git() {
            Err(RunError::Stopped { stderr })
        } else {
            Err(RunError::Failed { status, stderr })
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
            cmd.arg("--no-optional-locks");
        }
        if let Some(editor) = invocation.sequence_editor {
            cmd.env("GIT_SEQUENCE_EDITOR", editor);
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

/// Writes the invocation's stdin from a thread of its own.
fn feed<'scope, 'env: 'scope>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    pipe: Option<ChildStdin>,
    invocation: &'env Invocation,
) {
    if let (Some(mut pipe), Some(bytes)) = (pipe, invocation.stdin.as_deref()) {
        scope.spawn(move || {
            // git may exit before reading everything, for example on a bad option.
            // Its exit status and stderr say why; a broken pipe adds nothing.
            let _ = pipe.write_all(bytes);
        });
    }
}

/// Hands `each` what `pipe` gives, as it comes, until it closes.
fn read_chunks(pipe: &mut impl Read, mut each: impl FnMut(&[u8])) -> io::Result<()> {
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(n) => each(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                // Keep the pipe drained, or git could block writing to it while the reader of
                // its other output waits for git to exit.
                let _ = io::copy(pipe, &mut io::sink());
                return Err(e);
            }
        }
    }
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
