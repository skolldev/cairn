//! Laying out a generated history of 100,000 commits, and reading a screen of its rows.
//! `cargo run --release -p cairn-graph --example measure` does it on a real one.

#[path = "../tests/common/mod.rs"]
mod common;

use cairn_graph::LayoutBuilder;
use common::{Commit, HASH_LEN, Random, lay_out, random_history};
use criterion::{Criterion, criterion_group, criterion_main};

const SCREEN: usize = 60;

fn layout(c: &mut Criterion) {
    let history: Vec<Commit> = random_history(&mut Random(1), 100_000, 600, false);
    let parents: Vec<Vec<&[u8]>> = history
        .iter()
        .map(|commit| commit.parents.iter().map(Vec::as_slice).collect())
        .collect();

    let mut group = c.benchmark_group("graph");
    group.sample_size(20);
    group.bench_function("lay_out_100k", |b| {
        b.iter(|| {
            let mut builder = LayoutBuilder::new(HASH_LEN);
            for (commit, parents) in history.iter().zip(&parents) {
                builder.push(&commit.id, parents);
            }
            builder.finish()
        });
    });

    let layout = lay_out(&history);
    let widest = (0..layout.len() / 256)
        .map(|block| block * 256)
        .max_by_key(|&start| layout.width(start..start + 256))
        .unwrap();
    // The end of a block, where there is the most to replay.
    let screen = widest + 256 - SCREEN..widest + 256;
    group.bench_function("rows_of_a_screen", |b| {
        b.iter(|| layout.rows(screen.clone()));
    });
    group.bench_function("rows_of_a_screen_32_columns", |b| {
        b.iter(|| layout.rows_capped(screen.clone(), 32));
    });
    group.finish();
}

criterion_group!(benches, layout);
criterion_main!(benches);
