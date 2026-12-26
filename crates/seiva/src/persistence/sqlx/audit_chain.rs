//! The append-only, hash-chained audit log on PostgreSQL (ADR 0043).
//!
//! A table of its own, `seiva_audit_chain`, next to ADR 0013's best-effort
//! `seiva_audit`: a deployment that must prove its audit was not tampered with
//! wires [`SqlxChainedAuditSink`] behind the same [`AuditSink`] port, and reads
//! the chain back with [`SqlxAuditChain`] (to verify it with
//! [`seiva_core::ports::verify_chain`], or to export it).
//!
//! **The database keeps the chain**, in a `BEFORE INSERT` trigger: it takes a
//! transaction-scoped advisory lock on the chain (one per tenant, plus the
//! global one), reads the last entry, and sets `seq`, `prev_hash`,
//! `entry_hash` and `at_ms` itself — the writer cannot choose them, and two
//! writers at once cannot fork the chain. Other triggers refuse `UPDATE`,
//! `DELETE` and `TRUNCATE` to **every** role, the table's owner included: an
//! entry is only changed by first dropping a trigger, a schema change. The
//! hash is the one [`seiva_core::ports::audit_canonical`] defines, computed in SQL
//! here and re-checked in Rust by the verifier, so a mismatch between the two
//! is itself a break.

use crate::ambient_tx::boxed;
use async_trait::async_trait;
use seiva_core::ports::{AuditChainLog, AuditEntry, AuditSink, ChainedAuditEntry, PortResult};
use sqlx::postgres::PgPool;
use sqlx::Row;

/// The DDL for the chained audit table (`seiva_audit_chain`, ADR 0043).
///
/// Every statement is idempotent (`IF NOT EXISTS` or `OR REPLACE`), so it can
/// run at every start like the other `*_migrations`. Needs PostgreSQL 14 or
/// later (`CREATE OR REPLACE TRIGGER`).
#[must_use]
pub fn chained_audit_migrations() -> Vec<String> {
    [
        "CREATE TABLE IF NOT EXISTS seiva_audit_chain (\
           id bigserial PRIMARY KEY, \
           seq bigint NOT NULL CHECK (seq > 0), \
           at_ms bigint NOT NULL, \
           actor text NOT NULL, \
           tenant text, \
           operation text NOT NULL, \
           object text, \
           outcome text NOT NULL, \
           request_id text, \
           details jsonb NOT NULL DEFAULT '{}', \
           prev_hash bytea NOT NULL CHECK (octet_length(prev_hash) = 32), \
           entry_hash bytea NOT NULL CHECK (octet_length(entry_hash) = 32))",
        // One chain per tenant; the entries with no tenant (or an empty one)
        // are the global chain.
        "CREATE UNIQUE INDEX IF NOT EXISTS seiva_audit_chain_seq \
           ON seiva_audit_chain ((coalesce(tenant, '')), seq)",
        // A text: its UTF-8 length (8 bytes, big-endian), then its bytes.
        "CREATE OR REPLACE FUNCTION seiva_audit_text(t text) RETURNS bytea \
           LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE \
           AS $$ SELECT int8send(octet_length(convert_to(t, 'UTF8'))::bigint) \
                        || convert_to(t, 'UTF8') $$",
        // An optional text: 0 when absent, else 1 then the text.
        "CREATE OR REPLACE FUNCTION seiva_audit_opt(t text) RETURNS bytea \
           LANGUAGE sql IMMUTABLE PARALLEL SAFE \
           AS $$ SELECT CASE WHEN t IS NULL THEN '\\x00'::bytea \
                             ELSE '\\x01'::bytea || seiva_audit_text(t) END $$",
        // The details: their count, then name and value sorted by name in byte
        // order (COLLATE \"C\"). A JSON null reads as the text `null`, as the
        // Rust side renders a non-string value.
        "CREATE OR REPLACE FUNCTION seiva_audit_details(d jsonb) RETURNS bytea \
           LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE \
           AS $$ SELECT int8send(count(*)) \
                        || coalesce(string_agg(seiva_audit_text(key) \
                                               || seiva_audit_text(coalesce(value, 'null')), \
                                               ''::bytea ORDER BY key COLLATE \"C\"), \
                                    ''::bytea) \
                   FROM jsonb_each_text(d) $$",
        // `seiva_core::ports::audit_canonical`, hashed.
        "CREATE OR REPLACE FUNCTION seiva_audit_hash(\
             prev bytea, tenant text, seq bigint, id bigint, at_ms bigint, actor text, \
             operation text, object text, outcome text, request_id text, details jsonb) \
           RETURNS bytea LANGUAGE sql IMMUTABLE PARALLEL SAFE \
           AS $$ SELECT sha256(convert_to('seiva.audit.v1', 'UTF8') || prev \
                   || seiva_audit_opt(tenant) || int8send(seq) || int8send(id) || int8send(at_ms) \
                   || seiva_audit_text(actor) || seiva_audit_text(operation) \
                   || seiva_audit_opt(object) || seiva_audit_text(outcome) \
                   || seiva_audit_opt(request_id) || seiva_audit_details(details)) $$",
        // The chain, kept by the database on every insert.
        "CREATE OR REPLACE FUNCTION seiva_audit_chain_append() RETURNS trigger \
           LANGUAGE plpgsql AS $$ \
           DECLARE last_seq bigint; last_hash bytea; \
           BEGIN \
             PERFORM pg_advisory_xact_lock(\
               hashtextextended('seiva_audit_chain:' || coalesce(NEW.tenant, ''), 0)); \
             SELECT seq, entry_hash INTO last_seq, last_hash FROM seiva_audit_chain \
              WHERE coalesce(tenant, '') = coalesce(NEW.tenant, '') \
              ORDER BY seq DESC LIMIT 1; \
             NEW.seq := coalesce(last_seq, 0) + 1; \
             NEW.at_ms := floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint; \
             NEW.prev_hash := coalesce(last_hash, \
               '\\x0000000000000000000000000000000000000000000000000000000000000000'::bytea); \
             NEW.entry_hash := seiva_audit_hash(NEW.prev_hash, NEW.tenant, NEW.seq, NEW.id, \
               NEW.at_ms, NEW.actor, NEW.operation, NEW.object, NEW.outcome, NEW.request_id, \
               NEW.details); \
             RETURN NEW; \
           END $$",
        "CREATE OR REPLACE TRIGGER seiva_audit_chain_append BEFORE INSERT ON seiva_audit_chain \
           FOR EACH ROW EXECUTE FUNCTION seiva_audit_chain_append()",
        // Append-only by the database, not only by the grants.
        "CREATE OR REPLACE FUNCTION seiva_audit_chain_refuse() RETURNS trigger \
           LANGUAGE plpgsql AS $$ BEGIN \
             RAISE EXCEPTION 'seiva_audit_chain is append-only: % refused', TG_OP \
               USING ERRCODE = 'insufficient_privilege'; \
           END $$",
        "CREATE OR REPLACE TRIGGER seiva_audit_chain_refuse_change \
           BEFORE UPDATE OR DELETE ON seiva_audit_chain \
           FOR EACH ROW EXECUTE FUNCTION seiva_audit_chain_refuse()",
        "CREATE OR REPLACE TRIGGER seiva_audit_chain_refuse_truncate \
           BEFORE TRUNCATE ON seiva_audit_chain \
           FOR EACH STATEMENT EXECUTE FUNCTION seiva_audit_chain_refuse()",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// The chained [`AuditSink`] (ADR 0043): appends each entry to
/// `seiva_audit_chain`, where the database chains it. Like [`SqlxAuditSink`](crate::persistence::sqlx::SqlxAuditSink)
/// it records on its own pooled connection, not in the request's transaction.
pub struct SqlxChainedAuditSink {
    pool: PgPool,
}

impl SqlxChainedAuditSink {
    /// Wraps a [`connect`](crate::persistence::sqlx::connect)-built pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AuditSink for SqlxChainedAuditSink {
    async fn record(&self, entry: &AuditEntry) -> PortResult<()> {
        // A JSON object: a name given twice keeps its last value, as the
        // canonical bytes do.
        let details = serde_json::Value::Object(
            entry
                .details
                .iter()
                .cloned()
                .map(|(k, v)| (k, serde_json::Value::String(v)))
                .collect(),
        );
        sqlx::query(
            // `seq`, `at_ms` and the hashes are the trigger's to set (NOT NULL
            // and the CHECKs apply after it).
            "INSERT INTO seiva_audit_chain \
             (actor, tenant, operation, object, outcome, request_id, details) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(&entry.actor)
        .bind(&entry.tenant)
        .bind(&entry.operation)
        .bind(&entry.object)
        .bind(&entry.outcome)
        .bind(&entry.request_id)
        .bind(sqlx::types::Json(details))
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(boxed)
    }
}

/// The chain read back (ADR 0043): the [`AuditChainLog`] over
/// `seiva_audit_chain`, for [`seiva_core::ports::verify_chain`] and for export.
pub struct SqlxAuditChain {
    pool: PgPool,
}

impl SqlxAuditChain {
    /// Wraps a [`connect`](crate::persistence::sqlx::connect)-built pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn hash32(row: &sqlx::postgres::PgRow, column: &str) -> PortResult<[u8; 32]> {
    let bytes: Vec<u8> = row.try_get(column).map_err(boxed)?;
    bytes.try_into().map_err(|b: Vec<u8>| {
        boxed(std::io::Error::other(format!(
            "{column} has {} bytes",
            b.len()
        )))
    })
}

#[async_trait]
impl AuditChainLog for SqlxAuditChain {
    async fn chain(
        &self,
        tenant: Option<&str>,
        after_seq: i64,
        limit: u32,
    ) -> PortResult<Vec<ChainedAuditEntry>> {
        let rows = sqlx::query(
            "SELECT id, seq, at_ms, prev_hash, entry_hash, actor, tenant, operation, object, \
                    outcome, request_id, details \
               FROM seiva_audit_chain \
              WHERE coalesce(tenant, '') = $1 AND seq > $2 \
              ORDER BY seq LIMIT $3",
        )
        .bind(tenant.unwrap_or(""))
        .bind(after_seq)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(boxed)?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let actor: String = row.try_get("actor").map_err(boxed)?;
            let operation: String = row.try_get("operation").map_err(boxed)?;
            let outcome: String = row.try_get("outcome").map_err(boxed)?;
            let mut entry = AuditEntry::new(actor, operation, outcome)
                .in_tenant(row.try_get::<Option<String>, _>("tenant").map_err(boxed)?)
                .on_object(row.try_get::<Option<String>, _>("object").map_err(boxed)?)
                .with_request_id(
                    row.try_get::<Option<String>, _>("request_id")
                        .map_err(boxed)?,
                );
            let details: serde_json::Value = row.try_get("details").map_err(boxed)?;
            if let serde_json::Value::Object(map) = details {
                for (name, value) in map {
                    let value = match value {
                        serde_json::Value::String(s) => s,
                        other => other.to_string(),
                    };
                    entry = entry.with_detail(name, value);
                }
            }
            out.push(ChainedAuditEntry::new(
                row.try_get("id").map_err(boxed)?,
                row.try_get("seq").map_err(boxed)?,
                row.try_get("at_ms").map_err(boxed)?,
                hash32(&row, "prev_hash")?,
                hash32(&row, "entry_hash")?,
                entry,
            ));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ddl_is_idempotent() {
        for stmt in chained_audit_migrations() {
            assert!(
                stmt.contains("IF NOT EXISTS") || stmt.contains("OR REPLACE"),
                "DDL must be idempotent: {stmt}"
            );
        }
    }

    #[test]
    fn the_sql_hash_names_the_rust_format() {
        let ddl = chained_audit_migrations().join("\n");
        assert!(ddl.contains(&format!("'{}'", seiva_core::ports::AUDIT_CHAIN_FORMAT)));
    }
}
