//! Committing.

use super::Write;
use crate::CommitRequest;

/// `git commit`, with the message on stdin. It ends a merge too, as in a terminal.
///
/// `--cleanup=whitespace` is what git does with a message no editor showed. Said here because a
/// `commit.cleanup` of `strip` would take the lines that start with `#`, such as `#123`. The
/// message is UTF-8, whatever encoding `i18n.commitEncoding` says the user's terminal writes.
pub(super) fn commit(write: &mut Write, request: &CommitRequest) -> Result<(), String> {
    let mut args = vec![
        "-c",
        "i18n.commitEncoding=UTF-8",
        "commit",
        "--quiet",
        "--file=-",
        "--cleanup=whitespace",
    ];
    if request.amend {
        args.push("--amend");
    }
    if request.no_verify {
        args.push("--no-verify");
    }
    if request.sign_off {
        args.push("--signoff");
    }
    write
        .git_with_stdin(args, request.message.as_bytes())
        .map(drop)
}

/// `git config user.name` and `user.email`. git takes `<` and `>` and what is around a name out of
/// it, and refuses to commit with what is left if that is nothing, so an empty one is refused here.
pub(super) fn set_identity(
    write: &mut Write,
    name: &str,
    email: &str,
    global: bool,
) -> Result<(), String> {
    let (name, email) = (name.trim(), email.trim());
    let means_nothing = |text: &str| {
        // As `strbuf_addstr_without_crud` in git's ident.c.
        let crud = |c: char| c <= ' ' || ".,:;<>\"\\'".contains(c);
        text.trim_matches(crud).is_empty() || text.contains(['\n', '\r'])
    };
    if means_nothing(name) || means_nothing(email) {
        return Err("git needs a name and an email address to commit as.".to_owned());
    }
    let scope = if global { "--global" } else { "--local" };
    for (key, value) in [("user.name", name), ("user.email", email)] {
        // A key that is set twice is refused without `--replace-all`.
        write.git(["config", scope, "--replace-all", key, value])?;
    }
    Ok(())
}
