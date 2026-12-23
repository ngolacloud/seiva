# seiva-scim

SCIM 2.0 provisioning for the Delonix Seiva framework (ADR 0039).

Transport-free (no HTTP types) and data-layer-free, so a product can provision
from a test, a job or an endpoint with the same code.

- [`ScimUser`] / [`ScimGroup`] — the resource model with the SCIM
  `schemas`/`meta` envelope and the `id` ↔ `externalId` pairing.
- [`DirectorySink`] — the port where the product maps a SCIM resource onto its
  own user or group, and declares its custom attributes.
- [`Provisioner`] — the idempotent sync: an identity provider that pushes the
  same resource twice gets the same id and the second push reports
  [`SyncOutcome::Unchanged`].

The internal id is derived from the provider's `externalId` with
`seiva_core::ports::external_id`, so there is **no mapping table** to keep in step: the
same `externalId` always derives the same id, on every pod and every run.

See `docs/adr/0039-scim-provisioning.md`.
