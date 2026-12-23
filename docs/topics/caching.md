# Caching

Cache deliberately, at the layer that owns the invalidation.

## Query caching (application layer)

The CQRS mediator ([CQRS](cqrs.md)) ships `CacheQueries`, a **typed query-cache
middleware**: it wraps a query handler and keeps each result under the query's value.
Two limits decide where it fits:

- **It never evicts.** There is no expiry, no size limit and no invalidation, so use it
  for reads that do not change while the process runs and have few distinct keys.
- **The key is the query.** Put the tenant in it. A query that leaves the tenant out
  serves one tenant's result to another.

For anything that changes, write your own middleware of the same shape, where the module
that writes the change also drops the entry.

## HTTP caching (transport)

For public, cacheable `GET`s you can set HTTP caching headers (`Cache-Control`,
`ETag`) on the response so clients and proxies cache them. Use this only for
responses that are genuinely safe to cache; the framework's defaults do not cache.

## What not to do

Do not cache behind the data layer blindly (a global read-through cache) — that is
where stale-data bugs live, because the cache does not know when a write
invalidated an entry. Cache where the write happens (the application layer), or at
the edge for immutable/public responses.

> Scope: Seiva ships no shared cache backend. `/openapi.json` carries an `ETag`, and
> `serve_object` in [object storage](object-storage.md) answers byte ranges; caching
> headers on your own routes are yours to set.

## Related

- [CQRS dispatch](cqrs.md) · [Performance & cloud-native](performance.md)

---

*Part of the [Seiva documentation](../index.md).*
