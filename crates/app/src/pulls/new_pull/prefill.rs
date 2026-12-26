//! What a pull request says before the user has said anything: words that are there already, in the
//! branch's name, its commits and the repository's template. Nothing here is made up.

use cairn_forge::Site;
use cairn_repo::Outgoing;

/// How many subjects a description lists. The rest are beside it anyway.
const LISTED: usize = 30;

/// A title and a description to start from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Offered {
    pub title: String,
    pub body: String,
}

/// One commit has said it all. Several have the branch's name in common, and their subjects.
pub fn offered(branch: &str, outgoing: &Outgoing, template: Option<&str>) -> Offered {
    let template = template.map(|text| text.trim_end().replace("\r\n", "\n"));
    match &outgoing.commits[..] {
        [] => Offered {
            title: String::new(),
            body: template.unwrap_or_default(),
        },
        [only] => {
            let own = Some(only.body.clone()).filter(|body| !body.is_empty());
            let parts: Vec<String> = own.into_iter().chain(template).collect();
            Offered {
                title: only.summary.subject.clone(),
                body: parts.join("\n\n"),
            }
        }
        several => Offered {
            title: words_of(branch),
            body: template.unwrap_or_else(|| {
                let subjects = several.iter().take(LISTED);
                let lines: Vec<String> = subjects
                    .map(|commit| format!("- {}", commit.summary.subject))
                    .collect();
                lines.join("\n")
            }),
        },
    }
}

/// A branch's name as words: `feature/ABC-12-fix-the-thing` is "ABC-12 Fix the thing". What comes
/// before the last slash says who or what kind, and a number in front which issue: neither is what
/// was done.
fn words_of(branch: &str) -> String {
    let last = branch.rsplit('/').next().unwrap_or(branch);
    let has_words = |name: &str| name.chars().any(char::is_alphabetic);
    let name = if has_words(last) { last } else { branch };
    let mut parts: Vec<&str> = (name.split(['-', '_', '/', ' ']))
        .filter(|part| !part.is_empty())
        .collect();
    let is_number = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    // `ABC-12` is one word to everybody who has a tracker.
    let ticket = match parts[..] {
        [key, number, _, ..]
            if is_number(number)
                && key.len() > 1
                && key.bytes().all(|b| b.is_ascii_uppercase()) =>
        {
            parts.drain(..2);
            Some(format!("{key}-{number}"))
        }
        [number, _, ..] if is_number(number) => {
            parts.remove(0);
            None
        }
        _ => None,
    };
    let mut words = parts.join(" ");
    if let Some(first) = words.chars().next() {
        words.replace_range(..first.len_utf8(), &first.to_uppercase().to_string());
    }
    match ticket {
        Some(ticket) => format!("{ticket} {words}"),
        None => words,
    }
}

/// Where each forge looks for the template of a pull request into `target`, the first place first.
pub fn templates(site: Site, target: &str) -> Vec<String> {
    let in_each = |folders: &[&str]| -> Vec<String> {
        let names = ["pull_request_template.md", "pull_request_template.txt"];
        (folders.iter())
            .flat_map(|folder| names.map(|name| format!("{folder}{name}")))
            .collect()
    };
    match site {
        Site::GitHub => in_each(&[".github/", "", "docs/"]),
        Site::Forgejo => in_each(&["", ".forgejo/", ".gitea/", ".github/", "docs/"]),
        Site::AzureDevOps => {
            let folders = [".azuredevops/", ".vsts/", "docs/", ""];
            // A target can have one of its own, by its name or the first part of that.
            let first = target.split('/').next().unwrap_or(target);
            let own = folders.iter().flat_map(|folder| {
                ["md", "txt"]
                    .map(|kind| format!("{folder}pull_request_template/branches/{first}.{kind}"))
            });
            own.chain(in_each(&folders)).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use cairn_repo::{CommitSummary, Oid, OutgoingCommit, Signature};

    use super::*;

    fn commits(messages: &[(&str, &str)]) -> Outgoing {
        let who = Signature {
            name: String::new(),
            email: String::new(),
            time: 0,
            offset: 0,
        };
        let commit = |(subject, body): &(&str, &str)| OutgoingCommit {
            summary: CommitSummary {
                id: Oid::from_hex("ab"),
                parents: Vec::new(),
                author: who.clone(),
                committer: who.clone(),
                subject: (*subject).to_owned(),
            },
            body: (*body).to_owned(),
        };
        Outgoing {
            commits: messages.iter().map(commit).collect(),
            more: false,
        }
    }

    #[test]
    fn a_branchs_name_reads_as_words() {
        for (branch, words) in [
            ("feature/ABC-12-fix-the-thing", "ABC-12 Fix the thing"),
            ("progress-bar", "Progress bar"),
            ("sam/try_again", "Try again"),
            ("418-resume-uploads", "Resume uploads"),
            ("fix/élan-vital", "Élan vital"),
            // Nothing in the last part to read.
            ("release/1.2", "Release 1.2"),
            ("ABC-12", "ABC 12"),
        ] {
            assert_eq!(words_of(branch), words, "{branch}");
        }
    }

    #[test]
    fn one_commit_says_it_itself_and_several_are_listed() {
        let one = commits(&[("Draw it", "Only in a terminal.")]);
        let several = commits(&[("Count", "Why it counts."), ("Draw it", "")]);
        let said = |outgoing, template| {
            let Offered { title, body } = offered("feature/progress-bar", outgoing, template);
            (title, body)
        };
        let pair = |title: &str, body: &str| (title.to_owned(), body.to_owned());
        assert_eq!(said(&one, None), pair("Draw it", "Only in a terminal."));
        assert_eq!(
            said(&one, Some("## Why\r\n\r\n## How\r\n")),
            pair("Draw it", "Only in a terminal.\n\n## Why\n\n## How")
        );
        assert_eq!(
            said(&several, None),
            pair("Progress bar", "- Count\n- Draw it")
        );
        assert_eq!(
            said(&several, Some("## Why\n")),
            pair("Progress bar", "## Why")
        );
    }

    #[test]
    fn a_target_on_azure_devops_can_have_a_template_of_its_own() {
        let places = templates(Site::AzureDevOps, "release/2.0");
        let at = |path: &str| places.iter().position(|place| place == path).expect(path);
        let own = at("docs/pull_request_template/branches/release.md");
        assert!(own < at(".azuredevops/pull_request_template.md"));
    }
}
