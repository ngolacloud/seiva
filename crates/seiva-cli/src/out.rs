//! What the CLI prints, for a reader that may leave before the end.
//!
//! `seiva routes | head` closes the pipe early, and the standard `println!` panics on
//! that. These macros shadow the standard ones in the whole crate: a reader that left is
//! ignored, so the exit status still says what the command did (a module that was
//! generated was generated, whoever was listening).

use std::io::{ErrorKind, Write};

/// Writes to stdout. Anything but a closed pipe (a full disk, for one) ends the process,
/// because an incomplete document must not pass for a whole one.
pub fn stdout(args: std::fmt::Arguments<'_>) {
    if let Err(error) = std::io::stdout().write_fmt(args) {
        if error.kind() != ErrorKind::BrokenPipe {
            stderr(format_args!(
                "seiva: cannot write to standard output: {error}\n"
            ));
            std::process::exit(1);
        }
    }
}

/// Writes to stderr; there is nowhere left to report a failure.
pub fn stderr(args: std::fmt::Arguments<'_>) {
    let _ = std::io::stderr().write_fmt(args);
}

macro_rules! print {
    ($($arg:tt)*) => { $crate::out::stdout(format_args!($($arg)*)) };
}

macro_rules! println {
    () => { $crate::out::stdout(format_args!("\n")) };
    ($($arg:tt)*) => {{
        $crate::out::stdout(format_args!("{}\n", format_args!($($arg)*)))
    }};
}

macro_rules! eprintln {
    ($($arg:tt)*) => {{
        $crate::out::stderr(format_args!("{}\n", format_args!($($arg)*)))
    }};
}
