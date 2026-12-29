# Settings and environment

Seiva is configured entirely through the environment (12-factor). This is the full
list of variables the framework and the CLI read.

## The service (`ServerConfig`, read at startup)

| Variable | Meaning |
| --- | --- |
| `SEIVA_HTTP_ADDR` | The listen address, e.g. `0.0.0.0:8080`. |
| `PORT` | A bare port, as hosting platforms set it: listens on `0.0.0.0` at that port. Used only when `SEIVA_HTTP_ADDR` is unset. With neither, the service listens on `127.0.0.1:8080`. |
| `APP_ENV` | `development`, `staging` or `production` (the default when it is unset); drives the `AppEnv` production-safety guard (production refuses dev-only defaults). Demo data loads only in development. `seiva start` sets `development`. |
| `SEIVA_REQUEST_TIMEOUT_SECS` | How long, in whole seconds, a request may take until its response starts; a breach answers `408`. The body counts, so raise it for uploads over slow links, or send smaller parts. A response already streaming is not cut. Default `30`; `0` fails the boot. |
| `SEIVA_HTTP_HEADER_TIMEOUT_SECS` | How long, in whole seconds, a client has to send the whole head of a request; the connection is then closed. It also closes a connection left idle, so keep it above the idle timeout of the load balancer in front (60 s on most). Default `75`; from `1` to `3600`, anything else fails the boot. |
| `SEIVA_SHUTDOWN_DRAIN_SECS` | Drain delay, in whole seconds, on `SIGTERM`/Ctrl-C: `/health/ready` turns `503` at once (`/health/live` stays `200`) but the listener keeps serving for this long, so the orchestrator takes the pod out of rotation before connections are refused; then in-flight requests finish. Default `5` (staging/production), `0` in development; `0` disables it. Keep it well below `terminationGracePeriodSeconds`. |
| `SEIVA_SHUTDOWN_GRACE_SECS` | How long, in whole seconds, the open connections have to finish after the drain delay. Those left, such as a stream of events, are then closed and counted in the log. Default `20`; from `1` to `86400`, anything else fails the boot. Added to the drain delay, keep it below `terminationGracePeriodSeconds`. |

An invalid or incomplete configuration fails the boot (the service logs and exits
non-zero) rather than starting half-configured. See [Configuration](../topics/configuration.md).

## HTTP security

A generated `main` applies these through `config.security`.

| Variable | Meaning |
| --- | --- |
| `SEIVA_CORS_ALLOWED_ORIGINS` | Comma-separated origins a browser may call from, e.g. `https://app.example.com`. Unset: same origin only. |
| `SEIVA_RATE_LIMIT_MAX_REQUESTS` | Requests per client in each window. Default `300`; `0` turns the limiter off. |
| `SEIVA_RATE_LIMIT_WINDOW_SECS` | Length of the window, in seconds. Default `60`. |
| `SEIVA_TRUST_FORWARDED_FOR` | `true` counts clients by `X-Forwarded-For`. Set it only behind one trusted reverse proxy. Default `false`. |
| `SEIVA_EXPOSE_DOCS` | `false` answers `404` on `/openapi.json`, `/docs`, `/redoc` and `/scalar`. Default `false` in production, `true` in development and staging. |

## Diagnostics

These two act only in a service that uses them. The `seiva-server` binary does; a
generated `main` does not until you add the call named here.

| Variable | Meaning |
| --- | --- |
| `SEIVA_EXPOSE_ERROR_DETAILS` | `true` puts the real error text in `500` answers, for development; production refuses it at boot. In your own `main`, pass `config.expose_error_details` to `seiva::http::problem::set_expose_error_details`. |
| `SEIVA_METRICS_ADDR` | Address of the Prometheus `/metrics` server, apart from the public port (feature `metrics`). In your own `main`, start `seiva::observability::metrics::serve_metrics` on it. |

## Authentication (OIDC/JWT)

The server builds a `JwtAuthenticator` when these are set; a partial set fails the
boot (fail-closed).

| Variable | Meaning |
| --- | --- |
| `SEIVA_OIDC_JWKS_FILE` | Path to the JWKS used to verify tokens. |
| `SEIVA_OIDC_ISSUER` | Expected `iss`. |
| `SEIVA_OIDC_AUDIENCE` | Expected `aud`. |
| `SEIVA_OIDC_TENANT_CLAIM` | Claim holding the tenant (optional; default `tenant`). |
| `SEIVA_OIDC_PERMISSION_CLAIM` | Claim holding permissions (optional; default `permissions`, with space-delimited `scope` supported). `SEIVA_OIDC_PERMISSIONS_CLAIM` is accepted as another spelling; two different values fail the boot. |

See [Authentication](../topics/authentication.md).

`SEIVA_TLS_CERT_FILE`, `_KEY_FILE`, `_CLIENT_CA_FILE`, `_CLIENT_AUTH` and `_CRL_FILE`
configure mutual TLS in a service that serves with `serve_router_mtls_with_drain`
(feature `mtls`, ADR 0047). A service that would serve plain HTTP while one of them
is set, without having read it, refuses to boot.

The files are read at startup. To take new ones without a restart, spawn
`files.keep_fresh(mtls.clone(), every)` beside the server, or call `files.reload(&mtls)`. A set that does
not load is logged and the old one stays. `mtls.not_after()` is when the certificate in use expires.

## Data layer

The names come from the project schema's `datasource` blocks (ADR 0055), whatever
the data layer.

| Variable | Meaning |
| --- | --- |
| `DATABASE_URL` | The monolith's database: `datasource db` in a new project's `schema/<project>.schema`. Every data layer reads it. |
| `<MODULE>_DATABASE_URL` | A split module's own database (`ORDERS_DATABASE_URL`): `datasource <module>`, which `seiva service add` writes into the schema and the service's `compose.yaml`. |

See [the data layer](../topics/data-layer/index.md) and [multiple databases](../topics/data-layer/multiple-databases.md).

## Seed and demo data

| Variable | Meaning |
| --- | --- |
| `SEIVA_LOAD_DEMO` | Set to any value to load each module's `demo/` data outside development too. |
| `SEIVA_SEED` | Set to any value to load the seed data and exit instead of serving; it is how `seiva db seed` works. |

## CLI / tooling

| Variable | Meaning |
| --- | --- |
| `SEIVA_EMIT` | Set to `openapi` or `proto` to make the composition root print that document and exit instead of serving (how `seiva openapi`/`proto` document a project). |
| `SEIVA_FRAMEWORK_DIR` | A local framework checkout for new projects to build on: the CLI writes a `[patch.crates-io]` that points there. Without it, an installed CLI uses the crates from crates.io; only a CLI built from a checkout points at that checkout, and one installed with `cargo install --git` at its git revision. |

## Related

- [Configuration (topic guide)](../topics/configuration.md) · [The `seiva` CLI](cli.md)

---

*Part of the [Seiva documentation](../index.md).*
