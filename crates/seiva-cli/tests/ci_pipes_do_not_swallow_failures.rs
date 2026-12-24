//! A pipe in a CI step must not be able to swallow a failure.
//!
//! GitHub runs a `run:` step on Linux as `bash -e`, **without** `pipefail`. So
//! `cargo test … | tee out.log` exits with `tee`'s status — zero, whatever the
//! tests did — and a green check can mean nothing ran. Measured on a development
//! machine: `bash -e -c 'false | tee /dev/null'` exits 0, and the same with
//! `-o pipefail` exits 1.
//!
//! This repository found that the hard way on 2026-12-21: four test steps piped
//! `cargo test` into `tee` so a later step could grep the log for the skip
//! marker. The grep covered the skip; it did not cover a *failure*. One of the
//! four named a single test out of twenty-eight, and one named none at all.
//!
//! The rule is deliberately about the exit code rather than about the greps: a
//! guard that names tests has to be kept in step with the tests, and the one
//! thing that cannot drift is `$?`.

use std::path::{Path, PathBuf};

use seiva_cli::lint::check_workflow_pipes;

fn workflows() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("the workflows directory")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "yml" || e == "yaml"))
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let name = format!(
                ".github/workflows/{}",
                path.file_name().expect("a file name").to_string_lossy()
            );
            let text = std::fs::read_to_string(&path).expect("a workflow file");
            (name, text)
        })
        .collect()
}

#[test]
fn no_ci_step_pipes_a_command_whose_failure_would_be_lost() {
    let workflows = workflows();
    assert!(
        workflows.len() >= 2,
        "read {} workflow files; the gate would be vacuous",
        workflows.len()
    );

    let mut violations = Vec::new();
    for (name, text) in &workflows {
        violations.extend(check_workflow_pipes(name, text));
    }
    assert!(
        violations.is_empty(),
        "a CI step can report green on a failure:\n{}",
        violations
            .iter()
            .map(|v| format!("  [{}] {}", v.rule, v.message))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn the_gate_catches_the_shape_this_repository_actually_had() {
    // Verbatim shape of the four steps as they stood, down to the guard that
    // follows and covers the skip marker but not a failure.
    let text = "\
jobs:
  jobs-sqlx:
    steps:
      - uses: actions/checkout@v7
      - name: Test (live claims against Postgres)
        run: cargo test --manifest-path \"$MANIFEST\" --locked -- --nocapture | tee out.log
      - name: The live tests really ran
        run: |
          set -euo pipefail
          grep -q 'a_job_outlives_the_process_that_enqueued_it \\.\\.\\. ok' out.log
";
    let violations = check_workflow_pipes("ci.yml", text);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].rule, "ci-pipe-swallows-the-exit-code");
    assert!(
        violations[0].message.contains("cargo test"),
        "the offending line has to be quoted, or a maintainer greps the file \
         themselves: {}",
        violations[0].message
    );
    assert!(
        violations[0].message.contains("ci.yml:6"),
        "and it has to say which line: {}",
        violations[0].message
    );
}

#[test]
fn a_step_that_sets_pipefail_is_clean_and_so_is_one_that_asks_for_bash() {
    let with_set = "\
jobs:
  j:
    steps:
      - name: Test
        run: |
          set -o pipefail
          cargo test | tee out.log
";
    assert!(
        check_workflow_pipes("ci.yml", with_set).is_empty(),
        "`set -o pipefail` in the block is the fix"
    );

    let with_shell = "\
jobs:
  j:
    steps:
      - name: Test
        shell: bash
        run: cargo test | tee out.log
";
    assert!(
        check_workflow_pipes("ci.yml", with_shell).is_empty(),
        "GitHub runs `shell: bash` as `bash --noprofile --norc -eo pipefail`, so \
         the step is covered without saying so twice"
    );
}

#[test]
fn the_yaml_block_scalar_bar_is_not_a_shell_pipe() {
    // `run: |` introduces a block scalar. A gate that read that bar as a pipe
    // would flag every multi-line step in the file, which is the way this rule
    // gets switched off.
    let text = "\
jobs:
  j:
    steps:
      - name: Build
        run: |
          cargo build
          cargo test
";
    assert!(
        check_workflow_pipes("ci.yml", text).is_empty(),
        "`run: |` is YAML, not a shell"
    );
}

#[test]
fn an_or_is_not_a_pipe_and_a_comment_about_one_is_not_an_offence() {
    let text = "\
jobs:
  j:
    steps:
      - name: Optional
        # This step used to say `cargo test | tee out.log`, and that is why the
        # fallback below exists.
        run: cargo test --quiet || echo 'the suite is red'
";
    assert!(
        check_workflow_pipes("ci.yml", text).is_empty(),
        "`||` is a fallback, and prose about a pipe is how this rule is explained \
         in the file it governs"
    );
}

#[test]
fn the_pipe_is_found_wherever_in_the_step_it_sits() {
    // Not only on the `run:` line: a pipe on the third line of a block is the
    // same defect, and the first version of this gate only looked at the step's
    // first line.
    let text = "\
jobs:
  j:
    steps:
      - name: Test
        run: |
          cargo build
          cargo test --locked \\
            -- --nocapture | tee out.log
";
    let violations = check_workflow_pipes("ci.yml", text);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(
        violations[0].message.contains("ci.yml:8"),
        "and it names the line the pipe is on: {}",
        violations[0].message
    );
}

#[test]
fn a_pipeline_that_says_it_tolerates_failure_is_exempt_and_only_just() {
    // The repository has exactly one of these, in the adoption canary: `seiva
    // doctor` is expected to exit non-zero on a bare runner, so the step says
    // `|| true` and then inspects the log with awk, which is the honest shape.
    let tolerated = "\
jobs:
  j:
    steps:
      - name: Report
        run: |
          seiva doctor | tee doctor.txt || true
          awk '/^  FAIL/ { exit 1 }' doctor.txt
";
    assert!(
        check_workflow_pipes("canary.yml", tolerated).is_empty(),
        "a pipeline that says `|| true` has decided, in the diff, that the \
         failure does not matter"
    );

    // And only just: the same pipeline without those words is the defect again.
    let not_tolerated = tolerated.replace(" || true", "");
    assert_eq!(
        check_workflow_pipes("canary.yml", &not_tolerated).len(),
        1,
        "the exemption is the words, not the shape"
    );

    // Nor does a `|| true` elsewhere in the step cover a different pipeline.
    let elsewhere = "\
jobs:
  j:
    steps:
      - name: Report
        run: |
          rm -f doctor.txt || true
          cargo test | tee out.log
";
    assert_eq!(
        check_workflow_pipes("canary.yml", elsewhere).len(),
        1,
        "the words have to be on the pipeline's own line"
    );
}
