//! ADR 0041, the security half: a message that cannot carry a header.
//!
//! The attack these prove against is the one the ADR names: a display name, a
//! subject or a header value built from user input and carrying `\r\n` opens a
//! second header in an otherwise well-formed message — a hidden `Bcc:`, a forged
//! `From:`. The defence is **construction**, so every one of these is a refusal
//! at the point the value is supplied, not at the point it would be rendered.

#![cfg(all(feature = "mail", feature = "testing"))]

use seiva::mail::{Address, Attachment, Mail, MailError, MAX_RECIPIENTS};
use seiva_core::ports::Scope;

fn scope() -> Scope {
    Scope::tenant("acme").expect("acme is a valid tenant id")
}

fn sender() -> Address {
    Address::new("no-reply@example.test").expect("a valid sender")
}

fn recipient() -> Address {
    Address::new("ana@example.test").expect("a valid recipient")
}

fn message() -> Mail {
    Mail::builder(sender(), scope(), "Verify your address")
        .to(recipient())
        .text("Open the link to verify your address.")
        .build()
        .expect("a valid message")
}

#[test]
fn a_display_name_with_crlf_is_refused_not_escaped() {
    let attack = Address::named("Ana\r\nBcc: attacker@example.test", "ana@example.test");

    assert!(
        matches!(attack, Err(MailError::InvalidHeaderValue { .. })),
        "a display name that opens a Bcc header must be refused, got {attack:?}"
    );
}

#[test]
fn an_address_with_crlf_is_refused() {
    for attack in [
        "ana@example.test\r\nBcc: attacker@example.test",
        "ana@example.test\nBcc: attacker@example.test",
        "ana@example.test\r",
    ] {
        assert!(
            matches!(Address::new(attack), Err(MailError::InvalidAddress { .. })),
            "an address carrying a newline must be refused: {attack:?}"
        );
    }
}

#[test]
fn a_refused_address_is_not_echoed_back_in_the_error() {
    let Err(MailError::InvalidAddress { address }) =
        Address::new("ana@example.test\r\nBcc: attacker@example.test")
    else {
        panic!("the address should have been refused");
    };

    assert!(
        !address.contains("attacker"),
        "the refused bytes must not travel into the error, which travels into a log: {address}"
    );
    assert!(
        address.contains("2 control"),
        "the error should describe the shape it refused, got {address}"
    );
}

#[test]
fn every_flavour_of_control_character_is_refused_not_only_crlf() {
    // A defence that greps for `\r\n` is defeated by a bare `\n`, a NUL that a
    // C-string transport truncates on, or a DEL some agents transcode.
    for bad in ['\r', '\n', '\u{0}', '\u{b}', '\u{c}', '\u{7f}', '\u{85}'] {
        let address = format!("ana{bad}@example.test");
        assert!(
            Address::new(&address).is_err(),
            "an address carrying U+{:04X} must be refused",
            bad as u32
        );
    }
}

#[test]
fn a_subject_with_crlf_is_refused() {
    let attack = Mail::builder(sender(), scope(), "Hello\r\nBcc: attacker@example.test")
        .to(recipient())
        .text("body")
        .build();

    assert!(
        matches!(attack, Err(MailError::InvalidSubject)),
        "a subject that opens a Bcc header must be refused, got {attack:?}"
    );
}

#[test]
fn a_header_value_with_crlf_is_refused_and_names_its_header() {
    let attack = Mail::builder(sender(), scope(), "Verify your address")
        .to(recipient())
        .text("body")
        .header("X-Campaign", "spring\r\nBcc: attacker@example.test")
        .build();

    let Err(MailError::InvalidHeaderValue { header }) = attack else {
        panic!("a header value carrying a newline must be refused, got {attack:?}");
    };
    assert_eq!(
        header, "X-Campaign",
        "the refusal must say which header it refused"
    );
}

#[test]
fn the_message_owns_its_envelope_headers_and_a_caller_may_not_set_them() {
    // The second half of the defence: refusing `\r\n` stops a caller smuggling a
    // header inside a value; this stops a caller simply asking for one.
    for owned in [
        "Bcc",
        "bcc",
        "BCC",
        "From",
        "To",
        "Cc",
        "Subject",
        "Reply-To",
        "Sender",
        "MIME-Version",
        "Content-Type",
        "Content-Transfer-Encoding",
    ] {
        let attack = Mail::builder(sender(), scope(), "Verify your address")
            .to(recipient())
            .text("body")
            .header(owned, "attacker@example.test")
            .build();

        assert!(
            matches!(attack, Err(MailError::ReservedHeader { .. })),
            "the message owns `{owned}` and a caller must not be able to set it, got {attack:?}"
        );
    }
}

#[test]
fn a_header_name_that_is_not_a_field_name_is_refused() {
    for bad in ["X Campaign", "X-Campaign:", "X-Campaign\r\nBcc", "", "Ação"] {
        let attack = Mail::builder(sender(), scope(), "Verify your address")
            .to(recipient())
            .text("body")
            .header(bad, "value")
            .build();

        assert!(
            matches!(attack, Err(MailError::InvalidHeaderName { .. })),
            "`{bad:?}` is not an RFC 5322 field-name and must be refused, got {attack:?}"
        );
    }
}

#[test]
fn an_allowed_custom_header_still_goes_through() {
    // The refusals above would be free if everything were refused. This is the
    // other side: a legitimate custom header survives, in the order it was added.
    let mail = Mail::builder(sender(), scope(), "Verify your address")
        .to(recipient())
        .text("body")
        .header("X-Campaign", "spring")
        .header("X-Correlation-Id", "req-7")
        .build()
        .expect("a legitimate custom header is not an injection");

    assert_eq!(
        mail.headers(),
        &[
            ("X-Campaign".to_owned(), "spring".to_owned()),
            ("X-Correlation-Id".to_owned(), "req-7".to_owned())
        ]
    );
}

#[test]
fn the_body_may_hold_newlines_because_the_body_is_not_a_header() {
    // A validator that refused newlines everywhere would refuse every real
    // message. The line between header-bound and not is the whole design.
    let mail = Mail::builder(sender(), scope(), "Verify your address")
        .to(recipient())
        .text("Hello,\r\n\r\nOpen the link.\r\nBcc: this is just text\r\n")
        .html("<p>Hello,</p>\n<p>Open the link.</p>\n")
        .build()
        .expect("a body with newlines is a body, not an injection");

    assert!(mail.text().contains("\r\nBcc: this is just text"));
    assert!(mail.html().is_some_and(|html| html.contains('\n')));
}

#[test]
fn an_attachment_filename_is_header_bound_too() {
    for bad in [
        "invoice\r\nBcc: attacker@example.test.pdf",
        "../../etc/passwd",
        "dir/invoice.pdf",
        "dir\\invoice.pdf",
        "",
    ] {
        let attack = Attachment::new(bad, "application/pdf", b"%PDF-1.7".to_vec());
        assert!(
            matches!(attack, Err(MailError::InvalidAttachment)),
            "the filename {bad:?} reaches a Content-Disposition header and must be refused"
        );
    }

    let good = Attachment::new("invoice.pdf", "application/pdf", b"%PDF-1.7".to_vec())
        .expect("an ordinary filename is not an injection");
    assert_eq!(good.filename(), "invoice.pdf");
    assert_eq!(good.bytes().len(), 8);
}

#[test]
fn an_address_must_be_local_at_domain() {
    for bad in [
        "",
        "ana",
        "@example.test",
        "ana@",
        "ana@@example.test",
        "ana@.example.test",
        "ana@example.test.",
        "ana@example..test",
        "ana ana@example.test",
        "ana@exa mple.test",
    ] {
        assert!(
            Address::new(bad).is_err(),
            "{bad:?} is not a header-safe local@domain and must be refused"
        );
    }

    let ok = Address::new("ana+tag@mail.example.test").expect("a plus tag is an ordinary address");
    assert_eq!(ok.domain(), "mail.example.test");
}

#[test]
fn an_over_long_address_is_refused_before_it_becomes_a_path() {
    let long = format!("{}@example.test", "a".repeat(250));
    assert!(
        Address::new(&long).is_err(),
        "an address past the RFC 5321 path cap is a payload, not an address"
    );
}

#[test]
fn a_message_must_address_somebody() {
    let attack = Mail::builder(sender(), scope(), "Verify your address")
        .text("body")
        .build();

    assert!(
        matches!(attack, Err(MailError::NoRecipient)),
        "a message with no recipient would be a job the worker claims and discards, got {attack:?}"
    );
}

#[test]
fn a_bcc_alone_is_a_recipient() {
    let mail = Mail::builder(sender(), scope(), "Verify your address")
        .bcc(recipient())
        .text("body")
        .build()
        .expect("a blind copy is still a recipient");

    assert_eq!(mail.recipients().count(), 1);
    assert!(mail.to().is_empty());
}

#[test]
fn a_campaign_sized_recipient_list_is_refused() {
    let mut builder = Mail::builder(sender(), scope(), "Verify your address").text("body");
    for i in 0..=MAX_RECIPIENTS {
        builder = builder
            .to(Address::new(format!("ana{i}@example.test")).expect("a generated valid address"));
    }

    let attack = builder.build();
    let Err(MailError::TooManyRecipients { recipients, most }) = attack else {
        panic!("a message past the recipient cap must be refused, got {attack:?}");
    };
    assert_eq!(most, MAX_RECIPIENTS);
    assert_eq!(recipients, MAX_RECIPIENTS + 1);
}

#[test]
fn a_message_must_carry_a_plain_text_body() {
    let attack = Mail::builder(sender(), scope(), "Verify your address")
        .to(recipient())
        .html("<p>only html</p>")
        .build();

    assert!(
        matches!(attack, Err(MailError::NoBody)),
        "an agent that will not render HTML must still have something to show, got {attack:?}"
    );
}

#[test]
fn an_empty_or_over_long_subject_is_refused() {
    for subject in [String::new(), "a".repeat(901)] {
        let attack = Mail::builder(sender(), scope(), subject.clone())
            .to(recipient())
            .text("body")
            .build();
        assert!(
            matches!(attack, Err(MailError::InvalidSubject)),
            "a {}-byte subject must be refused",
            subject.len()
        );
    }
}

#[test]
fn the_debug_of_a_message_does_not_print_the_body() {
    // The body of a transactional email IS the one-time code. A `Debug` that
    // printed it would put a live credential in every log line.
    let secret = "https://example.test/reset?token=tok_live_do_not_log";
    let mail = Mail::builder(sender(), scope(), "Reset your password")
        .to(recipient())
        .text(secret)
        .html(format!("<a href=\"{secret}\">reset</a>"))
        .header("X-Correlation-Id", "req-7")
        .attach(
            Attachment::new("recovery.txt", "text/plain", secret.as_bytes().to_vec())
                .expect("a valid attachment"),
        )
        .build()
        .expect("a valid message");

    let rendered = format!("{mail:?}");

    assert!(
        !rendered.contains("tok_live_do_not_log"),
        "the body must not reach a log line: {rendered}"
    );
    assert!(
        !rendered.contains("req-7"),
        "a custom header's VALUE carries tokens as often as it carries ids: {rendered}"
    );
    assert!(
        rendered.contains("X-Correlation-Id"),
        "the header's name is what makes the line useful: {rendered}"
    );
    assert!(
        rendered.contains("Reset your password"),
        "the subject is the one part a reader needs to tell messages apart: {rendered}"
    );
    assert!(
        rendered.contains("ana@example.test"),
        "the envelope is what makes a log line traceable: {rendered}"
    );
}

#[test]
fn a_public_reason_never_says_what_the_relay_said() {
    let cases = [
        (
            Address::new("nope").unwrap_err().public_reason(),
            "invalid_address",
        ),
        (
            Mail::builder(sender(), scope(), "s")
                .text("b")
                .build()
                .unwrap_err()
                .public_reason(),
            "invalid_recipients",
        ),
        (
            Mail::builder(sender(), scope(), "s")
                .to(recipient())
                .text("b")
                .header("Bcc", "x@example.test")
                .build()
                .unwrap_err()
                .public_reason(),
            "invalid_header",
        ),
    ];

    for (reason, expected) in cases {
        assert_eq!(reason, expected);
    }
}

#[test]
fn an_address_renders_as_a_header_would_write_it() {
    let bare = Address::new("ana@example.test").expect("valid");
    let named = Address::named("Ana Mendes", "ana@example.test").expect("valid");

    assert_eq!(bare.to_string(), "ana@example.test");
    assert_eq!(named.to_string(), "Ana Mendes <ana@example.test>");
    assert_eq!(named.name(), Some("Ana Mendes"));
    assert_eq!(named.address(), "ana@example.test");
}

#[test]
fn the_message_keeps_the_tenant_it_was_built_for() {
    let mail = message();
    assert_eq!(
        mail.scope()
            .tenant_id()
            .map(seiva_core::ports::TenantId::as_str),
        Some("acme"),
        "a per-tenant send budget and an audit trail both read this"
    );
}
