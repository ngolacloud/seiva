//! What git will accept as a branch or tag name, checked here instead of by the
//! backend.
//!
//! A framework that passes a name straight through gets whatever the adapter
//! says — `gix` returns one error, a subprocess another, and the caller who
//! typed `my branch` reads about a revision parse failure. Worse, a name
//! beginning with `-` is read as an **option** by anything that ever shells out,
//! so validating here is also what keeps a later subprocess adapter from turning
//! a branch name into a flag.
//!
//! The rules are git's own (`git check-ref-format`), restricted to the part that
//! applies to a single path component — this port does not accept a
//! slash-bearing name, because a scaffold has no use for `feature/a/b` and
//! refusing it costs a caller nothing it needed.

/// Why a reference name was refused.
///
/// One variant per rule rather than a single string: a caller that wants to
/// explain the refusal in its own words — a CLI, an API, a form — needs to know
/// *which* rule, and a message is not a type.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RefNameError {
    /// Empty, or only whitespace.
    Empty,
    /// Starts with `-`, which every command-line git reads as an option.
    LeadsWithDash,
    /// Contains a character git refuses: space, `~`, `^`, `:`, `?`, `*`, `[`,
    /// `\`, `/`, or a control character.
    Forbidden {
        /// The offending character.
        ch: char,
    },
    /// Contains `..`, which git reads as a range.
    DoubleDot,
    /// Starts or ends with `.`, or ends with `.lock`: git refuses all three.
    BadDot,
    /// Longer than [`MAX_REF_NAME`] bytes. Not git's own limit — git has none
    /// worth the name — but a bound a framework needs so a generated name cannot
    /// grow until some filesystem refuses it instead.
    TooLong {
        /// How many bytes were given.
        len: usize,
    },
}

impl std::fmt::Display for RefNameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RefNameError::Empty => f.write_str("a reference name cannot be empty"),
            RefNameError::LeadsWithDash => f.write_str(
                "a reference name cannot start with `-`: git would read it as an option",
            ),
            RefNameError::Forbidden { ch } => {
                write!(f, "a reference name cannot contain {ch:?}")
            }
            RefNameError::DoubleDot => {
                f.write_str("a reference name cannot contain `..`: git reads it as a range")
            }
            RefNameError::BadDot => {
                f.write_str("a reference name cannot start or end with `.`, nor end with `.lock`")
            }
            RefNameError::TooLong { len } => {
                write!(
                    f,
                    "a reference name of {len} bytes exceeds the {MAX_REF_NAME}-byte limit"
                )
            }
        }
    }
}

impl std::error::Error for RefNameError {}

/// The longest reference name this port accepts, in bytes.
pub const MAX_REF_NAME: usize = 200;

/// Characters git refuses in a reference name, plus `/` (this port takes a
/// single component) and `\` (a Windows path separator that a backend may or may
/// not normalise — refusing it is the answer that is the same everywhere).
const FORBIDDEN: [char; 9] = [' ', '~', '^', ':', '?', '*', '[', '\\', '/'];

/// Check `name` against git's rules for a single reference component.
///
/// # Errors
///
/// [`RefNameError`], naming the rule that refused it.
pub fn check_ref_name(name: &str) -> Result<(), RefNameError> {
    if name.trim().is_empty() {
        return Err(RefNameError::Empty);
    }
    if name.len() > MAX_REF_NAME {
        return Err(RefNameError::TooLong { len: name.len() });
    }
    // Before anything else: a leading `-` is the one that turns a name into a
    // flag, so it gets its own answer rather than being reported as "forbidden
    // character".
    if name.starts_with('-') {
        return Err(RefNameError::LeadsWithDash);
    }
    if let Some(ch) = name
        .chars()
        .find(|c| FORBIDDEN.contains(c) || c.is_control())
    {
        return Err(RefNameError::Forbidden { ch });
    }
    if name.contains("..") {
        return Err(RefNameError::DoubleDot);
    }
    if name.starts_with('.') || name.ends_with('.') || name.ends_with(".lock") {
        return Err(RefNameError::BadDot);
    }
    Ok(())
}
