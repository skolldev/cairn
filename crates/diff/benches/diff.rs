//! What a click on a file costs beyond git itself: reading the diff, comparing words, and
//! colouring lines. A signal, not a Budget (`CODING_STANDARDS.md`).

use std::hint::black_box;
use std::time::Duration;

use cairn_core::RepoPath;
use cairn_diff::{
    DiffBody, Direction, Highlighter, Selection, TextDiff, mark_changes, parse, patch,
};
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};

const RUST: &str = r##"
/// Keeps `count` of what comes in.
#[derive(Clone, Debug, Default)]
pub struct Keeper<'a, T: Clone> {
    items: Vec<&'a T>,
    count: usize,
}

impl<'a, T: Clone> Keeper<'a, T> {
    pub fn new(count: usize) -> Result<Self, Error> {
        if count == 0 || count > 0xffff {
            return Err(Error::new(format!("{count} is out of range\n")));
        }
        Ok(Self { items: Vec::with_capacity(count), count })
    }

    /* The oldest goes first. */
    pub fn keep(&mut self, item: &'a T) -> Option<&'a T> {
        let dropped = (self.items.len() == self.count).then(|| self.items.remove(0));
        self.items.push(item); // Always room for one.
        dropped.filter(|_| cfg!(not(test)) && r#"raw"#.len() == 3)
    }
}
"##;

const TYPESCRIPT: &str = r#"
/** What the list is given. */
export interface ItemListProps<T> {
  items: readonly T[];
  render: (item: T, index: number) => string;
  empty?: string;
}

export class Store<T extends { id: string }> {
  private readonly items = new Map<string, T>();
  static readonly LIMIT = 0xff;

  async load(url: string): Promise<void> {
    const response = await fetch(url, { headers: { accept: "application/json" } });
    for (const item of (await response.json()) as T[]) {
      this.items.set(item.id, item); // The last one wins.
    }
    if (this.items.size > Store.LIMIT && url !== "") {
      throw new Error(`too many: ${this.items.size} of ${Store.LIMIT}`);
    }
  }

  get(id: string): T | undefined {
    return this.items.get(id) ?? undefined;
  }
}
"#;

/// 10,000 lines or a few more.
fn long(sample: &str) -> String {
    sample.repeat(10_000 / sample.lines().count() + 1)
}

/// A diff of 10,000 lines: 5 lines out of every 10 rewritten.
fn long_patch() -> Vec<u8> {
    let content = long(RUST);
    let mut lines = content.lines().enumerate();
    let mut patch = b"diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n".to_vec();
    let mut print = |line: String| patch.extend_from_slice(line.as_bytes());
    for hunk in 0..667 {
        let start = hunk * 20 + 1;
        print(format!("@@ -{start},10 +{start},10 @@\n"));
        let lines: Vec<_> = lines.by_ref().take(10).map(|(_, line)| line).collect();
        for line in &lines[..5] {
            print(format!(" {line}\n"));
        }
        for line in &lines[5..] {
            print(format!("-{line}\n"));
        }
        for line in &lines[5..] {
            print(format!("+{} // changed\n", line.replace("item", "thing")));
        }
    }
    patch
}

fn text(patch: &[u8]) -> TextDiff {
    match parse(patch).unwrap().remove(0).body {
        DiffBody::Text(text) => text,
        body => panic!("{body:?}"),
    }
}

fn reading(c: &mut Criterion) {
    let bytes = long_patch();
    let mut group = c.benchmark_group("diff_10k_lines");
    group.bench_function("parse", |b| b.iter(|| parse(black_box(&bytes)).unwrap()));
    group.bench_function("mark_changes", |b| {
        let mut diff = text(&bytes);
        b.iter(|| mark_changes(&mut diff))
    });
    group.bench_function("patch_whole", |b| {
        let file = parse(&bytes).unwrap().remove(0);
        b.iter(|| patch(&file, &Selection::File, Direction::Stage).unwrap())
    });
    group.finish();
}

fn highlighting(c: &mut Criterion) {
    // Loading isn't cached here, unlike in the crate.
    c.bench_function("load_syntaxes", |b| {
        b.iter_batched(
            || (),
            |()| two_face::syntax::extra_newlines(),
            BatchSize::PerIteration,
        )
    });
    for (name, extension, sample) in [("rust", "rs", RUST), ("typescript", "ts", TYPESCRIPT)] {
        let path = RepoPath::new(format!("a.{extension}"));
        let highlighter = Highlighter::new(&path, long(sample)).unwrap();
        let mut group = c.benchmark_group(format!("highlight_{name}"));
        group
            .sample_size(10)
            .measurement_time(Duration::from_secs(5));
        group.bench_function("screen_at_line_5000", |b| {
            b.iter(|| highlighter.peek(5000..5100, &|| false).unwrap())
        });
        group.bench_function("first_100_lines", |b| {
            b.iter(|| highlighter.clone().advance(100, &|| false))
        });
        group.bench_function("10k_lines", |b| {
            b.iter(|| highlighter.clone().advance(10_000, &|| false))
        });
        group.finish();
    }
}

criterion_group!(benches, reading, highlighting);
criterion_main!(benches);
