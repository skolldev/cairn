//! Remotes.

use cairn_repo::{LocalWrite, RefEntry};
use gpui::{App, Window};

use super::dialogs::{Answers, Form, Verdict};
use super::{Operations, command, count, names};

impl Operations {
    /// Asks for a name and a URL, and adds a remote. Nothing is fetched from it yet.
    pub fn add_remote(&self, window: &mut Window, cx: &mut App) {
        let first = self.repo.read(cx).remotes().is_empty();
        let make = |answers: &Answers| LocalWrite::AddRemote {
            name: answers.text("name").to_owned(),
            url: answers.text("url").to_owned(),
        };
        let this = self.clone();
        let check = {
            let this = this.clone();
            move |answers: &Answers, cx: &App| {
                let (name, url) = (answers.text("name"), answers.text("url"));
                Verdict::ready("Add remote")
                    .missing(name.is_empty() || url.is_empty())
                    .problem("url", url_problem(url))
                    .problem("name", this.new_remote_problem(name, None, cx))
                    .command(
                        command::write(&make(answers))
                            .filter(|_| !name.is_empty() && !url.is_empty()),
                    )
            }
        };
        Form::new("Add remote")
            .text(
                "name",
                "Name",
                if first { "origin" } else { "" },
                "upstream",
            )
            .text("url", "URL", "", "https://github.com/owner/repository.git")
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.write(make(answers));
            });
    }

    fn new_remote_problem(&self, name: &str, but: Option<&str>, cx: &App) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        let remotes = self.repo.read(cx).remotes();
        let others = remotes
            .iter()
            .map(String::as_str)
            .filter(|taken| Some(*taken) != but);
        names::remote_problem(name).or_else(|| names::clash(name, others))
    }

    pub fn rename_remote(&self, name: &str, window: &mut Window, cx: &mut App) {
        let from = name.to_owned();
        let make = {
            let from = from.clone();
            move |answers: &Answers| LocalWrite::RenameRemote {
                from: from.clone(),
                to: answers.text("name").to_owned(),
            }
        };
        let this = self.clone();
        let check = {
            let (this, make) = (this.clone(), make.clone());
            move |answers: &Answers, cx: &App| {
                let to = answers.text("name");
                Verdict::ready("Rename remote")
                    .missing(to.is_empty() || to == from)
                    .problem("name", this.new_remote_problem(to, Some(&from), cx))
                    .note("Its remote-tracking branches are renamed with it.")
                    .command(command::write(&make(answers)))
            }
        };
        Form::new(format!("Rename {name}"))
            .text("name", "New name", name, "")
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.write(make(answers));
            });
    }

    pub fn edit_remote_url(&self, name: &str, window: &mut Window, cx: &mut App) {
        let remote = self.repo.read(cx).remote(name);
        let now = remote.map_or_else(String::new, |remote| remote.url.clone());
        let signs_in = remote.is_some_and(|remote| remote.hides_sign_in);
        let make = {
            let name = name.to_owned();
            move |answers: &Answers| LocalWrite::SetRemoteUrl {
                name: name.clone(),
                url: answers.text("url").to_owned(),
            }
        };
        let check = {
            let (make, now) = (make.clone(), now.clone());
            move |answers: &Answers, _: &App| {
                let url = answers.text("url");
                let mut verdict = Verdict::ready("Change URL")
                    .missing(url.is_empty() || url == now)
                    .problem("url", url_problem(url))
                    .command(command::write(&make(answers)));
                if signs_in {
                    verdict = verdict.warn(
                        "What signs in to it, a user name, a password or a token, isn't shown \
                         here. A new URL replaces that too.",
                    );
                }
                verdict
            }
        };
        let this = self.clone();
        Form::new(format!("Change the URL of {name}"))
            .text("url", "URL", now, "https://github.com/owner/repository.git")
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.write(make(answers));
            });
    }

    pub fn remove_remote(&self, name: &str, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let on_it = |entry: &&RefEntry| {
            entry.symref.is_none()
                && repo
                    .on_remote(&entry.name)
                    .is_some_and(|(remote, _)| remote == name)
        };
        let tracking = |entry: &&RefEntry| {
            let upstream = entry.upstream.as_ref();
            upstream.is_some_and(|up| repo.on_remote(&up.name).is_some_and(|(r, _)| r == name))
        };
        let (branches, local) = repo.refs().map_or((0, 0), |refs| {
            (
                refs.remote.iter().filter(on_it).count(),
                refs.local.iter().filter(tracking).count(),
            )
        });
        let write = LocalWrite::RemoveRemote(name.to_owned());
        let title = format!("Remove {name}");
        let check = {
            let (write, name) = (write.clone(), name.to_owned());
            move |_: &Answers, _: &App| {
                let mut verdict = Verdict::ready("Remove remote")
                    .danger()
                    .command(command::write(&write));
                if branches > 0 {
                    verdict = verdict.lose(format!(
                        "Its {} go from here.",
                        count(branches, "remote-tracking branch")
                    ));
                }
                if local > 0 {
                    verdict = verdict.warn(format!(
                        "{} will have no upstream any more.",
                        count(local, "local branch")
                    ));
                }
                verdict.note(format!("Nothing on {name} itself is deleted."))
            }
        };
        let this = self.clone();
        Form::new(title)
            .check(check)
            .open(&self.repo, window, cx, move |_, _, _| {
                this.write(write.clone());
            });
    }
}

/// git takes almost anything for a URL, a path included, so only what can't be meant is
/// refused.
fn url_problem(url: &str) -> Option<&'static str> {
    if url.starts_with('-') {
        Some("A URL can't start with a dash")
    } else if url.contains(char::is_control) {
        Some("A URL can't have a line break in it")
    } else {
        None
    }
}
