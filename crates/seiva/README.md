# Seiva

A Rust backend framework for systems that have to last. You write a contract once, as a Rust
trait, and it drives the HTTP routes, the permission checks, the OpenAPI 3.1 document and the
gRPC proto, all known at compile time. A project is made of modules that own their data, and
the same module runs in a monolith or as a service of its own.

```sh
cargo install seiva-cli
seiva project new shop && cd shop
seiva module new orders
seiva start
```

To add it to a project you already have:

```toml
[dependencies]
seiva = { version = "0.7", features = ["sqlx", "auth"] }
```

The default features are the HTTP server and the worker. They bring no database client, no
outbound HTTP client and no message broker. Each capability is a feature:

| for | features |
| --- | --- |
| data and events | `sqlx`, `orm`, `events`, `messaging-nats`, `messaging-amqp`, `messaging-kafka`, `jobs`, `webhooks`, `realtime` |
| identity and secrets | `auth`, `mfa`, `oauth`, `scim`, `kms`, `egress` |
| mail and notifications | `mail`, `mail-smtp`, `mail-templates`, `notifications` |
| AI | `llm`, `ai-gateway`, `agent`, `rag`, `mcp-server` |
| operation | `metrics`, `tracing-otlp`, `mtls`, `http2`, `console-admin`, `ratelimit-redis`, `storage` |

`seiva-core` has the ports and the contract, with no I/O, for the layers of your code that
should not know about a transport or a database.

The minimum Rust version is 1.88. `sqlx` needs 1.94 and `kms-aws` needs 1.94.1.

**From 0.5 or earlier?** The other `seiva-*` crates are modules of this one now. Run
`seiva upgrade`: it moves the dependencies and the imports.

[Documentation](https://ngolacloud.github.io/seiva/) ·
[Changelog](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) ·
[Source](https://github.com/ngolacloud/seiva)
