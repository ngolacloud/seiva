//! The umbrella crate was renamed `delonix-seiva` → `seiva` (commit `fbad8d5`),
//! but twelve pages went on naming the dead one — among them three `use` lines
//! that a reader copies verbatim. A reader who copied them did not compile; one
//! who "fixed" the error by adding the old dependency compiled against `0.1.0`,
//! four minor versions behind, with nothing announcing the mistake. That is the
//! defect the `delonix-seiva 0.1.0` yank closed from the registry side; this
//! gate closes it from the documentation side.
//!
//! The rule is NOT "the string never appears". Some pages name it on purpose:
//! an ADR is a dated record of what was decided, the audits are dated reports,
//! the 0.1.0 release entry is the record of that release, and
//! `internals/evolution-evidence` names it precisely to explain the rename.
//! Those are listed below and exempt. Everywhere else — reference, guides,
//! tutorials, architecture — the page describes the framework as it is today,
//! so the dead name there is simply wrong.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Pages that name the old crate as a RECORD, not as current API. A path here
/// matches by prefix, relative to `docs/`.
const EXEMPT: [&str; 5] = [
    // Dated decision records; ADR 0001 itself carries the rename note.
    "adr/",
    // Dated audit reports from 2026-11.
    "audits/",
    // The progress log, written as it happened.
    "progress",
    // Release pages: the 0.1.0 entry is the record of the release that used it.
    "releases/",
    // Names it on purpose, to say it is NOT this framework.
    "internals/evolution-evidence",
];

fn docs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs")
}

fn markdown_pages(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            markdown_pages(&path, out);
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
}

#[test]
fn reader_facing_pages_name_the_live_crate() {
    let docs = docs_dir();
    let mut pages = Vec::new();
    markdown_pages(&docs, &mut pages);
    pages.sort();

    // A guard against the walk silently finding nothing: the site has hundreds
    // of pages, so a handful means the directory moved and this test is vacuous.
    assert!(
        pages.len() >= 100,
        "expected to walk the documentation tree under {}, found {} page(s) — \
         did the directory move? This test would otherwise pass vacuously",
        docs.display(),
        pages.len()
    );

    let mut exempt_seen = BTreeSet::new();
    let mut offenders = Vec::new();

    for page in &pages {
        let rel = page
            .strip_prefix(&docs)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let body = std::fs::read_to_string(page).expect("read a documentation page");
        let hits: Vec<(usize, &str)> = body
            .lines()
            .enumerate()
            .filter(|(_, l)| l.contains("delonix_seiva") || l.contains("delonix-seiva"))
            .map(|(i, l)| (i + 1, l.trim()))
            .collect();
        if hits.is_empty() {
            continue;
        }
        match EXEMPT.iter().find(|p| rel.starts_with(**p)) {
            Some(prefix) => {
                exempt_seen.insert(*prefix);
            }
            None => {
                for (line, text) in hits {
                    offenders.push(format!("  {rel}:{line}: {text}"));
                }
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "these reader-facing pages name the dead crate `delonix-seiva`, which was \
         renamed `seiva` by commit fbad8d5 and whose 0.1.0 is yanked — a reader who \
         copies them does not compile:\n{}\n\nIf a page names it as a dated record \
         rather than as current API, add its path to EXEMPT in this test and say why.",
        offenders.join("\n")
    );

    // The exemption list is not a dumping ground: every entry must still be
    // earning its place, or it is hiding a page nobody checks any more.
    let unused: Vec<&str> = EXEMPT
        .iter()
        .copied()
        .filter(|p| !exempt_seen.contains(p))
        .collect();
    assert!(
        unused.is_empty(),
        "EXEMPT lists path(s) that no longer name the old crate at all: {unused:?} — \
         drop them, so the list keeps meaning \"these pages name it on purpose\""
    );
}
