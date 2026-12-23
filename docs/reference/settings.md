# Settings and environment

Seiva is configured entirely through the environment (12-factor). This is the full
list of variables the framework and the CLI read.

## The service (`ServerConfig`, read at startup)

| Variable | Meaning |
| --- | --- |
| `SEIVA_HTTP_ADDR` | The listen address, e.g. `0.0.0.0:8080`. |
| `APP_ENV` | `development` or `production`; drives the `AppEnv` production-safety guard (production refuses dev-only defaults). |
| `SEIVA_REQUEST_TIMEOUT_SECS` | How long, in whole seconds, a request may take until its response starts; a breach answers `408`. The body counts, so raise it for uploads over slow links, or send smaller parts. A response already streaming is not cut. Default `30`; `0` fails the boot. |
| `SEIVA_HTTP_HEADER_TIMEOUT_SECS` | How long, in whole seconds, a client has to send the whole head of a request; the connection is then closed. It also closes a connection left idle, so keep it above the idle timeout of the load balancer in front (60 s on most). Default `75`; from `1` to `3600`, anything else fails the boot. |
| `SEIVA_SHUTDOWN_DRAIN_SECS` | Drain delay, in whole seconds, on `SIGTERM`/Ctrl-C: `/health/ready` turns `503` at once (`/health/live` stays `200`) but the listener keeps serving for this long, so the orchestrator takes the pod out of rotation before connections are refused; then in-flight requests finish. Default `5` (staging/production), `0` in development; `0` disables it. Keep it well below `terminationGracePeriodSeconds`. |

An invalid or incomplete configuration fails the boot (the service logs and exits
non-zero) rather than starting half-configured. See [Configuration](../topics/configuration.md).

## Authentication (OIDC/JWT)

The server builds a `JwtAuthenticator` when these are set; a partial set fails the
boot (fail-closed).

| Variable | Meaning |
| --- | --- |
| `SEIVA_OIDC_JWKS_FILE` | Path to the JWKS used to verify tokens. |
| `SEIVA_OIDC_ISSUER` | Expected `iss`. |
| `SEIVA_OIDC_AUDIENCE` | Expected `aud`. |
| `SEIVA_OIDC_TENANT_CLAIM` | Claim holding the tenant (optional; default `tenant`). |
| `SEIVA_OIDC_PERMISSION_CLAIM` | Claim holding permissions (optional; default `permissions`, with space-delimited `scope` supported). |

See [Authentication](../topics/authentication.md).

`SEIVA_TLS_CERT_FILE`, `_KEY_FILE`, `_CLIENT_CA_FILE`, `_CLIENT_AUTH` and `_CRL_FILE`
configure mutual TLS in a service that serves with `serve_router_mtls_with_drain`
(feature `mtls`, ADR 0047). A service that would serve plain HTTP while one of them
is set, without having read it, refuses to boot.

## Data layer

The names come from the project schema's `datasource` blocks (ADR 0055), whatever
the data layer.

| Variable | Meaning |
| --- | --- |
| `DATABASE_URL` | The monolith's database: `datasource db` in a new project's `schema/<project>.schema`. sqlx, SeaORM and `seiva db init` (sqlx) read it; for DORM, `seiva db` hands it over as `DELONIX_ORM_DSN`. |
| `<MODULE>_DATABASE_URL` | A split module's own database (`ORDERS_DATABASE_URL`): `datasource <module>`, which `seiva service add` writes into the schema and the service's `compose.yaml`. |
| `DELONIX_ORM_DSN` | The only name DORM's runtime and CLI read their DSN from — a libpq string for PostgreSQL/CockroachDB (`host=… dbname=…`) or a URL for MySQL (`mysql://…`). It is also what a schema without a `url` (older projects) means. |

See [the data layer](../topics/data-layer/index.md) and [multiple databases](../topics/data-layer/multiple-databases.md).

## CLI / tooling

| Variable | Meaning |
| --- | --- |
| `SEIVA_EMIT` | Set to `openapi` or `proto` to make the composition root print that document and exit instead of serving (how `seiva openapi`/`proto` document a project). |
| `SEIVA_FRAMEWORK_DIR` | Overrides the framework checkout a generated project's interim `[patch.crates-io]` points at (until the crates are published). |
| `SEIVA_DORM_BIN` | The `dorm` CLI binary `seiva db` delegates to (else `dorm` on `PATH`). |
| `SEIVA_DORM_DIR` | A local DORM checkout for the data layer's interim patch (else the sibling `../DORM`; absent → resolve DORM from crates.io). |

## Related

- [Configuration (topic guide)](../topics/configuration.md) · [The `seiva` CLI](cli.md)

---

*Part of the [Seiva documentation](../index.md).*
