//! The crates that became modules of `seiva` or `seiva-core` in `0.6.0` (ADR 0061).
//!
//! `seiva upgrade` rewrites a project with this table. It is about what a project
//! already says, so it changes only if a line of it is wrong.

/// Where a former crate went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Home {
    /// A module of `seiva-core`.
    Core,
    /// A module of `seiva`.
    Framework,
}

/// One crate a project may still name.
#[derive(Debug, Clone, Copy)]
pub struct Former {
    /// The name in a manifest: `seiva-http`.
    pub krate: &'static str,
    /// The crate that has it now.
    pub home: Home,
    /// Its path there: `seiva::http`.
    pub path: &'static str,
    /// The features that turn it on.
    pub on: &'static [&'static str],
    /// The features it had on by default, as they are called now.
    pub defaults: &'static [&'static str],
    /// Its other features, before and after. One that is not here needs nothing now.
    pub features: &'static [(&'static str, &'static str)],
}

impl Former {
    /// The name in the source: `seiva_http`.
    #[must_use]
    pub fn ident(&self) -> String {
        self.krate.replace('-', "_")
    }
}

/// The former crate called `name` in a manifest.
#[must_use]
pub fn former(name: &str) -> Option<&'static Former> {
    FORMER_CRATES.iter().find(|f| f.krate == name)
}

type Features = &'static [(&'static str, &'static str)];

const fn core(krate: &'static str, path: &'static str, features: Features) -> Former {
    Former {
        krate,
        home: Home::Core,
        path,
        on: &[],
        defaults: &[],
        features,
    }
}

const fn module(
    krate: &'static str,
    path: &'static str,
    on: &'static [&'static str],
    defaults: &'static [&'static str],
    features: Features,
) -> Former {
    Former {
        krate,
        home: Home::Framework,
        path,
        on,
        defaults,
        features,
    }
}

const TESTING: Features = &[("testing", "testing")];

/// Every one of them.
#[rustfmt::skip]
pub const FORMER_CRATES: &[Former] = &[
    core("seiva-ports", "seiva_core::ports", &[]),
    core("seiva-contract", "seiva_core::wire", &[]),
    Former { on: &["testing"], ..core("seiva-testing", "seiva_core::testing", &[]) },
    core("seiva-git", "seiva_core::git", TESTING),
    core("seiva-cqrs", "seiva_core::cqrs", &[]),
    module("seiva-http", "seiva::http", &["http"], &[], &[("mtls", "mtls"), ("trace-context", "tracing-otlp")]),
    module("seiva-server", "seiva::server", &["server"], &[], &[("http2", "http2"), ("mtls", "mtls"), ("metrics", "metrics"), ("tracing-otlp", "tracing-otlp")]),
    module("seiva-worker", "seiva::worker", &["worker"], &[], &[]),
    module("seiva-openapi", "seiva::openapi", &[], &[], &[]),
    module("seiva-config", "seiva::config", &[], &[], &[]),
    module("seiva-observability", "seiva::observability", &[], &["metrics"], &[("metrics", "metrics"), ("tracing", "tracing-otlp")]),
    module("seiva-resilience", "seiva::resilience", &["resilience"], &[], &[]),
    module("seiva-client", "seiva::client", &["client"], &[], &[]),
    module("seiva-identity", "seiva::identity", &["identity"], &[], &[]),
    module("seiva-auth", "seiva::auth", &["auth"], &[], &[]),
    module("seiva-auth-mfa", "seiva::mfa", &["mfa"], &[], &[("kms", "kms"), ("testing", "testing")]),
    module("seiva-oauth", "seiva::oauth", &["oauth"], &[], TESTING),
    module("seiva-scim", "seiva::scim", &["scim"], &[], &[("http", "http"), ("testing", "testing")]),
    module("seiva-kms", "seiva::kms", &["kms"], &[], &[("vault", "kms-vault"), ("gcp", "kms-gcp"), ("azure", "kms-azure"), ("aws", "kms-aws")]),
    module("seiva-egress", "seiva::egress", &["egress"], &[], &[("resolve", "egress-resolve"), ("client", "egress-client"), ("testing", "testing")]),
    module("seiva-events", "seiva::events", &["events"], &[], TESTING),
    module("seiva-messaging", "seiva::messaging", &["messaging"], &[], &[("nats", "messaging-nats"), ("amqp", "messaging-amqp"), ("kafka", "messaging-kafka")]),
    module("seiva-jobs", "seiva::jobs", &["jobs"], &[], TESTING),
    module("seiva-webhooks", "seiva::webhooks", &["webhooks"], &["webhook-delivery"], &[("delivery", "webhook-delivery")]),
    module("seiva-webhook-delivery", "seiva::webhooks::delivery", &["webhook-delivery"], &[], TESTING),
    module("seiva-realtime", "seiva::realtime", &["realtime"], &[], &[("ws", "realtime-ws"), ("redis-bridge", "realtime-redis")]),
    module("seiva-mail", "seiva::mail", &["mail"], &[], TESTING),
    module("seiva-mail-smtp", "seiva::mail::smtp", &["mail-smtp"], &[], &[]),
    module("seiva-mail-dns", "seiva::mail::dns", &["mail-dns"], &[], &[]),
    module("seiva-mail-templates", "seiva::mail::templates", &["mail-templates"], &[], &[]),
    module("seiva-notifications", "seiva::notifications", &["notifications"], &[], &[("email", "mail"), ("realtime", "realtime"), ("testing", "testing")]),
    module("seiva-llm", "seiva::llm", &["llm"], &[], &[]),
    module("seiva-llm-reqwest", "seiva::llm::client", &["llm-client"], &[], &[]),
    module("seiva-ai-gateway", "seiva::ai_gateway", &["ai-gateway"], &[], &[("server", "ai-gateway-server")]),
    module("seiva-mcp-server", "seiva::mcp_server", &["mcp-server"], &[], &[]),
    module("seiva-agent", "seiva::agent", &["agent"], &["mcp-server"], &[("facades", "mcp-server")]),
    module("seiva-rag", "seiva::rag", &["rag"], &["agent"], &[("agent", "agent")]),
    module("seiva-grpc", "seiva::grpc", &[], &[], &[("tonic", "grpc-tonic")]),
    module("seiva-storage", "seiva::storage", &["storage"], &[], &[("s3", "storage-s3"), ("http", "storage-http")]),
    module("seiva-console-admin", "seiva::console_admin", &["console-admin"], &[], &[]),
    module("seiva-ratelimit-redis", "seiva::ratelimit", &["ratelimit-redis"], &[], &[]),
    module("seiva-data-sqlx", "seiva::persistence::sqlx", &["sqlx"], &[], &[("notifications", "notifications")]),
    module("seiva-jobs-sqlx", "seiva::persistence::sqlx::jobs", &["sqlx", "jobs"], &[], &[]),
    module("seiva-rag-pgvector", "seiva::persistence::sqlx::pgvector", &["sqlx", "rag"], &[], &[]),
    module("seiva-sql-ambient-tx", "seiva::ambient_tx", &["ambient-tx"], &[], &[]),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A wrong line here writes a project that does not build, and only for whoever used
    /// that crate. So every feature and module it names is looked up in the framework.
    #[test]
    fn every_replacement_exists_in_the_framework() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for former in FORMER_CRATES {
            assert!(
                !crates.join(former.krate).exists(),
                "{} is back",
                former.krate
            );
            let (home, rest) = former.path.split_once("::").unwrap();
            let home = crates.join(home.replace('_', "-"));
            let manifest = std::fs::read_to_string(home.join("Cargo.toml")).unwrap();
            let manifest: toml::Value = toml::from_str(&manifest).unwrap();
            let renamed = former.features.iter().map(|(_, now)| now);
            for feature in former.on.iter().chain(former.defaults).chain(renamed) {
                let found = manifest["features"].get(*feature);
                assert!(found.is_some(), "{}: no feature `{feature}`", former.krate);
            }
            let file = home.join("src").join(rest.replace("::", "/"));
            assert!(
                file.with_extension("rs").is_file() || file.join("mod.rs").is_file(),
                "{}: no module `{}`",
                former.krate,
                former.path
            );
        }
    }
}
