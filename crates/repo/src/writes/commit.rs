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
