//! The order to read a change in: what it does, then how that is tested, then what is written about
//! it, and last what a tool wrote, which nobody reads line by line.
//!
//! All of it is guessed from the path, by what each ecosystem calls such files. A wrong guess only
//! moves a file: every one is in the list.

use cairn_repo::{ChangeKind, CommitFile, LineStats, RepoPath};

/// What a file is for, in the order to read them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Source,
    Test,
    Docs,
    /// Lock files, vendored code, snapshots and everything else a tool writes.
    Generated,
}

impl Kind {
    /// What the list says above them. The sources come first and need no heading.
    pub fn title(self) -> Option<&'static str> {
        match self {
            Kind::Source => None,
            Kind::Test => Some("Tests"),
            Kind::Docs => Some("Docs"),
            Kind::Generated => Some("Generated"),
        }
    }
}

/// One file of the change, as the list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub kind: Kind,
    pub path: RepoPath,
    /// Where it was, when it was renamed.
    pub from: Option<RepoPath>,
    /// git's letter for the change.
    pub letter: char,
    /// `None` for a binary file.
    pub lines: Option<LineStats>,
}

/// The files of a change in the order to read them. Those of one kind stay in git's own order, which
/// keeps a folder together.
pub fn reading_order(files: &[CommitFile]) -> Vec<Listed> {
    let mut listed: Vec<Listed> = (files.iter())
        .map(|file| Listed {
            kind: kind(&file.change.path.to_str_lossy()),
            path: file.change.path.clone(),
            from: match &file.change.kind {
                ChangeKind::Renamed { from, .. } => Some(from.clone()),
                _ => None,
            },
            letter: file.change.kind.letter(),
            lines: file.lines,
        })
        .collect();
    listed.sort_by_key(|file| file.kind);
    listed
}

/// Lock files that don't end in `.lock`.
const LOCKS: &[&str] = &[
    "bun.lockb",
    "cartfile.resolved",
    "go.sum",
    "go.work.sum",
    "gradle.lockfile",
    "npm-shrinkwrap.json",
    "package-lock.json",
    "package.resolved",
    "packages.lock.json",
    "pnpm-lock.yaml",
];
/// Folders whose files come from somewhere else.
const GENERATED_IN: &[&str] = &[
    ".yarn",
    "__generated__",
    "__snapshots__",
    "dist",
    "generated",
    "node_modules",
    "third_party",
    "vendor",
];
/// How the names of generated files end.
const GENERATED: &[&str] = &[
    ".designer.cs",
    ".freezed.dart",
    ".g.cs",
    ".g.dart",
    ".lock",
    ".map",
    ".min.css",
    ".min.js",
    ".pb.cc",
    ".pb.go",
    ".pb.h",
    ".snap",
    "_pb2.py",
    "_pb2_grpc.py",
];
const TESTS_IN: &[&str] = &[
    "__mocks__",
    "__tests__",
    "androidtest",
    "cypress",
    "e2e",
    "fixtures",
    "spec",
    "specs",
    "test",
    "testdata",
    "tests",
];
/// Documents that are often there without an extension, or as a `.txt`.
const DOCUMENTS: &[&str] = &[
    "authors",
    "changelog",
    "changes",
    "contributing",
    "copying",
    "license",
    "notice",
    "readme",
];

pub fn kind(path: &str) -> Kind {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let lower = name.to_lowercase();
    let folders: Vec<String> = (folder.split('/'))
        .map(|folder| folder.to_lowercase())
        .collect();
    let inside = |of: &[&str]| folders.iter().any(|folder| of.contains(&folder.as_str()));
    // `api.gen.ts` and `schema_generated.go`, by the part before the extension.
    let stem = lower.rsplit_once('.').map_or(&*lower, |(stem, _)| stem);
    let made = [".gen", ".generated", "_generated", "_gen"];
    if LOCKS.contains(&&*lower)
        || GENERATED.iter().any(|end| lower.ends_with(end))
        || made.iter().any(|end| stem.ends_with(end))
        || inside(GENERATED_IN)
    {
        Kind::Generated
    } else if inside(TESTS_IN)
        // A project of tests in .NET: `Shop.Tests/CartTests.cs`.
        || folders.iter().any(|folder| folder.ends_with(".tests"))
    {
        Kind::Test
    } else if is_document(&lower) || inside(&["doc", "docs", "documentation"]) {
        Kind::Docs
    } else if is_test(name) {
        Kind::Test
    } else {
        Kind::Source
    }
}

fn is_test(name: &str) -> bool {
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let low = stem.to_lowercase();
    // `cart_test.go`, `cart.spec.ts`, `tests.rs`: the word stands alone.
    let words = ["test", "tests", "spec", "unittest", "cy", "e2e"];
    let alone = |word: &str| {
        let before = low.strip_suffix(word);
        // `api-spec.yaml` is what is tested against, and no test.
        let dash = word == "test" && low.ends_with("-test");
        before.is_some_and(|before| before.is_empty() || before.ends_with(['_', '.']) || dash)
    };
    // `CartTest.java`, but not `Latest.java`.
    let camel = ["Test", "Tests", "Spec"];
    let camel = camel.iter().any(|word| {
        let before = stem.strip_suffix(word);
        before.is_some_and(|before| before.ends_with(|c: char| c.is_lowercase() || c.is_numeric()))
    });
    words.iter().any(|word| alone(word))
        || low.starts_with("test_")
        || camel
        || low == "conftest"
        || matches!(extension, "bats" | "feature")
}

fn is_document(lower: &str) -> bool {
    let (stem, extension) = lower.rsplit_once('.').unwrap_or((lower, ""));
    matches!(extension, "adoc" | "md" | "mdx" | "rst")
        || matches!(extension, "" | "txt") && DOCUMENTS.contains(&stem)
}

#[cfg(test)]
mod tests {
    use cairn_repo::FileChange;

    use super::*;

    #[test]
    fn a_path_says_what_a_file_is_for_in_many_ecosystems() {
        for (kind_of, paths) in [
            (
                Kind::Source,
                &[
                    "src/upload.rs",
                    "Cargo.toml",
                    "package.json",
                    "requirements.txt",
                    "CMakeLists.txt",
                    "web/Latest.java",
                    "lib/contest.py",
                    "lib/attest.go",
                    "src/inspector/Inspector.tsx",
                    "src/testing.rs",
                    "app/mapper.ts",
                    "clock.rs",
                    "api-spec.yaml",
                    ".github/workflows/ci.yml",
                ][..],
            ),
            (
                Kind::Test,
                &[
                    "tests/retry.rs",
                    "crates/app/src/quit/tests.rs",
                    "pkg/cart_test.go",
                    "test_cart.py",
                    "shop/conftest.py",
                    "src/Cart.test.tsx",
                    "src/cart.spec.ts",
                    "cypress/login.ts",
                    "spec/models/cart_spec.rb",
                    "app/src/test/java/CartTest.java",
                    "Shop.Tests/Cart.cs",
                    "CartTests.swift",
                    "test/cart_test.exs",
                    "base/strings_unittest.cc",
                    "features/pay.feature",
                    "tests/README.md",
                ],
            ),
            (
                Kind::Docs,
                &[
                    "README.md",
                    "LICENSE",
                    "docs/protocol.md",
                    "design/spec.md",
                    "docs/conf.py",
                    "CHANGELOG.txt",
                    "guide/index.rst",
                    "site/intro.mdx",
                ],
            ),
            (
                Kind::Generated,
                &[
                    "Cargo.lock",
                    "web/package-lock.json",
                    "yarn.lock",
                    "pnpm-lock.yaml",
                    "go.sum",
                    "Package.resolved",
                    "poetry.lock",
                    "vendor/github.com/x/y.go",
                    "dist/app.js",
                    "app.min.js",
                    "api/cart.pb.go",
                    "cart_pb2.py",
                    "model.g.dart",
                    "Form.Designer.cs",
                    "src/schema.generated.ts",
                    "tests/__snapshots__/cart.js",
                    "src/ui.snap",
                ],
            ),
        ] {
            for path in paths {
                assert_eq!(kind(path), kind_of, "{path}");
            }
        }
    }

    #[test]
    fn a_change_is_read_from_its_sources_to_what_a_tool_wrote() {
        let files = [
            "Cargo.lock",
            "docs/protocol.md",
            "src/lib.rs",
            "src/retry.rs",
            "tests/retry.rs",
        ];
        let files = files.map(|path| CommitFile {
            change: FileChange {
                path: RepoPath::new(path),
                kind: ChangeKind::Modified,
            },
            lines: None,
        });
        let order: Vec<String> = (reading_order(&files).iter())
            .map(|file| file.path.to_string())
            .collect();
        assert_eq!(
            order,
            [
                "src/lib.rs",
                "src/retry.rs",
                "tests/retry.rs",
                "docs/protocol.md",
                "Cargo.lock"
            ]
        );
    }
}
