//! Tags.

use super::Write;
use crate::Oid;

pub(super) fn create(
    write: &mut Write,
    name: &str,
    at: Option<&Oid>,
    message: Option<&str>,
) -> Result<(), String> {
    let at = at.map_or("HEAD", Oid::as_str);
    match message {
        // git's own default takes lines that start with `#` out of a tag's message, even with no
        // editor to have shown them.
        Some(message) => write.git_with_stdin(
            [
                "tag",
                "-a",
                "--cleanup=whitespace",
                "-F",
                "-",
                "--",
                name,
                at,
            ],
            message,
        ),
        // `tag.gpgSign` would make it an annotated tag, which needs a message.
        None => write.git(["tag", "--no-sign", "--", name, at]),
    }
    .map(drop)
}

pub(super) fn delete(write: &mut Write, name: &str) -> Result<(), String> {
    write.git(["tag", "-d", "--", name]).map(drop)
}
