//! ADR 0056 D4: the canonical pair is `seiva service add` / `seiva service
//! remove`, and `module split` / `module merge` keep working as **deprecated**
//! aliases for one minor version.
//!
//! Three things are proved here, through the real binary:
//!
//! 1. The new spelling does exactly what the old one did — byte for byte on
//!    disk, not "looks similar".
//! 2. The old spelling still works and **says** it is deprecated, on stderr, so
//!    a script that pipes stdout reads exactly what it read before.
//! 3. The new verb's help no longer spends a sentence undoing its own word.

use std::path::{Path, PathBuf};
use std::process::Output;

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("service-verb-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clearing the scratch dir");
    }
    std::fs::create_dir_all(&dir).expect("creating the scratch dir");
    dir
}

fn run(dir: &Path, args: &[&str]) -> Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_seiva"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("running seiva")
}

fn seiva(dir: &Path, args: &[&str]) -> Output {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "`seiva {}` failed ({}):\n{}{}",
        args.join(" "),
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Every file under `root`, with its contents, so two runs can be compared
/// exactly rather than by the parts a test remembered to look at.
fn tree(root: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).expect("reading a directory");
        for entry in entries {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .expect("a path under the root")
                    .to_string_lossy()
                    .into_owned();
                let body = std::fs::read_to_string(&path).unwrap_or_default();
                out.push((rel, body));
            }
        }
    }
    out.sort();
    out
}

fn a_project(name: &str) -> PathBuf {
    let tmp = scratch(name);
    seiva(&tmp, &["project", "new", "shop", "--data", "sqlx"]);
    let root = tmp.join("shop");
    seiva(&root, &["module", "new", "orders"]);
    root
}

// ---------------------------------------------------------------------------
// 1. The new spelling does what the old one did.
// ---------------------------------------------------------------------------

#[test]
fn service_add_and_module_split_leave_the_same_project_on_disk() {
    let new_way = a_project("add");
    let old_way = a_project("split");

    seiva(&new_way, &["service", "add", "orders"]);
    seiva(&old_way, &["module", "split", "orders"]);

    assert_eq!(
        tree(&new_way),
        tree(&old_way),
        "`service add` is the same command under a name that does not lie"
    );
    assert!(new_way.join("apps/orders-service").is_dir());
}

#[test]
fn service_remove_and_module_merge_leave_the_same_project_on_disk() {
    let new_way = a_project("remove");
    let old_way = a_project("merge");
    seiva(&new_way, &["service", "add", "orders"]);
    seiva(&old_way, &["service", "add", "orders"]);

    seiva(&new_way, &["service", "remove", "orders"]);
    seiva(&old_way, &["module", "merge", "orders"]);

    assert_eq!(tree(&new_way), tree(&old_way));
    assert!(
        !new_way.join("apps/orders-service").exists(),
        "the service is gone and the module stayed"
    );
    assert!(new_way.join("modules/orders").is_dir());
}

#[test]
fn a_dry_run_under_the_new_verb_writes_nothing() {
    let root = a_project("dry");
    let before = tree(&root);
    let dry = stdout(&seiva(&root, &["service", "add", "orders", "--dry-run"]));
    assert!(
        dry.contains("schema/shop.schema (datasource orders, read from ORDERS_DATABASE_URL)"),
        "{dry}"
    );
    assert_eq!(tree(&root), before, "a dry run writes nothing");
}

#[test]
fn the_round_trip_returns_the_project_to_where_it_started() {
    let root = a_project("round");
    let before = tree(&root);
    seiva(&root, &["service", "add", "orders"]);
    assert_ne!(tree(&root), before, "something happened");
    seiva(&root, &["service", "remove", "orders"]);
    assert_eq!(
        tree(&root),
        before,
        "remove undoes exactly what add did, no residue"
    );
}

// ---------------------------------------------------------------------------
// 2. The old spelling works, and says it is deprecated.
// ---------------------------------------------------------------------------

#[test]
fn the_old_spelling_names_its_replacement_and_the_adr() {
    let root = a_project("notice");
    let out = seiva(&root, &["module", "split", "orders"]);
    let err = stderr(&out);
    assert!(err.contains("deprecated"), "{err}");
    assert!(
        err.contains("seiva service add"),
        "a deprecation notice that does not name the replacement sends the \
         reader looking: {err}"
    );
    assert!(err.contains("ADR 0056"), "{err}");

    let out = seiva(&root, &["module", "merge", "orders"]);
    let err = stderr(&out);
    assert!(err.contains("deprecated"), "{err}");
    assert!(err.contains("seiva service remove"), "{err}");
}

#[test]
fn the_notice_goes_to_stderr_and_leaves_stdout_byte_for_byte_as_it_was() {
    // A deprecation notice on stdout would break every script that pipes the
    // command's output — a breaking change wearing the word "deprecated".
    let new_way = a_project("stdout-new");
    let old_way = a_project("stdout-old");

    let fresh = seiva(&new_way, &["service", "add", "orders"]);
    let legacy = seiva(&old_way, &["module", "split", "orders"]);

    assert_eq!(
        stdout(&fresh),
        stdout(&legacy),
        "the old spelling's stdout is unchanged"
    );
    assert!(
        !stdout(&legacy).contains("deprecated"),
        "the notice leaked into stdout: {}",
        stdout(&legacy)
    );
    assert!(
        stderr(&fresh).is_empty(),
        "the new spelling warns about nothing: {}",
        stderr(&fresh)
    );
}

#[test]
fn the_new_verb_refuses_an_unknown_module_exactly_as_the_old_one_did() {
    let new_way = a_project("refuse-new");
    let old_way = a_project("refuse-old");

    let fresh = run(&new_way, &["service", "add", "notes"]);
    let legacy = run(&old_way, &["module", "split", "notes"]);

    assert!(!fresh.status.success(), "an unknown module is refused");
    assert_eq!(fresh.status.code(), legacy.status.code());
    assert_eq!(
        stdout(&fresh),
        stdout(&legacy),
        "the refusal did not change with the spelling"
    );
}

// ---------------------------------------------------------------------------
// 3. The help stops undoing its own word.
// ---------------------------------------------------------------------------

#[test]
fn the_new_help_does_not_spend_a_sentence_retracting_the_verb() {
    let root = a_project("help");
    let help = stdout(&seiva(&root, &["service", "add", "--help"]));
    // The ADR's complaint, in its own words: the help "has to spend a sentence
    // undoing the word: *this adds a deployment shape, it moves no code*".
    assert!(
        !help.contains("it moves no code"),
        "the new verb still retracts itself: {help}"
    );
    assert!(
        !help.to_lowercase().contains("split"),
        "the new verb's own help should not need the old word: {help}"
    );
    // It still says the true and useful thing, as information rather than as a
    // correction.
    assert!(
        help.contains("monolith"),
        "the reader must still learn the module keeps serving in the monolith: {help}"
    );
}

#[test]
fn the_old_help_says_plainly_that_it_is_deprecated() {
    let root = a_project("help-old");
    let help = stdout(&seiva(&root, &["module", "split", "--help"]));
    assert!(help.to_lowercase().contains("deprecated"), "{help}");
    assert!(help.contains("seiva service add"), "{help}");
}

#[test]
fn the_top_level_help_offers_the_noun() {
    let root = a_project("top");
    let help = stdout(&seiva(&root, &["--help"]));
    assert!(
        help.contains("service"),
        "`seiva --help` must list the canonical noun: {help}"
    );
}

#[test]
fn the_examples_a_reader_copies_from_teach_the_new_pair() {
    // The manual is rendered into each command's `--help` (EXAMPLES:/SEE ALSO:),
    // and that is what a reader copies from. It must not teach the deprecated
    // spelling.
    let root = a_project("manual");
    let add = stdout(&seiva(&root, &["service", "add", "--help"]));
    assert!(add.contains("EXAMPLES:"), "{add}");
    assert!(add.contains("seiva service add orders"), "{add}");
    assert!(
        !add.contains("seiva module split"),
        "the examples still teach the deprecated spelling: {add}"
    );

    let remove = stdout(&seiva(&root, &["service", "remove", "--help"]));
    assert!(remove.contains("seiva service remove orders"), "{remove}");
    assert!(!remove.contains("seiva module merge"), "{remove}");

    // And the one place that most needs it: the first command a reader meets.
    let module_new = stdout(&seiva(&root, &["module", "new", "--help"]));
    assert!(
        !module_new.contains("seiva module split"),
        "`module new` points newcomers at the next step; it must point at the \
         living name: {module_new}"
    );
}

#[test]
fn generate_service_stays_the_natural_shorthand() {
    // ADR 0056 D4 keeps it: "`generate service` stays the natural shorthand".
    let shorthand = a_project("shorthand");
    let canonical = a_project("canonical");
    seiva(&shorthand, &["generate", "service", "orders"]);
    seiva(&canonical, &["service", "add", "orders"]);
    assert_eq!(tree(&shorthand), tree(&canonical));
    assert!(
        stderr(&run(&shorthand, &["generate", "service", "--help"])).is_empty(),
        "the shorthand is not deprecated and warns about nothing"
    );
}
