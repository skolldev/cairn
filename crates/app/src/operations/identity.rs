//! Who the user is, to git.

use cairn_repo::LocalWrite;
use gpui::{App, Window};

use super::dialogs::{Answers, Form, Verdict};
use super::{Operations, command};

impl Operations {
    /// Asks for the name and the address that go on the user's commits.
    pub fn set_identity(&self, window: &mut Window, cx: &mut App) {
        let state = self.repo.read(cx).state();
        let known = |value: Option<&String>| value.cloned().unwrap_or_default();
        let name = known(state.and_then(|state| state.user_name.as_ref()));
        let email = known(state.and_then(|state| state.user_email.as_ref()));
        let make = |answers: &Answers| LocalWrite::SetIdentity {
            name: answers.text("name").to_owned(),
            email: answers.text("email").to_owned(),
            everywhere: answers.on("everywhere"),
        };
        let this = self.clone();
        Form::new("Your name and email")
            .about("They go on every commit you make, for everyone who has the repository.")
            .text("name", "Name", name, "Ada Lovelace")
            .text("email", "Email", email, "ada@example.com")
            .toggle(
                "everywhere",
                "Use them in every repository on this computer",
                true,
            )
            .check(move |answers, _| {
                let missing = answers.text("name").is_empty() || answers.text("email").is_empty();
                // git takes these out without a word.
                let brackets = |key| {
                    let odd = answers.text(key).contains(['<', '>']);
                    odd.then_some("It can't have < or > in it")
                };
                Verdict::ready("Save")
                    .missing(missing)
                    .problem("name", brackets("name"))
                    .problem("email", brackets("email"))
                    .command(command::write(&make(answers)).filter(|_| !missing))
            })
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.write(make(answers));
            });
    }
}
