//! ADR 0056 D5's port, measured.
//!
//! Three properties carry the slice, and each has a probe:
//!
//! 1. **A credential never reaches a rendering.** A push URL routinely carries
//!    a token; every error, log line and `Debug` in a framework is a way to
//!    publish it.
//! 2. **A name git would refuse is refused here**, by the rule that refused it —
//!    above all a leading `-`, which anything that ever shells out reads as an
//!    option.
//! 3. **The refusals a caller can get wrong are refusals**, not silent
//!    successes: no second `init`, no empty commit, no moved tag.

use std::sync::Arc;

use seiva_core::git::testing::InMemoryGit;
use seiva_core::git::{
    check_ref_name, Author, GitError, GitRepo, RefNameError, Remote, MAX_REF_NAME,
};

const TOKEN: &str = "ghp_6f2b19ad4c8e07b35d91fa26c40e8b7d35a9";

fn author() -> Author {
    Author::new("Ana", "ana@example.test").expect("a complete author")
}

async fn a_repo() -> InMemoryGit {
    let git = InMemoryGit::new();
    git.init("/tmp/project").await.expect("init");
    git
}

// ---------------------------------------------------------------------------
// 1. The credential.
// ---------------------------------------------------------------------------

#[test]
fn a_token_in_a_push_url_survives_no_rendering() {
    let remote = Remote::new(
        "origin",
        format!("https://x-access-token:{TOKEN}@github.com/ngolacloud/seiva.git"),
    );

    for rendered in [format!("{remote}"), format!("{remote:?}")] {
        assert!(
            !rendered.contains(TOKEN),
            "the token reached a rendering: {rendered}"
        );
        assert!(
            rendered.contains("github.com/ngolacloud/seiva.git"),
            "and the useful part is still there: {rendered}"
        );
    }
    // The username is NOT a secret and stays legible: hiding it would cost a
    // reader the one thing that identifies which credential was used.
    assert!(format!("{remote}").contains("x-access-token"));
    assert!(format!("{remote}").contains("***"));

    // The URL the port hands a backend carries nothing at all.
    assert_eq!(
        remote.url(),
        "https://github.com/ngolacloud/seiva.git",
        "the stored URL is credential-free"
    );
    // And the secret is reachable only by asking for it by name.
    assert_eq!(remote.credential(), Some(("x-access-token", TOKEN)));
    assert!(remote.is_authenticated());
}

#[tokio::test]
async fn a_rejected_push_reports_the_remote_without_the_token() {
    let git = a_repo().await;
    git.stage("README.md", b"# shop").await.expect("stage");
    git.commit("first", &author()).await.expect("commit");
    git.refuse_push("remote: Permission to ngolacloud/seiva.git denied");

    let remote = Remote::new("origin", format!("https://ci:{TOKEN}@github.com/o/r.git"));
    let err = git
        .push(&remote, "main")
        .await
        .expect_err("the remote refused");

    // This is the error most likely to be logged whole, in full, by a CI job.
    let rendered = format!("{err}");
    assert!(!rendered.contains(TOKEN), "{rendered}");
    assert!(rendered.contains("denied"), "{rendered}");
    assert!(rendered.contains("github.com/o/r.git"), "{rendered}");
    assert!(
        !format!("{err:?}").contains(TOKEN),
        "nor through Debug: {err:?}"
    );
}

#[tokio::test]
async fn the_double_records_the_credential_free_url() {
    // A double that stored the authenticated URL would put the token in a test's
    // own failure output, which is a log like any other.
    let git = a_repo().await;
    git.stage("a", b"1").await.expect("stage");
    git.commit("first", &author()).await.expect("commit");
    let remote = Remote::new("origin", format!("https://ci:{TOKEN}@github.com/o/r.git"));
    git.push(&remote, "main").await.expect("push");

    let pushes = git.pushes();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].0, "origin");
    assert_eq!(pushes[0].1, "https://github.com/o/r.git");
    assert_eq!(pushes[0].2, "main");
    assert!(!format!("{pushes:?}").contains(TOKEN), "{pushes:?}");
}

#[test]
fn a_url_without_a_credential_is_left_exactly_as_given() {
    for url in [
        "https://github.com/ngolacloud/seiva.git",
        "git@github.com:ngolacloud/seiva.git",
        // `user@host` with no password: there is nothing secret to hold apart,
        // and hiding a username from a log buys nothing.
        "ssh://git@github.com/ngolacloud/seiva.git",
    ] {
        let remote = Remote::new("origin", url);
        assert_eq!(remote.url(), url, "{url}");
        assert_eq!(remote.credential(), None, "{url}");
        assert!(!remote.is_authenticated(), "{url}");
        assert_eq!(format!("{remote}"), url);
    }
}

#[test]
fn an_at_sign_in_the_path_is_not_read_as_a_credential() {
    // A path may legitimately contain `@` (a scoped package, a user directory,
    // a ref suffix). Reading it as userinfo silently rewrites the URL a push
    // goes to — and with a port in the host there is a `:` to be mistaken for a
    // password separator, so the invented credential looks plausible.
    for url in [
        "https://gitlab.example.test/~user/repo@v2.git",
        "https://git.example.test:8443/~user/repo@v2.git",
    ] {
        let remote = Remote::new("origin", url);
        assert_eq!(
            remote.url(),
            url,
            "the URL a push goes to must not be rewritten: {url}"
        );
        assert_eq!(remote.credential(), None, "{url}");
    }
}

// ---------------------------------------------------------------------------
// 2. Reference names.
// ---------------------------------------------------------------------------

#[test]
fn a_name_that_would_become_a_command_line_option_is_refused_by_that_rule() {
    // The one that matters most: anything that ever shells out reads `--force`
    // as a flag. Naming the rule, and not merely refusing, is what lets a CLI
    // say the useful thing back.
    assert_eq!(
        check_ref_name("--force"),
        Err(RefNameError::LeadsWithDash),
        "a leading dash has its own answer, not `forbidden character`"
    );
    assert_eq!(check_ref_name("-x"), Err(RefNameError::LeadsWithDash));
}

#[test]
fn every_rule_git_has_is_a_rule_here() {
    let cases: [(&str, RefNameError); 9] = [
        ("", RefNameError::Empty),
        ("   ", RefNameError::Empty),
        ("my branch", RefNameError::Forbidden { ch: ' ' }),
        ("a~b", RefNameError::Forbidden { ch: '~' }),
        ("a:b", RefNameError::Forbidden { ch: ':' }),
        ("feature/x", RefNameError::Forbidden { ch: '/' }),
        ("a..b", RefNameError::DoubleDot),
        (".hidden", RefNameError::BadDot),
        ("release.lock", RefNameError::BadDot),
    ];
    for (name, expected) in cases {
        assert_eq!(check_ref_name(name), Err(expected), "for {name:?}");
    }
    // A control character is refused too: it renders as nothing and would make a
    // ref nobody can type again.
    assert!(matches!(
        check_ref_name("a\nb"),
        Err(RefNameError::Forbidden { .. })
    ));
}

#[test]
fn an_ordinary_name_passes() {
    for name in ["main", "develop", "v1.2.3", "fix-the-thing", "release_2026"] {
        assert_eq!(check_ref_name(name), Ok(()), "{name}");
    }
}

#[test]
fn a_generated_name_cannot_grow_without_bound() {
    let long = "a".repeat(MAX_REF_NAME);
    assert_eq!(check_ref_name(&long), Ok(()));
    let too_long = "a".repeat(MAX_REF_NAME + 1);
    assert_eq!(
        check_ref_name(&too_long),
        Err(RefNameError::TooLong {
            len: MAX_REF_NAME + 1
        })
    );
}

#[tokio::test]
async fn the_port_refuses_the_name_rather_than_the_backend() {
    let git = a_repo().await;
    for name in ["--force", "my branch", "a..b"] {
        let err = git.branch(name).await.expect_err("refused");
        assert!(
            matches!(&err, GitError::BadRefName { name: n, .. } if n == name),
            "a bad name must be refused as a bad name, not reported by the \
             backend in whatever words it uses: {err:?}"
        );
        // And the rule travels with it, through `source`.
        assert!(std::error::Error::source(&err).is_some(), "{err:?}");
    }
    let err = git.tag("--force").await.expect_err("refused");
    assert!(matches!(err, GitError::BadRefName { .. }), "{err:?}");
}

// ---------------------------------------------------------------------------
// 3. The refusals a caller can get wrong.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_second_init_is_refused_and_not_quietly_repeated() {
    let git = a_repo().await;
    let err = git.init("/tmp/project").await.expect_err("refused");
    assert!(
        matches!(err, GitError::AlreadyInitialised { .. }),
        "a second init is nearly always a loop that did not notice the first \
         succeeded: {err:?}"
    );
}

#[tokio::test]
async fn nothing_works_before_init() {
    let git = InMemoryGit::new();
    assert!(matches!(
        git.stage("a", b"1").await,
        Err(GitError::NotARepository { .. })
    ));
    assert!(matches!(
        git.commit("m", &author()).await,
        Err(GitError::NotARepository { .. })
    ));
    assert!(matches!(
        git.branch("x").await,
        Err(GitError::NotARepository { .. })
    ));
    assert!(matches!(
        git.diff().await,
        Err(GitError::NotARepository { .. })
    ));
}

#[tokio::test]
async fn an_empty_commit_is_refused() {
    let git = a_repo().await;
    assert!(matches!(
        git.commit("nothing happened", &author()).await,
        Err(GitError::NothingToCommit)
    ));

    // And staging a file with the content it already has stages nothing: a
    // framework that committed that would fill a history with records of no
    // change.
    git.stage("a", b"1").await.expect("stage");
    git.commit("first", &author()).await.expect("commit");
    git.stage("a", b"1").await.expect("stage again");
    assert!(
        git.diff().await.expect("diff").is_empty(),
        "staged is not the same as different"
    );
    assert!(matches!(
        git.commit("again", &author()).await,
        Err(GitError::NothingToCommit)
    ));
    assert_eq!(git.commits().len(), 1);
}

#[tokio::test]
async fn a_commit_records_somebody() {
    assert!(matches!(
        Author::new("", "a@b.test"),
        Err(GitError::NoAuthor)
    ));
    assert!(matches!(Author::new("Ana", "  "), Err(GitError::NoAuthor)));

    let git = a_repo().await;
    git.stage("a", b"1").await.expect("stage");
    assert!(matches!(
        git.commit("   ", &author()).await,
        Err(GitError::EmptyMessage)
    ));

    let commit = git
        .commit("first\nand a body", &author())
        .await
        .expect("commit");
    assert_eq!(
        commit.summary, "first",
        "the summary is the first line only"
    );
    assert_eq!(commit.author, author());
    assert_eq!(commit.changed, 1);
}

#[tokio::test]
async fn a_tag_that_exists_is_not_moved() {
    let git = a_repo().await;
    git.stage("a", b"1").await.expect("stage");
    git.commit("first", &author()).await.expect("commit");
    git.tag("v1.0.0").await.expect("tag");

    git.stage("a", b"2").await.expect("stage");
    git.commit("second", &author()).await.expect("commit");
    let err = git.tag("v1.0.0").await.expect_err("refused");
    assert!(
        matches!(err, GitError::RefExists { .. }),
        "moving a tag is how a release that was tested becomes one that was \
         not: {err:?}"
    );
    assert_eq!(git.tags(), vec!["v1.0.0".to_owned()]);
}

#[tokio::test]
async fn there_is_nothing_to_tag_before_the_first_commit() {
    let git = a_repo().await;
    assert!(matches!(
        git.tag("v0.1.0").await,
        Err(GitError::NothingToCommit)
    ));
}

#[tokio::test]
async fn a_branch_that_exists_is_refused_and_the_current_one_does_not_change() {
    let git = a_repo().await;
    git.branch("feature").await.expect("branch");
    assert_eq!(git.current_branch(), "feature");

    let err = git.branch("feature").await.expect_err("refused");
    assert!(matches!(err, GitError::RefExists { .. }), "{err:?}");
    assert!(
        git.branch("main").await.is_err(),
        "`main` was created by init and is not free either"
    );
    assert_eq!(
        git.current_branch(),
        "feature",
        "a refused branch did not move the head"
    );
}

#[tokio::test]
async fn a_push_of_a_branch_that_does_not_exist_is_refused_before_the_network() {
    let git = a_repo().await;
    git.stage("a", b"1").await.expect("stage");
    git.commit("first", &author()).await.expect("commit");
    let remote = Remote::new("origin", "https://github.com/o/r.git");

    let err = git.push(&remote, "nope").await.expect_err("refused");
    assert!(matches!(err, GitError::NoSuchRef { .. }), "{err:?}");
    assert!(
        git.pushes().is_empty(),
        "nothing reached the remote: {:?}",
        git.pushes()
    );
}

// ---------------------------------------------------------------------------
// The shape the callers need.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_scaffolds_first_commit_is_a_handful_of_calls_against_the_port() {
    // This is D5's whole claim: "the CLI consumes the port instead of a
    // subprocess, so scaffolding and GitOps become unit-testable". The test is
    // the demonstration — generic over the port, so it is the contract being
    // exercised and not the double.
    async fn scaffold<G: GitRepo>(git: &G, files: &[(&str, &[u8])]) -> Result<String, GitError> {
        git.init("/tmp/new-project").await?;
        for (path, content) in files {
            git.stage(path, content).await?;
        }
        let commit = git
            .commit(
                "chore: scaffold the project",
                &Author::new("seiva", "noreply@ngolacloud.test")?,
            )
            .await?;
        git.tag("v0.1.0").await?;
        Ok(commit.id)
    }

    let git = Arc::new(InMemoryGit::new());
    let id = scaffold(
        &Arc::clone(&git),
        &[("Cargo.toml", b"[workspace]"), ("README.md", b"# new")],
    )
    .await
    .expect("the scaffold ran against the port");

    assert_eq!(git.commits().len(), 1);
    assert_eq!(git.commits()[0].id, id);
    assert_eq!(git.commits()[0].changed, 2);
    assert_eq!(git.tags(), vec!["v0.1.0".to_owned()]);
    assert_eq!(git.committed("README.md").as_deref(), Some(&b"# new"[..]));
}

#[tokio::test]
async fn a_path_the_repository_does_not_hold_cannot_be_removed() {
    // A caller deleting a path that is not there has lost track of its own
    // state, and `Ok` would hide that.
    let git = a_repo().await;
    let err = git.remove("never-existed").await.expect_err("refused");
    assert!(matches!(err, GitError::NoSuchPath { .. }), "{err:?}");

    // One that was only staged, never committed, can still be taken back.
    git.stage("draft", b"1").await.expect("stage");
    git.remove("draft")
        .await
        .expect("a staged path can be unstaged");
    assert!(git.diff().await.expect("diff").is_empty());
}

#[tokio::test]
async fn a_diff_says_which_paths_changed_and_in_which_way() {
    let git = a_repo().await;
    git.stage("keep", b"1").await.expect("stage");
    git.stage("change", b"1").await.expect("stage");
    git.stage("drop", b"1").await.expect("stage");
    git.commit("first", &author()).await.expect("commit");

    git.stage("keep", b"1").await.expect("stage");
    git.stage("change", b"2").await.expect("stage");
    git.stage("add", b"1").await.expect("stage");
    git.remove("drop").await.expect("remove");

    let diff = git.diff().await.expect("diff");
    assert_eq!(diff.added, vec!["add".to_owned()]);
    assert_eq!(diff.modified, vec!["change".to_owned()]);
    assert_eq!(diff.removed, vec!["drop".to_owned()]);
    assert_eq!(diff.len(), 3);
    assert!(!diff.is_empty());
}
