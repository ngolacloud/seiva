//! `seiva module reshape <m> --to lite|layered` (ADR 0058): converts a module
//! between its two shapes — five layer crates, or one crate whose five layers are
//! Rust modules — together with every workspace member that depends on it.
//!
//! The conversion is computed whole, in memory, before anything is written
//! ([`plan`]); a construct the rewrite cannot carry over faithfully is refused
//! with the file and the reason, never half-converted. What it rewrites:
//!
//! - **paths**, in code and comments but never inside string or char literals:
//!   `crate::domain` ↔ `<m>_domain`; inside a layer, its own `crate::` ↔
//!   `crate::<layer>::`; `super::<layer>` from a layer's top file; `$crate`;
//! - **`include_str!`/`include_bytes!`/`include!` paths** of a layer's top file,
//!   which moves one directory deeper or shallower;
//! - **manifests**: layered → lite is the union of the five; lite → layered gives
//!   each layer the crates its source names (the scanner `seiva lint` uses), its
//!   sibling layers by path, and every crate no layer names — the ones only a
//!   macro expansion reaches, like `axum` behind `#[seiva::controller]` — to
//!   `interface`, the transport shell. A feature goes to the one layer that holds
//!   its dependencies and names it in `cfg(feature = ..)`;
//! - **consumers**: the app, a split service, another module — their dependency
//!   lines, feature references and `<m>::<layer>::` ↔ `<m>_<layer>::` paths.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use seiva_cli::scaffold::ModuleShape;

/// The five layers, in dependency order.
pub const LAYERS: [&str; 5] = [
    "facade",
    "domain",
    "application",
    "infrastructure",
    "interface",
];

/// Everything a reshape writes and removes, computed before any write.
#[derive(Debug, Default)]
pub struct Plan {
    /// Files to write (created or replaced), relative to the project root.
    pub writes: Vec<(PathBuf, String)>,
    /// Files to remove, relative to the project root.
    pub removes: Vec<PathBuf>,
    /// Directories to remove once emptied, deepest first.
    pub remove_dirs: Vec<PathBuf>,
    /// What the user should know: where a macro-only crate went, a dropped
    /// dev-dependency.
    pub notes: Vec<String>,
    /// lite → layered: the layer each of the module's features went to, so a
    /// consumer's `"<m>/<feature>"` becomes `"<m>-<layer>/<feature>"`.
    feature_homes: BTreeMap<String, &'static str>,
}

// --- text: literal mask and path rewriting --------------------------------

/// A byte mask over `text`: `true` where a path may be rewritten (code and
/// comments), `false` inside a string, raw-string, byte-string or char literal.
fn rewritable(text: &str) -> Vec<bool> {
    let b = text.as_bytes();
    let mut mask = vec![true; b.len()];
    let mut i = 0;
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut depth = 0usize;
            while i < b.len() {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    depth = depth.saturating_sub(1);
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
        } else if (c == b'r' || c == b'b')
            && (i == 0 || !ident(b[i - 1]))
            && raw_string_start(b, i).is_some()
        {
            let (hashes, quote) = raw_string_start(b, i).unwrap();
            let mut j = quote + 1;
            while j < b.len() {
                if b[j] == b'"' && (0..hashes).all(|h| b.get(j + 1 + h) == Some(&b'#')) {
                    j += 1 + hashes;
                    break;
                }
                j += 1;
            }
            mask[i..j.min(b.len())].iter_mut().for_each(|m| *m = false);
            i = j;
        } else if c == b'"' {
            let start = i;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            mask[start..i.min(b.len())]
                .iter_mut()
                .for_each(|m| *m = false);
        } else if c == b'\'' {
            // 'x', '\n', '\u{..}' are literals; 'a (a lifetime) is code.
            if b.get(i + 1) == Some(&b'\\') {
                let start = i;
                i += 2;
                while i < b.len() && b[i] != b'\'' {
                    i += 1;
                }
                i += 1;
                mask[start..i.min(b.len())]
                    .iter_mut()
                    .for_each(|m| *m = false);
            } else if let Some(len) = char_literal_len(text, i) {
                mask[i..i + len].iter_mut().for_each(|m| *m = false);
                i += len;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    mask
}

/// `r"`, `r#"`, `br"`, `br#"` at `i`: (number of hashes, index of the quote).
fn raw_string_start(b: &[u8], i: usize) -> Option<(usize, usize)> {
    let mut j = i;
    if b[j] == b'b' {
        j += 1;
    }
    if b.get(j) != Some(&b'r') {
        return None;
    }
    j += 1;
    let mut hashes = 0;
    while b.get(j) == Some(&b'#') {
        hashes += 1;
        j += 1;
    }
    (b.get(j) == Some(&b'"')).then_some((hashes, j))
}

/// The byte length of a one-character literal `'x'` starting at `i`, if it is one.
fn char_literal_len(text: &str, i: usize) -> Option<usize> {
    let rest = &text[i + 1..];
    let ch = rest.chars().next()?;
    let after = 1 + ch.len_utf8();
    (text.as_bytes().get(i + after) == Some(&b'\'')).then_some(after + 1)
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Replaces every occurrence of `from` that starts a path (not preceded by an
/// identifier character, `::` or `$` — unless `from` itself starts with `$`) and
/// ends at an identifier boundary, outside literals. Pure.
pub fn replace_path(text: &str, from: &str, to: &str) -> String {
    let mask = rewritable(text);
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut i = 0;
    while let Some(off) = text[i..].find(from) {
        let at = i + off;
        let end = at + from.len();
        let before_ok = at == 0
            || from.starts_with('$')
            || !(is_ident_byte(b[at - 1])
                || b[at - 1] == b'$'
                || (at >= 2 && &b[at - 2..at] == b"::"));
        // A pattern ending in `::` or `{` is followed by an identifier by design.
        let ends_open = !from.as_bytes().last().copied().is_some_and(is_ident_byte);
        let after_ok = ends_open || end >= b.len() || !is_ident_byte(b[end]);
        let in_code = mask[at..end].iter().all(|m| *m);
        if before_ok && after_ok && in_code {
            out.push_str(&text[last..at]);
            out.push_str(to);
            last = end;
        }
        i = at + from.len().max(1);
    }
    out.push_str(&text[last..]);
    out
}

/// Whether `needle` occurs in code or comments (outside literals) at a path start.
pub fn has_path(text: &str, needle: &str) -> bool {
    replace_path(text, needle, "\u{0}") != text
}

/// The `"…"` argument of each `include_str!`/`include_bytes!`/`include!` call in
/// code, as byte ranges of the literal's contents.
fn include_literals(text: &str) -> Vec<(usize, usize)> {
    let mask = rewritable(text);
    let mut out = Vec::new();
    for mac in ["include_str!", "include_bytes!", "include!"] {
        let mut from = 0;
        while let Some(off) = text[from..].find(mac) {
            let at = from + off;
            from = at + mac.len();
            if !mask[at] {
                continue;
            }
            let rest = &text[from..];
            let Some(open) = rest.find('(') else { continue };
            let after = rest[open + 1..].trim_start();
            if let Some(lit) = after.strip_prefix('"') {
                let start = text.len() - lit.len();
                if let Some(close) = lit.find('"') {
                    out.push((start, start + close));
                }
            }
        }
    }
    out.sort();
    out
}

/// Rewrites a layer's top file's include paths for a move one directory deeper
/// (`deeper`, lite → layered: `../x` → `../../x`) or shallower.
fn shift_includes(text: &str, file: &str, deeper: bool) -> Result<String, String> {
    let mut out = text.to_owned();
    for (start, end) in include_literals(text).into_iter().rev() {
        let path = &text[start..end];
        let shifted = if deeper {
            path.starts_with("../").then(|| format!("../{path}"))
        } else {
            path.strip_prefix("../")
                .filter(|p| p.starts_with("../"))
                .map(str::to_owned)
        };
        match shifted {
            Some(p) => out.replace_range(start..end, &p),
            None if path.starts_with('/') => {}
            None => {
                return Err(format!(
                    "{file}: `include…!(\"{path}\")` points inside the layer's own source \
                     directory, which this reshape does not move file by file; move that \
                     file beside `seed/` (outside `src/`) and include it from there"
                ))
            }
        }
    }
    Ok(out)
}

/// Constructs a path rewrite cannot carry over, refused before any write.
fn refuse_common(text: &str, file: &str) -> Result<(), String> {
    for (needle, why) in [
        ("#[path", "a `#[path = ..]` module location"),
        ("#[macro_export]", "a `#[macro_export]` macro (it lives at the crate root, so its path changes with the shape)"),
        ("extern crate", "an `extern crate`"),
    ] {
        let mask = rewritable(text);
        if let Some(at) = text.find(needle) {
            if mask[at] && !in_comment(text, at) {
                return Err(format!("{file}: {why} — convert it by hand, then reshape"));
            }
        }
    }
    Ok(())
}

/// Whether byte `at` sits in a `//` comment on its line (enough for the refusals).
fn in_comment(text: &str, at: usize) -> bool {
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    text[line_start..at].contains("//")
}

// --- per-file rewrites ------------------------------------------------------

/// Lite → layered, one file of layer `layer` at module depth `depth` (0 = the
/// layer's top file): `crate::<layer>` → `crate`, `crate::<other>` → `<m>_<other>`,
/// and the `super::` chain that climbs to the crate root likewise.
fn lite_file_to_layered(
    snake: &str,
    layer: &str,
    depth: usize,
    text: &str,
    file: &str,
) -> Result<String, String> {
    refuse_common(text, file)?;
    if has_path(text, "crate::{") || (depth == 0 && has_path(text, "super::{")) {
        return Err(format!(
            "{file}: a `crate::{{..}}` group names several layers in one `use`; split it \
             into one `use crate::<layer>::..;` per layer, then reshape"
        ));
    }
    let mut out = text.to_owned();
    let climb = "super::".repeat(depth + 1);
    for other in LAYERS {
        let target = if other == layer {
            "crate".to_owned()
        } else {
            format!("{snake}_{other}")
        };
        out = replace_path(&out, &format!("{climb}{other}"), &target);
        out = replace_path(
            &out,
            &format!("$crate::{other}"),
            &if other == layer {
                "$crate".to_owned()
            } else {
                format!("::{snake}_{other}")
            },
        );
        out = replace_path(&out, &format!("crate::{other}"), &target);
        if other != layer {
            // `use crate::domain;` brought `domain` into scope; keep that name.
            out = out.replace(
                &format!("use {snake}_{other};"),
                &format!("use {snake}_{other} as {other};"),
            );
        }
    }
    if out.contains("use crate;") {
        return Err(format!(
            "{file}: `use crate::{layer};` names the layer itself, which has no layered \
             equivalent; remove it, then reshape"
        ));
    }
    if depth == 0 {
        out = shift_includes(&out, file, true)?;
    }
    Ok(out)
}

/// The inner attributes a layer crate's `lib.rs` may carry into a module file.
const MODULE_INNER_ATTRS: [&str; 5] = [
    "#![allow(",
    "#![warn(",
    "#![deny(",
    "#![forbid(",
    "#![expect(",
];

/// Layered → lite, one file of layer `layer` at depth `depth` (0 = its `lib.rs`):
/// `crate::` → `crate::<layer>::`, `<m>_<other>` → `crate::<other>`.
fn layered_file_to_lite(
    snake: &str,
    layer: &str,
    depth: usize,
    text: &str,
    file: &str,
) -> Result<String, String> {
    refuse_common(text, file)?;
    if depth == 0 {
        let mask = rewritable(text);
        let mut from = 0;
        while let Some(off) = text[from..].find("#![") {
            let at = from + off;
            from = at + 3;
            if mask[at]
                && !in_comment(text, at)
                && !MODULE_INNER_ATTRS.iter().any(|a| text[at..].starts_with(a))
            {
                let attr: String = text[at..].chars().take_while(|c| *c != '\n').collect();
                return Err(format!(
                    "{file}: `{attr}` is a crate-level attribute, and a lite module's layer is \
                     not a crate; move it to the lite crate's `src/lib.rs` by hand after the \
                     reshape, or drop it, then reshape"
                ));
            }
        }
    }
    let mut out = replace_path(text, "$crate::", &format!("$crate::{layer}::"));
    out = replace_path(&out, "crate::", &format!("crate::{layer}::"));
    for other in LAYERS {
        out = replace_path(
            &out,
            &format!("{snake}_{other}"),
            &format!("crate::{other}"),
        );
    }
    if depth == 0 {
        out = shift_includes(&out, file, false)?;
    }
    Ok(out)
}

// --- manifests ----------------------------------------------------------------

fn parse_manifest(text: &str, file: &str) -> Result<toml::Table, String> {
    toml::from_str(text).map_err(|e| format!("{file}: not a valid manifest: {e}"))
}

/// Refuses manifest sections a layer split or merge cannot place.
fn refuse_manifest(table: &toml::Table, file: &str) -> Result<(), String> {
    for key in [
        "lib",
        "bin",
        "build-dependencies",
        "target",
        "bench",
        "test",
        "example",
    ] {
        if table.contains_key(key) {
            return Err(format!(
                "{file}: a `[{key}]` section is not something this reshape can place; \
                 remove or move it by hand, then reshape"
            ));
        }
    }
    if table.get("package").and_then(|p| p.get("build")).is_some() {
        return Err(format!(
            "{file}: a build script is not carried over; remove it, then reshape"
        ));
    }
    Ok(())
}

fn render_table(name: &str, table: &toml::Table) -> String {
    let mut out = format!("[{name}]\n");
    for (key, value) in table {
        out.push_str(&format!("{} = {value}\n", toml_key(key)));
    }
    out
}

fn toml_key(key: &str) -> String {
    if key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        key.to_owned()
    } else {
        format!("{:?}", key)
    }
}

/// One declaration for a dependency that two layers declare alike but for its
/// `features`: `infrastructure` asks `seiva` for none and `interface` for `http`, and
/// one crate needs both. `None` when they differ in anything else.
fn union_of_features(a: &toml::Value, b: &toml::Value) -> Option<toml::Value> {
    let split = |value: &toml::Value| {
        let mut table = match value {
            toml::Value::String(_) => toml::Table::from_iter([("version".into(), value.clone())]),
            other => other.as_table()?.clone(),
        };
        let features = match table.remove("features") {
            Some(list) => list.as_array()?.clone(),
            None => Vec::new(),
        };
        Some((table, features))
    };
    let (mut table, mut features) = split(a)?;
    let (other, more) = split(b)?;
    if table != other {
        return None;
    }
    for feature in more {
        if !features.contains(&feature) {
            features.push(feature);
        }
    }
    table.insert("features".into(), toml::Value::Array(features));
    Some(toml::Value::Table(table))
}

fn deps_of<'a>(table: &'a toml::Table, section: &str) -> Option<&'a toml::Table> {
    table.get(section).and_then(|v| v.as_table())
}

/// The dependency names a feature's entries reach (`dep:x`, `x`, `x/f`, `x?/f`)
/// among `deps`, and the other features it enables.
fn feature_parts(
    entries: &[toml::Value],
    deps: &BTreeSet<String>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut reach = BTreeSet::new();
    let mut features = BTreeSet::new();
    for entry in entries.iter().filter_map(|e| e.as_str()) {
        let name = entry
            .trim_start_matches("dep:")
            .split('/')
            .next()
            .unwrap_or_default()
            .trim_end_matches('?');
        if deps.contains(name) {
            reach.insert(name.to_owned());
        } else if !entry.contains('/') {
            features.insert(name.to_owned());
        }
    }
    (reach, features)
}

/// The feature names a source names in `feature = "…"`.
fn cfg_features(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut from = 0;
    while let Some(off) = text[from..].find("feature") {
        let at = from + off;
        from = at + 7;
        let rest = text[from..].trim_start();
        if let Some(rest) = rest.strip_prefix('=') {
            if let Some(lit) = rest.trim_start().strip_prefix('"') {
                if let Some(end) = lit.find('"') {
                    out.insert(lit[..end].to_owned());
                }
            }
        }
    }
    out
}

// --- the module on disk ---------------------------------------------------------

/// One Rust source file of a layer: where it is, where it goes, its depth.
struct LayerFile {
    layer: &'static str,
    from: PathBuf,
    to: PathBuf,
    depth: usize,
    text: String,
}

fn read(root: &Path, rel: &Path) -> Result<String, String> {
    std::fs::read_to_string(root.join(rel)).map_err(|e| format!("reading {}: {e}", rel.display()))
}

/// Every file under `dir` (relative to `root`), sorted.
fn files_under(root: &Path, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let abs = root.join(dir);
    if !abs.is_dir() {
        return Ok(out);
    }
    let mut entries: Vec<_> = std::fs::read_dir(&abs)
        .map_err(|e| format!("reading {}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.file_name()))
        .collect();
    entries.sort();
    for name in entries {
        let rel = dir.join(&name);
        if root.join(&rel).is_dir() {
            out.extend(files_under(root, &rel)?);
        } else {
            out.push(rel);
        }
    }
    Ok(out)
}

/// The module depth of a file at `rel` under a layer's source directory:
/// `x.rs` → 1, `x/mod.rs` → 1, `x/y.rs` → 2.
fn depth_of(rel: &Path) -> usize {
    let parts: Vec<_> = rel.components().collect();
    if rel.file_name().and_then(|n| n.to_str()) == Some("mod.rs") {
        parts.len() - 1
    } else {
        parts.len()
    }
}

/// The workspace members other than the module's own crates, as directories.
fn consumers(root: &Path, module_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let manifest = parse_manifest(&read(root, Path::new("Cargo.toml"))?, "Cargo.toml")?;
    let members = manifest
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(|m| m.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for member in members.iter().filter_map(|m| m.as_str()) {
        if member.contains('*') {
            return Err(format!(
                "Cargo.toml: the workspace member `{member}` is a glob; list the members \
                 explicitly so the reshape can find every crate that depends on the module"
            ));
        }
        let dir = PathBuf::from(member);
        if !dir.starts_with(module_dir) {
            out.push(dir);
        }
    }
    Ok(out)
}

/// The `.rs` files of a consumer crate (everything under its directory but `target/`).
fn consumer_sources(root: &Path, dir: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(files_under(root, dir)?
        .into_iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("rs"))
        .filter(|p| !p.components().any(|c| c.as_os_str() == "target"))
        .collect())
}

/// Builds the whole reshape of `module` to `to`, reading the project at `root`.
///
/// # Errors
///
/// A message naming the file and the construct when the module is already in
/// that shape, is missing, or holds something the rewrite cannot carry over.
pub fn plan(root: &Path, module: &str, to: ModuleShape) -> Result<Plan, String> {
    let module_dir = PathBuf::from(format!("modules/{module}"));
    let toml_path = module_dir.join("module.toml");
    let module_toml = read(root, &toml_path).map_err(|_| {
        format!(
            "`{module}` is not a module of this project (no {})",
            toml_path.display()
        )
    })?;
    let from = seiva_cli::scaffold::module_shape(&module_toml);
    if from == to {
        return Err(format!("`{module}` is already {}", to.as_str()));
    }
    let snake = module.replace('-', "_");
    let mut plan = Plan::default();
    match to {
        ModuleShape::Layered => lite_to_layered(root, module, &snake, &module_dir, &mut plan)?,
        ModuleShape::Lite => layered_to_lite(root, module, &snake, &module_dir, &mut plan)?,
    }
    plan.writes.push((toml_path, with_shape(&module_toml, to)));
    rewire_workspace(root, module, &module_dir, to, &mut plan)?;
    rewire_consumers(root, module, &snake, &module_dir, to, &mut plan)?;
    Ok(plan)
}

/// `module.toml` with `shape = "<to>"`, added after `facade = ..` if absent.
fn with_shape(text: &str, to: ModuleShape) -> String {
    let line = format!("shape = \"{}\"", to.as_str());
    if let Some(existing) = text.lines().find(|l| l.trim_start().starts_with("shape")) {
        return text.replacen(existing, &line, 1);
    }
    let mut out = String::new();
    let mut done = false;
    for l in text.split_inclusive('\n') {
        out.push_str(l);
        if !done && l.trim_start().starts_with("facade") {
            out.push_str(
                "# Layout (ADR 0058): \"lite\" = one crate, the five layers as modules,\n\
                 # the dependency rule checked by `seiva lint`; \"layered\" = five crates.\n",
            );
            out.push_str(&line);
            out.push('\n');
            done = true;
        }
    }
    out
}

fn lite_to_layered(
    root: &Path,
    module: &str,
    snake: &str,
    dir: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    for extra in ["tests", "benches", "examples", "build.rs"] {
        if root.join(dir).join(extra).exists() {
            return Err(format!(
                "{}: `{extra}` would belong to one layer crate, and this reshape cannot \
                 tell which; move or remove it, then reshape",
                dir.join(extra).display()
            ));
        }
    }
    let manifest_path = dir.join("Cargo.toml");
    let manifest_text = read(root, &manifest_path)?;
    let manifest = parse_manifest(&manifest_text, &manifest_path.display().to_string())?;
    refuse_manifest(&manifest, &manifest_path.display().to_string())?;

    // Every source file belongs to a layer, or the reshape refuses.
    let src = dir.join("src");
    let mut files = Vec::new();
    for path in files_under(root, &src)? {
        let rel = path.strip_prefix(&src).unwrap_or(&path).to_path_buf();
        let display = path.display().to_string();
        if rel == Path::new("lib.rs") {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            return Err(format!(
                "{display}: a non-Rust file under `src/` is not carried over; move it \
                 beside `seed/`, then reshape"
            ));
        }
        let first = rel
            .components()
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .unwrap_or_default()
            .to_owned();
        let Some(layer) = LAYERS
            .iter()
            .copied()
            .find(|l| first == *l || first == format!("{l}.rs"))
        else {
            return Err(format!(
                "{display}: belongs to no layer (`seiva lint` reports it as \
                 `lite-unlayered-source`); move it under the layer it serves, then reshape"
            ));
        };
        let under_layer = rel.strip_prefix(layer).ok().map(Path::to_path_buf);
        let (to, depth) = match under_layer {
            None => (dir.join(layer).join("src/lib.rs"), 0),
            Some(inner) if inner == Path::new("mod.rs") => (dir.join(layer).join("src/lib.rs"), 0),
            Some(inner) => (dir.join(layer).join("src").join(&inner), depth_of(&inner)),
        };
        let text = read(root, &path)?;
        files.push(LayerFile {
            layer,
            from: path,
            to,
            depth,
            text,
        });
    }
    for layer in LAYERS {
        if !files.iter().any(|f| f.layer == layer && f.depth == 0) {
            return Err(format!(
                "{}: the `{layer}` layer has no top file",
                src.display()
            ));
        }
    }

    // Which crates, siblings and features each layer names.
    let empty = toml::Table::new();
    let deps = deps_of(&manifest, "dependencies").unwrap_or(&empty);
    let dev = deps_of(&manifest, "dev-dependencies").unwrap_or(&empty);
    let dashed =
        |t: &toml::Table| -> BTreeSet<String> { t.keys().map(|k| k.replace('_', "-")).collect() };
    let declared = dashed(deps);
    let declared_dev = dashed(dev);
    let key_of = |t: &toml::Table, dashed: &str| -> Option<String> {
        t.keys().find(|k| k.replace('_', "-") == dashed).cloned()
    };
    let mut uses: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut dev_uses: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut cfgs: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for f in &files {
        let top = f.depth == 0;
        uses.entry(f.layer)
            .or_default()
            .extend(seiva_cli::lint::lite::source_layer_deps(
                module, f.layer, &f.text, &declared, top,
            ));
        dev_uses.entry(f.layer).or_default().extend(
            seiva_cli::lint::lite::source_layer_deps(module, f.layer, &f.text, &declared_dev, top)
                .into_iter()
                .filter(|d| declared_dev.contains(d)),
        );
        cfgs.entry(f.layer)
            .or_default()
            .extend(cfg_features(&f.text));
    }
    let claimed: BTreeSet<String> = uses.values().flatten().cloned().collect();
    let unclaimed: Vec<String> = declared
        .iter()
        .filter(|d| !claimed.contains(*d))
        .cloned()
        .collect();
    if !unclaimed.is_empty() {
        uses.entry("interface")
            .or_default()
            .extend(unclaimed.iter().cloned());
        plan.notes.push(format!(
            "no layer names {} in its source (a macro expansion reaches it), so it went to \
             `{module}-interface`, the transport shell; move it if another layer needs it",
            unclaimed
                .iter()
                .map(|d| format!("`{d}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let dev_claimed: BTreeSet<String> = dev_uses.values().flatten().cloned().collect();
    for d in declared_dev.iter().filter(|d| !dev_claimed.contains(*d)) {
        plan.notes.push(format!(
            "dev-dependency `{d}` is named by no layer's source; it was dropped"
        ));
    }

    // Features: each to the one layer holding its dependencies and naming it.
    let features = manifest
        .get("features")
        .and_then(|f| f.as_table())
        .cloned()
        .unwrap_or_default();
    let mut layer_features: BTreeMap<&str, toml::Table> = BTreeMap::new();
    // `default` last: it names the features it turns on, which must be placed.
    let mut ordered: Vec<(&String, &toml::Value)> =
        features.iter().filter(|(n, _)| *n != "default").collect();
    ordered.extend(features.iter().filter(|(n, _)| *n == "default"));
    for (name, entries) in ordered {
        let entries = entries.as_array().cloned().unwrap_or_default();
        let (reach, enables) = feature_parts(&entries, &declared);
        let mut homes: BTreeSet<&str> = LAYERS
            .iter()
            .copied()
            .filter(|l| {
                uses.get(l)
                    .is_some_and(|u| reach.iter().any(|d| u.contains(d)))
                    || cfgs.get(l).is_some_and(|c| c.contains(name))
            })
            .collect();
        if name == "default" && reach.is_empty() {
            homes.clear();
            for enabled in &enables {
                homes.extend(
                    layer_features
                        .iter()
                        .filter(|(_, t)| t.contains_key(enabled))
                        .map(|(l, _)| *l),
                );
            }
        }
        if homes.len() != 1 || (!enables.is_empty() && name != "default") {
            return Err(format!(
                "{}: feature `{name}` spans {} layer crate(s) or enables other features; a \
                 reshape cannot split one feature across crates — narrow it to one layer, \
                 then reshape",
                manifest_path.display(),
                homes.len()
            ));
        }
        let home = homes.into_iter().next().unwrap();
        plan.feature_homes.insert(name.clone(), home);
        layer_features
            .entry(home)
            .or_default()
            .insert(name.clone(), toml::Value::Array(entries));
    }

    // The five manifests.
    let package = manifest
        .get("package")
        .and_then(|p| p.as_table())
        .cloned()
        .unwrap_or_default();
    for layer in LAYERS {
        let mut pkg = package.clone();
        pkg.insert(
            "name".into(),
            toml::Value::String(format!("{module}-{layer}")),
        );
        let mut layer_deps = toml::Table::new();
        for name in uses.get(layer).into_iter().flatten() {
            if let Some(sibling) = name
                .strip_prefix(&format!("{module}-"))
                .filter(|s| LAYERS.contains(s))
            {
                let mut path = toml::Table::new();
                path.insert("path".into(), toml::Value::String(format!("../{sibling}")));
                layer_deps.insert(name.clone(), toml::Value::Table(path));
            } else if let Some(key) = key_of(deps, name) {
                layer_deps.insert(key.clone(), deps[&key].clone());
            } else {
                // Another module's layer (`orders::domain` → `orders-domain`) keeps
                // the dependency on that module's crate as the lite manifest spells it.
                let base = name.rsplit_once('-').map(|(b, _)| b).unwrap_or(name);
                if let Some(key) = key_of(deps, base) {
                    layer_deps.insert(key.clone(), deps[&key].clone());
                }
            }
        }
        let mut layer_dev = toml::Table::new();
        for name in dev_uses.get(layer).into_iter().flatten() {
            if let Some(key) = key_of(dev, name) {
                layer_dev.insert(key.clone(), dev[&key].clone());
            }
        }
        let mut text = format!(
            "# Reshaped from the lite `{module}` crate by `seiva module reshape {module} --to \
             layered` (ADR 0058):\n# this layer's dependencies are the crates its source names.\n\n"
        );
        text.push_str(&render_table("package", &pkg));
        if !layer_deps.is_empty() {
            text.push('\n');
            text.push_str(&render_table("dependencies", &layer_deps));
        }
        if !layer_dev.is_empty() {
            text.push('\n');
            text.push_str(&render_table("dev-dependencies", &layer_dev));
        }
        if let Some(feats) = layer_features.get(layer) {
            text.push('\n');
            text.push_str(&render_table("features", feats));
        }
        plan.writes.push((dir.join(layer).join("Cargo.toml"), text));
    }

    for f in &files {
        let display = f.from.display().to_string();
        let text = lite_file_to_layered(snake, f.layer, f.depth, &f.text, &display)?;
        plan.writes.push((f.to.clone(), text));
        plan.removes.push(f.from.clone());
    }
    plan.removes.push(src.join("lib.rs"));
    plan.removes.push(manifest_path);
    for path in files_under(root, &src)? {
        if let Some(parent) = path.parent() {
            if parent != src && !plan.remove_dirs.contains(&parent.to_path_buf()) {
                plan.remove_dirs.push(parent.to_path_buf());
            }
        }
    }
    plan.remove_dirs
        .sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    plan.remove_dirs.push(src);
    Ok(())
}

fn layered_to_lite(
    root: &Path,
    module: &str,
    snake: &str,
    dir: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut merged: BTreeMap<&str, toml::Table> = BTreeMap::new();
    let mut package: Option<toml::Table> = None;
    for layer in LAYERS {
        let layer_dir = dir.join(layer);
        let manifest_path = layer_dir.join("Cargo.toml");
        let display = manifest_path.display().to_string();
        let manifest = parse_manifest(&read(root, &manifest_path)?, &display)?;
        refuse_manifest(&manifest, &display)?;
        if package.is_none() {
            package = manifest.get("package").and_then(|p| p.as_table()).cloned();
        }
        for section in ["dependencies", "dev-dependencies", "features"] {
            let Some(table) = deps_of(&manifest, section) else {
                continue;
            };
            for (key, value) in table {
                if section != "features" && key.starts_with(&format!("{module}-")) {
                    continue;
                }
                if section == "features"
                    && value.as_array().is_some_and(|a| {
                        a.iter()
                            .filter_map(|e| e.as_str())
                            .any(|e| e.contains(&format!("{module}-")))
                    })
                {
                    return Err(format!(
                        "{display}: feature `{key}` forwards to a sibling layer crate; inside one \
                         crate that is the same feature — remove the forwarding, then reshape"
                    ));
                }
                let into = merged.entry(section).or_default();
                match into.get(key) {
                    Some(existing) if existing != value => {
                        if let Some(both) = union_of_features(existing, value) {
                            into.insert(key.clone(), both);
                            continue;
                        }
                        return Err(format!(
                            "{display}: `{key}` in `[{section}]` is `{value}` here and `{existing}` \
                             in another layer; one crate can declare it once — align them, then \
                             reshape"
                        ));
                    }
                    _ => {
                        into.insert(key.clone(), value.clone());
                    }
                }
            }
        }

        for path in files_under(root, &layer_dir)? {
            let rel = path.strip_prefix(&layer_dir).unwrap_or(&path).to_path_buf();
            let display = path.display().to_string();
            if rel == Path::new("Cargo.toml") {
                continue;
            }
            let Ok(inner) = rel.strip_prefix("src") else {
                return Err(format!(
                    "{display}: only `Cargo.toml` and `src/` of a layer crate are carried over; \
                     move or remove it, then reshape"
                ));
            };
            if path.extension().and_then(|e| e.to_str()) != Some("rs")
                || inner == Path::new("main.rs")
                || inner.starts_with("bin")
            {
                return Err(format!(
                    "{display}: a layer crate's `src/` may hold only its library's `.rs` files; \
                     move or remove it, then reshape"
                ));
            }
            let (to, depth) = if inner == Path::new("lib.rs") {
                (dir.join("src").join(format!("{layer}.rs")), 0)
            } else {
                (dir.join("src").join(layer).join(inner), depth_of(inner))
            };
            let text = layered_file_to_lite(snake, layer, depth, &read(root, &path)?, &display)?;
            plan.writes.push((to, text));
            plan.removes.push(path);
        }
        plan.removes.push(manifest_path);
        let mut subdirs: Vec<PathBuf> = files_under(root, &layer_dir)?
            .iter()
            .filter_map(|p| p.parent().map(Path::to_path_buf))
            .collect();
        subdirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        subdirs.dedup();
        plan.remove_dirs
            .extend(subdirs.into_iter().filter(|d| d != &layer_dir));
        plan.remove_dirs.push(layer_dir);
    }

    let mut pkg = package.unwrap_or_default();
    pkg.insert("name".into(), toml::Value::String(module.to_owned()));
    let mut text = format!(
        "# A lite module (ADR 0058), reshaped by `seiva module reshape {module} --to lite`: one\n\
         # crate, so its dependencies are the union of what its five layers need. Which layer\n\
         # may name which crate is checked by `seiva lint` from the source.\n\n"
    );
    text.push_str(&render_table("package", &pkg));
    for section in ["dependencies", "dev-dependencies", "features"] {
        if let Some(table) = merged.get(section).filter(|t| !t.is_empty()) {
            text.push('\n');
            text.push_str(&render_table(section, table));
        }
    }
    plan.writes.push((dir.join("Cargo.toml"), text));
    plan.writes.push((
        dir.join("src/lib.rs"),
        seiva_cli::scaffold::lite_lib_rs(module),
    ));
    Ok(())
}

/// The root `Cargo.toml` members: `"modules/<m>"` ↔ its five layer crates.
fn rewire_workspace(
    root: &Path,
    module: &str,
    dir: &Path,
    to: ModuleShape,
    plan: &mut Plan,
) -> Result<(), String> {
    let text = read(root, Path::new("Cargo.toml"))?;
    let base = dir.display().to_string();
    let mut out = String::new();
    let mut placed = false;
    for line in text.split_inclusive('\n') {
        let indent: String = line
            .chars()
            .take_while(|c| c.is_whitespace() && *c != '\n')
            .collect();
        let member = |path: &str| {
            line.trim() == format!("\"{path}\",") || line.trim() == format!("\"{path}\"")
        };
        match to {
            ModuleShape::Layered if member(&base) => {
                for layer in LAYERS {
                    out.push_str(&format!("{indent}\"{base}/{layer}\",\n"));
                }
                placed = true;
            }
            ModuleShape::Lite if LAYERS.iter().any(|l| member(&format!("{base}/{l}"))) => {
                if !placed {
                    out.push_str(&format!("{indent}\"{base}\",\n"));
                    placed = true;
                }
            }
            _ => out.push_str(line),
        }
    }
    if !placed {
        return Err(format!(
            "Cargo.toml: `{module}`'s workspace member(s) are not listed one per line as \
             `seiva module new` writes them; edit the members list by hand, then reshape"
        ));
    }
    plan.writes.push((PathBuf::from("Cargo.toml"), out));
    Ok(())
}

/// Every other workspace member that depends on the module: its dependency lines,
/// feature references and paths.
fn rewire_consumers(
    root: &Path,
    module: &str,
    snake: &str,
    dir: &Path,
    to: ModuleShape,
    plan: &mut Plan,
) -> Result<(), String> {
    for member in consumers(root, dir)? {
        let manifest_path = member.join("Cargo.toml");
        let Ok(text) = read(root, &manifest_path) else {
            continue;
        };
        let depends = text.lines().any(|l| {
            let key = l.trim_start().split([' ', '=']).next().unwrap_or_default();
            key == module
                || LAYERS
                    .iter()
                    .any(|layer| key == format!("{module}-{layer}"))
        });
        if !depends {
            continue;
        }
        let display = manifest_path.display().to_string();
        // The consumer's sources, rewritten, and the layers they name.
        let mut layers_used = BTreeSet::new();
        for path in consumer_sources(root, &member)? {
            let source = read(root, &path)?;
            let mut out = source.clone();
            match to {
                ModuleShape::Layered => {
                    if has_path(&out, &format!("{snake}::{{")) {
                        return Err(format!(
                            "{}: a `{snake}::{{..}}` group; split it into one `use` per layer, \
                             then reshape",
                            path.display()
                        ));
                    }
                    for layer in LAYERS {
                        let before = out.clone();
                        out = replace_path(
                            &out,
                            &format!("{snake}::{layer}"),
                            &format!("{snake}_{layer}"),
                        );
                        if out != before {
                            layers_used.insert(layer);
                        }
                    }
                    if has_path(&out, &format!("{snake}::")) {
                        return Err(format!(
                            "{}: names `{snake}::` outside a layer path; a layered module has no \
                             crate called `{snake}` — name the layer, then reshape",
                            path.display()
                        ));
                    }
                }
                ModuleShape::Lite => {
                    for layer in LAYERS {
                        out = replace_path(
                            &out,
                            &format!("{snake}_{layer}"),
                            &format!("{snake}::{layer}"),
                        );
                    }
                }
            }
            if out != source {
                plan.writes.push((path, out));
            }
        }
        let rewritten = rewire_manifest(
            &text,
            module,
            dir,
            to,
            &layers_used,
            &plan.feature_homes,
            &display,
        )?;
        plan.writes.push((manifest_path, rewritten));
    }
    Ok(())
}

/// A consumer's `Cargo.toml`, with its dependency on the module in the new shape.
fn rewire_manifest(
    text: &str,
    module: &str,
    dir: &Path,
    to: ModuleShape,
    layers_used: &BTreeSet<&str>,
    feature_homes: &BTreeMap<String, &'static str>,
    file: &str,
) -> Result<String, String> {
    let mut out = String::new();
    let mut lite_placed: BTreeSet<String> = BTreeSet::new();
    let mut section = String::new();
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed.to_owned();
        }
        let key = trimmed.split([' ', '=']).next().unwrap_or_default();
        let indent: String = line
            .chars()
            .take_while(|c| c.is_whitespace() && *c != '\n')
            .collect();
        let path_of = |line: &str| -> Result<String, String> {
            let value = line
                .split_once('=')
                .map(|(_, v)| v.trim())
                .unwrap_or_default();
            let table: toml::Table = toml::from_str(&format!("x = {value}"))
                .map_err(|_| format!("{file}: `{trimmed}` must be a one-line dependency"))?;
            let dep = table["x"].as_table().cloned().unwrap_or_default();
            if dep.keys().any(|k| k != "path") {
                return Err(format!(
                    "{file}: `{trimmed}` carries more than a `path`; the reshape rewrites only \
                     path dependencies — reduce it to `{{ path = .. }}`, then reshape"
                ));
            }
            dep.get("path")
                .and_then(|p| p.as_str())
                .map(str::to_owned)
                .ok_or_else(|| format!("{file}: `{trimmed}` is not a path dependency"))
        };
        match to {
            ModuleShape::Layered if key == module => {
                let base = path_of(trimmed)?;
                if layers_used.is_empty() {
                    return Err(format!(
                        "{file}: depends on `{module}` but its source names no `{module}::<layer>` \
                         path; remove the dependency or name the layer, then reshape"
                    ));
                }
                for layer in layers_used {
                    out.push_str(&format!(
                        "{indent}{module}-{layer} = {{ path = \"{base}/{layer}\" }}\n"
                    ));
                }
            }
            ModuleShape::Lite if LAYERS.iter().any(|l| key == format!("{module}-{l}")) => {
                let path = path_of(trimmed)?;
                let base = path
                    .rsplit_once('/')
                    .map(|(b, _)| b.to_owned())
                    .unwrap_or_else(|| dir.display().to_string());
                if lite_placed.insert(section.clone()) {
                    out.push_str(&format!("{indent}{module} = {{ path = \"{base}\" }}\n"));
                }
            }
            _ => {
                let mut l = line.to_owned();
                if section == "[features]" {
                    match to {
                        ModuleShape::Lite => {
                            for layer in LAYERS {
                                for q in ["", "?"] {
                                    l = l.replace(
                                        &format!("\"{module}-{layer}{q}/"),
                                        &format!("\"{module}{q}/"),
                                    );
                                }
                            }
                        }
                        ModuleShape::Layered => {
                            for (feature, layer) in feature_homes {
                                for q in ["", "?"] {
                                    l = l.replace(
                                        &format!("\"{module}{q}/{feature}\""),
                                        &format!("\"{module}-{layer}{q}/{feature}\""),
                                    );
                                }
                            }
                        }
                    }
                }
                out.push_str(&l);
            }
        }
    }
    Ok(out)
}

/// Applies a plan: writes every file, then removes the old ones and the emptied
/// directories. Writes come first, so a failure part-way leaves the new files
/// beside the old, never neither.
///
/// # Errors
///
/// The first I/O failure, with its path.
pub fn apply(root: &Path, plan: &Plan) -> Result<(), String> {
    for (path, text) in &plan.writes {
        let abs = root.join(path);
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        std::fs::write(&abs, text).map_err(|e| format!("writing {}: {e}", path.display()))?;
    }
    let written: BTreeSet<&PathBuf> = plan.writes.iter().map(|(p, _)| p).collect();
    for path in &plan.removes {
        if !written.contains(path) {
            let _ = std::fs::remove_file(root.join(path));
        }
    }
    for dir in &plan.remove_dirs {
        let _ = std::fs::remove_dir(root.join(dir));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_rewritten_in_code_and_comments_but_not_in_literals() {
        let text = "use crate::domain::Record; // see crate::domain\n\
                    const S: &str = \"crate::domain\";\n\
                    const R: &str = r#\"crate::domain\"#;\n\
                    fn f<'a>(x: &'a str) -> char { let _ = super::crate::domain; 'c' }\n\
                    use my_crate::domain;\n";
        let out = replace_path(text, "crate::domain", "notes_domain");
        assert!(
            out.starts_with("use notes_domain::Record; // see notes_domain\n"),
            "{out}"
        );
        assert!(out.contains("\"crate::domain\""));
        assert!(out.contains("r#\"crate::domain\"#"));
        assert!(
            out.contains("super::crate::domain"),
            "not a path start: {out}"
        );
        assert!(out.contains("my_crate::domain"), "not a path start: {out}");
    }

    #[test]
    fn a_lite_layer_file_becomes_a_layer_crate_and_back() {
        let lite = "use crate::domain::{Record, RecordRepository};\n\
                    use crate::facade::Notes;\n\
                    use crate::application::helper;\n\
                    const SEED: &str = include_str!(\"../seed/record.csv\");\n";
        let layered = lite_file_to_layered("notes", "application", 0, lite, "f").unwrap();
        assert_eq!(
            layered,
            "use notes_domain::{Record, RecordRepository};\n\
             use notes_facade::Notes;\n\
             use crate::helper;\n\
             const SEED: &str = include_str!(\"../../seed/record.csv\");\n"
        );
        let back = layered_file_to_lite("notes", "application", 0, &layered, "f").unwrap();
        assert_eq!(back, lite, "the round trip is exact");
    }

    #[test]
    fn a_nested_file_climbs_to_the_crate_root_by_its_depth() {
        let text = "use super::super::domain::Record;\nuse super::Sibling;\n";
        let out = lite_file_to_layered("notes", "application", 1, text, "f").unwrap();
        assert_eq!(out, "use notes_domain::Record;\nuse super::Sibling;\n");
    }

    #[test]
    fn what_cannot_be_carried_over_is_refused_with_its_file() {
        let group = lite_file_to_layered(
            "notes",
            "interface",
            0,
            "use crate::{facade::X, application::Y};",
            "src/interface.rs",
        );
        assert!(group.unwrap_err().contains("src/interface.rs"));
        let inside = lite_file_to_layered(
            "notes",
            "domain",
            0,
            "const X: &str = include_str!(\"data.txt\");",
            "src/domain.rs",
        );
        assert!(inside.unwrap_err().contains("include"));
        let attr = layered_file_to_lite("notes", "facade", 0, "#![no_std]\n", "facade/src/lib.rs");
        assert!(attr.unwrap_err().contains("crate-level attribute"));
        assert!(
            layered_file_to_lite("notes", "facade", 0, "#![allow(async_fn_in_trait)]\n", "f")
                .is_ok()
        );
        let path = lite_file_to_layered("notes", "domain", 0, "#[path = \"x.rs\"]\nmod x;", "f");
        assert!(path.is_err());
        // In a comment it is prose, not a construct.
        assert!(lite_file_to_layered("notes", "domain", 0, "// no #[path] here\n", "f").is_ok());
    }

    #[test]
    fn layers_that_differ_only_in_features_share_one_declaration() {
        let value = |text: &str| toml::from_str::<toml::Table>(text).expect("toml")["d"].clone();
        assert_eq!(
            union_of_features(
                &value("d = \"0.5\""),
                &value("d = { version = \"0.5\", features = [\"http\"] }")
            ),
            Some(value("d = { version = \"0.5\", features = [\"http\"] }"))
        );
        assert_eq!(
            union_of_features(
                &value("d = { version = \"0.5\", default-features = false }"),
                &value("d = \"0.5\"")
            ),
            None,
            "turning the default features off is a decision, not a detail"
        );
    }

    #[test]
    fn a_feature_is_read_from_cfg_and_its_dependencies() {
        assert_eq!(
            cfg_features("#[cfg(feature = \"dorm\")]\n#[cfg(any(feature=\"x\", test))]"),
            ["dorm", "x"].into_iter().map(String::from).collect()
        );
        let deps: BTreeSet<String> = ["dorm-core".to_owned()].into();
        let entries = vec![
            toml::Value::String("dep:dorm-core".into()),
            toml::Value::String("extra".into()),
        ];
        let (reach, enables) = feature_parts(&entries, &deps);
        assert_eq!(reach, ["dorm-core".to_owned()].into());
        assert_eq!(enables, ["extra".to_owned()].into());
    }
}
