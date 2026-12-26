# Migrating to the admin console extension

As of ADR 0008 the admin console is no longer part of the Seiva base. If you
relied on `GET /admin` being served automatically, this page shows what changed
and how to restore it.

## What changed

- **Before:** every Seiva backend served `/admin` (the console lived in
  `seiva::http`).
- **After:** the base framework carries no admin code. `GET /admin` is `404`.
  The console is the optional module **`seiva::console_admin`**, behind the feature
  `console-admin`, mounted explicitly by your composition root.
- The console's `Content-Security-Policy` is now strict: the inline `<style>`
  and `<script>` are pinned by SHA-256 hash; `unsafe-inline` is gone.

## Restoring `/admin` (two steps + a recompile)

The feature alone does not mount routes — you turn it on **and** compose the console,
then recompile.

1. **Turn on the feature** in your composition-root package (the `apps/<name>-api`
   crate, *not* a `domain`/`application` layer):

   ```toml
   [dependencies]
   seiva = { version = "0.7", features = ["console-admin"] }
   ```

   Until `0.5` the console was a crate of its own, `seiva-console-admin`: remove that
   line.

2. **Mount it into the `modules` router BEFORE the framework layers wrap it**, so
   `/admin` gets authn (the `Principal` is populated — the registry depends on
   it), the security headers and the rate limit like any route:

   ```rust
   let modules = /* your merged module routers */;
   let modules = seiva::console_admin::mount(modules); // adds GET /admin (+ registry)
   let app = seiva::http::router_with_modules(health, &security, auth, modules);
   ```

   Mounting onto the already-layered `app` (after `router_with_modules`) would
   leave `/admin` outside every middleware — no authn, so the registry would
   always come back empty. A scaffolded project has a managed anchor in the right
   place, and `seiva ext add console-admin` does both steps.

3. **Recompile.** The route appears only after a rebuild — by design.

That is all. `seiva::console_admin::mount` adds exactly `GET /admin`; mounting it
twice is a build-time error (axum rejects the duplicate route), so a double-mount
surfaces at startup, never silently.

## If you want a backend with no admin

Do nothing: leave the feature off. `/admin` is `404`, and the binary carries none of the
console's code.

## Compatibility

| | Base framework | The console |
| --- | --- | --- |
| `0.1` to `0.5` | `/admin` → 404 | the crate `seiva-console-admin` |
| `0.6` | `/admin` → 404 | the feature `console-admin`, and `seiva::console_admin::mount(router)` |

The console reads your service's live `/openapi.json`, so it tracks whatever
modules the backend mounts — no per-console configuration. (Per-module
`--admin` registration, model-row CRUD and server-side console authorization are
planned increments; see ADR 0008 and the roadmap's P1-5.)

## Related

- [ADR 0008](../adr/0008-admin-console-as-an-extension.md)
- [API documents](api-documents.md)
