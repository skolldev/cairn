//! Reading JSON that may leave anything out. Go writes an absent user as `null`, an absent list as
//! either `null` or `[]`, and an absent time as the year 1.

use cairn_core::Oid;
use serde_json::Value;

use crate::{Label, Person, plain};

/// The text at a JSON pointer. An empty one says nothing.
pub(super) fn text<'a>(json: &'a Value, at: &str) -> Option<&'a str> {
    let text = json.pointer(at)?.as_str()?;
    (!text.is_empty()).then_some(text)
}

pub(super) fn number(json: &Value, at: &str) -> Option<u64> {
    json.pointer(at)?.as_u64()
}

pub(super) fn count(json: &Value, at: &str) -> u32 {
    let count = number(json, at).unwrap_or(0);
    u32::try_from(count).unwrap_or(u32::MAX)
}

pub(super) fn is(json: &Value, at: &str) -> bool {
    json.pointer(at).and_then(Value::as_bool).unwrap_or(false)
}

pub(super) fn list<'a>(json: &'a Value, at: &str) -> &'a [Value] {
    let list = json.pointer(at).and_then(Value::as_array);
    list.map_or(&[], Vec::as_slice)
}

pub(super) fn oid(json: &Value, at: &str) -> Option<Oid> {
    plain::oid(text(json, at)?)
}

/// Seconds since 1970.
pub(super) fn time(json: &Value, at: &str) -> Option<i64> {
    plain::time(text(json, at)?)
}

/// A user, whom the API knows by their login.
pub(super) fn person(json: &Value, at: &str) -> Option<Person> {
    let login = text(json, &format!("{at}/login"))?;
    Some(Person {
        id: login.to_owned(),
        name: login.to_owned(),
        team: false,
        you: false,
    })
}

/// A team, which the API knows by its name within the repository's organisation.
pub(super) fn team(json: &Value, at: &str) -> Option<Person> {
    let name = text(json, &format!("{at}/name"))?;
    Some(Person {
        id: name.to_owned(),
        name: name.to_owned(),
        team: true,
        you: false,
    })
}

/// Whoever wrote something. An account that is gone is the forge's own "Ghost".
pub(super) fn author(json: &Value, at: &str) -> Person {
    person(json, at).unwrap_or_else(|| Person {
        id: String::new(),
        name: "Ghost".to_owned(),
        team: false,
        you: false,
    })
}

/// `eb6420`, and on some servers `#eb6420`.
pub(super) fn label(json: &Value) -> Option<Label> {
    let color = text(json, "/color").map(|hex| hex.trim_start_matches('#'));
    Some(Label {
        name: text(json, "/name")?.to_owned(),
        color: color.and_then(|hex| u32::from_str_radix(hex, 16).ok()),
    })
}

/// A title without the prefix that makes it a draft, and that prefix. Servers have `WIP:` and
/// `[WIP]` unless their owner changed them (`WORK_IN_PROGRESS_PREFIXES`).
pub(super) fn split_draft(title: &str) -> (&str, &str) {
    for prefix in ["WIP:", "[WIP]", "Draft:", "[Draft]"] {
        if title
            .get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        {
            let rest = title[prefix.len()..].trim_start();
            return title.split_at(title.len() - rest.len());
        }
    }
    ("", title)
}

/// Whether `who` is the user. A login is the same in capitals, as git may keep it.
pub(super) fn is_me(me: Option<&str>, who: &Person) -> bool {
    !who.team && me.is_some_and(|me| me.eq_ignore_ascii_case(&who.id))
}
