//! The file format of the settings and the session: `key = value` lines, a small part of TOML.
//! Each line stands alone, so a damaged one costs only its own value, and a line this Cairn
//! doesn't know, such as a comment or a newer version's key, is written back as it was.

/// One line of the file.
#[derive(Clone, Debug)]
enum Line {
    Entry {
        key: String,
        value: Value,
        /// As the user wrote it, comment and all, until the value changes.
        written: String,
    },
    /// Kept word for word: blank, a comment, a table header or something unreadable.
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Number(f64),
    Text(String),
    List(Vec<String>),
}

/// The lines of a file, to read values from and to change in place.
#[derive(Clone, Debug, Default)]
pub struct Lines {
    lines: Vec<Line>,
    /// A line is neither an entry nor something a user may write there on purpose.
    damaged: bool,
}

impl Lines {
    pub fn parse(text: &str) -> Self {
        let mut lines = Self::default();
        for line in text.lines() {
            let trimmed = line.trim();
            let comment = trimmed.is_empty() || trimmed.starts_with(['#', '[']);
            let entry = (!comment).then(|| parse_entry(trimmed)).flatten();
            lines.damaged |= !comment && entry.is_none();
            lines.lines.push(match entry {
                Some((key, value)) => Line::Entry {
                    key,
                    value,
                    written: line.to_owned(),
                },
                None => Line::Other(line.to_owned()),
            });
        }
        lines
    }

    pub fn damaged(&self) -> bool {
        self.damaged
    }

    /// The value of `key`: the last, if the file has it more than once.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.lines.iter().rev().find_map(|line| match line {
            Line::Entry {
                key: found, value, ..
            } if found == key => Some(value),
            _ => None,
        })
    }

    /// The value of `key` as `read` understands it. A value it doesn't is damage, and reads as
    /// though the key weren't there.
    pub fn read<T>(&mut self, key: &str, read: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
        let found = read(self.get(key)?);
        self.damaged |= found.is_none();
        found
    }

    /// Changes `key` where it stands, or adds it at the end. `None` removes it.
    pub fn set(&mut self, key: &str, value: Option<Value>) {
        if self.get(key) == value.as_ref() {
            return;
        }
        let at = self
            .lines
            .iter()
            .position(|line| matches!(line, Line::Entry { key: found, .. } if found == key));
        self.lines
            .retain(|line| !matches!(line, Line::Entry { key: found, .. } if found == key));
        if let Some(value) = value {
            let entry = Line::Entry {
                key: key.to_owned(),
                written: format!("{key} = {}", print_value(&value)),
                value,
            };
            self.lines
                .insert(at.unwrap_or(self.lines.len()).min(self.lines.len()), entry);
        }
    }

    pub fn print(&self) -> String {
        let mut text = String::new();
        for line in &self.lines {
            let (Line::Entry { written: line, .. } | Line::Other(line)) = line;
            text.push_str(line);
            text.push('\n');
        }
        text
    }
}

fn parse_entry(line: &str) -> Option<(String, Value)> {
    let (key, rest) = line.split_once('=')?;
    let key = key.trim();
    let named = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
    let (value, rest) = parse_value(rest.trim_start())?;
    let ended = rest.trim_start();
    (named && (ended.is_empty() || ended.starts_with('#'))).then(|| (key.to_owned(), value))
}

/// The value `text` starts with, and what follows it.
fn parse_value(text: &str) -> Option<(Value, &str)> {
    if text.starts_with(['"', '\'']) {
        let (string, rest) = parse_string(text)?;
        return Some((Value::Text(string), rest));
    }
    if let Some(mut rest) = text.strip_prefix('[') {
        let mut items = Vec::new();
        loop {
            rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix(']') {
                return Some((Value::List(items), rest));
            }
            let (item, after) = parse_string(rest)?;
            items.push(item);
            rest = after.trim_start();
            match rest.strip_prefix(',') {
                Some(after) => rest = after,
                None if rest.starts_with(']') => {}
                None => return None,
            }
        }
    }
    let end = text
        .find(|c: char| c.is_whitespace() || c == '#')
        .unwrap_or(text.len());
    let (word, rest) = text.split_at(end);
    let value = match word {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        number => Value::Number(number.parse().ok().filter(|n: &f64| n.is_finite())?),
    };
    Some((value, rest))
}

/// The quoted string `text` starts with, and what follows it. Between single quotes a backslash
/// is only a backslash, which suits a Windows path typed by hand.
fn parse_string(text: &str) -> Option<(String, &str)> {
    if let Some(rest) = text.strip_prefix('\'') {
        let (string, rest) = rest.split_once('\'')?;
        return Some((string.to_owned(), rest));
    }
    let rest = text.strip_prefix('"')?;
    let mut string = String::new();
    let mut chars = rest.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((string, &rest[at + 1..])),
            '\\' => string.push(match chars.next()?.1 {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                c @ ('"' | '\\') => c,
                _ => return None,
            }),
            c => string.push(c),
        }
    }
    None
}

fn print_value(value: &Value) -> String {
    match value {
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Text(text) => print_string(text),
        Value::List(items) => {
            let items: Vec<String> = items.iter().map(|item| print_string(item)).collect();
            format!("[{}]", items.join(", "))
        }
    }
}

fn print_string(text: &str) -> String {
    if text.contains('\\') && !text.contains(['\'', '\n', '\r', '\t']) {
        return format!("'{text}'");
    }
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    format!("\"{escaped}\"")
}

impl Value {
    pub fn bool(&self) -> Option<bool> {
        match self {
            Value::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    /// A number between `least` and `most`.
    pub fn number(&self, least: f32, most: f32) -> Option<f32> {
        match self {
            Value::Number(number) => {
                let number = *number as f32;
                (least..=most).contains(&number).then_some(number)
            }
            _ => None,
        }
    }

    pub fn list(&self) -> Option<&[String]> {
        match self {
            Value::List(items) => Some(items),
            _ => None,
        }
    }
}
