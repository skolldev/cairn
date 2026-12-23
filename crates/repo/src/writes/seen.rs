//! Whether what the user saw when they decided is still so.

use super::Write;
use crate::{Head, Seen};

impl Seen {
    pub(crate) fn check(&self, write: &Write) -> Result<(), String> {
        let ask = |args: &[&str]| -> Result<String, String> {
            let out = write.ask(args.iter().copied())?;
            Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
        };
        // Nothing for a detached HEAD, and an id only where there is a commit.
        let branch = || ask(&["symbolic-ref", "--quiet", "HEAD"]);
        let at = |name: &str| ask(&["rev-parse", "--quiet", "--verify", name]);
        let (still, what) = match self {
            Seen::Head(Head::Branch { name, target }) => {
                let target = target.as_ref().map_or("", |id| id.as_str());
                (branch()? == name.as_str() && at("HEAD")? == target, "HEAD")
            }
            Seen::Head(Head::Detached { target }) => (
                branch()?.is_empty() && at("HEAD")? == target.as_str(),
                "HEAD",
            ),
            Seen::OnBranch(name) => (
                branch()? == name.as_ref().map_or("", |name| name.as_str()),
                "HEAD",
            ),
            Seen::Ref(name, target) => (at(name.as_str())? == target.as_str(), name.short()),
        };
        match still {
            true => Ok(()),
            false => Err(format!(
                "{what} has moved since you decided this, so nothing was done. Look again."
            )),
        }
    }
}
