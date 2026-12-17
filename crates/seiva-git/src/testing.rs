//! The in-memory repository, behind the `testing` feature.
//!
//! It is what makes the callers D5 names — a scaffold, a GitOps writer, a
//! migration's provenance — unit-testable: they take `Arc<dyn GitRepo>` and a
//! test hands them this instead of a directory and a subprocess.
//!
//! It does **not** pretend to be git. There is no object store, no merge, no
//! history walk: a commit is an id, a message, an author and a snapshot. What it
//! does model exactly is the part a caller can get wrong — the refusals.

use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;

use crate::{check_ref_name, Author, Commit, Diff, GitError, GitRepo, GitResult, Remote};

#[derive(Default)]
struct State {
    path: Option<String>,
    /// Path → content, as last staged.
    staged: BTreeMap<String, Vec<u8>>,
    /// Path → content, as of the last commit.
    committed: BTreeMap<String, Vec<u8>>,
    commits: Vec<Commit>,
    branches: Vec<String>,
    current_branch: String,
    tags: Vec<String>,
    /// `(remote name, url without credential, branch)` for every push that was
    /// allowed through, in order.
    pushes: Vec<(String, String, String)>,
    /// What the next push should be refused with, if anything.
    refuse_push: Option<String>,
}

/// A repository that lives in memory.
///
/// Cheap to clone? No — hold it in an `Arc`, like a product holds the real
/// adapter. That is the shape the port's blanket `impl for Arc<T>` exists for.
pub struct InMemoryGit {
    state: Mutex<State>,
}

impl Default for InMemoryGit {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryGit {
    /// An empty, uninitialised repository.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State {
                current_branch: "main".to_owned(),
                ..State::default()
            }),
        }
    }

    /// Make the next and every later push fail with `reason`.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    pub fn refuse_push(&self, reason: impl Into<String>) {
        self.lock().refuse_push = Some(reason.into());
    }

    /// Every commit recorded, oldest first.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn commits(&self) -> Vec<Commit> {
        self.lock().commits.clone()
    }

    /// The branch a commit would land on.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn current_branch(&self) -> String {
        self.lock().current_branch.clone()
    }

    /// Every tag, in creation order.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn tags(&self) -> Vec<String> {
        self.lock().tags.clone()
    }

    /// Every push that went through, as `(remote, url, branch)`.
    ///
    /// The url here is the **credential-free** one: a double that recorded the
    /// authenticated URL would put a token in a test's failure output, which is
    /// a log like any other.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn pushes(&self) -> Vec<(String, String, String)> {
        self.lock().pushes.clone()
    }

    /// What a path holds as of the last commit.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn committed(&self, path: &str) -> Option<Vec<u8>> {
        self.lock().committed.get(path).cloned()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .expect("the in-memory git repository is poisoned")
    }
}

fn require_repo(state: &State) -> GitResult<&String> {
    state.path.as_ref().ok_or_else(|| GitError::NotARepository {
        path: String::from("<uninitialised>"),
    })
}

#[async_trait]
impl GitRepo for InMemoryGit {
    async fn init(&self, path: &str) -> GitResult<()> {
        let mut state = self.lock();
        if let Some(existing) = state.path.clone() {
            return Err(GitError::AlreadyInitialised { path: existing });
        }
        state.path = Some(path.to_owned());
        let default_branch = state.current_branch.clone();
        state.branches.push(default_branch);
        Ok(())
    }

    async fn stage(&self, path: &str, content: &[u8]) -> GitResult<()> {
        let mut state = self.lock();
        require_repo(&state)?;
        state.staged.insert(path.to_owned(), content.to_vec());
        Ok(())
    }

    async fn remove(&self, path: &str) -> GitResult<()> {
        let mut state = self.lock();
        require_repo(&state)?;
        let known = state.staged.contains_key(path) || state.committed.contains_key(path);
        if !known {
            return Err(GitError::NoSuchPath {
                path: path.to_owned(),
            });
        }
        state.staged.remove(path);
        Ok(())
    }

    async fn commit(&self, message: &str, author: &Author) -> GitResult<Commit> {
        if message.trim().is_empty() {
            return Err(GitError::EmptyMessage);
        }
        let mut state = self.lock();
        require_repo(&state)?;
        // "Staged" is not "different": a caller that stages a file with the
        // content it already has has staged nothing, and a framework that turned
        // that into a commit would fill a history with records of no change.
        let changed = diff_of(&state).len();
        if changed == 0 {
            return Err(GitError::NothingToCommit);
        }
        let commit = Commit {
            id: format!("{:040x}", state.commits.len() + 1),
            summary: message.lines().next().unwrap_or_default().to_owned(),
            author: author.clone(),
            changed,
        };
        state.committed = state.staged.clone();
        state.commits.push(commit.clone());
        Ok(commit)
    }

    async fn branch(&self, name: &str) -> GitResult<()> {
        check_ref_name(name).map_err(|reason| GitError::BadRefName {
            name: name.to_owned(),
            reason,
        })?;
        let mut state = self.lock();
        require_repo(&state)?;
        if state.branches.iter().any(|b| b == name) {
            return Err(GitError::RefExists {
                name: name.to_owned(),
            });
        }
        state.branches.push(name.to_owned());
        state.current_branch = name.to_owned();
        Ok(())
    }

    async fn tag(&self, name: &str) -> GitResult<()> {
        check_ref_name(name).map_err(|reason| GitError::BadRefName {
            name: name.to_owned(),
            reason,
        })?;
        let mut state = self.lock();
        require_repo(&state)?;
        if state.commits.is_empty() {
            return Err(GitError::NothingToCommit);
        }
        if state.tags.iter().any(|t| t == name) {
            return Err(GitError::RefExists {
                name: name.to_owned(),
            });
        }
        state.tags.push(name.to_owned());
        Ok(())
    }

    async fn diff(&self) -> GitResult<Diff> {
        let state = self.lock();
        require_repo(&state)?;
        Ok(diff_of(&state))
    }

    async fn push(&self, remote: &Remote, branch: &str) -> GitResult<()> {
        let mut state = self.lock();
        require_repo(&state)?;
        if !state.branches.iter().any(|b| b == branch) {
            return Err(GitError::NoSuchRef {
                name: branch.to_owned(),
            });
        }
        if let Some(reason) = state.refuse_push.clone() {
            return Err(GitError::PushRejected {
                remote: remote.clone(),
                reason,
            });
        }
        state.pushes.push((
            remote.name().to_owned(),
            remote.url().to_owned(),
            branch.to_owned(),
        ));
        Ok(())
    }
}

/// Staged against committed, by path.
fn diff_of(state: &State) -> Diff {
    let mut diff = Diff::default();
    for (path, content) in &state.staged {
        match state.committed.get(path) {
            None => diff.added.push(path.clone()),
            Some(before) if before != content => diff.modified.push(path.clone()),
            Some(_) => {}
        }
    }
    for path in state.committed.keys() {
        if !state.staged.contains_key(path) {
            diff.removed.push(path.clone());
        }
    }
    diff
}
