//! The transactional-mail template registry of `seiva-mail` (ADR 0041).
//!
//! A product owns its copy; this owns the mechanism. [`MailTemplates`] holds
//! named [`TemplateSet`]s — a subject, a text body and an optional HTML body —
//! compiles them when they are registered, and renders one against typed context
//! into a [`Rendered`] the caller turns into a [`Mail`](seiva_mail::Mail).
//!
//! # The HTML body is escaped and the text body is not
//!
//! This is the whole reason the registry exists rather than a `format!` call.
//! `{{ name }}` in the HTML body is escaped, so a display name of
//! `<script>…</script>` arrives as text in a mail client that renders HTML; the
//! same `{{ name }}` in the text body is **not** escaped, because a plain-text
//! body that reads `Ol&aacute;, Ana &amp; Jo&atilde;o` is a bug, not a defence.
//! One registry does both because one message carries both, and a product that
//! had to remember which is which would forget.
//!
//! # A missing value is an error, not an empty string
//!
//! The engine runs in strict mode. A template that reads `{{ link }}` against a
//! context with no `link` fails the render, and the mail job is dead-lettered
//! with the template's name and line. The alternative — Jinja's default, an
//! empty string — sends a verification email whose link is missing, which is
//! worse than sending nothing: the recipient asks support why the button does
//! nothing, and the queue says the message was delivered.
//!
//! # An error never carries the context
//!
//! A transactional email's body **is** the secret: the one-time code, the
//! password-reset link. `minijinja`'s own error prints "Referenced variables"
//! with their values under `{:?}` — measured, not assumed — so
//! [`TemplateError`] never holds that error. It carries the kind, the template's
//! name and the line, which is what a developer needs, and nothing a log would
//! leak. [`Mail`](seiva_mail::Mail) draws the same line for the same reason.
//!
//! # Per tenant, falling back
//!
//! [`register`](MailTemplates::register) sets the default for a name and
//! [`register_for`](MailTemplates::register_for) overrides it for one tenant.
//! A render under [`Scope::Tenant`] takes that tenant's set if it has one and the
//! default otherwise, so a platform ships copy that works and a tenant rebrands
//! the two messages it cares about.
//!
//! ```
//! use seiva_mail_templates::{MailTemplates, TemplateSet};
//! use seiva_core::ports::Scope;
//!
//! #[derive(serde::Serialize)]
//! struct Verify<'a> {
//!     name: &'a str,
//!     link: &'a str,
//! }
//!
//! let mut templates = MailTemplates::new();
//! templates.register(
//!     "verify",
//!     TemplateSet::new("Verify your address", "Hello {{ name }}, open {{ link }}")
//!         .with_html("<p>Hello {{ name }}, <a href=\"{{ link }}\">open</a></p>"),
//! )?;
//!
//! let rendered = templates.render(
//!     &Scope::tenant("acme").expect("a tenant"),
//!     "verify",
//!     &Verify { name: "Ana & Co <b>", link: "https://example.test/v/7" },
//! )?;
//!
//! // The text body carries the name as the person wrote it.
//! assert!(rendered.text().contains("Hello Ana & Co <b>,"));
//! // The HTML body carries it escaped.
//! assert!(rendered.html().expect("an HTML body").contains("Ana &amp; Co &lt;b&gt;"));
//! # Ok::<(), seiva_mail_templates::TemplateError>(())
//! ```

#![forbid(unsafe_code)]
#![warn(clippy::pedantic)]

use std::collections::BTreeMap;
use std::fmt;

use minijinja::value::Serde;
use minijinja::{AutoEscape, Environment, UndefinedBehavior, Value};
use seiva_core::ports::{Scope, TenantId};
use serde::Serialize;

/// Separates a tenant from a template name in the engine's own key space.
///
/// A control character, so it cannot occur in a name a product registers:
/// [`MailTemplates::register`] refuses those, which is what keeps one tenant from
/// naming a template that shadows another tenant's.
const OWNER_SEPARATOR: char = '\u{1}';

/// The three sources of one message: a subject, a text body, an optional HTML
/// body.
///
/// The text body is not optional. A message with only an HTML part is unreadable
/// in a client that refuses HTML and reads as spam to several filters, and
/// `seiva-mail` requires one anyway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateSet {
    subject: String,
    text: String,
    html: Option<String>,
}

impl TemplateSet {
    /// A subject and a text body, as template sources.
    pub fn new(subject: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            subject: subject.into(),
            text: text.into(),
            html: None,
        }
    }

    /// Adds the HTML body. This is the one part that is escaped.
    #[must_use]
    pub fn with_html(mut self, html: impl Into<String>) -> Self {
        self.html = Some(html.into());
        self
    }
}

/// One rendered message: what a [`Mail`](seiva_mail::Mail) is built from.
///
/// `Debug` prints the lengths and never the bodies, for the reason the whole
/// crate is careful: the body of a transactional email is the one-time code.
#[derive(Clone, PartialEq, Eq)]
pub struct Rendered {
    subject: String,
    text: String,
    html: Option<String>,
}

impl Rendered {
    /// The rendered subject. Free of CR, LF and every other control character:
    /// [`MailTemplates::render`] refuses one that is not.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// The rendered text body, with nothing escaped.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The rendered HTML body, escaped, when the set carried one.
    #[must_use]
    pub fn html(&self) -> Option<&str> {
        self.html.as_deref()
    }
}

impl fmt::Debug for Rendered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rendered")
            .field("subject_len", &self.subject.len())
            .field("text_len", &self.text.len())
            .field("html_len", &self.html.as_ref().map(String::len))
            .finish()
    }
}

/// Named template sets, per tenant and by default.
pub struct MailTemplates {
    env: Environment<'static>,
    /// Every registered `(owner key, name)`, so a lookup can fall back without
    /// asking the engine about a template it does not have.
    registered: BTreeMap<String, Parts>,
}

/// Which parts a registered set carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Parts {
    html: bool,
}

impl Default for MailTemplates {
    fn default() -> Self {
        Self::new()
    }
}

impl MailTemplates {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        let mut env = Environment::new();
        // A missing context value is an error rather than an empty string.
        env.set_undefined_behavior(UndefinedBehavior::Strict);
        // The HTML part, and only the HTML part, is escaped. The key a part is
        // stored under always ends in its own suffix, so this callback decides
        // from the part and never from the product's name for the template.
        env.set_auto_escape_callback(|key| {
            if key.ends_with(HTML) {
                AutoEscape::Html
            } else {
                AutoEscape::None
            }
        });
        Self {
            env,
            registered: BTreeMap::new(),
        }
    }

    /// Registers the default set for `name`, used by every tenant without one of
    /// its own.
    ///
    /// The sources are compiled here, so a template with a syntax error is a
    /// failure at start-up rather than at the first send.
    ///
    /// # Errors
    ///
    /// [`TemplateError::InvalidName`] for a name that is empty or carries a
    /// control character, and [`TemplateError::Syntax`] for a source the engine
    /// refuses.
    pub fn register(&mut self, name: &str, set: TemplateSet) -> Result<(), TemplateError> {
        self.insert(None, name, set)
    }

    /// Registers `name` for one tenant, shadowing the default for it alone.
    ///
    /// # Errors
    ///
    /// The same as [`register`](MailTemplates::register).
    pub fn register_for(
        &mut self,
        tenant: &TenantId,
        name: &str,
        set: TemplateSet,
    ) -> Result<(), TemplateError> {
        self.insert(Some(tenant), name, set)
    }

    /// Renders `name` under `scope` against `context`.
    ///
    /// A [`Scope::Tenant`] takes that tenant's set when it has one and the
    /// default otherwise; a [`Scope::Global`] always takes the default.
    ///
    /// # Errors
    ///
    /// [`TemplateError::Unknown`] when neither the tenant nor the default has
    /// `name`, [`TemplateError::Render`] when the template refers to something
    /// the context does not carry or a filter fails, and
    /// [`TemplateError::UnsendableSubject`] when the rendered subject carries a
    /// control character — a subject becomes a header, and a header carrying CR
    /// or LF is a header injection.
    pub fn render<C: Serialize>(
        &self,
        scope: &Scope,
        name: &str,
        context: &C,
    ) -> Result<Rendered, TemplateError> {
        let (key, parts) = self.lookup(scope, name)?;
        let value = Value::from(Serde(context));

        let subject = self.render_part(&key, SUBJECT, &value)?;
        if subject.chars().any(char::is_control) {
            return Err(TemplateError::UnsendableSubject {
                template: name.to_owned(),
            });
        }
        let text = self.render_part(&key, TEXT, &value)?;
        let html = if parts.html {
            Some(self.render_part(&key, HTML, &value)?)
        } else {
            None
        };

        Ok(Rendered {
            subject,
            text,
            html,
        })
    }

    /// Whether a render under `scope` would find `name`.
    #[must_use]
    pub fn has(&self, scope: &Scope, name: &str) -> bool {
        self.lookup(scope, name).is_ok()
    }

    fn insert(
        &mut self,
        tenant: Option<&TenantId>,
        name: &str,
        set: TemplateSet,
    ) -> Result<(), TemplateError> {
        // The separator is refused by name, not only as one of the control
        // characters it happens to be: the two are a pair, and a separator moved
        // to an ordinary character would otherwise let a DEFAULT template called
        // `acme<sep>verify` answer acme's lookup for `verify`. A name carrying a
        // control character is refused for its own reasons — it reaches a log
        // line, and `.html` dispatch assumes a name is text.
        if name.is_empty() || name.contains(OWNER_SEPARATOR) || name.chars().any(char::is_control) {
            return Err(TemplateError::InvalidName {
                template: name.to_owned(),
            });
        }
        let key = owner_key(tenant, name);
        let html = set.html.is_some();
        // Added part by part, and the first refusal leaves the earlier parts
        // behind under this key. That is deliberate: `registered` is only
        // written on success, so a half-added set is unreachable, and a second
        // `register` of the same name replaces each part.
        for (suffix, source) in [
            (SUBJECT, Some(set.subject)),
            (TEXT, Some(set.text)),
            (HTML, set.html),
        ] {
            let Some(source) = source else { continue };
            self.env
                .add_template_owned(format!("{key}{suffix}"), source)
                .map_err(|error| TemplateError::Syntax {
                    template: name.to_owned(),
                    part: suffix,
                    line: error.line(),
                })?;
        }
        self.registered.insert(key, Parts { html });
        Ok(())
    }

    /// The key whose parts a render under `scope` must use, and what it carries.
    fn lookup(&self, scope: &Scope, name: &str) -> Result<(String, Parts), TemplateError> {
        if let Some(tenant) = scope.tenant_id() {
            let key = owner_key(Some(tenant), name);
            if let Some(parts) = self.registered.get(&key) {
                return Ok((key, *parts));
            }
        }
        let key = owner_key(None, name);
        match self.registered.get(&key) {
            Some(parts) => Ok((key, *parts)),
            None => Err(TemplateError::Unknown {
                template: name.to_owned(),
            }),
        }
    }

    fn render_part(
        &self,
        key: &str,
        suffix: &'static str,
        context: &Value,
    ) -> Result<String, TemplateError> {
        let full = format!("{key}{suffix}");
        let template = self
            .env
            .get_template(&full)
            .map_err(|error| TemplateError::Render {
                template: name_of(key),
                part: suffix,
                reason: error.kind().to_string(),
                line: error.line(),
            })?;
        // `context` is cloned rather than borrowed because `render` takes the
        // value by `Into`; the clone is a refcount, not the data.
        template
            .render(context.clone())
            .map_err(|error| TemplateError::Render {
                template: name_of(key),
                part: suffix,
                // The KIND, never the error itself: `minijinja`'s `Debug` prints
                // "Referenced variables" with their values, and one of those
                // values is the one-time code.
                reason: error.kind().to_string(),
                line: error.line(),
            })
    }
}

impl fmt::Debug for MailTemplates {
    /// The registered keys and nothing else: a template source is a product's
    /// copy, and an `Environment` would print it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailTemplates")
            .field("registered", &self.registered.len())
            .finish_non_exhaustive()
    }
}

const SUBJECT: &str = ".subject";
const TEXT: &str = ".txt";
const HTML: &str = ".html";

fn owner_key(tenant: Option<&TenantId>, name: &str) -> String {
    match tenant {
        Some(tenant) => format!("{}{OWNER_SEPARATOR}{name}", tenant.as_str()),
        None => name.to_owned(),
    }
}

/// The product's own name for a template, back out of an owner key.
fn name_of(key: &str) -> String {
    key.rsplit(OWNER_SEPARATOR).next().unwrap_or(key).to_owned()
}

/// Why a template could not be registered or rendered.
///
/// Every variant names the template, the part and the line. None of them carries
/// a rendered body, a context value or the engine's own error, because a
/// transactional email's body is the secret it exists to deliver.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TemplateError {
    /// A template name that is empty or carries a control character.
    InvalidName {
        /// The refused name.
        template: String,
    },
    /// Neither the tenant nor the default has this name.
    Unknown {
        /// The name that was looked up.
        template: String,
    },
    /// The engine refused the source.
    Syntax {
        /// The template's name.
        template: String,
        /// Which part: `.subject`, `.txt` or `.html`.
        part: &'static str,
        /// The line in that part, when the engine reported one.
        line: Option<usize>,
    },
    /// The render failed — most often a value the context does not carry.
    Render {
        /// The template's name.
        template: String,
        /// Which part failed.
        part: &'static str,
        /// The engine's kind of failure, which carries no value.
        reason: String,
        /// The line in that part, when the engine reported one.
        line: Option<usize>,
    },
    /// The rendered subject carried a control character, so it cannot become a
    /// header.
    UnsendableSubject {
        /// The template's name.
        template: String,
    },
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName { template } => write!(
                f,
                "template name {template:?} is empty or carries a control character"
            ),
            Self::Unknown { template } => {
                write!(f, "no template named {template:?} is registered")
            }
            Self::Syntax {
                template,
                part,
                line,
            } => write!(
                f,
                "template {template:?}{part} does not parse{}",
                at_line(*line)
            ),
            Self::Render {
                template,
                part,
                reason,
                line,
            } => write!(
                f,
                "template {template:?}{part} failed to render{}: {reason}",
                at_line(*line)
            ),
            Self::UnsendableSubject { template } => write!(
                f,
                "the subject rendered from template {template:?} carries a control \
                 character, which would become a header injection"
            ),
        }
    }
}

/// `Debug` is `Display`, deliberately: the derived form would tempt somebody to
/// put the engine's error in a field, and `{:?}` is what a log reaches for.
impl fmt::Debug for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

impl std::error::Error for TemplateError {}

fn at_line(line: Option<usize>) -> String {
    line.map_or_else(String::new, |line| format!(" at line {line}"))
}
