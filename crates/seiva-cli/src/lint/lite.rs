//! The layer rule for a **lite** module (ADR 0058): one crate whose five layers
//! are Rust modules (`src/facade.rs`, `src/domain.rs`, …), not five crates.
//!
//! A layered module's rule is read from five manifests: which crates each layer
//! crate *declares*. A lite crate has one manifest for all five layers, so the
//! manifest says nothing about which layer uses what. This scanner reads the
//! layer's SOURCE instead and reports the same thing a manifest would: the crates
//! and sibling layers the layer's code names by path. It then hands those names to
//! the unchanged rule ([`crate::lint::check_layers`], the neutrality gate), spelled the
//! way a layered module would declare them — `super::domain` reads as
//! `<module>-domain`, `axum::Router` as `axum` — so the two shapes are held
//! to one rule, not two that can drift.
//!
//! **What this does not see**, recorded in ADR 0058 so nobody reads more into a
//! green lint than it proves: names that reach a layer only through a macro
//! expansion, a glob import (`use super::*;` then `domain::X`) re-exported under
//! another name, or a crate imported under an alias in one file and used in
//! another. A layered module's compiler refuses those; a lite module's lint can be
//! walked around by someone trying. It catches the honest mistake — the reason a
//! lite module exists is that it is small enough for review to cover the rest.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::{LintError, Violation, LAYERS};

/// One token of Rust source, as much as the path scan needs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    /// `::`
    PathSep,
    Punct(char),
}

/// Tokenises Rust source, dropping comments, string/char literals and lifetimes.
/// Not a full lexer: enough that `"http://x"` or `// super::domain` is not read as
/// a path, which is the false positive a line-oriented grep would give.
fn tokens(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            // Block comments nest in Rust.
            let mut depth = 0usize;
            while i < chars.len() {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
        } else if c == 'r' && (next == Some('"') || next == Some('#')) && is_raw_string(&chars, i) {
            // r"…", r#"…"#: skip to the matching quote-and-hashes.
            let mut j = i + 1;
            let mut hashes = 0;
            while chars.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            j += 1; // the opening quote
            while j < chars.len() {
                if chars[j] == '"' && (0..hashes).all(|h| chars.get(j + 1 + h) == Some(&'#')) {
                    j += 1 + hashes;
                    break;
                }
                j += 1;
            }
            i = j;
        } else if c == '"' {
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
        } else if c == '\'' {
            // A char literal ('x', '\n', '\u{..}') or a lifetime ('a): skip either.
            if next == Some('\\') {
                i += 2;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
                i += 1;
            } else if chars.get(i + 2) == Some(&'\'') {
                i += 3;
            } else {
                i += 1;
                while i < chars.len() && is_ident_char(chars[i]) {
                    i += 1;
                }
            }
        } else if c == ':' && next == Some(':') {
            out.push(Token::PathSep);
            i += 2;
        } else if is_ident_start(c) {
            let start = i;
            while i < chars.len() && is_ident_char(chars[i]) {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            // `r#type` is the identifier `type`.
            out.push(Token::Ident(ident.trim_start_matches("r#").to_owned()));
        } else if c.is_whitespace() {
            i += 1;
        } else {
            out.push(Token::Punct(c));
            i += 1;
        }
    }
    out
}

fn is_raw_string(chars: &[char], i: usize) -> bool {
    // `r` must start a token (not end `bar`), then `#`* then `"`.
    if i > 0 && is_ident_char(chars[i - 1]) {
        return false;
    }
    let mut j = i + 1;
    while chars.get(j) == Some(&'#') {
        j += 1;
    }
    chars.get(j) == Some(&'"')
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The modules of the framework crate that `text` names, as `seiva::<module>`: from a
/// path (`seiva::http::Valid`), from a group (`use seiva::{http, sqlx::Pool}`), or
/// through an alias (`use seiva as fw`). An item at the root (`seiva::controller`)
/// reads the same way; the rule knows which names are modules it cares about.
#[must_use]
pub fn framework_modules(text: &str) -> BTreeSet<String> {
    let toks = tokens(text);
    let ident = |k: usize| match toks.get(k) {
        Some(Token::Ident(s)) => Some(s.as_str()),
        _ => None,
    };
    let is_sep = |k: usize| matches!(toks.get(k), Some(Token::PathSep));
    let mut roots = BTreeSet::from(["seiva"]);
    for k in 0..toks.len() {
        if ident(k) == Some("seiva") && ident(k + 1) == Some("as") {
            roots.extend(ident(k + 2));
        }
    }
    let mut out = BTreeSet::new();
    for k in 0..toks.len() {
        let is_root = k == 0 || !is_sep(k - 1) || k < 2 || ident(k - 2).is_none();
        if !(ident(k).is_some_and(|name| roots.contains(name)) && is_root && is_sep(k + 1)) {
            continue;
        }
        if let Some(name) = ident(k + 2) {
            out.insert(format!("seiva::{name}"));
        }
        if toks.get(k + 2) != Some(&Token::Punct('{')) {
            continue;
        }
        let mut depth = 0usize;
        for j in k + 2..toks.len() {
            match &toks[j] {
                Token::Punct('{') => depth += 1,
                Token::Punct('}') => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Token::Ident(name)
                    if depth == 1 && matches!(toks[j - 1], Token::Punct('{' | ',')) =>
                {
                    out.insert(format!("seiva::{name}"));
                }
                _ => {}
            }
        }
    }
    out
}

/// The dependency names the code of `layer` (one file's `text`) names, spelled the
/// way a layered module's manifest would declare them, so [`crate::lint::check_layers`]
/// reads them unchanged:
///
/// - a sibling layer, as `super::<l>`, `super::<l>` (from the layer's own file,
///   `top_level`), a bare `<l>::` brought into scope by `use`, or a member of a
///   `super::{…}` group → `<module>-<l>`;
/// - a crate the module's manifest declares (`declared`, dash-spelled), as the
///   root of a path (`seiva::http::…`, `::axum::…`) or a `use` → its name; when that
///   crate is another lite module and the path goes on into one of its layers
///   (`orders::domain::…`), → `<crate>-<l>`, so the cross-module rule still applies.
///
/// Pure; sorted and de-duplicated.
#[must_use]
pub fn source_layer_deps(
    module: &str,
    layer: &str,
    text: &str,
    declared: &BTreeSet<String>,
    top_level: bool,
) -> Vec<String> {
    let toks = tokens(text);
    let ident = |k: usize| match toks.get(k) {
        Some(Token::Ident(s)) => Some(s.as_str()),
        _ => None,
    };
    let is_sep = |k: usize| matches!(toks.get(k), Some(Token::PathSep));
    let sibling = |name: &str| LAYERS.contains(&name) && name != layer;
    let mut out = BTreeSet::new();
    // Brace groups opened right after `super::`/`super::`: their direct members
    // are crate-relative. A stack of "is this group crate-relative" flags.
    let mut groups: Vec<bool> = Vec::new();

    for k in 0..toks.len() {
        match &toks[k] {
            Token::Punct('{') => {
                let crate_relative = k >= 2
                    && is_sep(k - 1)
                    && matches!(ident(k - 2), Some("crate") | Some("super"));
                groups.push(crate_relative);
            }
            Token::Punct('}') => {
                groups.pop();
            }
            Token::Ident(name) => {
                let name = name.as_str();
                // A path root: not preceded by `::`, or preceded by a leading `::`
                // (`-> ::axum::Router`) that is not itself after an identifier.
                // After `>` (`<T as Trait>::X`) it counts as a root too; that name
                // is an item, never a declared crate, so nothing is misread.
                let after_sep = k >= 1 && is_sep(k - 1);
                let leading_sep =
                    after_sep && (k < 2 || !matches!(toks.get(k - 2), Some(Token::Ident(_))));
                let is_root = !after_sep || leading_sep;
                let followed_by_sep = is_sep(k + 1);

                // `super::<l>` / `super::<l>`
                if after_sep && sibling(name) {
                    if let Some(prev) = k.checked_sub(2).and_then(ident) {
                        let root_of_prev = k < 3 || !is_sep(k - 3);
                        if root_of_prev && (prev == "crate" || (prev == "super" && top_level)) {
                            out.insert(format!("{module}-{name}"));
                        }
                    }
                }
                // A member of a `super::{…}` group.
                if !after_sep && sibling(name) && groups.last() == Some(&true) {
                    out.insert(format!("{module}-{name}"));
                }
                if !is_root {
                    continue;
                }
                // A bare sibling-layer root (`domain::Record` after `use super::domain`).
                if followed_by_sep && sibling(name) && groups.last() != Some(&true) {
                    out.insert(format!("{module}-{name}"));
                }
                // A declared crate named as a path root, or by `use <crate>`.
                let dashed = name.replace('_', "-");
                let after_use = k >= 1 && ident(k - 1) == Some("use")
                    || k >= 2 && leading_sep && ident(k - 2) == Some("use");
                if declared.contains(&dashed) && (followed_by_sep || after_use) {
                    match ident(k + 2) {
                        Some(l) if followed_by_sep && LAYERS.contains(&l) => {
                            out.insert(format!("{dashed}-{l}"));
                        }
                        _ => {
                            out.insert(dashed);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out.into_iter().collect()
}

/// One lite module, read from disk: its identity (the package name), the crates
/// its manifest declares, and each layer's source files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiteModule {
    /// The package name, which is the module's identity.
    pub module: String,
    /// The `[dependencies]` the crate declares, dash-spelled.
    pub declared: BTreeSet<String>,
    /// `(layer, file, is the layer's own top-level file, text)`.
    pub sources: Vec<(String, PathBuf, bool, String)>,
    /// Source files under `src/` that belong to no layer (see
    /// [`check_lite_unlayered`]).
    pub unlayered: Vec<PathBuf>,
}

/// Reads `dir` as a lite module, or `None` when it is not one: a lite module is a
/// directory with a `Cargo.toml` and at least one `src/<layer>.rs` or
/// `src/<layer>/`, and no layer *crate* (`<dir>/<layer>/Cargo.toml`).
///
/// # Errors
/// [`LintError::Io`] if a file it found cannot be read.
pub fn read_lite_module(dir: &Path) -> Result<Option<LiteModule>, LintError> {
    let io = |path: &Path| {
        let path = path.display().to_string();
        move |source| LintError::Io { path, source }
    };
    let manifest = dir.join("Cargo.toml");
    let src = dir.join("src");
    let has_layer_file = LAYERS
        .iter()
        .any(|l| src.join(format!("{l}.rs")).is_file() || src.join(l).is_dir());
    if !manifest.is_file() || !has_layer_file {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&manifest).map_err(io(&manifest))?;
    let table = toml::from_str::<toml::Table>(&text).unwrap_or_default();
    let module = table
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            dir.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned()
        });
    let declared = match table.get("dependencies") {
        Some(toml::Value::Table(deps)) => deps.keys().map(|k| k.replace('_', "-")).collect(),
        _ => BTreeSet::new(),
    };

    let mut sources = Vec::new();
    for layer in LAYERS {
        let file = src.join(format!("{layer}.rs"));
        if file.is_file() {
            let text = std::fs::read_to_string(&file).map_err(io(&file))?;
            sources.push((layer.to_owned(), file, true, text));
        }
        let sub = src.join(layer);
        if sub.is_dir() {
            for file in rust_files(&sub)? {
                // `src/<layer>/mod.rs` is the layer's own top-level file.
                let top = file.file_name().and_then(|n| n.to_str()) == Some("mod.rs")
                    && file.parent() == Some(sub.as_path());
                let text = std::fs::read_to_string(&file).map_err(io(&file))?;
                sources.push((layer.to_owned(), file, top, text));
            }
        }
    }
    let mut unlayered = Vec::new();
    for file in rust_files(&src)? {
        let rel = file.strip_prefix(&src).unwrap_or(&file);
        let first = rel
            .components()
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .unwrap_or_default();
        let in_layer = LAYERS
            .iter()
            .any(|l| first == *l || first == format!("{l}.rs"));
        if !in_layer && first != "lib.rs" {
            unlayered.push(file);
        }
    }
    Ok(Some(LiteModule {
        module,
        declared,
        sources,
        unlayered,
    }))
}

/// Every `.rs` file under `dir`, sorted.
pub(super) fn rust_files(dir: &Path) -> Result<Vec<PathBuf>, LintError> {
    let io = |path: &Path| {
        let path = path.display().to_string();
        move |source| LintError::Io { path, source }
    };
    let mut out = Vec::new();
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(io(dir))? {
        entries.push(entry.map_err(io(dir))?.path());
    }
    entries.sort();
    for path in entries {
        if path.is_dir() {
            out.extend(rust_files(&path)?);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(out)
}

impl LiteModule {
    /// The module as [`super::ModuleLayers`]: each layer's source-derived names.
    #[must_use]
    pub fn layers(&self) -> super::ModuleLayers {
        let mut layers = std::collections::BTreeMap::<String, Vec<String>>::new();
        for (layer, _, top, text) in &self.sources {
            let entry = layers.entry(layer.clone()).or_default();
            entry.extend(source_layer_deps(
                &self.module,
                layer,
                text,
                &self.declared,
                *top,
            ));
            if super::FRAMEWORK_LAYERS.contains(&layer.as_str()) {
                entry.extend(framework_modules(text));
            }
            entry.sort();
            entry.dedup();
        }
        super::ModuleLayers {
            module: self.module.clone(),
            layers,
        }
    }
}

/// A lite module's source must all belong to a layer: a file beside the five
/// (`src/util.rs`) is code no layer rule reads, so it is reported rather than
/// silently exempt. `lib.rs` is the one allowed outsider — it declares the layers.
#[must_use]
pub fn check_lite_unlayered(module: &LiteModule) -> Vec<Violation> {
    module
        .unlayered
        .iter()
        .map(|file| Violation {
            rule: "lite-unlayered-source",
            module: module.module.clone(),
            message: format!(
                "{}: a lite module's code lives in its five layers (`src/<layer>.rs` or \
                 `src/<layer>/`); this file belongs to none, so no layer rule reads it. \
                 Move it under the layer it serves (ADR 0058)",
                file.display()
            ),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn deps(layer: &str, text: &str, crates: &[&str]) -> Vec<String> {
        source_layer_deps("notes", layer, text, &declared(crates), true)
    }

    #[test]
    fn a_sibling_layer_is_read_however_the_path_reaches_it() {
        let text = "use super::domain::Record;\n\
                    use super::facade::NotesFacade;\n\
                    use super::{infrastructure::Repo, interface};\n\
                    fn f() { let _ = application::x(); }\n";
        assert_eq!(
            deps("domain", text, &[]),
            vec![
                "notes-application",
                "notes-facade",
                "notes-infrastructure",
                "notes-interface"
            ]
        );
    }

    #[test]
    fn a_crate_is_read_only_when_declared_and_named_as_a_path_root() {
        let text = "use seiva::http::ProblemResponse;\n\
                    fn f() -> ::axum::Router { tracing::info!(\"x\"); todo!() }\n\
                    use serde;\n\
                    fn g() { other_crate::y(); }\n";
        assert_eq!(
            deps("facade", text, &["seiva", "axum", "tracing", "serde"]),
            vec!["axum", "seiva", "serde", "tracing"]
        );
    }

    #[test]
    fn a_framework_module_is_read_however_the_path_reaches_it() {
        let read = |text: &str| framework_modules(text).into_iter().collect::<Vec<_>>();
        assert_eq!(read("fn f(p: ::seiva::sqlx::Pool) {}"), ["seiva::sqlx"]);
        assert_eq!(
            read("use seiva::{http::{Valid, cors::X}, sqlx as db};"),
            ["seiva::http", "seiva::sqlx"],
            "the members of the group, and not those of the group inside it"
        );
        assert_eq!(
            read("use seiva as fw;\nfn f(p: fw::sqlx::Pool) {}"),
            ["seiva::sqlx"]
        );
        assert!(
            read("// seiva::sqlx\nconst S: &str = \"seiva::sqlx\"; use my::seiva::sqlx;")
                .is_empty()
        );
    }

    #[test]
    fn comments_strings_and_lifetimes_are_not_paths() {
        let text = "// use super::infrastructure::X;\n\
                    /* super::interface /* nested */ super::interface */\n\
                    /// [`super::infrastructure`]\n\
                    const URL: &str = \"seiva::http::nope super::interface\";\n\
                    const RAW: &str = r#\"super::infrastructure \"quoted\"\"#;\n\
                    fn f<'a>(x: &'a str) -> char { 'c' }\n";
        assert!(deps("domain", text, &["seiva"]).is_empty());
    }

    #[test]
    fn its_own_layer_and_a_nested_super_are_not_siblings() {
        // `super::domain` from `domain` is itself; `super::domain` in a nested
        // file is that file's parent's child, not the crate's layer.
        assert!(deps("domain", "use super::domain::Record;", &[]).is_empty());
        let nested = source_layer_deps(
            "notes",
            "application",
            "use super::domain::X;",
            &declared(&[]),
            false,
        );
        assert!(nested.is_empty());
    }

    #[test]
    fn another_lite_modules_layer_reads_as_its_layer_crate() {
        let text = "use orders::domain::Order;\nuse orders::facade::OrdersFacade;\n";
        assert_eq!(
            deps("application", text, &["orders"]),
            vec!["orders-domain", "orders-facade"]
        );
    }

    #[test]
    fn the_unchanged_rule_reads_source_names_as_it_reads_manifests() {
        // `domain` naming `infrastructure`, `interface` naming `domain`, `facade`
        // naming a transport: each is the violation a layered module would get.
        let module = LiteModule {
            module: "notes".to_owned(),
            declared: declared(&["seiva"]),
            sources: vec![
                (
                    "domain".into(),
                    "d.rs".into(),
                    true,
                    "use super::infrastructure::X;".into(),
                ),
                (
                    "interface".into(),
                    "i.rs".into(),
                    true,
                    "use super::domain::Y;".into(),
                ),
                (
                    "facade".into(),
                    "f.rs".into(),
                    true,
                    "use seiva::http::Z;".into(),
                ),
                (
                    "application".into(),
                    "a.rs".into(),
                    true,
                    "use super::domain::Y;".into(),
                ),
            ],
            unlayered: Vec::new(),
        };
        let found: Vec<String> = crate::lint::check_layers(&[module.layers()])
            .into_iter()
            .map(|v| v.module)
            .collect();
        assert_eq!(
            found,
            vec!["notes::domain", "notes::facade", "notes::interface"],
            "application -> domain is allowed; the other three are not"
        );
    }
}
