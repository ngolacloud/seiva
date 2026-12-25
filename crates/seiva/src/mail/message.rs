//! The message: a value that cannot be built with an injected header.
//!
//! ADR 0041 makes construction the choke point. `Mail` has no public fields and
//! no public constructor other than [`Mail::builder`]; every header-bound field
//! passes [`check_header_text`] on the way in, so the only way to hold a `Mail`
//! is to hold one that is safe to render.

use core::fmt;

use seiva_core::ports::Scope;

use crate::mail::address::check_header_text;
use crate::mail::MailError;

/// A header a caller may not set, because the message owns it.
///
/// This is the second half of the injection defence. Refusing `\r\n` stops a
/// caller from *smuggling* a header inside a value; refusing these names stops a
/// caller from simply *asking* for one. A custom `Bcc` would add a silent
/// recipient the envelope never showed; a custom `From` would forge the sender
/// the relay signs for; `Content-Type` and `Content-Transfer-Encoding` decide how
/// the bodies below are framed, so a caller that sets them can make the text
/// body parse as something else entirely.
const RESERVED_HEADERS: &[&str] = &[
    "bcc",
    "cc",
    "content-transfer-encoding",
    "content-type",
    "from",
    "mime-version",
    "reply-to",
    "sender",
    "subject",
    "to",
];

/// The longest subject this module will build: RFC 5322 recommends a 998-octet
/// line, and a subject longer than that is folded or truncated by somebody else.
const MAX_SUBJECT_BYTES: usize = 900;

/// The most recipients one message may address, across `to`, `cc` and `bcc`.
///
/// A cap, not a policy: a caller with a thousand recipients wants a campaign, and
/// a campaign that arrives as one message is a deliverability incident.
pub const MAX_RECIPIENTS: usize = 50;

/// A file carried with the message.
#[derive(Clone, PartialEq, Eq)]
pub struct Attachment {
    filename: String,
    content_type: String,
    bytes: Vec<u8>,
}

impl Attachment {
    /// A new attachment.
    ///
    /// # Errors
    ///
    /// [`MailError::InvalidAttachment`] if the filename is empty, carries a
    /// control character or a path separator, or the content type is empty or
    /// carries a control character. A filename reaches a
    /// `Content-Disposition` header, so it is header-bound like any other.
    pub fn new(
        filename: impl Into<String>,
        content_type: impl Into<String>,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<Self, MailError> {
        let filename = filename.into();
        let content_type = content_type.into();
        let invalid = || MailError::InvalidAttachment;
        if filename.is_empty() || content_type.is_empty() {
            return Err(invalid());
        }
        check_header_text(&filename).map_err(|()| invalid())?;
        check_header_text(&content_type).map_err(|()| invalid())?;
        // A filename is a label, never a path: `../` in a
        // `Content-Disposition` is a client-side write primitive.
        if filename.contains('/') || filename.contains('\\') || filename.contains("..") {
            return Err(invalid());
        }
        Ok(Self {
            filename,
            content_type,
            bytes: bytes.into(),
        })
    }

    /// The label the recipient's agent shows and saves under.
    #[must_use]
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// The MIME type the part is framed with.
    #[must_use]
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// The bytes themselves.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl fmt::Debug for Attachment {
    /// Renders the label and the size, never the bytes.
    ///
    /// An attachment is the invoice, the export, the recovery kit. A `Debug` that
    /// printed it would put it in every log line that printed the message.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attachment")
            .field("filename", &self.filename)
            .field("content_type", &self.content_type)
            .field("bytes", &format_args!("<{} bytes>", self.bytes.len()))
            .finish()
    }
}

/// A validated message, ready for any [`Mailer`](crate::mail::Mailer).
///
/// Holding one is the proof: there is no way to construct a `Mail` whose
/// subject, sender, recipients, custom headers or attachment names could open a
/// header the caller did not declare.
#[derive(Clone, PartialEq, Eq)]
pub struct Mail {
    from: crate::mail::Address,
    to: Vec<crate::mail::Address>,
    cc: Vec<crate::mail::Address>,
    bcc: Vec<crate::mail::Address>,
    subject: String,
    text: String,
    html: Option<String>,
    headers: Vec<(String, String)>,
    attachments: Vec<Attachment>,
    scope: Scope,
}

impl Mail {
    /// Starts a message from its sender, its tenant and its subject.
    #[must_use]
    pub fn builder(
        from: crate::mail::Address,
        scope: Scope,
        subject: impl Into<String>,
    ) -> MailBuilder {
        MailBuilder {
            from,
            scope,
            subject: subject.into(),
            to: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            text: None,
            html: None,
            headers: Vec::new(),
            attachments: Vec::new(),
        }
    }

    /// The envelope sender.
    #[must_use]
    pub fn from(&self) -> &crate::mail::Address {
        &self.from
    }

    /// The visible recipients.
    #[must_use]
    pub fn to(&self) -> &[crate::mail::Address] {
        &self.to
    }

    /// The carbon copies.
    #[must_use]
    pub fn cc(&self) -> &[crate::mail::Address] {
        &self.cc
    }

    /// The blind carbon copies.
    #[must_use]
    pub fn bcc(&self) -> &[crate::mail::Address] {
        &self.bcc
    }

    /// The subject.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// The plain-text body, which every message has.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The HTML body, when the message carries one.
    #[must_use]
    pub fn html(&self) -> Option<&str> {
        self.html.as_deref()
    }

    /// The custom headers, in the order they were added.
    #[must_use]
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// The attachments.
    #[must_use]
    pub fn attachments(&self) -> &[Attachment] {
        &self.attachments
    }

    /// The tenant this message is sent on behalf of.
    #[must_use]
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// Every address the message will be delivered to, across all three lists.
    ///
    /// What a transport hands to `RCPT TO`, and what a per-tenant send budget
    /// counts.
    pub fn recipients(&self) -> impl Iterator<Item = &crate::mail::Address> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }
}

impl fmt::Debug for Mail {
    /// Renders the envelope and the sizes, never the bodies.
    ///
    /// The body of a transactional email is the password-reset link, the
    /// one-time code, the invitation token. A `Debug` that printed it would put a
    /// live credential in every log line that printed the message — exactly the
    /// "credentials are never logged" consequence the ADR promises.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mail")
            .field("from", &self.from)
            .field("to", &self.to)
            .field("cc", &self.cc)
            .field("bcc", &self.bcc)
            .field("subject", &self.subject)
            .field("text", &format_args!("<{} bytes>", self.text.len()))
            .field(
                "html",
                &format_args!(
                    "<{}>",
                    self.html
                        .as_ref()
                        .map_or_else(|| "none".to_owned(), |h| format!("{} bytes", h.len()))
                ),
            )
            .field("headers", &HeaderNames(&self.headers))
            .field("attachments", &self.attachments)
            .field("scope", &self.scope)
            .finish()
    }
}

/// Header **names** only: a custom header carries a correlation id as often as
/// it carries an unsubscribe token.
struct HeaderNames<'a>(&'a [(String, String)]);

impl fmt::Debug for HeaderNames<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(n, _)| n))
            .finish()
    }
}

/// Builds a [`Mail`], refusing at [`MailBuilder::build`] rather than panicking.
#[derive(Clone, Debug)]
pub struct MailBuilder {
    from: crate::mail::Address,
    scope: Scope,
    subject: String,
    to: Vec<crate::mail::Address>,
    cc: Vec<crate::mail::Address>,
    bcc: Vec<crate::mail::Address>,
    text: Option<String>,
    html: Option<String>,
    headers: Vec<(String, String)>,
    attachments: Vec<Attachment>,
}

impl MailBuilder {
    /// Adds a visible recipient.
    #[must_use]
    pub fn to(mut self, address: crate::mail::Address) -> Self {
        self.to.push(address);
        self
    }

    /// Adds a carbon copy.
    #[must_use]
    pub fn cc(mut self, address: crate::mail::Address) -> Self {
        self.cc.push(address);
        self
    }

    /// Adds a blind carbon copy.
    #[must_use]
    pub fn bcc(mut self, address: crate::mail::Address) -> Self {
        self.bcc.push(address);
        self
    }

    /// Sets the plain-text body.
    ///
    /// A body is **not** header-bound: it may hold newlines, and must, since it
    /// is the message. Framing it so a newline cannot end the body early is the
    /// transport's job, not the caller's.
    #[must_use]
    pub fn text(mut self, body: impl Into<String>) -> Self {
        self.text = Some(body.into());
        self
    }

    /// Sets the HTML body.
    #[must_use]
    pub fn html(mut self, body: impl Into<String>) -> Self {
        self.html = Some(body.into());
        self
    }

    /// Adds a custom header.
    ///
    /// Refused at [`MailBuilder::build`] if the name is one the message owns
    /// (`Bcc`, `Cc`, `Content-Transfer-Encoding`, `Content-Type`, `From`,
    /// `MIME-Version`, `Reply-To`, `Sender`, `Subject`, `To`), or if either half
    /// carries a control character.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Adds an attachment.
    #[must_use]
    pub fn attach(mut self, attachment: Attachment) -> Self {
        self.attachments.push(attachment);
        self
    }

    /// Validates everything and produces the message.
    ///
    /// # Errors
    ///
    /// - [`MailError::NoRecipient`] when `to`, `cc` and `bcc` are all empty.
    /// - [`MailError::TooManyRecipients`] past [`MAX_RECIPIENTS`].
    /// - [`MailError::InvalidSubject`] for an empty, over-long or
    ///   control-bearing subject.
    /// - [`MailError::NoBody`] when no text body was set.
    /// - [`MailError::ReservedHeader`] for a header the message owns.
    /// - [`MailError::InvalidHeaderName`] / [`MailError::InvalidHeaderValue`]
    ///   for a header that could open another one.
    pub fn build(self) -> Result<Mail, MailError> {
        let recipients = self.to.len() + self.cc.len() + self.bcc.len();
        if recipients == 0 {
            return Err(MailError::NoRecipient);
        }
        if recipients > MAX_RECIPIENTS {
            return Err(MailError::TooManyRecipients {
                recipients,
                most: MAX_RECIPIENTS,
            });
        }
        if self.subject.is_empty() || self.subject.len() > MAX_SUBJECT_BYTES {
            return Err(MailError::InvalidSubject);
        }
        check_header_text(&self.subject).map_err(|()| MailError::InvalidSubject)?;
        let Some(text) = self.text else {
            return Err(MailError::NoBody);
        };
        for (name, value) in &self.headers {
            check_header_name(name)?;
            check_header_text(value).map_err(|()| MailError::InvalidHeaderValue {
                header: name.clone(),
            })?;
        }
        Ok(Mail {
            from: self.from,
            to: self.to,
            cc: self.cc,
            bcc: self.bcc,
            subject: self.subject,
            text,
            html: self.html,
            headers: self.headers,
            attachments: self.attachments,
            scope: self.scope,
        })
    }
}

/// Whether `name` is a header a caller may set at all.
///
/// # Errors
///
/// [`MailError::ReservedHeader`] when the message owns the name,
/// [`MailError::InvalidHeaderName`] when it is empty or is not a `field-name`
/// as RFC 5322 defines one (printable ASCII, no colon, no space).
fn check_header_name(name: &str) -> Result<(), MailError> {
    if name.is_empty() {
        return Err(MailError::InvalidHeaderName {
            header: String::new(),
        });
    }
    let printable_ascii_without_colon = |c: char| c.is_ascii_graphic() && c != ':';
    if !name.chars().all(printable_ascii_without_colon) {
        return Err(MailError::InvalidHeaderName {
            header: format!("<{} bytes>", name.len()),
        });
    }
    let lowercase = name.to_ascii_lowercase();
    if RESERVED_HEADERS.contains(&lowercase.as_str()) {
        return Err(MailError::ReservedHeader { header: lowercase });
    }
    Ok(())
}
