//! The dev and test mailers, behind the `testing` feature.
//!
//! ADR 0002's doubles rule: no module should need a live relay to be exercised.
//! Neither of these is a transport — [`MemoryMailer`] remembers, [`ConsoleMailer`]
//! writes — and both are off by default so a release build cannot reach one.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::{Mail, MailError, MailResult, Mailer};

/// Captures every message for assertions, and sends nothing anywhere.
///
/// Also the failure injector: [`MemoryMailer::failing`] makes every send fail,
/// transiently or permanently, so a retry path can be proved without a relay
/// that happens to be down.
#[derive(Clone, Default)]
pub struct MemoryMailer {
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    sent: Vec<Mail>,
    outcome: Outcome,
}

#[derive(Default)]
enum Outcome {
    #[default]
    Deliver,
    Fail {
        transient: bool,
        reason: String,
    },
}

impl MemoryMailer {
    /// A mailer that accepts everything.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A mailer whose every send fails.
    ///
    /// `transient` picks which half of [`MailError::is_transient`] the failure
    /// lands on, which is what decides retry from dead-letter.
    #[must_use]
    pub fn failing(transient: bool, reason: impl Into<String>) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                sent: Vec::new(),
                outcome: Outcome::Fail {
                    transient,
                    reason: reason.into(),
                },
            })),
        }
    }

    /// Stops failing, so a later attempt in the same test succeeds.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock. A poisoned double is a
    /// failed test, and swallowing it would hide which one failed.
    pub fn recover(&self) {
        self.state
            .lock()
            .expect("the memory mailer's lock is poisoned")
            .outcome = Outcome::Deliver;
    }

    /// Every message accepted so far, in order.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock. A poisoned double is a
    /// failed test, and swallowing it would hide which one failed.
    #[must_use]
    pub fn sent(&self) -> Vec<Mail> {
        self.state
            .lock()
            .expect("the memory mailer's lock is poisoned")
            .sent
            .clone()
    }

    /// How many messages were accepted.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock. A poisoned double is a
    /// failed test, and swallowing it would hide which one failed.
    #[must_use]
    pub fn count(&self) -> usize {
        self.state
            .lock()
            .expect("the memory mailer's lock is poisoned")
            .sent
            .len()
    }
}

#[async_trait]
impl Mailer for MemoryMailer {
    async fn send(&self, message: &Mail) -> MailResult<()> {
        let mut state = self
            .state
            .lock()
            .expect("the memory mailer's lock is poisoned");
        match &state.outcome {
            Outcome::Deliver => {
                state.sent.push(message.clone());
                Ok(())
            }
            Outcome::Fail { transient, reason } => Err(MailError::Transport {
                transient: *transient,
                source: reason.clone().into(),
            }),
        }
    }
}

/// Renders every message to a captured sink instead of a relay.
///
/// The dev mailer: a developer reads the verification link in the terminal
/// rather than configuring a relay. It writes into a buffer rather than straight
/// to stdout so the rendering itself is testable — a double that cannot be
/// asserted on is a double nobody checks.
///
/// **It renders the envelope and the bodies**, which is the point and also the
/// reason it is `testing`-only: `Mail`'s own `Debug` hides the bodies precisely
/// because they carry live credentials.
#[derive(Clone, Default)]
pub struct ConsoleMailer {
    written: Arc<Mutex<String>>,
}

impl ConsoleMailer {
    /// A new console mailer with an empty transcript.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Everything rendered so far.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock. A poisoned double is a
    /// failed test, and swallowing it would hide which one failed.
    #[must_use]
    pub fn transcript(&self) -> String {
        self.written
            .lock()
            .expect("the console mailer's lock is poisoned")
            .clone()
    }
}

#[async_trait]
impl Mailer for ConsoleMailer {
    async fn send(&self, message: &Mail) -> MailResult<()> {
        use std::fmt::Write as _;

        let mut out = self
            .written
            .lock()
            .expect("the console mailer's lock is poisoned");
        let _ = writeln!(out, "From: {}", message.from());
        for to in message.to() {
            let _ = writeln!(out, "To: {to}");
        }
        for cc in message.cc() {
            let _ = writeln!(out, "Cc: {cc}");
        }
        // Bcc is rendered too: this is a developer's terminal, and a blind copy
        // the developer cannot see is a blind copy nobody notices is wrong.
        for bcc in message.bcc() {
            let _ = writeln!(out, "Bcc: {bcc}");
        }
        let _ = writeln!(out, "Subject: {}", message.subject());
        for (name, value) in message.headers() {
            let _ = writeln!(out, "{name}: {value}");
        }
        let _ = writeln!(out, "\n{}", message.text());
        for attachment in message.attachments() {
            let _ = writeln!(
                out,
                "--- {} ({}, {} bytes)",
                attachment.filename(),
                attachment.content_type(),
                attachment.bytes().len()
            );
        }
        let _ = writeln!(out, "===");
        Ok(())
    }
}
