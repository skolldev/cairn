//! What Cairn keeps of a review the user hasn't sent: which files they have seen, their comments,
//! and whatever they are in the middle of writing, in a small file of its own for each pull request.
//! No forge knows of it, so a closed tab, a crash or a restart must not take any of it. A pull
//! request that isn't there yet has one too, for its title and description.
//!
//! There is one [`Kept`] for a pull request in the whole app, whichever tab shows it. A [`Review`]
//! has a copy to draw from, and changes it only through [`change`].
//!
//! [`Review`]: super::review::Review

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::PathBuf;

use cairn_forge::{Anchor, Draft, LineSide, Lines, PullId};
use cairn_repo::{Oid, RepoPath};
use gpui::{App, Context, Global, Subscription, Task};

use crate::{app_data, drafts};

/// The first line of each file. A file without it isn't one of ours.
const HEADER: &str = "Cairn review 1";

/// How many pull requests something is kept of.
const MOST: usize = 300;

/// A review in the making.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    /// The files the user has marked as viewed, and the blob each was at. One that is at another
    /// now has changed since, and counts as not viewed.
    pub viewed: BTreeMap<RepoPath, Oid>,
    pub drafts: Drafts,
    /// What the user is about to say with their verdict.
    pub summary: String,
    /// The head when the user last really looked, for "since your last look".
    pub seen: Option<Oid>,
    /// What is in the other fields of the page and hasn't been sent, by the field.
    pub words: BTreeMap<String, Words>,
}

/// What the user has written in a field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Words {
    pub text: String,
    /// For a comment on lines, what those are.
    pub written: Written,
}

/// What goes along with a change on its way to the forge. Until it is taken it is kept, and it
/// comes back to its fields if it isn't.
#[derive(Clone, Debug, Default)]
pub struct Held {
    pub words: Vec<(String, Words)>,
    /// Every comment of a review, those that were put in its words too.
    pub drafts: Vec<Draft>,
    pub summary: Option<String>,
}

/// Before the field of words that are on their way.
const SENT: &str = "sent ";

impl Kept {
    pub fn words(&self, field: &str) -> &str {
        self.words.get(field).map_or("", |own| &own.text)
    }

    /// The field says this now, or nothing.
    pub fn write(&mut self, field: &str, text: &str) {
        let words = Words {
            text: text.to_owned(),
            ..Words::default()
        };
        self.put(field, words);
    }

    pub fn put(&mut self, field: &str, words: Words) {
        if words.text.trim().is_empty() {
            self.words.remove(field);
        } else {
            self.words.insert(field.to_owned(), words);
        }
    }

    /// Puts words back in front of what was written in their field since. A field that changes what is
    /// there already, such as a title, began with these, so what it says now is all of it.
    fn give_back(&mut self, field: &str, mut words: Words) {
        let adds = field == "comment" || field.starts_with("reply ") || field.starts_with("new ");
        if let Some(since) = self.words.get(field)
            && since.text.trim() != words.text.trim()
        {
            if !adds {
                return;
            }
            words.text = format!("{}\n\n{}", words.text.trim_end(), since.text);
        }
        self.put(field, words);
    }

    /// These left their fields, which can be written in anew.
    pub fn sending(&mut self, held: &Held) {
        for (field, words) in &held.words {
            self.words.remove(field);
            // The same field can have two on their way.
            let mut at = format!("{SENT}{field}");
            while self.words.contains_key(&at) {
                at.insert_str(0, SENT);
            }
            self.put(&at, words.clone());
        }
    }

    /// The forge has answered. What was written meanwhile stays.
    pub fn answered(&mut self, held: &Held, taken: bool) {
        for (field, words) in &held.words {
            let mut at = format!("{SENT}{field}");
            while self.words.get(&at).is_some_and(|own| own != words) {
                at.insert_str(0, SENT);
            }
            self.words.remove(&at);
            if !taken {
                self.give_back(field, words.clone());
            }
        }
        if taken {
            self.drafts.sent(&held.drafts);
            if held.summary.as_ref() == Some(&self.summary) {
                self.summary.clear();
            }
        }
    }

    /// Nothing is on its way any more: this is what an earlier Cairn left, and nobody knows what
    /// became of it.
    fn all_back(&mut self) {
        let sent = self.words.keys().filter(|field| field.starts_with(SENT));
        let mut sent: Vec<String> = sent.cloned().collect();
        // Of one field, the longest name left last.
        sent.sort_by_key(String::len);
        for at in sent.into_iter().rev() {
            if let Some(words) = self.words.remove(&at) {
                self.give_back(at.trim_start_matches(SENT), words);
            }
        }
    }
}

/// Whose file it is.
pub trait Named {
    fn named(&self) -> String;
}

impl Named for PullId {
    fn named(&self) -> String {
        escaped(format!("{} #{}", self.repository.web(), self.number).as_bytes())
    }
}

/// A pull request that isn't there yet: the clone, and the branch.
impl Named for (PathBuf, String) {
    fn named(&self) -> String {
        let mut named = self.0.as_os_str().as_encoded_bytes().to_vec();
        named.extend(b" ");
        named.extend(self.1.as_bytes());
        escaped(&named)
    }
}

/// The comments nobody has sent, and what each was written on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drafts {
    all: Vec<Draft>,
    /// In step with `all`.
    written: Vec<Written>,
}

/// What a comment was written on, to know its lines again after a push.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Written {
    /// The version its lines are counted in: the file's blob in the head, or for a line that was
    /// removed, the commit the change starts from.
    pub on: Option<Oid>,
    /// The lines themselves, once the diff has shown them.
    pub text: Option<String>,
}

impl Drafts {
    pub fn all(&self) -> &[Draft] {
        &self.all
    }

    pub fn written(&self, ix: usize) -> Option<&Written> {
        self.written.get(ix)
    }

    pub fn written_mut(&mut self, ix: usize) -> Option<(&mut Draft, &mut Written)> {
        self.all.get_mut(ix).zip(self.written.get_mut(ix))
    }

    pub fn push(&mut self, draft: Draft, written: Written) {
        self.insert(self.all.len(), draft, written);
    }

    pub fn insert(&mut self, ix: usize, draft: Draft, written: Written) {
        let ix = ix.min(self.all.len());
        self.all.insert(ix, draft);
        self.written.insert(ix, written);
    }

    pub fn remove(&mut self, ix: usize) -> Option<(Draft, Written)> {
        (ix < self.all.len()).then(|| (self.all.remove(ix), self.written.remove(ix)))
    }

    /// Lets go of those that were sent. What was written meanwhile stays.
    pub fn sent(&mut self, drafts: &[Draft]) {
        for draft in drafts {
            if let Some(ix) = self.all.iter().position(|own| own == draft) {
                self.remove(ix);
            }
        }
    }
}

#[derive(Default)]
struct Store {
    /// Without one, as in most tests, reviews live as long as the app.
    folder: Option<PathBuf>,
    /// By [`Named::named`].
    kept: HashMap<String, Entry>,
}

#[derive(Default)]
struct Entry {
    kept: Kept,
    /// Its file has been read, so writing it loses nothing.
    read: bool,
    on_disk: bool,
}

impl Global for Store {}

/// Keeps reviews in this folder.
pub fn keep_in(folder: PathBuf, cx: &mut App) {
    cx.default_global::<Store>().folder = Some(folder);
}

/// What is kept of this pull request, as far as it has been read.
pub fn of(id: &impl Named, cx: &App) -> Kept {
    let entry = (cx.try_global::<Store>()).and_then(|store| store.kept.get(&id.named()));
    entry.map(|entry| entry.kept.clone()).unwrap_or_default()
}

/// Whether what an earlier Cairn kept is known.
pub fn is_read(id: &impl Named, cx: &App) -> bool {
    cx.try_global::<Store>().is_none_or(|store| {
        store.folder.is_none() || store.kept.get(&id.named()).is_some_and(|entry| entry.read)
    })
}

/// Runs `changed` whenever something kept has changed, in whichever tab.
pub fn observe<T: 'static>(
    cx: &mut Context<T>,
    changed: impl FnMut(&mut T, &mut Context<T>) + 'static,
) -> Subscription {
    cx.observe_global::<Store>(changed)
}

/// Reads what an earlier Cairn kept, off the UI thread. [`was_read`] takes it.
pub fn read(id: &impl Named, cx: &mut App) -> Task<Option<Kept>> {
    let named = id.named();
    let file = cx.default_global::<Store>().file(&named);
    cx.background_executor()
        .spawn(async move { parse(&app_data::read(&file?)?, &named) })
}

/// Joins what was read with what the user has done in the meantime.
pub fn was_read(id: &impl Named, found: Option<Kept>, cx: &mut App) {
    let named = id.named();
    let store = cx.default_global::<Store>();
    let entry = store.kept.entry(named.clone()).or_default();
    if std::mem::replace(&mut entry.read, true) {
        return;
    }
    entry.on_disk = found.is_some();
    let own = std::mem::take(&mut entry.kept);
    let untouched = own == Kept::default();
    let mut found = found.unwrap_or_default();
    found.all_back();
    found.words.extend(own.words);
    found.viewed.extend(own.viewed);
    found.drafts.all.extend(own.drafts.all);
    found.drafts.written.extend(own.drafts.written);
    if !own.summary.trim().is_empty() {
        found.summary = own.summary;
    }
    found.seen = own.seen.or(found.seen);
    entry.kept = found;
    if !untouched {
        store.save(&named);
    }
}

/// Changes what is kept, here and soon in its file.
pub fn change(id: &impl Named, cx: &mut App, change: impl FnOnce(&mut Kept)) {
    let named = id.named();
    let store = cx.default_global::<Store>();
    let entry = store.kept.entry(named.clone()).or_default();
    let before = entry.kept.clone();
    change(&mut entry.kept);
    if entry.kept != before {
        store.save(&named);
    }
}

impl Store {
    fn file(&self, named: &str) -> Option<PathBuf> {
        let name = format!("{:016x}.txt", drafts::hashed(named.as_bytes()));
        Some(self.folder.as_ref()?.join(name))
    }

    fn save(&mut self, named: &str) {
        let file = self.file(named);
        let (Some(file), Some(entry)) = (file, self.kept.get_mut(named)) else {
            return;
        };
        if !entry.read {
            return;
        }
        if entry.kept == Kept::default() {
            app_data::remove(&file);
            entry.on_disk = false;
            return;
        }
        app_data::write(&file, print(&entry.kept, named));
        if !std::mem::replace(&mut entry.on_disk, true)
            && let Some(folder) = file.parent()
        {
            app_data::keep_newest(folder, MOST);
        }
    }
}

fn print(kept: &Kept, named: &str) -> String {
    let mut text = format!("{HEADER}\n{named}\n");
    // Writing to a `String` never fails.
    if let Some(seen) = &kept.seen {
        let _ = writeln!(text, "seen\t{seen}");
    }
    for (path, version) in &kept.viewed {
        let _ = writeln!(text, "viewed\t{version}\t{}", escaped(path.as_bytes()));
    }
    if !kept.summary.is_empty() {
        let _ = writeln!(text, "summary\t{}", escaped(kept.summary.as_bytes()));
    }
    for (draft, written) in kept.drafts.all.iter().zip(&kept.drafts.written) {
        let place = match &draft.anchor.lines {
            None => "file\t0\t0".to_owned(),
            Some(lines) => {
                let side = match lines.side {
                    LineSide::Old => "old",
                    LineSide::New => "new",
                };
                format!("{side}\t{}\t{}", lines.first, lines.last)
            }
        };
        let (on, lines) = printed(written);
        let _ = writeln!(
            text,
            "draft\t{place}\t{on}\t{}\t{lines}\t{}",
            escaped(draft.anchor.path.as_bytes()),
            escaped(draft.body.as_bytes()),
        );
    }
    for (field, words) in &kept.words {
        let (on, lines) = printed(&words.written);
        let (field, words) = (escaped(field.as_bytes()), escaped(words.text.as_bytes()));
        let _ = writeln!(text, "words\t{field}\t{on}\t{lines}\t{words}");
    }
    text
}

fn printed(written: &Written) -> (&str, String) {
    let on = written.on.as_ref().map_or("", |on| on.as_str());
    // A blank line is text too.
    let lines = (written.text.as_ref())
        .map(|text| format!("={}", escaped(text.as_bytes())))
        .unwrap_or_default();
    (on, lines)
}

/// What a file says, if it is one of this pull request's. A line that makes no sense costs only
/// itself.
fn parse(text: &str, named: &str) -> Option<Kept> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) || lines.next() != Some(named) {
        return None;
    }
    let mut kept = Kept::default();
    let written = |on: &str, lines: &str| Written {
        on: (!on.is_empty()).then(|| Oid::from_hex(on)),
        text: lines.strip_prefix('=').map(words),
    };
    for line in lines {
        let parts: Vec<&str> = line.split('\t').collect();
        match parts[..] {
            ["seen", seen] => kept.seen = Some(Oid::from_hex(seen)),
            ["viewed", version, path] => {
                (kept.viewed).insert(RepoPath::new(plain(path)), Oid::from_hex(version));
            }
            ["summary", summary] => kept.summary = words(summary),
            ["draft", side, first, last, on, path, lines, body] => {
                let (Ok(first), Ok(last)) = (first.parse(), last.parse()) else {
                    continue;
                };
                let side = match side {
                    "old" => Some(LineSide::Old),
                    "new" => Some(LineSide::New),
                    _ => None,
                };
                let anchor = Anchor {
                    path: words(path),
                    lines: side.map(|side| Lines { side, first, last }),
                };
                let body = words(body);
                (kept.drafts).push(Draft { anchor, body }, written(on, lines));
            }
            ["words", field, on, lines, text] => {
                let (text, written) = (words(text), written(on, lines));
                kept.put(&words(field), Words { text, written });
            }
            _ => {}
        }
    }
    Some(kept)
}

/// `bytes` on one line and without a tab. A path needn't be UTF-8.
fn escaped(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '\\' => text.push_str("\\\\"),
                '\n' => text.push_str("\\n"),
                '\r' => text.push_str("\\r"),
                '\t' => text.push_str("\\t"),
                c => text.push(c),
            }
        }
        for byte in chunk.invalid() {
            let _ = write!(text, "\\x{byte:02x}");
        }
    }
    text
}

fn plain(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('\\') {
        bytes.extend(before.as_bytes());
        let hex = (after.strip_prefix('x'))
            .and_then(|after| after.get(..2))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(byte) = hex {
            bytes.push(byte);
            rest = &after[3..];
            continue;
        }
        let mut chars = after.chars();
        match chars.next() {
            Some('n') => bytes.push(b'\n'),
            Some('r') => bytes.push(b'\r'),
            Some('t') => bytes.push(b'\t'),
            Some(c) => bytes.extend(c.encode_utf8(&mut [0; 4]).as_bytes()),
            None => {}
        }
        rest = chars.as_str();
    }
    bytes.extend(rest.as_bytes());
    bytes
}

fn words(text: &str) -> String {
    String::from_utf8_lossy(&plain(text)).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_review_is_read_as_it_was_kept() {
        let oid = |c: char| Oid::from_hex(c.to_string().repeat(40));
        let mut kept = Kept {
            summary: "Nice.\r\n\n\tBut \\n is no newline.".to_owned(),
            seen: Some(oid('a')),
            ..Kept::default()
        };
        // Not UTF-8, as git allows.
        (kept.viewed).insert(RepoPath::new(b"caf\xe9/a\tb.rs".to_vec()), oid('b'));
        let on = |lines| Anchor {
            path: "src/größe.rs".to_owned(),
            lines,
        };
        let lines = Lines {
            side: LineSide::Old,
            first: 3,
            last: 5,
        };
        for (anchor, text) in [(on(Some(lines)), Some("")), (on(None), None)] {
            let body = "```suggestion\n\\x41\n```".to_owned();
            let written = Written {
                on: text.map(|_| oid('c')),
                text: text.map(str::to_owned),
            };
            kept.drafts.push(Draft { anchor, body }, written);
        }
        let words = Words {
            text: "A line\nand\tanother".to_owned(),
            written: kept.drafts.written[0].clone(),
        };
        kept.put("new\told\t3", words);
        kept.write("comment", "To all");
        let text = print(&kept, "one");
        assert_eq!(parse(&text, "one"), Some(kept.clone()));
        // Another pull request's file, by a clash of names, isn't this one's.
        assert_eq!(parse(&text, "two"), None);
        // A half-written last line costs only itself.
        kept.words.clear();
        kept.drafts.remove(1);
        let cut = &text[..text.rfind("draft").unwrap() + 9];
        assert_eq!(parse(cut, "one"), Some(kept));
    }

    #[test]
    fn words_on_their_way_come_back_in_front_of_those_since() {
        let held = |text: &str| Held {
            words: vec![(
                "comment".to_owned(),
                Words {
                    text: text.to_owned(),
                    ..Words::default()
                },
            )],
            ..Held::default()
        };
        let (one, two) = (held("One"), held("Two"));
        let mut kept = Kept::default();
        kept.write("comment", "One");
        kept.sending(&one);
        assert_eq!(kept.words("comment"), "");
        kept.write("comment", "Two");
        kept.sending(&two);
        kept.write("comment", "Three");
        // Cairn ends before either is answered.
        let mut later = parse(&print(&kept, "one"), "one").unwrap();
        later.all_back();
        assert_eq!(later.words("comment"), "One\n\nTwo\n\nThree");
        assert_eq!(later.words.len(), 1);

        kept.answered(&two, true);
        kept.answered(&one, false);
        assert_eq!(kept.words("comment"), "One\n\nThree");
        assert_eq!(kept.words.len(), 1);

        // A title that was changed once more has the first change in it.
        let mut title = held("Try again");
        title.words[0].0 = "title".to_owned();
        kept.sending(&title);
        kept.write("title", "Try again, twice");
        kept.answered(&title, false);
        assert_eq!(kept.words("title"), "Try again, twice");
    }
}
