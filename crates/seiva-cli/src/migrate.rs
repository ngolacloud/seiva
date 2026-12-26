//! What `seiva upgrade` does about the crates that became modules (ADR 0061), and the
//! module that moved after them (ADR 0062): the dependency lines of a manifest and the
//! paths of its sources.
//!
//! Everything here is pure. It edits the entries it understands and reports the rest,
//! because a manifest or a source changed on a guess is worse than one left alone.

use std::collections::{BTreeMap, BTreeSet};

use seiva_cli::scaffold::{former, Former, Home, FORMER_CRATES, FRAMEWORK_VERSION};

use crate::reshape::{has_path, replace_path};

/// The names `seiva` re-exports from `seiva-core`. A `facade` and an `application` may
/// not depend on `seiva`, and find them there.
const CORE_NAMES: [&str; 11] = [
    "facade",
    "WireSchema",
    "WireId",
    "contract",
    "cqrs",
    "event",
    "id",
    "register_event",
    "schema",
    "serde_json",
    "inventory",
];

/// Doubles that needed no feature and are now behind `testing`.
const DOUBLES: [&str; 4] = [
    "InMemoryOutbox",
    "InMemoryOutboxPublisher",
    "InMemoryDeadLetters",
    "InMemorySubscriptions",
];

/// `text`, a source of the project, on the new paths. `pure` says it belongs to a
/// `facade` or an `application`.
pub fn source(text: &str, pure: bool) -> String {
    let mut out = text.to_owned();
    // Inside `seiva-testing` this one went to `seiva`, beside the port it implements.
    let mut paths = vec![("seiva_testing::llm".to_owned(), "seiva::llm::testing")];
    if pure {
        // What these layers took from the transport crate is in the wire contract.
        paths.push(("seiva_http".to_owned(), "seiva_core::wire"));
    }
    paths.extend(FORMER_CRATES.iter().map(|f| (f.ident(), f.path)));
    // The path of 0.6 (ADR 0062). A `use seiva::{…}` group that has it stays as it is, and
    // the compiler warns of it.
    paths.push(("seiva::sqlx".to_owned(), "seiva::persistence::sqlx"));
    for (from, to) in paths {
        out = replace_path(&out, &format!("::{from}"), &format!("::{to}"));
        out = replace_path(&out, &from, to);
    }
    if pure {
        for name in CORE_NAMES {
            out = replace_path(
                &out,
                &format!("seiva::{name}"),
                &format!("seiva_core::{name}"),
            );
        }
        out = core_groups(&out);
    }
    out
}

/// `use seiva::{facade, WireSchema}` on `seiva_core`, when all of the group is there.
fn core_groups(text: &str) -> String {
    let open = "seiva::{";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(open) {
        let (before, group) = rest.split_at(at);
        out.push_str(before);
        let starts_a_path =
            !before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == ':');
        let all_core = group_names(&group[open.len()..])
            .is_some_and(|names| names.iter().all(|name| CORE_NAMES.contains(name)));
        out.push_str(if starts_a_path && all_core {
            "seiva_core::{"
        } else {
            open
        });
        rest = &group[open.len()..];
    }
    out + rest
}

/// The first name of each item of a `use` group, given the text after its `{`.
fn group_names(text: &str) -> Option<Vec<&str>> {
    let mut depth = 0;
    let mut start = 0;
    let mut items = Vec::new();
    for (i, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            '}' => {
                items.push(&text[start..i]);
                return Some(
                    items
                        .into_iter()
                        .map(str::trim)
                        .filter(|item| !item.is_empty())
                        .map(|item| {
                            let end = item.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
                            &item[..end.unwrap_or(item.len())]
                        })
                        .collect(),
                );
            }
            ',' if depth == 0 => {
                items.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    None
}

/// The former crates `text` still names, in a manifest (`-`) or in a source (`_`), each
/// with its line. Comment lines do not count.
pub fn leftovers(text: &str, comment: &str, ident: bool) -> Vec<(usize, &'static str)> {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut out = Vec::new();
    for (number, line) in text.lines().enumerate() {
        if line.trim_start().starts_with(comment) {
            continue;
        }
        for word in line.split(|c| !is_name(c)) {
            let found = FORMER_CRATES.iter().find(|f| {
                if ident {
                    f.ident() == word
                } else {
                    f.krate == word
                }
            });
            if let Some(found) = found {
                out.push((number + 1, found.krate));
            }
        }
    }
    out
}

/// What the sources of a crate say about its dependencies, read once they are on the
/// new paths.
#[derive(Debug, Default, Clone, Copy)]
pub struct Uses {
    /// The crate is a `facade` or an `application`.
    pub pure: bool,
    /// It names a path of `seiva`.
    pub seiva: bool,
    /// A macro it uses writes code that names `seiva-core`, or it names it itself.
    pub core: bool,
    /// It uses a double that needed no feature before.
    pub doubles: bool,
    /// It uses the model double, which was in `seiva-testing`.
    pub llm_double: bool,
}

impl Uses {
    /// Reads `texts`, the crate's sources after [`source`].
    pub fn of(texts: &[String], pure: bool) -> Self {
        let any = |found: &dyn Fn(&str) -> bool| texts.iter().any(|text| found(text));
        Self {
            pure,
            seiva: any(&|t| has_path(t, "seiva::")),
            core: any(&|t| {
                has_path(t, "seiva_core")
                    || has_path(t, "WireSchema")
                    || t.contains("seiva::facade")
            }),
            doubles: any(&|t| DOUBLES.iter().any(|double| has_path_part(t, double))),
            llm_double: any(&|t| has_path(t, "seiva::llm::testing")),
        }
    }
}

/// Whether `name` is a word of `text`, also at the end of a path.
fn has_path_part(text: &str, name: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|word| word == name)
}

/// One dependency of a manifest: its name, its lines, and what it says.
struct Entry {
    name: String,
    lines: std::ops::Range<usize>,
    value: toml::Value,
}

/// The entries of the section whose body is `lines[body]`. One it cannot read is left out.
fn entries(lines: &[&str], body: std::ops::Range<usize>) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut i = body.start;
    while i < body.end {
        let line = lines[i].trim();
        if line.is_empty() || line.starts_with('#') || !line.contains('=') {
            i += 1;
            continue;
        }
        // A value may go on over several lines: take them until it parses.
        let parsed = (i + 1..=body.end).find_map(|end| {
            let table: toml::Table = toml::from_str(&lines[i..end].concat()).ok()?;
            Some((end, table))
        });
        let Some((end, table)) = parsed else {
            i += 1;
            continue;
        };
        if let Some((name, value)) = table.into_iter().next() {
            out.push(Entry {
                name,
                lines: i..end,
                value,
            });
        }
        i = end;
    }
    out
}

/// A dependency as a table, `"0.5"` included.
fn as_table(value: &toml::Value) -> Option<toml::Table> {
    match value {
        toml::Value::String(_) => Some(toml::Table::from_iter([(
            "version".to_owned(),
            value.clone(),
        )])),
        other => other.as_table().cloned(),
    }
}

/// The features a dependency turns on.
fn features_of(table: &toml::Table) -> BTreeSet<String> {
    table
        .get("features")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|feature| feature.as_str().map(str::to_owned))
        .collect()
}

/// Whether the dependency only says which version, and which features. Anything else
/// (`optional`, `package`, a `path`) is a decision this does not take for the user.
fn is_plain(table: &toml::Table) -> bool {
    table.iter().all(|(key, value)| match key.as_str() {
        "version" | "features" | "default-features" => true,
        "workspace" => value.as_bool() == Some(true),
        _ => false,
    })
}

/// The line of dependency `name`. Keys it does not manage keep their value.
fn render(name: &str, mut table: toml::Table, mut features: BTreeSet<String>) -> String {
    let inherited = table.contains_key("workspace");
    // The defaults of `seiva` are the server, which has these three.
    if name == "seiva" && features.contains("server") && !inherited {
        table.remove("default-features");
        for implied in ["server", "http", "worker", "identity"] {
            features.remove(implied);
        }
    }
    table.remove("features");
    let mut parts = Vec::new();
    for key in ["version", "workspace", "default-features"] {
        if let Some(value) = table.remove(key) {
            parts.push(format!("{key} = {value}"));
        }
    }
    parts.extend(table.iter().map(|(key, value)| format!("{key} = {value}")));
    if !features.is_empty() {
        let list: Vec<String> = features.iter().map(|f| format!("\"{f}\"")).collect();
        parts.push(format!("features = [{}]", list.join(", ")));
    }
    match parts.as_slice() {
        [version] if version.starts_with("version = ") => {
            format!("{name} = {}\n", version.trim_start_matches("version = "))
        }
        _ => format!("{name} = {{ {} }}\n", parts.join(", ")),
    }
}

/// The features `former` needs now, given how the project asked for it.
fn features_now(former: &Former, asked: &toml::Table, uses: Uses) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = former.on.iter().map(ToString::to_string).collect();
    if asked.get("default-features").and_then(toml::Value::as_bool) != Some(false) {
        out.extend(former.defaults.iter().map(ToString::to_string));
    }
    for feature in features_of(asked) {
        let now = former.features.iter().find(|(was, _)| *was == feature);
        out.extend(now.map(|(_, now)| (*now).to_owned()));
    }
    if uses.doubles && matches!(former.krate, "seiva-events" | "seiva-webhook-delivery") {
        out.insert("testing".to_owned());
    }
    out
}

/// `text`, a manifest, with one line for `seiva` and one for `seiva-core` in the place of
/// the former crates of each section, and the names it replaced.
pub fn manifest(text: &str, uses: Uses) -> (String, Vec<String>) {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let headers: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].trim_start().starts_with('['))
        .collect();
    let mut replaced = BTreeSet::new();
    // What to write at a line, and the lines that go.
    let mut insert: BTreeMap<usize, String> = BTreeMap::new();
    let mut gone = BTreeSet::new();
    for (n, &header) in headers.iter().enumerate() {
        let name = lines[header].trim();
        let workspace = name == "[workspace.dependencies]";
        let dev = name.ends_with("dev-dependencies]");
        if !name.ends_with("dependencies]") {
            continue;
        }
        let end = headers.get(n + 1).copied().unwrap_or(lines.len());
        let entries = entries(&lines, header + 1..end);
        let current = |name: &str| {
            let entry = entries.iter().find(|e| e.name == name)?;
            Some((entry, as_table(&entry.value)?))
        };
        let mut wanted: BTreeMap<Home, (BTreeSet<String>, usize, bool)> = BTreeMap::new();
        for entry in &entries {
            let (Some(former), Some(asked)) = (former(&entry.name), as_table(&entry.value)) else {
                continue;
            };
            if !is_plain(&asked) {
                continue;
            }
            // What a `facade` or an `application` took from the transport is in the core.
            let home = if uses.pure && former.krate == "seiva-http" {
                Home::Core
            } else {
                former.home
            };
            let mut features = if home == former.home {
                features_now(former, &asked, uses)
            } else {
                BTreeSet::new()
            };
            if workspace {
                // The members ask for what each one needs.
                for on in former.on {
                    features.remove(*on);
                }
            }
            let inherited = asked.contains_key("workspace");
            let slot =
                wanted
                    .entry(home)
                    .or_insert((BTreeSet::new(), entry.lines.start, inherited));
            slot.0.extend(features);
            if former.krate == "seiva-testing" && uses.llm_double {
                let slot = wanted.entry(Home::Framework).or_insert((
                    BTreeSet::new(),
                    entry.lines.start,
                    inherited,
                ));
                slot.0.extend(["llm".to_owned(), "testing".to_owned()]);
            }
            gone.extend(entry.lines.clone());
            replaced.insert(entry.name.clone());
        }
        // A pure layer that named `seiva` for the macros names the core for them now.
        let framework = current("seiva");
        let drops_seiva = uses.pure
            && !uses.seiva
            && !wanted.contains_key(&Home::Framework)
            && framework.as_ref().is_some_and(|(_, table)| is_plain(table));
        if let Some((entry, table)) = &framework {
            let inherited = table.contains_key("workspace");
            let place = (BTreeSet::new(), entry.lines.start, inherited);
            if drops_seiva {
                gone.extend(entry.lines.clone());
                replaced.insert("seiva".to_owned());
                wanted.entry(Home::Core).or_insert(place);
            } else if uses.core && !dev && !workspace {
                // `#[facade]` and `#[derive(WireSchema)]` write code that names it.
                let place = (BTreeSet::new(), entry.lines.end, inherited);
                wanted.entry(Home::Core).or_insert(place);
            }
        }
        for (home, (mut features, at, inherited)) in wanted {
            let name = match home {
                Home::Core => "seiva-core",
                Home::Framework => "seiva",
            };
            let (table, at) = match current(name) {
                Some((entry, table)) if !(home == Home::Framework && drops_seiva) => {
                    let had = features_of(&table);
                    if features.is_subset(&had) {
                        continue;
                    }
                    features.extend(had);
                    gone.extend(entry.lines.clone());
                    (table, entry.lines.start)
                }
                _ => {
                    let mut table = toml::Table::new();
                    if inherited {
                        table.insert("workspace".to_owned(), true.into());
                    } else {
                        table.insert("version".to_owned(), FRAMEWORK_VERSION.into());
                        if home == Home::Framework {
                            table.insert("default-features".to_owned(), false.into());
                        }
                    }
                    (table, at)
                }
            };
            let line = render(name, table, features);
            insert.entry(at).or_default().push_str(&line);
        }
    }
    let mut out = String::with_capacity(text.len());
    for (i, line) in lines.iter().enumerate() {
        out.push_str(insert.get(&i).map_or("", String::as_str));
        if !gone.contains(&i) {
            out.push_str(line);
        }
    }
    out.push_str(insert.get(&lines.len()).map_or("", String::as_str));
    (out, replaced.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dep<'a>(manifest: &'a toml::Table, section: &str, name: &str) -> Option<&'a toml::Value> {
        manifest.get(section)?.get(name)
    }

    fn features(manifest: &toml::Table, section: &str, name: &str) -> Vec<String> {
        let table = as_table(dep(manifest, section, name).expect("the dependency")).unwrap();
        features_of(&table).into_iter().collect()
    }

    #[test]
    fn a_composition_root_gets_one_line_of_seiva() {
        let old = "[dependencies]\n\
                   seiva = { version = \"0.5\", default-features = false, features = [\"worker\"] }\n\
                   # the runtime\n\
                   seiva-server = { version = \"0.5\", features = [\"tracing-otlp\"] }\n\
                   seiva-http = \"0.5\"\n\
                   axum = \"0.8\"\n\
                   seiva-storage = { version = \"0.5\", features = [\n    \"s3\",\n] }\n";
        let (new, replaced) = manifest(old, Uses::default());
        assert_eq!(replaced, ["seiva-http", "seiva-server", "seiva-storage"]);
        assert_eq!(
            new,
            "[dependencies]\n\
             seiva = { version = \"0.5\", features = [\"storage\", \"storage-s3\", \"tracing-otlp\"] }\n\
             # the runtime\n\
             axum = \"0.8\"\n",
            "the server is in the default features, so it is not asked for again"
        );
        assert_eq!(manifest(&new, Uses::default()), (new, vec![]));
    }

    #[test]
    fn a_pure_layer_ends_on_the_core_alone() {
        let text = source(
            "use seiva::{facade, WireSchema};\nuse seiva_contract::{Ctx, Problem};\n\
             use seiva_http::Page;\nlet name = \"seiva_http\";\n",
            true,
        );
        assert_eq!(
            text,
            "use seiva_core::{facade, WireSchema};\nuse seiva_core::wire::{Ctx, Problem};\n\
             use seiva_core::wire::Page;\nlet name = \"seiva_http\";\n"
        );
        let old = "[dependencies]\nseiva = { version = \"0.5\", default-features = false }\n\
                   seiva-contract = \"0.5\"\nseiva-http = \"0.5\"\n\n\
                   [dev-dependencies]\nseiva-testing = \"0.5\"\n";
        let (new, _) = manifest(old, Uses::of(&[text], true));
        let new: toml::Table = toml::from_str(&new).unwrap();
        assert!(dep(&new, "dependencies", "seiva").is_none());
        assert!(features(&new, "dependencies", "seiva-core").is_empty());
        assert_eq!(
            features(&new, "dev-dependencies", "seiva-core"),
            ["testing"]
        );
    }

    #[test]
    fn a_group_with_something_only_seiva_has_is_left_whole() {
        let text = "use seiva::{facade, controller};\n";
        assert_eq!(source(text, true), text);
    }

    #[test]
    fn the_sqlx_layer_ends_on_its_new_path_from_either_release() {
        let new = "use seiva::persistence::sqlx::{jobs::PgJobQueue, PgPool};\n\
                   let pool = ::seiva::persistence::sqlx::connect(&config);\n\
                   let mine = my::seiva::sqlx::X; let text = \"seiva::sqlx\";\n";
        let from_06 = "use seiva::sqlx::{jobs::PgJobQueue, PgPool};\n\
                       let pool = ::seiva::sqlx::connect(&config);\n\
                       let mine = my::seiva::sqlx::X; let text = \"seiva::sqlx\";\n";
        assert_eq!(source(from_06, false), new);
        assert_eq!(source(new, false), new, "twice changes nothing");
        assert_eq!(
            source("use seiva_jobs_sqlx::PgJobQueue;\n", false),
            "use seiva::persistence::sqlx::jobs::PgJobQueue;\n"
        );
    }

    #[test]
    fn what_is_not_a_plain_dependency_is_left_and_reported() {
        let old = "[dependencies]\nseiva-kms = { version = \"0.5\", optional = true }\n\n\
                   [features]\nkeys = [\"dep:seiva-kms\"]\n";
        let (new, replaced) = manifest(old, Uses::default());
        assert_eq!((new.as_str(), replaced.len()), (old, 0));
        assert_eq!(
            leftovers(&new, "#", false),
            [(2, "seiva-kms"), (5, "seiva-kms")]
        );
    }

    #[test]
    fn a_double_that_needed_no_feature_brings_testing() {
        let text = source("use seiva_events::InMemoryOutbox;\n", false);
        let uses = Uses::of(&[text], false);
        let (new, _) = manifest("[dependencies]\nseiva-events = \"0.5\"\n", uses);
        let new: toml::Table = toml::from_str(&new).unwrap();
        assert_eq!(
            features(&new, "dependencies", "seiva"),
            ["events", "testing"]
        );
    }

    #[test]
    fn a_workspace_dependency_leaves_the_features_to_the_members() {
        let root = "[workspace.dependencies]\nseiva-http = \"0.5\"\nseiva-ports = \"0.5\"\n";
        let (root, _) = manifest(root, Uses::default());
        let root: toml::Table = toml::from_str(&root).unwrap();
        let root = root["workspace"]["dependencies"].as_table().unwrap();
        assert_eq!(root.len(), 2);
        assert_eq!(root["seiva"]["default-features"].as_bool(), Some(false));
        let member = "[dependencies]\nseiva-http = { workspace = true }\n";
        let (member, _) = manifest(member, Uses::default());
        assert_eq!(
            member,
            "[dependencies]\nseiva = { workspace = true, features = [\"http\"] }\n"
        );
    }
}
