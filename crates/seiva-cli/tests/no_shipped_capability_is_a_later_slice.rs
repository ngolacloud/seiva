//! A module doc must not call a capability a "later slice" once it has shipped.
//!
//! Module docs are the first thing an adopter reads, and since the published
//! rustdoc is built from this tree they are also what the site serves. Five of
//! them were measured stale on 2026-12-21, each promising a capability that the
//! tree already carries:
//!
//! | doc | what it said | what the tree had |
//! |-----|--------------|-------------------|
//! | `seiva-jobs` | "nothing a product enqueues survives a restart" | `impl JobQueue for PgJobQueue` |
//! | `seiva-mail` | "DKIM and the MX pre-check are still later slices" | `MxPreCheck`, `check_recipients`, `dkim_for` |
//! | `seiva-mail/README.md` | "Still later slices: the DKIM selector…" | the same |
//! | `seiva-scim` | "`/Users` and `/Groups` … are later slices" | `users_router`, `groups_router`, `filter`, `PATCH` |
//! | `seiva-egress` | "Redirects are **off**, not re-validated" | a 1145-line `redirect.rs` that runs the policy per hop |
//!
//! The `seiva-jobs` one pointed the dangerous way: it told a product author that
//! the queue does not survive a restart, which is the kind of sentence somebody
//! writes their own persistence layer on top of.
//!
//! Each case here is an implication, not a search for the phrase "later slice":
//! **while this evidence is in the tree, that sentence may not be.** A capability
//! that really has not shipped keeps its promise, and the day one of these is
//! withdrawn the test is deleted with it — in the same diff, which is the point.

use std::path::{Path, PathBuf};

/// (what the doc may not say, where, the evidence, where the evidence lives)
const CLAIMS: &[(&str, &str, &str, &str)] = &[
    (
        "A durable backend is a later slice",
        "crates/seiva/src/jobs/mod.rs",
        "impl JobQueue for PgJobQueue",
        "crates/seiva-jobs-sqlx/src/lib.rs",
    ),
    (
        "the MX pre-check are still later slices",
        "crates/seiva-mail/src/lib.rs",
        "pub trait MxPreCheck",
        "crates/seiva-mail/src/precheck.rs",
    ),
    (
        "Still later slices: the DKIM selector",
        "crates/seiva-mail/README.md",
        "fn dkim_for",
        "crates/seiva-mail-smtp/src/lib.rs",
    ),
    (
        "`/Bulk` are later slices",
        "crates/seiva/src/scim/mod.rs",
        "pub fn users_router",
        "crates/seiva/src/scim/http.rs",
    ),
    (
        "Redirects are **off**, not re-validated",
        "crates/seiva/src/egress/client.rs",
        "fn strip_credentials",
        "crates/seiva/src/egress/redirect.rs",
    ),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(root().join(relative))
        .unwrap_or_else(|error| panic!("{relative}: {error}"))
}

#[test]
fn no_doc_promises_a_capability_the_tree_already_carries() {
    let mut stale = Vec::new();
    for (phrase, doc, evidence, evidence_file) in CLAIMS {
        if !read(evidence_file).contains(evidence) {
            // The capability really is gone or renamed: nothing to enforce, and
            // `the_evidence_each_claim_rests_on_is_real` says so loudly.
            continue;
        }
        if read(doc).contains(phrase) {
            stale.push(format!(
                "  - {doc} still says \"{phrase}\", but {evidence_file} carries \
                 `{evidence}`"
            ));
        }
    }
    assert!(
        stale.is_empty(),
        "these docs promise a capability that has shipped:\n{}",
        stale.join("\n")
    );
}

#[test]
fn the_evidence_each_claim_rests_on_is_real() {
    // Without this, every implication above is vacuously true the moment a file
    // is renamed, and the test would keep passing while the docs went stale
    // again. Measured: each of these is in the tree today.
    for (phrase, doc, evidence, evidence_file) in CLAIMS {
        let found = read(evidence_file);
        assert!(
            found.contains(evidence),
            "{evidence_file} no longer carries `{evidence}`. If the capability was \
             withdrawn, delete this claim and let {doc} say \"{phrase}\" again; if \
             it was renamed, name it here."
        );
    }
}

#[test]
fn the_corrected_docs_say_what_shipped_instead_of_going_quiet() {
    // Deleting the stale sentence would also pass the first test. The point is
    // that the reader is told what is there, so each correction names it.
    for (doc, named) in [
        ("crates/seiva/src/jobs/mod.rs", "PgJobQueue"),
        ("crates/seiva-mail/src/lib.rs", "check_recipients"),
        ("crates/seiva-mail/README.md", "check_recipients"),
        ("crates/seiva/src/scim/mod.rs", "users_router"),
        ("crates/seiva/src/egress/client.rs", "redirect.rs"),
    ] {
        assert!(
            read(doc).contains(named),
            "{doc} must name `{named}`, so a reader can go and check it"
        );
    }
}
