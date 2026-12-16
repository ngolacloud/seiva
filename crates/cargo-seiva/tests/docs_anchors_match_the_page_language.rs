//! Nine links on the Portuguese pages pointed at the slug of the **English**
//! heading (`#read-only-mode`, `#pagination`, `#updating-rows`, …) while the
//! Portuguese page they opened has that heading translated. Nothing broke
//! loudly: the page loaded, the browser found no such anchor, and the reader
//! landed at the top with no sign that the section they wanted was further
//! down. A translated site grows this defect every time a heading is
//! translated and a link is not.
//!
//! The gate is deliberately one-sided. To ACCUSE a link it must find the
//! anchor among the headings of the sibling page in the OTHER language and
//! among none of the headings of the page it actually opens — a positive match
//! on the wrong side. An anchor this test cannot derive is simply not
//! accused. That keeps a heading with a character the slug rule below does not
//! model from ever producing a false accusation: it produces silence instead.
//! A lint that cries wolf teaches people to ignore it (ADR 0029).
//!
//! The slug rule was not invented. It was checked against the `id=` attributes
//! of every heading in the generated site — 324 pages, 0 divergences — before
//! this test was written. Note what that measurement settled: the slug strips
//! accents, so the anchor is `#modo-so-leitura` and NOT `#modo-só-leitura`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Accented letters that appear in this site's headings, and what the slug
/// rule reduces each to. Measured, not guessed: these are every non-ASCII
/// letter in any heading under `docs/`. `ª`/`º` are here because compatibility
/// normalisation folds them to `a`/`o`. Every other non-ASCII character in a
/// heading (dashes, arrows, emoji) is dropped, which is what the real rule does
/// to them too.
const FOLD: [(char, char); 14] = [
    ('á', 'a'),
    ('à', 'a'),
    ('â', 'a'),
    ('ã', 'a'),
    ('ª', 'a'),
    ('é', 'e'),
    ('ê', 'e'),
    ('í', 'i'),
    ('ó', 'o'),
    ('ô', 'o'),
    ('õ', 'o'),
    ('º', 'o'),
    ('ú', 'u'),
    ('ç', 'c'),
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

/// The heading text as it reaches the slug rule: inline code markers and
/// emphasis gone, link syntax reduced to its label.
fn heading_text(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // `[label](target)` keeps only the label.
            '[' => {
                for inner in chars.by_ref() {
                    if inner == ']' {
                        break;
                    }
                    text.push(inner);
                }
                if chars.peek() == Some(&'(') {
                    chars.next();
                    for inner in chars.by_ref() {
                        if inner == ')' {
                            break;
                        }
                    }
                }
            }
            '`' | '*' => {}
            _ => text.push(c),
        }
    }
    text
}

fn slug(raw: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for c in heading_text(raw).chars() {
        let folded = FOLD
            .iter()
            .find(|(from, _)| *from == c)
            .map(|(_, to)| *to)
            .unwrap_or_else(|| c.to_ascii_lowercase());
        if folded.is_ascii_alphanumeric() || folded == '_' {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(folded);
        } else if folded.is_whitespace() || folded == '-' {
            pending_dash = true;
        }
        // Everything else — punctuation, arrows, emoji — is dropped, and does
        // NOT start a dash run, exactly as the real rule does.
    }
    out
}

/// Every heading id of a page, in document order, with duplicates suffixed the
/// way the renderer suffixes them. `## Heading {#explicit}` keeps its explicit
/// id: the Portuguese pages use that to hold an English anchor stable.
fn heading_ids(body: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut in_fence = false;
    for line in body.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let trimmed = line.trim_end();
        if !trimmed.starts_with('#') {
            continue;
        }
        let Some(rest) = trimmed.trim_start_matches('#').strip_prefix(' ') else {
            continue;
        };
        let rest = rest.trim();
        let base = match (rest.rfind("{#"), rest.ends_with('}')) {
            (Some(at), true) => rest[at + 2..rest.len() - 1].to_owned(),
            _ => slug(rest),
        };
        if base.is_empty() {
            continue;
        }
        let seen = ids
            .iter()
            .filter(|id| **id == base || id.starts_with(&format!("{base}_")))
            .count();
        ids.push(if seen == 0 {
            base
        } else {
            format!("{base}_{seen}")
        });
    }
    ids
}

/// The page a relative link opens, in the same language as the page it is on.
fn resolve(from: &Path, target: &str, pt: bool) -> Option<PathBuf> {
    let mut path = from.parent()?.to_path_buf();
    for part in target.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                path.pop();
            }
            other => path.push(other),
        }
    }
    if pt {
        let translated = path.with_extension("pt.md");
        if translated.exists() {
            return Some(translated);
        }
    }
    path.exists().then_some(path)
}

#[test]
fn a_translated_page_never_links_to_the_other_languages_anchor() {
    let docs = docs_dir();
    let mut pages = Vec::new();
    markdown_pages(&docs, &mut pages);
    pages.sort();
    assert!(
        pages.len() >= 100,
        "expected to walk the documentation tree under {}, found {} page(s) — \
         did the directory move? This test would otherwise pass vacuously",
        docs.display(),
        pages.len()
    );

    let mut checked = 0usize;
    let mut offenders = Vec::new();

    for page in &pages {
        let body = std::fs::read_to_string(page).expect("read a documentation page");
        let pt = page.to_string_lossy().ends_with(".pt.md");
        for (lineno, line) in body.lines().enumerate() {
            for link in line.split("](").skip(1) {
                let Some(end) = link.find(')') else { continue };
                let target = &link[..end];
                let Some((file, anchor)) = target.split_once('#') else {
                    continue;
                };
                if target.contains("://") {
                    continue;
                }
                // `](#section)` opens this very page; `](other.md#section)`
                // opens another one. Both can name the wrong language.
                let opened = if file.is_empty() {
                    page.clone()
                } else if file.ends_with(".md") {
                    match resolve(page, file, pt) {
                        Some(path) => path,
                        None => continue,
                    }
                } else {
                    continue;
                };
                let opened_body = std::fs::read_to_string(&opened).expect("read the linked page");
                let here: BTreeSet<String> = heading_ids(&opened_body).into_iter().collect();
                checked += 1;
                if here.contains(anchor) {
                    continue;
                }
                // Not here. Only accuse when the SIBLING page in the other
                // language does have it — a positive match on the wrong side.
                let sibling = if pt {
                    opened.to_string_lossy().replace(".pt.md", ".md").into()
                } else {
                    opened.with_extension("pt.md")
                };
                let Ok(sibling_body) = std::fs::read_to_string::<PathBuf>(sibling) else {
                    continue;
                };
                if heading_ids(&sibling_body).iter().any(|id| id == anchor) {
                    let rel = page.strip_prefix(&docs).unwrap().display();
                    offenders.push(format!(
                        "  {rel}:{}: links to `{target}`, but `#{anchor}` is a heading of the \
                         {} page only",
                        lineno + 1,
                        if pt { "English" } else { "Portuguese" }
                    ));
                }
            }
        }
    }

    // Without this the walk could find pages, match no link at all, and pass.
    assert!(
        checked >= 25,
        "expected to check many internal links with anchors, checked {checked} — \
         the link scan stopped matching and this test is vacuous (the site had 30 \
         such links when this gate was written: 22 cross-page, 8 same-page)"
    );

    assert!(
        offenders.is_empty(),
        "these links point at the heading of the page in the OTHER language, so the \
         reader lands at the top of the page instead of the section:\n{}\n\nRead the \
         destination page's own headings and link to its own anchor.",
        offenders.join("\n")
    );
}
