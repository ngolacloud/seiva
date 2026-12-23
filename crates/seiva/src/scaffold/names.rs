//! Names a generated module or operation cannot have.
//!
//! [`validate_name`] checks the *spelling* of a name. A well-spelt
//! name can still generate code that does not compile: `result` declares a trait
//! `Result`, `self` a trait `Self`, and a lite module (ADR 0058) called `tokio` is a
//! crate that depends on a crate of its own name. Every entry below was measured, by
//! compiling a project that has a module of that name.

use super::{validate_name, ScaffoldError};

/// Rust's strict and reserved keywords, the 2024 edition's `gen` included.
const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate",
    "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl",
    "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
    "return", "self", "static", "struct", "super", "trait", "true", "try", "type", "typeof",
    "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

/// Types the generated layers define or name, in `snake_case`: the module's facade
/// trait takes its name, so it would collide with them.
const TEMPLATE_TYPES: &[&str] = &[
    "arc",
    "box_error",
    "clone",
    "create_record",
    "deserialize",
    "domain_error",
    "event_publisher",
    "facade",
    "from",
    "id_generator",
    "port_result",
    "problem",
    "record",
    "record_created",
    "record_dto",
    "record_error",
    "record_list",
    "record_repository",
    "record_service",
    "repository_error",
    "result",
    "scope",
    "send",
    "serialize",
    "string",
    "sync",
    "unit_of_work",
    "validate",
    "validation_error",
    "vec",
    "wire_id",
];

/// Crates a lite module links; its own crate is named after the module.
const CRATES: &[&str] = &[
    "alloc",
    "axum",
    "core",
    "kernel",
    "seiva",
    "serde_json",
    "std",
    "tokio",
    "tracing",
];

/// Why a well-spelt `name` cannot be a module's, or `None` when it can.
fn reserved(name: &str) -> Option<&'static str> {
    if KEYWORDS.contains(&name) {
        Some("it is a Rust keyword")
    } else if TEMPLATE_TYPES.contains(&name) {
        Some("the facade trait would collide with a type the generated code uses")
    } else if CRATES.contains(&name) || name.starts_with("seiva_") {
        Some("a crate the generated code depends on has that name")
    } else {
        None
    }
}

/// The message of [`ScaffoldError::InvalidName`]. A reserved name is spelt correctly, so
/// advising `snake_case` for it would send the reader the wrong way.
pub(super) fn invalid_name_message(name: &str) -> String {
    match reserved(name) {
        Some(why) if validate_name(name).is_ok() => format!(
            "`{name}` cannot be used here: {why}. Pick another name (e.g. a plural, or a \
             more specific word)"
        ),
        _ => format!(
            "`{name}` is not a valid name: use lowercase ASCII snake_case (e.g. `order_items`)"
        ),
    }
}

/// Checks the name of a module about to be generated: its spelling, then that the
/// generated code compiles under it. The rule is the same for both shapes, so a
/// module can always be reshaped.
///
/// # Errors
///
/// [`ScaffoldError::InvalidName`], whose message says which of the two it was.
pub fn validate_new_module_name(name: &str) -> Result<(), ScaffoldError> {
    validate_name(name)?;
    match reserved(name) {
        Some(_) => Err(ScaffoldError::InvalidName(name.to_owned())),
        None => Ok(()),
    }
}

/// Checks the name of an operation about to be generated: it becomes a method.
///
/// # Errors
///
/// [`ScaffoldError::InvalidName`], for its spelling or because it is a Rust keyword.
pub fn validate_operation_name(name: &str) -> Result<(), ScaffoldError> {
    validate_name(name)?;
    if KEYWORDS.contains(&name) {
        return Err(ScaffoldError::InvalidName(name.to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scaffold;
    use std::collections::BTreeSet;

    /// Types the templates name that were measured NOT to break a module of that
    /// name (both shapes compile), so refusing them would only be in the way.
    const MEASURED_FINE: &[&str] = &[
        "admin_permissions",
        "admin_resource",
        "api_info",
        "atomic_u64",
        "committed",
        "counter_id_generator",
        "debug",
        "default",
        "direct_unit_of_work",
        "display",
        "empty_title",
        "eq",
        "err",
        "error",
        "fake_repo",
        "fn_once",
        "formatter",
        "fut",
        "future",
        "global",
        "hash_map",
        "id",
        "in_memory_record_repository",
        "in_memory_unit_of_work",
        "internal",
        "into",
        "invalid",
        "logging_event_publisher",
        "mutex",
        "ok",
        "ordering",
        "output",
        "partial_eq",
        "pin",
        "recording_event_publisher",
        "relaxed",
        "seed_source",
        "sequence_id_generator",
        "some",
        "tx_outcome",
        "value",
        "wire_schema",
    ];

    fn snake(pascal: &str) -> String {
        let mut out = String::new();
        for (i, c) in pascal.chars().enumerate() {
            if c.is_ascii_uppercase() && i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        }
        out
    }

    #[test]
    fn names_that_generate_broken_code_are_refused() {
        for name in [
            "self",
            "type",
            "async",
            "send",
            "result",
            "string",
            "record",
            "std",
            "tokio",
            "kernel",
            "seiva_http",
        ] {
            let error = validate_new_module_name(name).expect_err(name).to_string();
            assert!(error.contains("cannot be used here"), "{error}");
            assert!(!error.contains("snake_case"), "it is spelt right: {error}");
            assert!(scaffold::module_files(name, false).is_err(), "{name}");
            assert!(scaffold::lite_module_files(name, false).is_err(), "{name}");
        }
        for name in ["orders", "event", "option", "test", "health", "results"] {
            assert!(validate_new_module_name(name).is_ok(), "`{name}` is fine");
        }
        let misspelt = validate_new_module_name("Self").expect_err("misspelt");
        assert!(misspelt.to_string().contains("snake_case"), "{misspelt}");
        assert!(validate_operation_name("type").is_err());
        assert!(validate_operation_name("send").is_ok(), "only a method");
    }

    /// The gate that keeps the list honest: a template that starts naming a new type
    /// fails here until someone compiles a module of that name and records the answer.
    #[test]
    fn every_type_the_templates_name_has_been_measured() {
        let mut unknown = BTreeSet::new();
        for files in [
            scaffold::module_files("zzz", true).expect("layered"),
            scaffold::lite_module_files("zzz", true).expect("lite"),
        ] {
            for file in files.iter().filter(|f| f.path.ends_with(".rs")) {
                for line in file.contents.lines() {
                    let code = line.split("//").next().unwrap_or_default();
                    for word in code.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                        let pascal = word.starts_with(|c: char| c.is_ascii_uppercase())
                            && word.chars().any(|c| c.is_ascii_lowercase())
                            && !word.contains('_');
                        if !pascal || word.contains("Zzz") {
                            continue;
                        }
                        let name = snake(word);
                        if validate_new_module_name(&name).is_ok()
                            && !MEASURED_FINE.contains(&name.as_str())
                        {
                            unknown.insert(name);
                        }
                    }
                }
            }
        }
        assert!(
            unknown.is_empty(),
            "the templates name types nobody measured as a module name: {unknown:?}. Generate \
             a module of each name, compile it in both shapes, then add it to TEMPLATE_TYPES \
             (it broke) or MEASURED_FINE (it did not)"
        );
    }
}
