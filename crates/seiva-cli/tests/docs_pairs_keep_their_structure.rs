//! The site is bilingual: every page has an `.md` and a `.pt.md` sibling. A
//! translation that quietly loses a whole section leaves the two readers with
//! different documentation and nothing says so — the page still renders, the
//! nav still works, and only someone reading both notices.
//!
//! This gate compares the two sides by STRUCTURE, not by length: headings,
//! table rows and fenced code blocks. Length is the wrong measure — Portuguese
//! prose runs roughly a quarter longer, so `internals/evolution-evidence` is 25
//! lines longer on the pt side while being structurally identical (5 headings,
//! 36 table rows, 0 code fences on both).
//!
//! Measured before it was written: of **158 pairs, 157 match exactly**.
//!
//! What this gate does NOT catch, stated plainly so nobody trusts it too far:
//! ADR 0029's pt page once described a DIFFERENT decision from its EN page —
//! the very alternative the EN page rejects — and both sides had four headings.
//! Equal structure is not equal content. This catches a section that went
//! missing, not a section that says the wrong thing.

use std::path::{Path, PathBuf};

/// Pairs that are allowed to differ, with the reason. A path here matches by
/// prefix, relative to `docs/`.
const EXEMPT: [(&str, &str); 1] = [(
    // Measured 2026-12-16: 65 headings vs 49, 35 `## ` sections vs 21, and the
    // 14 that are missing from the pt side are the OLDEST (2026-11-07 through
    // 11-28), not the newest. Both pages are written in Portuguese. This is not
    // a translation that fell behind: `progress.md` is the canonical tracker
    // with the full history and `progress.pt.md` is a partial copy starting
    // 2026-11-28. Reconciling them is an editorial call for the maintainer.
    "progress",
    "the canonical tracker and a partial copy of it, both in Portuguese",
)];

fn docs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs")
}

fn english_pages(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            english_pages(&path, out);
        } else if path.extension().is_some_and(|e| e == "md")
            && !path.to_string_lossy().ends_with(".pt.md")
        {
            out.push(path);
        }
    }
}

#[derive(PartialEq, Eq)]
struct Shape {
    headings: usize,
    table_rows: usize,
    code_fences: usize,
}

fn shape(body: &str) -> Shape {
    let mut headings = 0;
    let mut table_rows = 0;
    let mut code_fences = 0;
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            code_fences += 1;
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        // `#` inside a fence is a shell comment or a Rust attribute, not a heading.
        if trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ') {
            headings += 1;
        } else if trimmed.starts_with('|') {
            table_rows += 1;
        }
    }
    Shape {
        headings,
        table_rows,
        code_fences,
    }
}

#[test]
fn a_page_and_its_translation_have_the_same_shape() {
    let docs = docs_dir();
    let mut pages = Vec::new();
    english_pages(&docs, &mut pages);
    pages.sort();

    let mut compared = 0usize;
    let mut exempt_seen = Vec::new();
    let mut offenders = Vec::new();

    for en in &pages {
        let pt = PathBuf::from(format!(
            "{}.pt.md",
            en.to_string_lossy().trim_end_matches(".md")
        ));
        if !pt.exists() {
            continue;
        }
        let rel = en
            .strip_prefix(&docs)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if let Some((prefix, _)) = EXEMPT.iter().find(|(p, _)| rel.starts_with(*p)) {
            exempt_seen.push(*prefix);
            continue;
        }
        compared += 1;
        let a = shape(&std::fs::read_to_string(en).expect("read the English page"));
        let b = shape(&std::fs::read_to_string(&pt).expect("read the Portuguese page"));
        if a != b {
            let mut diffs = Vec::new();
            if a.headings != b.headings {
                diffs.push(format!("headings {} vs {}", a.headings, b.headings));
            }
            if a.table_rows != b.table_rows {
                diffs.push(format!("table rows {} vs {}", a.table_rows, b.table_rows));
            }
            if a.code_fences != b.code_fences {
                diffs.push(format!(
                    "code fences {} vs {}",
                    a.code_fences, b.code_fences
                ));
            }
            offenders.push(format!("  {rel}: {}", diffs.join(", ")));
        }
    }

    // 158 pairs when this gate was written; a collapse to a handful means the
    // walk or the `.pt.md` naming changed and the test proves nothing.
    assert!(
        compared >= 120,
        "expected to compare the bilingual page pairs under {}, compared {compared} — \
         did the directory or the `.pt.md` naming change? This test would otherwise \
         pass vacuously",
        docs.display()
    );

    assert!(
        offenders.is_empty(),
        "these pages and their translations no longer have the same shape, so one \
         language is missing something the other has:\n{}\n\nTranslate what is \
         missing. If the two are meant to differ, add the path to EXEMPT in this \
         test with the reason, the way `progress` is listed.",
        offenders.join("\n")
    );

    // Keep the exemption list honest: an entry that no longer names a real pair
    // is hiding nothing and should go.
    for (prefix, why) in EXEMPT {
        assert!(
            exempt_seen.contains(&prefix),
            "EXEMPT lists `{prefix}` ({why}) but no page pair matches it any more — \
             drop the entry, so the list keeps meaning \"these are meant to differ\""
        );
    }
}
