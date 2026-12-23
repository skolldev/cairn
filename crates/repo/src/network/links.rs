//! Links in what a remote printed, such as `Create a pull request for 'x' on GitHub by visiting:`.

/// More than any forge prints, so a remote can't fill the window with buttons.
const MOST_LINKS: usize = 10;
const LONGEST_LINK: usize = 2048;

/// The http and https URLs on the `remote:` lines of `output`, each once, in order.
///
/// The remote chose every character of them, so a URL is left out if it isn't what it looks like:
/// one with a username, as in `https://github.com@evil.example`, or with anything but printable
/// ASCII.
pub(crate) fn remote_links(output: &str) -> Vec<String> {
    let mut links: Vec<String> = Vec::new();
    // Progress ends in a carriage return, and the remote's own can come between its lines.
    let said = output
        .split(['\n', '\r'])
        .filter_map(|line| line.strip_prefix("remote: "));
    for word in said.flat_map(str::split_whitespace) {
        if let Some(link) = link(word)
            && links.len() < MOST_LINKS
            && !links.iter().any(|known| known == link)
        {
            links.push(link.to_owned());
        }
    }
    links
}

fn link(word: &str) -> Option<&str> {
    // Such as `(https://...)`, `<https://...>.` or `link=https://...,`.
    let start = [word.find("https://"), word.find("http://")]
        .into_iter()
        .flatten()
        .min()?;
    let url = &word[start..];
    let url = url
        .find(['<', '>', '"', '\'', '`'])
        .map_or(url, |end| &url[..end])
        .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}']);
    let (_, rest) = url.split_once("://")?;
    let host = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let shown_as_is = url.bytes().all(|b| b.is_ascii_graphic());
    // A browser reads a backslash as a slash, which would end the host early.
    let plain_host = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-._:[]".contains(&b))
        && host.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '[');
    (shown_as_is && plain_host && url.len() <= LONGEST_LINK).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::remote_links;

    #[test]
    fn links_are_the_remotes_own_and_nothing_else() {
        for (output, links) in [
            (
                "remote: \nremote: Create a pull request for 'x' on GitHub by visiting:        \n\
                 remote:      https://github.com/o/r/pull/new/x        \nremote: \n\
                 To https://github.com/o/r.git\n",
                vec!["https://github.com/o/r/pull/new/x"],
            ),
            // Progress shares the line's end, and a link can come twice.
            (
                "remote: Resolving deltas: 100% (1/1)\rremote: See https://a.example/x?y=1&z=(2).\n\
                 remote: <http://localhost:3000/a>, (https://a.example/x?y=1&z=(2)\n",
                vec!["https://a.example/x?y=1&z=(2", "http://localhost:3000/a"],
            ),
            // Nothing here is a link that shows where it goes.
            (
                "remote: https://github.com@evil.example/ https://evil.example\\@github.com/ https:// \
                 https://g\u{456}thub.com/ https://x.example/\u{1b}[31m javascript:alert(1) file:///c:/x\n",
                vec![],
            ),
        ] {
            assert_eq!(remote_links(output), links, "{output:?}");
        }
        let many: String = (0..50)
            .map(|i| format!("remote: https://a.example/{i}\n"))
            .collect();
        assert_eq!(remote_links(&many).len(), 10);
    }
}
