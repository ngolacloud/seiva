//! CI gate: no documentation page links to a path outside `docs/`.
//!
//! A relative link like `../../crates/seiva-ports/src/lib.rs` reads as if it
//! pointed at the source, and in a local editor it does. In the **published**
//! site it is a 404: mkdocs only copies `docs/`, so the target was never there.
//! `mkdocs build` says so — "is not found among documentation files" — but that
//! build runs only in `pages.yml`, which triggers on a push to `main`, never on a
//! pull request. So the warning appeared after the merge, where nobody was
//! looking, and the pattern spread: measured on 2026-12-16 there were ten such
//! links across six pages, and five of them had been added the night before, by
//! copying three that were already there.
//!
//! The fix is a `https://github.com/.../blob/main/...` URL, which works in both
//! places. This test keeps it that way, inside `cargo test --workspace`, which
//! every pull request runs.

use std::path::{Component, Path, PathBuf};

fn docs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs")
}

/// Every `.md` file under `docs/`, recursively.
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

/// Normalises `base/target`, resolving `..` lexically, and reports whether the
/// result climbs above `base`'s own root — i.e. escapes the site.
fn escapes(page_dir: &Path, target: &str) -> bool {
    let mut depth: i32 = 0;
    for component in Path::new(target).components() {
        match component {
            Component::ParentDir => depth -= 1,
            Component::CurDir => {}
            _ => depth += 1,
        }
        // How far the page itself sits below `docs/` offsets the climb.
        if depth + depth_below_docs(page_dir) < 0 {
            return true;
        }
    }
    false
}

/// How many directories separate `page_dir` from `docs/` itself.
fn depth_below_docs(page_dir: &Path) -> i32 {
    let docs = docs_dir();
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let (page, root) = (canon(page_dir), canon(&docs));
    page.strip_prefix(&root)
        .map(|rest| rest.components().count() as i32)
        .unwrap_or(0)
}

#[test]
fn no_page_links_outside_the_published_site() {
    let docs = docs_dir();
    let mut pages = Vec::new();
    markdown_pages(&docs, &mut pages);

    // Guard against a silently-empty scan that would make this gate vacuous.
    assert!(
        pages.len() >= 100,
        "expected to discover the documentation pages under {}, found {}",
        docs.display(),
        pages.len()
    );

    let mut problems = Vec::new();
    for page in &pages {
        let text = std::fs::read_to_string(page).expect("read page");
        let dir = page.parent().expect("page has a parent");
        // Markdown inline links: `](target)`. Only relative ones can escape; an
        // `http(s)://` or anchor target is somebody else's problem.
        for part in text.split("](").skip(1) {
            let Some(target) = part.split(')').next() else {
                continue;
            };
            if !target.starts_with("../") {
                continue;
            }
            if escapes(dir, target) {
                let name = page.strip_prefix(&docs).unwrap_or(page);
                problems.push(format!(
                    "{}: links `{target}`, which resolves outside docs/ and is a 404 in the \
                     published site. Use a https://github.com/ngolacloud/seiva/blob/main/… URL.",
                    name.display()
                ));
            }
        }
    }

    assert!(
        problems.is_empty(),
        "{} documentation link(s) point outside the published site:\n{}",
        problems.len(),
        problems.join("\n")
    );
}
