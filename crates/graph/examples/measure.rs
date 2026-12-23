//! Times the way from a repository to a graph on screen, and describes the picture:
//! `cargo run --release -p cairn-graph --example measure -- <repository>`.

use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use cairn_graph::{Edge, EdgeKind, Layout, LayoutBuilder};
use cairn_read::{Repo, WalkOptions};

const SCREEN: usize = 60;

fn main() {
    let path = PathBuf::from(std::env::args().nth(1).expect("a repository"));
    let never = AtomicBool::new(false);

    let start = Instant::now();
    let repo = Repo::open(&path).unwrap();
    println!("open                 {:>10.2?}", start.elapsed());

    for (name, options) in [
        ("first page, HEAD    ", WalkOptions::head()),
        ("first page, all refs", WalkOptions::default()),
    ] {
        let start = Instant::now();
        let mut builder = LayoutBuilder::new(20);
        repo.first_page(&options, 5000, &never, |id, parents| {
            builder.push(id, parents);
            ControlFlow::Continue(())
        })
        .unwrap();
        let layout = builder.finish();
        println!(
            "{name} {:>10.2?} for {} rows",
            start.elapsed(),
            layout.len()
        );
    }

    let start = Instant::now();
    let mut first = Duration::ZERO;
    let mut commits: Vec<(Vec<u8>, Vec<Vec<u8>>)> = Vec::new();
    repo.walk_commits(&WalkOptions::default(), &never, |id, parents| {
        if commits.is_empty() {
            first = start.elapsed();
        }
        commits.push((id.to_vec(), parents.iter().map(|p| p.to_vec()).collect()));
        ControlFlow::Continue(())
    })
    .unwrap();
    println!("walk alone, first    {first:>10.2?}");
    println!(
        "walk alone, all      {:>10.2?} for {} rows",
        start.elapsed(),
        commits.len()
    );

    let start = Instant::now();
    let mut builder = LayoutBuilder::new(20);
    repo.walk_commits(&WalkOptions::default(), &never, |id, parents| {
        builder.push(id, parents);
        ControlFlow::Continue(())
    })
    .unwrap();
    let layout = builder.finish();
    println!("walk and layout      {:>10.2?}", start.elapsed());

    let mut slices = Vec::new();
    let mut spent = Duration::ZERO;
    let mut snapshots = Vec::new();
    let mut builder = LayoutBuilder::new(20);
    for thousand in commits.chunks(1000) {
        let start = Instant::now();
        for (id, parents) in thousand {
            slices.clear();
            slices.extend(parents.iter().map(Vec::as_slice));
            builder.push(id, &slices);
        }
        spent += start.elapsed();
        if builder.len().is_multiple_of(50_000) {
            let start = Instant::now();
            drop(builder.snapshot());
            snapshots.push(start.elapsed());
        }
    }
    let start = Instant::now();
    drop(builder.finish());
    println!(
        "layout alone         {:>10.2?}, of it finish {:.2?}",
        spent + start.elapsed(),
        start.elapsed()
    );
    if let Some(slowest) = snapshots.iter().max() {
        println!("slowest snapshot     {slowest:>10.2?}");
    }
    println!(
        "bytes a row          {:>10.1}",
        layout.heap_size() as f64 / layout.len() as f64
    );

    let start = Instant::now();
    for step in 0..10_000 {
        let row = step * 7919 % layout.len();
        assert_eq!(layout.row_of_bytes(&commits[row].0), Some(row));
    }
    println!("row_of               {:>10.2?}", start.elapsed() / 10_000);

    let widest = (0..layout.len())
        .step_by(SCREEN)
        .max_by_key(|&row| layout.width(row..row + SCREEN))
        .unwrap_or(0);
    // The last rows of a block have the most to replay.
    let worst = widest / 256 * 256 + 256 - SCREEN;
    for (name, cap) in [("all columns", usize::MAX), ("32 columns ", 32)] {
        let start = Instant::now();
        for _ in 0..100 {
            std::hint::black_box(layout.rows_capped(worst..worst + SCREEN, cap));
        }
        println!(
            "{SCREEN} rows, {name} {:>10.2?} at row {worst}, {} wide",
            start.elapsed() / 100,
            layout.width(worst..worst + SCREEN)
        );
    }
    picture(&layout);
}

/// What makes a graph hard to read: its width, and the lines that cross.
fn picture(layout: &Layout) {
    let (mut columns, mut widest, mut crossings, mut bends) = (0, 0, 0_usize, 0_usize);
    let mut nodes = 0_usize;
    for start in (0..layout.len()).step_by(4096) {
        for row in layout.rows(start..start + 4096) {
            let passing: Vec<u16> = row
                .edges
                .iter()
                .filter(|edge| edge.kind == EdgeKind::Pass)
                .map(|edge| edge.from)
                .collect();
            let width = row
                .edges
                .iter()
                .map(|edge| edge.from.max(edge.to))
                .fold(row.node, u16::max);
            columns += usize::from(width) + 1;
            widest = widest.max(width + 1);
            nodes += usize::from(row.node);
            for Edge { from, to, .. } in row.edges.iter().filter(|edge| edge.from != edge.to) {
                bends += 1;
                let (left, right) = (from.min(to), from.max(to));
                crossings += passing.partition_point(|at| at < right)
                    - passing.partition_point(|at| at <= left);
            }
        }
    }
    let rows = layout.len() as f64;
    println!(
        "picture              {:.2} columns a row, {widest} at most, node in column {:.2}, {:.3} bends and {:.3} crossings a row",
        columns as f64 / rows,
        nodes as f64 / rows,
        bends as f64 / rows,
        crossings as f64 / rows,
    );
}
