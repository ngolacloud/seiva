//! `seiva proto`: one proto3 **file** per facade.
//!
//! The composition root prints one document per linked facade, one after the other.
//! proto3 allows a single `syntax` and a single `package` per file, so that stream
//! is a valid `.proto` only when the project has one facade; `protoc` refuses the
//! rest («Multiple package definitions»). The documents cannot be merged either:
//! two facades may both declare a `CreateRequest`, and only the package keeps them
//! apart. So the stream is split here, which also covers a project whose generated
//! `main.rs` predates this module.

use std::path::{Path, PathBuf};

/// One facade's document, cut out of the stream the composition root prints.
#[derive(Debug, PartialEq, Eq)]
pub struct ProtoFile {
    /// The facade name, as its `service` spells it (`Notes`).
    pub service: String,
    /// The proto package (`seiva.notes.v1`).
    pub package: String,
    /// The complete document, ending in one newline.
    pub text: String,
}

impl ProtoFile {
    /// Where the file goes under the output directory: the directory mirrors the
    /// package, as `protoc` and `buf` expect (`seiva/notes/v1/notes.proto`).
    pub fn path(&self) -> PathBuf {
        let mut path: PathBuf = self.package.split('.').collect();
        path.push(format!("{}.proto", self.service.to_lowercase()));
        path
    }
}

/// Splits the stream into documents, each starting at its own `syntax` line.
///
/// # Errors
///
/// A document without a `package` or a `service` line: not something `seiva::grpc`
/// renders, so nothing is guessed about it.
pub fn split(stream: &str) -> Result<Vec<ProtoFile>, String> {
    let mut texts: Vec<String> = Vec::new();
    for line in stream.lines() {
        if line.starts_with("syntax = ") {
            texts.push(String::new());
        }
        if let Some(text) = texts.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    texts
        .into_iter()
        .map(|text| {
            let find = |prefix: &str, end: &str| {
                text.lines()
                    .find_map(|line| line.strip_prefix(prefix)?.strip_suffix(end))
                    .map(str::to_owned)
                    .ok_or_else(|| format!("a proto document has no `{prefix}` line"))
            };
            Ok(ProtoFile {
                package: find("package ", ";")?,
                service: find("service ", " {")?,
                text: format!("{}\n", text.trim_end()),
            })
        })
        .collect()
}

/// The one document to print on standard output: the facade asked for, or the only
/// one there is.
///
/// # Errors
///
/// The facade does not exist, or there are several and none was named — printing
/// them together would not be a `.proto` file.
pub fn select<'a>(files: &'a [ProtoFile], facade: Option<&str>) -> Result<&'a ProtoFile, String> {
    let names = || {
        files
            .iter()
            .map(|file| file.service.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match (facade, files) {
        (_, []) => Err("this project has no facade to document (see `seiva module new`).".into()),
        (Some(name), _) => files
            .iter()
            .find(|file| file.service.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("no facade `{name}` here; this project has: {}.", names())),
        (None, [only]) => Ok(only),
        (None, _) => Err(format!(
            "this project has {} facades ({}), and a .proto file holds one package. Write \
             one file each with `seiva proto --out proto`, or print one with \
             `seiva proto --facade <NAME>`.",
            files.len(),
            names()
        )),
    }
}

/// Writes each document under `dir` and returns the paths written.
///
/// # Errors
///
/// Any I/O error, naming the path.
pub fn write<'a>(
    dir: &Path,
    files: impl IntoIterator<Item = &'a ProtoFile>,
) -> Result<Vec<PathBuf>, String> {
    files
        .into_iter()
        .map(|file| {
            let path = dir.join(file.path());
            path.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, &file.text))
                .map_err(|error| format!("could not write {}: {error}", path.display()))?;
            Ok(path)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(service: &str) -> String {
        format!(
            "syntax = \"proto3\";\n\npackage seiva.{}.v1;\n\nservice {service} {{\n  \
             rpc Create(CreateRequest) returns (CreateResponse);\n}}\n\nmessage CreateRequest {{}}\n",
            service.to_lowercase()
        )
    }

    #[test]
    fn a_stream_of_two_facades_becomes_two_files_with_one_package_each() {
        // `println!` per document, as the generated composition root does.
        let stream = format!("{}\n{}\n", document("Notes"), document("Tags"));
        let files = split(&stream).unwrap();
        assert_eq!(files.len(), 2);
        for file in &files {
            assert_eq!(file.text.matches("\npackage ").count(), 1);
            assert_eq!(file.text, document(&file.service));
        }
        assert_eq!(files[1].path(), Path::new("seiva/tags/v1/tags.proto"));
    }

    #[test]
    fn standard_output_carries_one_document_or_a_refusal_that_names_the_way_out() {
        let two = split(&(document("Notes") + &document("Tags"))).unwrap();
        let refusal = select(&two, None).unwrap_err();
        assert!(refusal.contains("Notes, Tags") && refusal.contains("--out"));
        assert_eq!(select(&two, Some("tags")).unwrap().service, "Tags");
        assert!(select(&two, Some("nope")).unwrap_err().contains("Notes"));
        assert_eq!(select(&two[..1], None).unwrap().service, "Notes");
        assert!(select(&[], None).is_err());
    }
}
