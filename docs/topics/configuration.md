# Configuration (12-factor)

A Seiva service reads its configuration from the environment at startup — one
typed `ServerConfig`, validated once, with a production-safety guard. No config
file, no globals.

## `ServerConfig::from_process_env()`

The composition root calls it first; on an invalid configuration it logs and exits
non-zero rather than starting half-configured:

```rust
let config = match ServerConfig::from_process_env() {
    Ok(config) => config,
    Err(error) => { tracing::error!(%error, "invalid configuration"); return ExitCode::FAILURE; }
};
```

Core variables:

- **`SEIVA_HTTP_ADDR`** — the listen address (e.g. `0.0.0.0:8080`).
- **`APP_ENV`** — the environment (`development` / `production`). Drives the
  `AppEnv` production-safety guard: production refuses insecure defaults that are
  fine in development.
- **`SEIVA_SHUTDOWN_DRAIN_SECS`** — the drain delay on shutdown. On `SIGTERM`
  `/health/ready` turns `503` at once, but the service keeps serving for this many
  seconds while Kubernetes removes the pod from the endpoints (which happens
  asynchronously), and only then stops accepting and finishes in-flight requests.
  Default `5` outside development, `0` in development; `0` turns it off.

## Authentication (OIDC/JWT)

The server builds a `JwtAuthenticator` when the OIDC variables are set; a partial
set fails the boot (fail-closed):

- **`SEIVA_OIDC_JWKS_FILE`** — the JWKS to verify tokens against;
- **`SEIVA_OIDC_ISSUER`**, **`SEIVA_OIDC_AUDIENCE`** — validated claims;
- optional claim-name overrides for tenant and permissions.

See [Authentication](authentication.md).

## Data layer

The project schema, `schema/<project>.schema`, names the project's databases for
every data layer (ADR 0055). Its `datasource db` is the monolith's database, read
from **`DATABASE_URL`** in a new project. A split module's own database is
`datasource <module>`, read from **`<MODULE>_DATABASE_URL`**
(`ORDERS_DATABASE_URL`). DORM reads its DSN only from **`DELONIX_ORM_DSN`**:
`seiva db` exports the variable that `datasource db` names under that name for the
DORM tools it runs, and a schema without a `url` (older projects) still means
`DELONIX_ORM_DSN`. See [the data layer](data-layer/index.md) and
[multiple databases](data-layer/multiple-databases.md).

## The twelve-factor posture

Configuration is environment, not code: the same binary runs in dev and prod with
different env. The generated image sets `APP_ENV=production` and
`SEIVA_HTTP_ADDR=0.0.0.0:8080`, and the platform injects secrets — nothing is
baked in. The full variable list is in the [settings reference](../reference/settings.md).

## Related

- [The application and composition root](transport/application-and-composition.md)
- [Settings reference](../reference/settings.md) · [Performance & cloud-native](performance.md)

---

*Part of the [Seiva documentation](../index.md).*
