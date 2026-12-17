//! ADR 0056 D5 — **git as a port, not as a shell-out.**
//!
//! > "A platform framework writes repositories: a scaffold wants its first
//! > commit, GitOps wants rendered manifests committed, a migration wants
//! > provenance, and NgolaCloud will want a repository per application. Doing
//! > that by spawning `git` makes every one of those paths untestable."
//!
//! This crate is the contract and nothing else: it links no git library and
//! spawns no process. [`GitRepo`] is `init`, `commit`, `branch`, `tag`, `diff`
//! and `push`; [`check_ref_name`] is the validation that keeps a caller from
//! handing a backend a name git would refuse; [`Remote`] holds a push URL's
//! credential apart from the URL so nothing that renders it can publish it.
//!
//! # What this port refuses to make easy
//!
//! - **A commit that records nobody.** [`Author`] is required and cannot be
//!   empty. A scaffold's first commit is provenance; provenance signed by nobody
//!   is a line in a log.
//! - **An empty commit.** Committing nothing is a request to record that nothing
//!   happened, which is a bug in the caller every time a framework does it on a
//!   caller's behalf.
//! - **Re-initialising a repository.** `init` on a path that already holds one
//!   is refused, not silently re-run: a second `init` is almost always a loop
//!   that did not notice it had already succeeded.
//! - **A credential in a log.** See [`Remote`].
//!
//! # What it does not do
//!
//! There is no adapter here. `seiva-git-gix` and the CLI's switch from
//! subprocess to port are later slices; the in-memory double behind the
//! `testing` feature is what exists today, which makes the *callers* testable
//! and nothing else.

#![forbid(unsafe_code)]

mod refname;
mod remote;

#[cfg(feature = "testing")]
pub mod testing;

pub use refname::{check_ref_name, RefNameError, MAX_REF_NAME};
pub use remote::Remote;

use async_trait::async_trait;

/// Who a commit is recorded as.
///
/// Both halves are required: git itself will refuse a commit without them, and a
/// framework discovering that at the backend rather than at the call is a
/// framework reporting somebody else's error message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    name: String,
    email: String,
}

impl Author {
    /// The author `name <email>`.
    ///
    /// # Errors
    ///
    /// [`GitError::NoAuthor`] if either half is empty or only whitespace.
    pub fn new(name: impl Into<String>, email: impl Into<String>) -> Result<Self, GitError> {
        let name = name.into();
        let email = email.into();
        if name.trim().is_empty() || email.trim().is_empty() {
            return Err(GitError::NoAuthor);
        }
        Ok(Self { name, email })
    }

    /// The author's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The author's email.
    #[must_use]
    pub fn email(&self) -> &str {
        &self.email
    }
}

/// A commit, as this port reports it back.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Commit {
    /// The commit's identifier, as the backend spells it.
    pub id: String,
    /// The first line of the message.
    pub summary: String,
    /// Who it records.
    pub author: Author,
    /// How many paths it changed.
    pub changed: usize,
}

/// What changed between two states, by path.
///
/// Deliberately **not** a patch: a framework that renders diffs starts needing a
/// diff algorithm, and every caller named in D5 — a scaffold, a GitOps commit, a
/// migration's provenance — wants to know *which files*, not how their lines
/// moved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Diff {
    /// Paths present now and absent before.
    pub added: Vec<String>,
    /// Paths whose content differs.
    pub modified: Vec<String>,
    /// Paths absent now and present before.
    pub removed: Vec<String>,
}

impl Diff {
    /// Whether anything changed at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.removed.is_empty()
    }

    /// How many paths changed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.added.len() + self.modified.len() + self.removed.len()
    }
}

/// Why a git operation was refused or failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum GitError {
    /// `init` on a path that already holds a repository.
    AlreadyInitialised {
        /// The path.
        path: String,
    },
    /// An operation on a path that holds no repository.
    NotARepository {
        /// The path.
        path: String,
    },
    /// A commit was asked for with nothing staged.
    NothingToCommit,
    /// A commit was asked for without a usable author.
    NoAuthor,
    /// A commit message that is empty or only whitespace.
    EmptyMessage,
    /// A branch or tag name git would refuse.
    BadRefName {
        /// The name as given.
        name: String,
        /// The rule it broke.
        reason: RefNameError,
    },
    /// A branch or tag that already exists. A tag is **not** silently moved:
    /// moving one is how a release that was tested becomes a release that was
    /// not.
    RefExists {
        /// The name.
        name: String,
    },
    /// A branch or tag that does not exist.
    NoSuchRef {
        /// The name.
        name: String,
    },
    /// A path the repository does not hold.
    NoSuchPath {
        /// The path.
        path: String,
    },
    /// The remote rejected the push, or could not be reached. The message is the
    /// backend's; the [`Remote`] in it renders without its credential.
    PushRejected {
        /// Which remote.
        remote: Remote,
        /// What the backend said.
        reason: String,
    },
    /// Anything the backend itself failed at.
    Backend(Box<dyn std::error::Error + Send + Sync>),
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::AlreadyInitialised { path } => {
                write!(f, "`{path}` already holds a git repository")
            }
            GitError::NotARepository { path } => write!(f, "`{path}` is not a git repository"),
            GitError::NothingToCommit => f.write_str("nothing staged to commit"),
            GitError::NoAuthor => f.write_str("a commit needs an author name and email"),
            GitError::EmptyMessage => f.write_str("a commit message cannot be empty"),
            GitError::BadRefName { name, reason } => write!(f, "`{name}`: {reason}"),
            GitError::RefExists { name } => write!(f, "`{name}` already exists"),
            GitError::NoSuchRef { name } => write!(f, "`{name}` does not exist"),
            GitError::NoSuchPath { path } => {
                write!(f, "the repository does not hold `{path}`")
            }
            // The remote renders through its own `Display`, which replaces the
            // credential: this is the one error most likely to be logged whole.
            GitError::PushRejected { remote, reason } => {
                write!(f, "push to {remote} rejected: {reason}")
            }
            GitError::Backend(e) => write!(f, "git backend error: {e}"),
        }
    }
}

impl std::error::Error for GitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            GitError::Backend(e) => Some(&**e),
            GitError::BadRefName { reason, .. } => Some(reason),
            _ => None,
        }
    }
}

/// What a git operation returns.
pub type GitResult<T> = Result<T, GitError>;

/// Git, as a port.
///
/// Object-safe on purpose: a composition root holds `Arc<dyn GitRepo>` and hands
/// it to a scaffold, a GitOps writer and a migration recorder without any of
/// them naming an adapter.
#[async_trait]
pub trait GitRepo: Send + Sync {
    /// Create a repository at `path`.
    ///
    /// # Errors
    ///
    /// [`GitError::AlreadyInitialised`] if one is already there — a second
    /// `init` is nearly always a caller that did not notice the first.
    async fn init(&self, path: &str) -> GitResult<()>;

    /// Stage `path` with `content`, replacing whatever is there.
    ///
    /// Staging is part of the port because the alternative is a caller writing
    /// files and the port reading the filesystem, which is exactly the
    /// untestable shape D5 is about.
    ///
    /// # Errors
    ///
    /// [`GitError::NotARepository`] if nothing was initialised.
    async fn stage(&self, path: &str, content: &[u8]) -> GitResult<()>;

    /// Stage the **deletion** of `path`.
    ///
    /// Writing the test for [`Diff`] is what showed this was missing: without a
    /// verb that removes, `Diff::removed` was a field nothing could ever fill,
    /// and a GitOps writer whose rendered manifest disappears had no way to say
    /// so. A framework that can only add files turns a deleted resource into a
    /// resource nobody deletes.
    ///
    /// # Errors
    ///
    /// - [`GitError::NoSuchPath`] if neither the index nor the last commit holds
    ///   it — a caller deleting a path that is not there has lost track of its
    ///   own state, and answering `Ok` would hide that;
    /// - [`GitError::NotARepository`].
    async fn remove(&self, path: &str) -> GitResult<()>;

    /// Record everything staged as a commit.
    ///
    /// # Errors
    ///
    /// - [`GitError::NothingToCommit`] if nothing is staged;
    /// - [`GitError::EmptyMessage`] for an empty message;
    /// - [`GitError::NotARepository`].
    async fn commit(&self, message: &str, author: &Author) -> GitResult<Commit>;

    /// Create a branch at the current commit and switch to it.
    ///
    /// # Errors
    ///
    /// - [`GitError::BadRefName`] for a name git would refuse;
    /// - [`GitError::RefExists`] if it is already there;
    /// - [`GitError::NotARepository`].
    async fn branch(&self, name: &str) -> GitResult<()>;

    /// Tag the current commit.
    ///
    /// # Errors
    ///
    /// - [`GitError::BadRefName`];
    /// - [`GitError::RefExists`] — an existing tag is **not** moved;
    /// - [`GitError::NothingToCommit`] if there is no commit to tag;
    /// - [`GitError::NotARepository`].
    async fn tag(&self, name: &str) -> GitResult<()>;

    /// What is staged but not yet committed.
    ///
    /// # Errors
    ///
    /// [`GitError::NotARepository`].
    async fn diff(&self) -> GitResult<Diff>;

    /// Push `branch` to `remote`.
    ///
    /// The only method here that touches a network, which is why it is the only
    /// one a test has to think about.
    ///
    /// # Errors
    ///
    /// - [`GitError::NoSuchRef`] if the branch does not exist;
    /// - [`GitError::PushRejected`] if the remote refused or could not be
    ///   reached;
    /// - [`GitError::NotARepository`].
    async fn push(&self, remote: &Remote, branch: &str) -> GitResult<()>;
}

#[async_trait]
impl<T: GitRepo + ?Sized> GitRepo for std::sync::Arc<T> {
    async fn init(&self, path: &str) -> GitResult<()> {
        (**self).init(path).await
    }
    async fn stage(&self, path: &str, content: &[u8]) -> GitResult<()> {
        (**self).stage(path, content).await
    }
    async fn remove(&self, path: &str) -> GitResult<()> {
        (**self).remove(path).await
    }
    async fn commit(&self, message: &str, author: &Author) -> GitResult<Commit> {
        (**self).commit(message, author).await
    }
    async fn branch(&self, name: &str) -> GitResult<()> {
        (**self).branch(name).await
    }
    async fn tag(&self, name: &str) -> GitResult<()> {
        (**self).tag(name).await
    }
    async fn diff(&self) -> GitResult<Diff> {
        (**self).diff().await
    }
    async fn push(&self, remote: &Remote, branch: &str) -> GitResult<()> {
        (**self).push(remote, branch).await
    }
}
