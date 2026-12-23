//! All-or-nothing changes to a project.
//!
//! A generator creates files and edits several manifests. Written one by one, a missing
//! anchor in the third left a module half registered, which `seiva lint` accepted and a
//! second run refused as "already exists". Here every text is computed first; only then
//! is anything written, and a write that fails puts back what came before it.

use seiva_cli::scaffold::{GeneratedFile, ScaffoldError};
use std::path::{Path, PathBuf};

/// Changes computed and not yet written.
#[derive(Default)]
pub struct Staged {
    writes: Vec<(PathBuf, String)>,
}

impl Staged {
    /// Stages new files under `root`.
    ///
    /// # Errors
    ///
    /// A file that already exists: a generator never overwrites.
    pub fn create(&mut self, root: &Path, files: &[GeneratedFile]) -> Result<(), String> {
        for file in files {
            let path = root.join(&file.path);
            if path.exists() {
                return Err(format!("{} already exists", path.display()));
            }
            self.writes.push((path, file.contents.clone()));
        }
        Ok(())
    }

    /// Stages `text` for `path`, whether or not the file exists.
    pub fn write(&mut self, path: PathBuf, text: String) {
        match self.writes.iter_mut().find(|(p, _)| *p == path) {
            Some((_, staged)) => *staged = text,
            None => self.writes.push((path, text)),
        }
    }

    /// The text `path` will have: the staged one, else the one on disk.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn read(&self, path: &Path) -> Result<String, String> {
        if let Some((_, text)) = self.writes.iter().find(|(p, _)| p == path) {
            return Ok(text.clone());
        }
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))
    }

    /// Stages `transform` applied to `path`.
    ///
    /// # Errors
    ///
    /// The file cannot be read, or the transform refuses it.
    pub fn edit(
        &mut self,
        path: PathBuf,
        transform: impl FnOnce(&str) -> Result<String, ScaffoldError>,
    ) -> Result<(), String> {
        let next = transform(&self.read(&path)?).map_err(|e| format!("{}: {e}", path.display()))?;
        self.write(path, next);
        Ok(())
    }

    /// Writes everything, or nothing.
    ///
    /// # Errors
    ///
    /// The first I/O failure, after undoing the writes that came before it.
    pub fn commit(self) -> Result<(), String> {
        let mut undo = Undo::default();
        for (path, text) in &self.writes {
            if let Err(error) = undo.write(path, text) {
                undo.run();
                return Err(format!(
                    "writing {}: {error} (nothing was changed)",
                    path.display()
                ));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Undo {
    /// Each written path with what it held before (`None`: it did not exist).
    files: Vec<(PathBuf, Option<Vec<u8>>)>,
    dirs: Vec<PathBuf>,
}

impl Undo {
    fn write(&mut self, path: &Path, text: &str) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            let missing: Vec<PathBuf> = parent
                .ancestors()
                .take_while(|dir| !dir.as_os_str().is_empty() && !dir.exists())
                .map(Path::to_path_buf)
                .collect();
            for dir in missing.into_iter().rev() {
                std::fs::create_dir(&dir)?;
                self.dirs.push(dir);
            }
        }
        let before = match std::fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        self.files.push((path.to_path_buf(), before));
        std::fs::write(path, text)
    }

    fn run(self) {
        for (path, before) in self.files.into_iter().rev() {
            let _ = match before {
                Some(bytes) => std::fs::write(path, bytes),
                None => std::fs::remove_file(path),
            };
        }
        for dir in self.dirs.into_iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_write_puts_everything_back() {
        let root = std::env::temp_dir().join(format!("seiva-staged-{}", std::process::id()));
        std::fs::create_dir_all(root.join("taken")).expect("scratch");
        std::fs::write(root.join("a.toml"), "before").expect("seed");
        let mut staged = Staged::default();
        staged.write(root.join("a.toml"), "after".to_owned());
        staged.write(root.join("new/deep/b.rs"), "b".to_owned());
        // A directory where a file is wanted: the write fails.
        staged.write(root.join("taken"), "c".to_owned());
        let result = staged.commit();
        let a = std::fs::read_to_string(root.join("a.toml")).expect("a.toml");
        let new_exists = root.join("new").exists();
        std::fs::remove_dir_all(&root).expect("cleanup");
        assert!(result.is_err());
        assert_eq!(a, "before");
        assert!(!new_exists, "the directories it created are gone too");
    }
}
