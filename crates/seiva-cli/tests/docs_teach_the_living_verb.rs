//! ADR 0056 D4 renamed the canonical pair: `seiva module split` / `module merge`
//! became **`seiva service add`** / **`seiva service remove`**, because "split"
//! named a division that does not happen — the module keeps running in the
//! monolith, and what appears is `apps/<name>-service`.
//!
//! The old spellings keep working for one minor version, so nothing breaks the
//! day a page drifts. That is exactly why a gate is needed: a deprecated command
//! that still works is a deprecation nobody notices, and a reader who copies the
//! old spelling gets a warning on stderr for a line a maintained page told them
//! to type.
//!
//! The rule is **not** "the string never appears". Some pages name it on
//! purpose: an ADR is a dated record of what was decided (ADR 0056 D4 itself
//! quotes the old verb to explain the rename), the audits and the progress log
//! were written as things happened, a release page records the release that
//! shipped it, and the Studio diagrams are a drawing confirmed at one commit.
//! Those are exempt. Everywhere else — reference, guides, tutorials, topics —
//! the page teaches the tool as it is today, so the dead verb there is simply
//! wrong.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Pages that name the old verb as a RECORD, not as the way to do it today. A
/// path here matches by prefix, relative to `docs/`.
///
/// `audits/` and `releases/` are deliberately absent: neither names the verb
/// today, and the gate refuses an exemption nobody is using, so adding them
/// "for safety" fails this test rather than silently covering pages nobody
/// checks. They belong here the day a page under them names it.
const EXEMPT: [&str; 3] = [
    // Dated decision records; ADR 0056 D4 is where the rename is decided.
    "adr/",
    // The progress log, written as it happened.
    "progress",
    // A drawing from the architecture Studio, confirmed at one commit; its
    // `.table.md` is its caption, not a page a reader copies commands from.
    "diagrams/",
];

/// The spellings a page must no longer teach, and what replaced each.
const RETIRED: [(&str, &str); 2] = [
    ("seiva module split", "seiva service add"),
    ("seiva module merge", "seiva service remove"),
];

/// Words that mark a line as *documenting* the deprecation rather than teaching
/// the verb, in either of the site's languages. A line carrying one of these has
/// already told the reader the spelling is on its way out, which is the whole
/// point of the gate; the CLI reference must be able to say so on the page that
/// is most likely to drift, instead of being exempted wholesale.
const SAYS_IT_IS_DEPRECATED: [&str; 2] = ["deprecat", "deprecia"];

/// What `line` teaches that it should not, and the living spelling, if anything.
fn teaches_a_retired_verb(line: &str) -> Option<(&'static str, &'static str)> {
    let lower = line.to_lowercase();
    if SAYS_IT_IS_DEPRECATED.iter().any(|w| lower.contains(w)) {
        return None;
    }
    RETIRED.into_iter().find(|(old, _)| line.contains(old))
}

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
fn reader_facing_pages_teach_the_living_verb() {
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
        let hits: Vec<String> = body
            .lines()
            .enumerate()
            .filter_map(|(i, line)| {
                teaches_a_retired_verb(line)
                    .map(|(_, new)| format!("  {rel}:{}: {} → `{new}`", i + 1, line.trim()))
            })
            .collect();
        if hits.is_empty() {
            continue;
        }
        match EXEMPT.iter().find(|p| rel.starts_with(**p)) {
            Some(prefix) => {
                exempt_seen.insert(*prefix);
            }
            None => offenders.extend(hits),
        }
    }

    assert!(
        offenders.is_empty(),
        "these reader-facing pages teach a verb ADR 0056 D4 retired. The old \
         spelling still works, so nothing fails — a reader simply gets a \
         deprecation warning for a line this documentation told them to \
         type:\n{}\n\nIf a page names it as a dated record rather than as the way \
         to do it today, add its path to EXEMPT in this test and say why.",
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
        "EXEMPT lists path(s) that no longer name a retired verb at all: \
         {unused:?} — drop them, so the list keeps meaning \"these pages name it \
         on purpose\""
    );
}

#[test]
fn the_exemption_for_a_deprecation_notice_is_narrow() {
    // Teaching it: caught.
    assert!(teaches_a_retired_verb("$ seiva module split polls").is_some());
    assert!(teaches_a_retired_verb("Run `seiva module merge orders` to undo.").is_some());
    // Documenting that it is deprecated: not caught, in either language.
    assert!(
        teaches_a_retired_verb("`seiva module split` is deprecated; use `seiva service add`.")
            .is_none()
    );
    assert!(
        teaches_a_retired_verb("O `seiva module split` está depreciado (ADR 0056 D4).").is_none()
    );
    // And the living spelling is never an offence.
    assert!(teaches_a_retired_verb("$ seiva service add polls").is_none());
    assert!(teaches_a_retired_verb("$ seiva service remove polls").is_none());
    // The replacement a reader is sent to is the right one.
    assert_eq!(
        teaches_a_retired_verb("$ seiva module split polls").map(|(_, new)| new),
        Some("seiva service add")
    );
    assert_eq!(
        teaches_a_retired_verb("$ seiva module merge polls").map(|(_, new)| new),
        Some("seiva service remove")
    );
}

#[test]
fn the_gate_knows_what_it_is_looking_for() {
    // A gate whose needle list went empty would pass over every page in silence.
    assert!(!RETIRED.is_empty(), "the gate has nothing to look for");
    for (old, new) in RETIRED {
        assert!(old.starts_with("seiva "), "{old}");
        assert!(new.starts_with("seiva "), "{new}");
        assert_ne!(old, new);
    }
}
