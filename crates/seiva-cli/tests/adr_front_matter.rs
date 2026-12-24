//! CI gate: every ADR page's front matter agrees with its translation.
//!
//! The ADR set is bilingual — `NNNN-slug.md` in English and `NNNN-slug.pt.md` in
//! Portuguese — and nothing checked that the pair still says the same thing. The
//! drift this closes was measured on 2026-12-15: 26 of the 50 Portuguese pages
//! carried the ENGLISH key `- Status:` instead of `- Estado:`, one wrote the status
//! in the feminine (`Proposta` for `Proposto`), and ADR 0029 had been accepted and
//! rewritten in English (commit `ad84fc6`) while the Portuguese page was left at the
//! superseded proposal — still reading `Proposto`. A reader of the Portuguese docs
//! was told a shipped, CI-enforced security gate was merely proposed.
//!
//! None of that is visible to a human reviewer reading one language at a time, so
//! it accumulated silently. This test reads both pages of every pair and fails on
//! a wrong key, an unknown status word, a status that does not match its
//! translation, or a date that does not match.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The status vocabulary, English to Portuguese. A page may qualify the word with a
/// parenthetical (`Accepted (2026-12-15; built in part — see …)`); only the leading
/// word is compared, because the parenthetical is prose and is not required to be a
/// word-for-word translation.
const STATUS: [(&str, &str); 4] = [
    ("Accepted", "Aceite"),
    ("Proposed", "Proposto"),
    ("Rejected", "Recusado"),
    ("Superseded", "Substituído"),
];

/// The code identifiers a line names in backticks. These are language-independent:
/// `Scope::Global` is spelled the same in both pages, so a symbol present in one
/// title and absent from the other means the two titles describe different things.
fn backticked(line: &str) -> BTreeSet<String> {
    // Odd fields of a split on the backtick are the quoted spans.
    line.split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

fn adr_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/adr")
}

/// Reads a `- Key: value` line from a page's front matter (the lines before the
/// first `##` heading). Returns `None` when the key is absent.
fn field(text: &str, key: &str) -> Option<String> {
    let prefix = format!("- {key}:");
    text.lines()
        .take_while(|l| !l.starts_with("## "))
        .find_map(|l| l.strip_prefix(&prefix))
        .map(|v| v.trim().to_owned())
}

/// The leading word of a status, with any parenthetical or em-dash tail dropped.
fn status_word(value: &str) -> &str {
    value
        .split([' ', '(', '—'])
        .next()
        .unwrap_or(value)
        .trim_end_matches(',')
}

#[test]
fn every_adr_pair_agrees_on_status_and_date() {
    let dir = adr_dir();
    let mut pairs: BTreeMap<String, PathBuf> = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).expect("read docs/adr/") {
        let path = entry.expect("dir entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        if name.ends_with(".md") && !name.ends_with(".pt.md") && name != "README.md" {
            pairs.insert(name, path);
        }
    }

    // Guard against a silently-empty scan (a moved directory, a renamed suffix)
    // that would make this gate vacuously pass.
    assert!(
        pairs.len() >= 40,
        "expected to discover the ADR set in {}, found {} page(s): {:?}",
        dir.display(),
        pairs.len(),
        pairs.keys().collect::<Vec<_>>()
    );

    let en_to_pt: BTreeMap<&str, &str> = STATUS.into_iter().collect();
    let mut problems = Vec::new();

    for (name, en_path) in &pairs {
        let pt_path = en_path.with_file_name(format!("{}.pt.md", &name[..name.len() - 3]));
        if !pt_path.exists() {
            problems.push(format!(
                "{name}: no Portuguese page ({})",
                pt_path.display()
            ));
            continue;
        }
        let en = std::fs::read_to_string(en_path).expect("read English page");
        let pt = std::fs::read_to_string(&pt_path).expect("read Portuguese page");

        // The key itself: English pages say `Status`/`Date`, Portuguese ones say
        // `Estado`/`Data`. A Portuguese page carrying the English key is the drift
        // measured above, so it is an error even though its value may be correct.
        for (text, lang, want, wrong) in [
            (&en, "English", "Status", "Estado"),
            (&en, "English", "Date", "Data"),
            (&pt, "Portuguese", "Estado", "Status"),
            (&pt, "Portuguese", "Data", "Date"),
        ] {
            if field(text, want).is_none() {
                problems.push(format!(
                    "{name} ({lang}): front matter has no `- {want}:` line"
                ));
            }
            if field(text, wrong).is_some() {
                problems.push(format!(
                    "{name} ({lang}): front matter uses the other language's key `- {wrong}:`; \
                     this page must say `- {want}:`"
                ));
            }
        }

        // The titles must name the same code. The ADR 0029 drift was invisible to a
        // status check alone: both pages carried a plausible status, but the English
        // title named `Scope::Global` and the Portuguese one did not, because the
        // two pages described different decisions. Comparing the backticked symbols
        // of the two H1 lines catches that with no false positives.
        let (en_title, pt_title) = (
            en.lines().next().unwrap_or_default(),
            pt.lines().next().unwrap_or_default(),
        );
        let (en_syms, pt_syms) = (backticked(en_title), backticked(pt_title));
        if en_syms != pt_syms {
            let only_en: Vec<_> = en_syms.difference(&pt_syms).collect();
            let only_pt: Vec<_> = pt_syms.difference(&en_syms).collect();
            problems.push(format!(
                "{name}: the two titles name different code — only in English: {only_en:?}, \
                 only in Portuguese: {only_pt:?}. A title that names different symbols is \
                 usually a page left behind when the other was rewritten."
            ));
        }

        // Read the status under either key, so that a page with the wrong key still
        // has its VALUE checked in the same run — otherwise fixing the key is what
        // first reveals a wrong word, and the two defects surface one release apart.
        let pt_status = field(&pt, "Estado").or_else(|| field(&pt, "Status"));
        let (Some(en_status), Some(pt_status)) = (field(&en, "Status"), pt_status) else {
            continue;
        };
        let (en_word, pt_word) = (status_word(&en_status), status_word(&pt_status));

        match en_to_pt.get(en_word) {
            None => problems.push(format!(
                "{name} (English): unknown status `{en_word}`; expected one of {:?}",
                en_to_pt.keys().collect::<Vec<_>>()
            )),
            Some(expected) if *expected != pt_word => problems.push(format!(
                "{name}: the pair disagrees — English says `{en_word}`, Portuguese says \
                 `{pt_word}` (expected `{expected}`). One of the two pages was updated and \
                 the other was not."
            )),
            Some(_) => {}
        }

        match (field(&en, "Date"), field(&pt, "Data")) {
            (Some(a), Some(b)) if a != b => problems.push(format!(
                "{name}: the pair disagrees on the date — English `{a}`, Portuguese `{b}`"
            )),
            _ => {}
        }
    }

    assert!(
        problems.is_empty(),
        "ADR front matter drifted between the English and Portuguese pages \
         ({} problem(s)):\n{}",
        problems.len(),
        problems.join("\n")
    );
}
