//! CI gate: the implementation order is **derived** from the ADRs, and every ADR
//! that work can be sequenced from says whether it is built.
//!
//! Measured on 2026-12-16: 51 ADRs, and **32 of them carry no "Implementation
//! status" section at all**. An ADR without that section cannot be sequenced — a
//! reader, human or agent, cannot tell whether picking it up means writing code or
//! reading code. That is the gap this gate closes, and it closes it by ratchet: the
//! count may fall, never rise.
//!
//! The order itself is not written down anywhere as prose that could drift. It is
//! computed here from two facts each ADR already states:
//!
//! * `- Follows: ADR NNNN (...)` — the dependency edges, present in 50 of 51 pages.
//! * `Nothing in this Decision is built` — the sentence the measured status sections
//!   use when a Decision is unexecuted.
//!
//! A Decision is **ready** when none of the ADRs it follows is itself unbuilt. The
//! layers below fall out of that rule; this test asserts the rule holds (no cycle,
//! no edge to a missing ADR) and prints the order, so `cargo test -p cargo-seiva
//! --test adr_implementation_order -- --nocapture` is the answer to "what next".

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// ADRs with no "Implementation status" section, as measured on 2026-12-16. The
/// gate fails if the number grows: a new ADR must say what it has built, and an old
/// one may be fixed, never un-fixed.
const WITHOUT_STATUS_BASELINE: usize = 31;

/// The sentence a measured status section uses for an unexecuted Decision.
const UNBUILT_MARKER: &str = "Nothing in this Decision is built";

fn adr_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/adr")
}

struct Adr {
    number: String,
    title: String,
    follows: Vec<String>,
    state: State,
}

/// What a status section says about its own Decision.
///
/// `Undeclared` is the dangerous one: a section that says none of the three reads
/// as "built" to anything that only looks for the unbuilt marker, and that is
/// exactly how the unfinished half of a partly-built Decision goes missing from
/// the order. Eight ADRs were in that position before this state existed.
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
enum State {
    /// No section at all.
    Missing,
    /// The section exists but names no state.
    Undeclared,
    /// `Nothing in this Decision is built`.
    Unbuilt,
    /// Part of the Decision shipped; the section says what did not.
    Partial,
    /// The whole Decision shipped.
    Built,
}

/// The text of the `## Implementation status` section, empty when the page has
/// none. The heading carries a parenthetical date, so this matches the prefix.
fn status_section(text: &str) -> &str {
    let Some(start) = text.find("## Implementation status") else {
        return "";
    };
    let rest = &text[start..];
    match rest[3..].find("\n## ") {
        Some(end) => &rest[..end + 3],
        None => rest,
    }
}

/// Reads the state from the words the pages already use. Nothing new is invented
/// here: `Not built` / `### Not built` and `**Built.**` are the wordings the
/// nineteen measured sections were written with.
fn declared_state(status: &str) -> State {
    if status.is_empty() {
        State::Missing
    } else if status.contains(UNBUILT_MARKER) {
        State::Unbuilt
    } else if status.contains("Not built")
        || status.contains("not built")
        || status.contains("built in part")
    {
        State::Partial
    } else if status.contains("**Built") || status.contains("Built and tested") {
        State::Built
    } else {
        State::Undeclared
    }
}

/// Reads every English ADR page. The Portuguese sibling is checked by
/// `adr_front_matter`, so this gate reads one language and stays single-sourced.
fn read_adrs() -> BTreeMap<String, Adr> {
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(adr_dir()).expect("read docs/adr/") {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        if !name.ends_with(".md") || name.ends_with(".pt.md") || name == "README.md" {
            continue;
        }
        let Some(number) = name
            .get(..4)
            .filter(|n| n.chars().all(|c| c.is_ascii_digit()))
        else {
            continue;
        };
        let text = std::fs::read_to_string(&path).expect("read ADR");
        let front = text.split("\n## ").next().unwrap_or_default().to_owned();
        let follows = front
            .lines()
            .find(|l| l.starts_with("- Follows:"))
            .map(parse_adr_numbers)
            .unwrap_or_default();
        // The H1 opens with `ADR NNNN — `; the number is printed separately, so the
        // prefix is dropped here rather than twice in every line of the order.
        let heading = text
            .lines()
            .next()
            .unwrap_or_default()
            .trim_start_matches('#')
            .trim();
        let title = heading
            .split_once(" — ")
            .filter(|(head, _)| head.trim_start_matches("ADR").trim() == number)
            .map(|(_, rest)| rest)
            .unwrap_or(heading)
            .to_owned();
        out.insert(
            number.to_owned(),
            Adr {
                number: number.to_owned(),
                title,
                follows,
                state: declared_state(status_section(&text)),
            },
        );
    }
    out
}

/// Every `ADR NNNN` in a line, in order, without duplicates.
fn parse_adr_numbers(line: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while let Some(found) = line[i..].find("ADR ") {
        let start = i + found + 4;
        let digits: String = bytes[start..]
            .iter()
            .take(4)
            .take_while(|b| b.is_ascii_digit())
            .map(|b| *b as char)
            .collect();
        if digits.len() == 4 && seen.insert(digits.clone()) {
            out.push(digits);
        }
        i = start.max(i + found + 4);
        if i >= line.len() {
            break;
        }
    }
    out
}

#[test]
fn every_follows_edge_names_an_adr_that_exists() {
    let adrs = read_adrs();
    assert!(
        adrs.len() >= 50,
        "read only {} ADRs — the gate would pass vacuously",
        adrs.len()
    );
    let mut dangling = Vec::new();
    for adr in adrs.values() {
        for dep in &adr.follows {
            if !adrs.contains_key(dep) {
                dangling.push(format!(
                    "ADR {} follows ADR {dep}, which does not exist",
                    adr.number
                ));
            }
        }
    }
    assert!(dangling.is_empty(), "{}", dangling.join("\n"));
}

#[test]
fn the_implementation_order_has_no_cycle_and_is_printed() {
    let adrs = read_adrs();
    let unbuilt: BTreeSet<String> = adrs
        .values()
        .filter(|a| a.state == State::Unbuilt)
        .map(|a| a.number.clone())
        .collect();
    assert!(
        !unbuilt.is_empty(),
        "no ADR declares `{UNBUILT_MARKER}` — either everything is built (say so here) \
         or the marker changed and this gate went blind"
    );

    let mut placed: BTreeSet<String> = BTreeSet::new();
    let mut layer = 1;
    println!("\nImplementation order, derived from `- Follows:` over the unbuilt set:");
    while placed.len() < unbuilt.len() {
        let pending: BTreeSet<String> = unbuilt.difference(&placed).cloned().collect();
        let ready: Vec<&String> = pending
            .iter()
            .filter(|n| {
                adrs[*n]
                    .follows
                    .iter()
                    .all(|d| !pending.contains(d) || d == *n)
            })
            .collect();
        assert!(
            !ready.is_empty(),
            "the unbuilt ADRs form a dependency cycle: {pending:?}"
        );
        println!("  layer {layer}:");
        for n in &ready {
            let waits: Vec<&str> = adrs[*n]
                .follows
                .iter()
                .filter(|d| unbuilt.contains(*d))
                .map(String::as_str)
                .collect();
            let tail = if waits.is_empty() {
                String::new()
            } else {
                format!("   (after {})", waits.join(", "))
            };
            println!("    ADR {n}{tail} — {}", adrs[*n].title);
        }
        placed.extend(ready.into_iter().cloned());
        layer += 1;
    }

    // The layers above cover whole Decisions. A Decision that shipped in part is
    // in none of them, and the work it still owes is invisible unless it is
    // printed here too.
    let partial: Vec<&Adr> = adrs
        .values()
        .filter(|a| a.state == State::Partial)
        .collect();
    assert!(
        !partial.is_empty(),
        "no ADR declares a partly-built Decision — either none is partial (say so \
         here) or the `Not built` wording changed and this half of the gate went blind"
    );
    println!("\nPartly built — shipped in part, and the rest is in no layer above:");
    for adr in &partial {
        let waits: Vec<&str> = adr
            .follows
            .iter()
            .filter(|d| unbuilt.contains(*d))
            .map(String::as_str)
            .collect();
        let tail = if waits.is_empty() {
            String::new()
        } else {
            format!("   (the rest waits on {})", waits.join(", "))
        };
        println!("    ADR {}{tail} — {}", adr.number, adr.title);
    }
}

/// A status section that names no state is worse than none: it reads as "built"
/// to any reader that only looks for the unbuilt marker. All nineteen measured
/// sections declare a state, so this gate needs no baseline — it holds at zero.
#[test]
fn every_implementation_status_says_whether_the_decision_is_built() {
    let adrs = read_adrs();
    let undeclared: Vec<&str> = adrs
        .values()
        .filter(|a| a.state == State::Undeclared)
        .map(|a| a.number.as_str())
        .collect();
    assert!(
        undeclared.is_empty(),
        "these ADRs have an \"Implementation status\" section that names no state: {}.\n\
         Say which of the three it is, in the words the other pages use: \
         \"{UNBUILT_MARKER}\" for a Decision with nothing shipped, a \"Not built\" \
         subsection for one shipped in part, or \"**Built.**\" for one shipped whole. \
         A section that says none of them reads as built, and unfinished work \
         disappears from the derived order.",
        undeclared.join(", ")
    );
}

#[test]
fn the_count_of_adrs_without_an_implementation_status_never_grows() {
    let adrs = read_adrs();
    let without: Vec<&str> = adrs
        .values()
        .filter(|a| a.state == State::Missing)
        .map(|a| a.number.as_str())
        .collect();
    assert!(
        without.len() <= WITHOUT_STATUS_BASELINE,
        "{} ADRs carry no \"Implementation status\" section, up from the {WITHOUT_STATUS_BASELINE} \
         measured on 2026-12-16. An ADR without it cannot be sequenced: a reader cannot tell \
         whether picking it up means writing code or reading code. Add the section to the ADR \
         you touched, or lower the baseline if you fixed others.\nWithout a section: {}",
        without.len(),
        without.join(", ")
    );
}
