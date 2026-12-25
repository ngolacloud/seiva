//! The template registry, measured where it would be got wrong (ADR 0041).
//!
//! Four of these tests are about something other than "does it interpolate":
//! that the HTML part is escaped and the text part is not, that a value the
//! context does not carry fails the render instead of vanishing, that no error
//! and no `Debug` form carries the context, and that a rendered subject cannot
//! become a header injection. Those are the registry's reason to exist; the
//! interpolation is the easy half.

#![cfg(all(feature = "mail-templates", feature = "testing"))]

use seiva::mail::templates::{MailTemplates, Rendered, TemplateError, TemplateSet};
use seiva::mail::testing::MemoryMailer;
use seiva::mail::{Address, Mail, MailError, Mailer};
use seiva_core::ports::{Scope, TenantId};
use serde::Serialize;

#[derive(Serialize)]
struct Verify<'a> {
    name: &'a str,
    link: &'a str,
}

/// A context whose every field is attacker-shaped.
fn hostile() -> Verify<'static> {
    Verify {
        name: "Ana & Co <script>alert(1)</script>",
        link: "https://example.test/v/7?a=1&b=2",
    }
}

fn verification() -> TemplateSet {
    TemplateSet::new(
        "Verify your address, {{ name }}",
        "Hello {{ name }},\n\nOpen {{ link }} to verify.\n",
    )
    .with_html("<p>Hello {{ name }},</p><p><a href=\"{{ link }}\">Open</a></p>")
}

fn registry() -> MailTemplates {
    let mut templates = MailTemplates::new();
    templates
        .register("verify", verification())
        .expect("the default set registers");
    templates
}

fn acme() -> Scope {
    Scope::tenant("acme").expect("a tenant")
}

// ------------------------------------------------- what the registry is FOR

#[test]
fn the_html_part_is_escaped_and_the_text_part_is_not() {
    let rendered = registry()
        .render(&acme(), "verify", &hostile())
        .expect("a render");

    assert!(
        rendered
            .text()
            .contains("Hello Ana & Co <script>alert(1)</script>,"),
        "the text body carries the name byte for byte — a plain-text body that \
         reads `Ana &amp; Co` is a bug, not a defence: {}",
        rendered.text()
    );
    assert!(
        rendered.text().contains("?a=1&b=2"),
        "and the ampersand in a query string survives too: {}",
        rendered.text()
    );

    let html = rendered.html().expect("an HTML body");
    assert!(
        html.contains("Ana &amp; Co &lt;script&gt;alert(1)&lt;&#x2f;script&gt;"),
        "the HTML body escapes it, or a display name is script in the \
         recipient's client: {html}"
    );
    assert!(
        !html.contains("<script>") && !html.contains("</script>"),
        "and no script tag reaches the message, opening or closing: {html}"
    );
    // Measured, and worth knowing before somebody reads it in a message source:
    // the engine escapes `/` as well, so a URL in an `href` arrives as
    // `https:&#x2f;&#x2f;…`. It is a character reference, so the client decodes
    // it back to the URL; it is ugly in the source and correct on the wire.
    assert!(
        html.contains("href=\"https:&#x2f;&#x2f;example.test&#x2f;v&#x2f;7?a=1&amp;b=2\""),
        "an ampersand inside an attribute is escaped too, and so is every \
         slash: {html}"
    );
}

#[test]
fn the_subject_is_interpolated_and_never_escaped() {
    let rendered = registry()
        .render(&acme(), "verify", &hostile())
        .expect("a render");
    assert_eq!(
        rendered.subject(),
        "Verify your address, Ana & Co <script>alert(1)</script>",
        "a subject is a header, not HTML: escaping it would show the recipient \
         `&amp;` in their inbox list"
    );
}

#[test]
fn a_value_the_context_does_not_carry_fails_the_render() {
    let mut templates = MailTemplates::new();
    templates
        .register(
            "verify",
            TemplateSet::new("Verify", "Open {{ link }} — {{ missing }}"),
        )
        .expect("it registers: the source parses");

    let error = templates
        .render(&acme(), "verify", &hostile())
        .expect_err("a template that reads a value the context has not got");

    let TemplateError::Render {
        template,
        part,
        line,
        ..
    } = &error
    else {
        panic!("expected a render failure, got {error}");
    };
    assert_eq!(
        (template.as_str(), *part, *line),
        ("verify", ".txt", Some(1))
    );
    assert!(
        error.to_string().contains("undefined"),
        "and it says what kind of failure it was: {error}"
    );
}

/// The one that would be discovered in production, by reading a log.
#[test]
fn no_error_and_no_debug_form_carries_the_context() {
    const SECRET: &str = "one-time-code-840913";
    #[derive(Serialize)]
    struct Code<'a> {
        code: &'a str,
    }

    let mut templates = MailTemplates::new();
    templates
        .register(
            "code",
            TemplateSet::new("Your code", "Your code is {{ code }} — {{ missing }}"),
        )
        .expect("it registers");

    let error = templates
        .render(&acme(), "code", &Code { code: SECRET })
        .expect_err("`missing` is undefined");

    // minijinja's own error prints `Referenced variables: { code: '…' }` under
    // `{:?}`. Measured, which is why it is never held.
    for rendering in [format!("{error}"), format!("{error:?}")] {
        assert!(
            !rendering.contains(SECRET),
            "a template failure must not carry the body it was rendering: the \
             body of a transactional email IS the secret. Got: {rendering}"
        );
    }

    // And the successful path's own `Debug` keeps the same line.
    let rendered = templates
        .render(
            &acme(),
            "code",
            &serde_json::json!({ "code": SECRET, "missing": "x" }),
        )
        .expect("with every value present it renders");
    let debug = format!("{rendered:?}");
    assert!(
        !debug.contains(SECRET),
        "`Rendered`'s Debug prints lengths, not bodies: {debug}"
    );
    assert!(
        debug.contains("text_len"),
        "and it is still useful: {debug}"
    );
}

#[test]
fn a_rendered_subject_that_would_inject_a_header_is_refused() {
    let mut templates = MailTemplates::new();
    templates
        .register("verify", TemplateSet::new("Hello {{ name }}", "body"))
        .expect("it registers");

    let injected = Verify {
        // A display name is caller data. `seiva::mail` refuses this where the
        // address is built; a template interpolates it into a SUBJECT, which is
        // a header too, and this is the only place that sees it happen.
        name: "Ana\r\nBcc: attacker@example.test",
        link: "unused",
    };
    let error = templates
        .render(&acme(), "verify", &injected)
        .expect_err("a subject carrying CRLF");
    assert_eq!(
        error,
        TemplateError::UnsendableSubject {
            template: "verify".to_owned()
        }
    );
    assert!(
        !error.to_string().contains("attacker@example.test"),
        "and the refusal names the field, never the value: {error}"
    );
}

/// The second fence, for the same attack: even a subject built by hand is
/// refused where the message is.
#[test]
fn seiva_mail_refuses_the_same_subject_independently() {
    let error = Mail::builder(
        Address::new("no-reply@example.test").expect("a sender"),
        acme(),
        "Hello Ana\r\nBcc: attacker@example.test",
    )
    .to(Address::new("ana@example.test").expect("a recipient"))
    .text("body")
    .build()
    .expect_err("a subject carrying CRLF is refused by the message too");
    assert!(
        matches!(error, MailError::InvalidSubject),
        "two fences, because the registry is not the only way to build a \
         subject: {error:?}"
    );
}

// --------------------------------------------------------- per tenant, and not

#[test]
fn a_tenants_own_set_shadows_the_default_and_another_tenant_keeps_it() {
    let mut templates = registry();
    let acme_id = TenantId::new("acme").expect("a tenant id");
    templates
        .register_for(
            &acme_id,
            "verify",
            TemplateSet::new("ACME: confirm", "ACME says: open {{ link }}"),
        )
        .expect("the override registers");

    let theirs = templates
        .render(&acme(), "verify", &hostile())
        .expect("acme renders");
    assert_eq!(theirs.subject(), "ACME: confirm");
    assert!(theirs.text().starts_with("ACME says:"));
    assert!(
        theirs.html().is_none(),
        "the override carries no HTML part, so the message has none: a tenant \
         that rebrands the text does not inherit the platform's HTML"
    );

    let others = templates
        .render(
            &Scope::tenant("globex").expect("another tenant"),
            "verify",
            &hostile(),
        )
        .expect("globex renders");
    assert!(
        others.subject().starts_with("Verify your address,"),
        "a tenant without an override keeps the default: {}",
        others.subject()
    );
    assert!(others.html().is_some(), "including its HTML part");
}

#[test]
fn a_global_scope_takes_the_default_even_when_a_tenant_has_overridden_it() {
    let mut templates = registry();
    let acme_id = TenantId::new("acme").expect("a tenant id");
    templates
        .register_for(&acme_id, "verify", TemplateSet::new("ACME", "acme"))
        .expect("the override registers");

    let rendered = templates
        .render(&Scope::Global, "verify", &hostile())
        .expect("a global render");
    assert!(
        rendered.subject().starts_with("Verify your address,"),
        "Scope::Global is the platform's own mail, not any tenant's: {}",
        rendered.subject()
    );
}

/// A failure in a tenant's own template must still name the template the way the
/// product does. The registry keys a tenant's set as `tenant\u{1}name`, and an
/// error carrying that is both confusing in a log and a detail of how the
/// registry stores things.
#[test]
fn a_failure_in_a_tenants_template_names_the_template_and_not_the_internal_key() {
    let mut templates = registry();
    let acme_id = TenantId::new("acme").expect("a tenant id");
    templates
        .register_for(
            &acme_id,
            "verify",
            TemplateSet::new("ACME", "open {{ nowhere }}"),
        )
        .expect("the override registers");

    let error = templates
        .render(&acme(), "verify", &hostile())
        .expect_err("`nowhere` is undefined");
    let TemplateError::Render { template, .. } = &error else {
        panic!("expected a render failure, got {error}");
    };
    assert_eq!(
        template, "verify",
        "the product's name for the template, not the registry's key for it"
    );
    assert!(
        !error.to_string().contains('\u{1}'),
        "and no control character reaches a log line: {error:?}"
    );
}

#[test]
fn an_unregistered_name_is_an_error_naming_it() {
    let error = registry()
        .render(&acme(), "recover", &hostile())
        .expect_err("nothing is registered under `recover`");
    assert_eq!(
        error,
        TemplateError::Unknown {
            template: "recover".to_owned()
        }
    );
    assert!(!registry().has(&acme(), "recover"));
    assert!(registry().has(&acme(), "verify"));
    assert!(registry().has(&Scope::Global, "verify"));
}

#[test]
fn registering_a_name_twice_replaces_every_part() {
    let mut templates = registry();
    templates
        .register("verify", TemplateSet::new("Second", "second body"))
        .expect("the second registration");

    let rendered = templates
        .render(&Scope::Global, "verify", &hostile())
        .expect("a render");
    assert_eq!(rendered.subject(), "Second");
    assert_eq!(rendered.text(), "second body");
    assert!(
        rendered.html().is_none(),
        "the replacement carries no HTML, so neither does the message: a stale \
         HTML part from the previous registration would be a message whose two \
         bodies say different things"
    );
}

// ----------------------------------------------------------- what is refused

#[test]
fn a_source_the_engine_refuses_fails_at_registration_and_not_at_the_first_send() {
    let mut templates = MailTemplates::new();
    let error = templates
        .register(
            "verify",
            TemplateSet::new("Verify", "line one\nopen {{ link ").with_html("<p>fine</p>"),
        )
        .expect_err("an unclosed variable block");

    let TemplateError::Syntax {
        template,
        part,
        line,
    } = &error
    else {
        panic!("expected a syntax failure, got {error}");
    };
    assert_eq!((template.as_str(), *part), ("verify", ".txt"));
    assert_eq!(
        *line,
        Some(2),
        "and it says which line, because a product's template is long"
    );
    assert!(
        !templates.has(&Scope::Global, "verify"),
        "a set whose part was refused is not registered at all: a half-registry \
         renders a subject and then fails, after the job has been claimed"
    );
}

#[test]
fn a_name_that_could_shadow_another_tenants_is_refused() {
    let mut templates = MailTemplates::new();
    // The registry separates a tenant from a name with U+0001. A name carrying
    // one would let `register("acme\u{1}verify", …)` answer for acme's lookup.
    for name in ["", "verify\u{1}evil", "verify\nevil", "\u{7f}"] {
        let error = templates
            .register(name, TemplateSet::new("s", "t"))
            .expect_err("a name that is empty or carries a control character");
        assert_eq!(
            error,
            TemplateError::InvalidName {
                template: name.to_owned()
            },
            "refused for {name:?}"
        );
    }
    // The other half of the pair: an ordinary punctuation name is NOT refused.
    // `auth:verify` is how a product groups its copy, and it must keep working —
    // which is also what pins the separator to a character a name cannot carry.
    // Move the separator to `:` and this registration becomes a refusal.
    templates
        .register(
            "auth:verify",
            TemplateSet::new("Confirm", "open {{ link }}"),
        )
        .expect("a name with ordinary punctuation is a name");
    assert!(templates
        .render(&acme(), "auth:verify", &hostile())
        .expect("and it renders")
        .text()
        .contains("open https://example.test"));

    // And the shape it was protecting: the default for `verify` is the only
    // thing a global render can reach.
    templates
        .register("verify", TemplateSet::new("the real one", "t"))
        .expect("a plain name registers");
    assert_eq!(
        templates
            .render(&Scope::Global, "verify", &hostile())
            .expect("a render")
            .subject(),
        "the real one"
    );
}

// --------------------------------------------------------------- the whole way

#[test]
fn the_escaping_follows_the_part_and_not_the_products_name_for_the_template() {
    let mut templates = MailTemplates::new();
    // A product may call a template whatever it likes, including something that
    // ends in `.html` or `.txt`. The escaping must follow the PART.
    for name in ["welcome.html", "welcome.txt", "welcome.subject"] {
        templates
            .register(
                name,
                TemplateSet::new("s", "text {{ name }}").with_html("<p>{{ name }}</p>"),
            )
            .expect("it registers");
        let rendered = templates
            .render(&Scope::Global, name, &hostile())
            .expect("a render");
        assert!(
            rendered.text().contains("<script>"),
            "{name}: the text part is never escaped: {}",
            rendered.text()
        );
        assert!(
            rendered
                .html()
                .expect("an HTML body")
                .contains("&lt;script"),
            "{name}: the HTML part always is: {:?}",
            rendered.html()
        );
    }
}

#[tokio::test]
async fn a_rendered_template_becomes_a_message_a_mailer_accepts() {
    let rendered: Rendered = registry()
        .render(&acme(), "verify", &hostile())
        .expect("a render");

    // The three lines a product writes. `Mail` is still the choke point: the
    // registry hands over strings and the message validates them.
    let mut builder = Mail::builder(
        Address::named("Seiva", "no-reply@example.test").expect("a sender"),
        acme(),
        rendered.subject(),
    )
    .to(Address::new("ana@example.test").expect("a recipient"))
    .text(rendered.text());
    if let Some(html) = rendered.html() {
        builder = builder.html(html);
    }
    let message = builder.build().expect("a valid message");

    let mailer = MemoryMailer::new();
    mailer.send(&message).await.expect("the double accepts it");

    let sent = mailer.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].subject(),
        "Verify your address, Ana & Co <script>alert(1)</script>"
    );
    assert!(sent[0]
        .text()
        .contains("Open https://example.test/v/7?a=1&b=2"));
    assert!(
        sent[0]
            .html()
            .expect("an HTML body")
            .contains("&lt;script&gt;"),
        "and what crosses to the mailer is the escaped HTML, not the raw name"
    );
}

#[test]
fn the_debug_forms_carry_no_copy_and_no_source() {
    let templates = registry();
    let debug = format!("{templates:?}");
    assert!(
        !debug.contains("Verify your address"),
        "a registry's Debug must not print the product's copy: {debug}"
    );
    assert!(!debug.contains("{{"), "nor a template source: {debug}");
    assert!(
        debug.contains("registered"),
        "and it still says how many: {debug}"
    );
}
