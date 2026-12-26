//! Live-Postgres integration tests for the DORM-backed `accounts` persistence
//! path — the increment [`dorm_e2e`]'s library docs call out as "the live job".
//!
//! These tests exercise the **real** `DormCredentialRepository` and the real
//! `dorm-outbox` relay against a running PostgreSQL server, so they prove the
//! write → read-back and the outbox → relay → publisher paths end to end rather
//! than only at compile time (which the crate's offline tests already do).
//!
//! # Environment gating — why the offline `cargo test` stays green
//!
//! Every test here begins by reading [`DORM_TEST_DSN`](TEST_DSN_VAR) through
//! [`test_dsn`]. When that variable is **unset or empty** — the normal case for
//! the offline gates and a developer with no database — [`test_dsn`] prints a
//! skip line and returns `None`, and the test body returns at once as a green
//! skip. Nothing connects, so `cargo test` passes with no database present.
//!
//! When CI (or a developer) **sets** `DORM_TEST_DSN` to a reachable server, the
//! live body runs: it builds a [`Database`](dorm_core::db::Database) with
//! [`connect`], creates the tables it needs, drives the repository / relay, and
//! asserts the real behaviour. This is the same technique the crate's library
//! uses to stay buildable without a database: the gate is data, not a
//! Cargo feature, so the single test binary covers both the offline and the live
//! worlds.
//!
//! # What the CI Postgres service must provide
//!
//! * A reachable server whose **database already exists** — [`connect`] builds a
//!   lazy pool but does not create databases, so the DSN must name a database
//!   that is present (for example `dorm_e2e`).
//! * No schema setup is required: the tests create every table they touch
//!   themselves (`accounts_users` via [`users_table_ddl`] and the four
//!   `dorm-outbox` tables via [`dorm_outbox::migrations`]), all with
//!   `CREATE TABLE IF NOT EXISTS`, and they run under the default `public`
//!   search path ([`DormConfig::schema`] is `None` here).
//!
//! `DORM_TEST_DSN` is a libpq/`tokio-postgres` connection string, in either the
//! keyword/value form
//! `host=localhost port=5432 user=postgres password=postgres dbname=dorm_e2e sslmode=disable`
//! or the URL form
//! `postgres://postgres:postgres@localhost:5432/dorm_e2e`.

#![forbid(unsafe_code)]

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use accounts_application::CredentialRepository;
use accounts_domain::User;
use accounts_facade::{CreateUser, UserDto};
use dorm_core::db::{self, with_session};
use dorm_core::value::Value;
use dorm_e2e::{
    accounts_service, notes_table_ddl, run_relay, users_table_ddl, DormCredentialRepository,
    DormNoteRepository, LoggingPublisher, RelaySettings, NOTES_TABLE, USERS_TABLE,
};
use seiva::auth::{hash_password, verify_password};
use seiva::http::{Ctx, Principal};
use seiva::messaging::{CloudEvent, Publisher};
use seiva_core::ports::{IdGenerator, Scope};
use seiva_persistence::dorm::{connect, scoped_session, DormConfig, UuidIdGenerator};

/// The environment variable that gates the live tests. When unset or empty the
/// tests skip; when set to a reachable DSN they run against it.
const TEST_DSN_VAR: &str = "DORM_TEST_DSN";

/// Fixed, non-secret signing key the live tests hand [`connect`] for the keyset
/// cursor. A test never mints a real cursor, but `connect` refuses a forgeable
/// empty default, so a value must be supplied.
const TEST_CURSOR_KEY: &[u8] = b"dorm-e2e-live-postgres-test-cursor-key";

/// Reads [`TEST_DSN_VAR`] and decides whether the calling test runs live.
///
/// Returns `Some(dsn)` when the variable is set to a non-empty value (the live
/// path), or `None` after printing a skip line when it is unset or empty (the
/// green-skip path that keeps the offline `cargo test` passing with no
/// database). This single helper is the whole env gate: every test calls it
/// first and returns immediately on `None`.
fn test_dsn() -> Option<String> {
    match std::env::var(TEST_DSN_VAR) {
        Ok(dsn) if !dsn.trim().is_empty() => Some(dsn),
        _ => {
            eprintln!("skipping live-Postgres test: {TEST_DSN_VAR} not set");
            None
        }
    }
}

/// Builds a small, read-write [`DormConfig`] for `dsn`: no replicas, the default
/// `public` schema (`None`), a tiny pool, and the fixed test cursor key. This is
/// the module's handle the live body drives sessions over.
fn test_config(dsn: &str) -> DormConfig {
    DormConfig {
        dsn: dsn.to_string(),
        replicas: vec![],
        read_only: false,
        schema: None,
        pool_max: 4,
        cursor_key: TEST_CURSOR_KEY.to_vec(),
    }
}

/// A per-run-unique suffix (nanoseconds since the Unix epoch) so re-runs do not
/// collide on the `accounts_users.username` unique key or on an outbox topic.
///
/// A library crate must not read the wall clock on its own (it would be
/// non-deterministic), but a test legitimately may: the uniqueness it buys is
/// exactly what lets the same live database accept repeated runs.
fn unique_suffix() -> u128 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Runs a `CREATE TABLE IF NOT EXISTS` DDL idempotently **and race-tolerantly**.
///
/// These tests share the `accounts_users` and `dorm-outbox` tables and run in
/// parallel, so several sessions can issue the same `CREATE TABLE IF NOT EXISTS`
/// at once. Postgres has a known race there: `IF NOT EXISTS` avoids the relation
/// error, but two concurrent creates can still collide on the `pg_type`/`pg_class`
/// catalog unique index (SQLSTATE 23505, "… already exists"). That collision means
/// the table now exists, which is exactly the desired post-condition — so treat it
/// as success. Any other error propagates.
async fn ensure_ddl(ddl: &str) -> Result<(), dorm_core::Error> {
    match db::run(ddl, &[]).await {
        Ok(_) => Ok(()),
        Err(e) if e.to_string().contains("already exists") => Ok(()),
        Err(e) => Err(e),
    }
}

/// A [`Publisher`] that forwards to a shared [`LoggingPublisher`] behind an
/// `Arc`, so the relay worker (which consumes its publisher by value) can record
/// into an instance the test still holds and can assert on afterwards.
struct SharedPublisher(Arc<LoggingPublisher>);

impl Publisher for SharedPublisher {
    fn publish(
        &self,
        topic: &str,
        event: &CloudEvent,
    ) -> impl Future<Output = seiva::messaging::Result<()>> {
        self.0.publish(topic, event)
    }
}

/// A real round-trip through [`DormCredentialRepository`] against a live
/// PostgreSQL server, driving the repository directly.
///
/// This isolates the persistence adapter (`save` + `find_by_username`); the
/// `accounts.user_created` outbox path and the full use case are covered by the
/// two tests below.
///
/// Steps: create `accounts_users`; hash a known password with the same
/// `seiva::auth` the application layer uses; `save` the `User` inside a
/// transaction; read it back with `find_by_username`; assert the stored
/// credential is an Argon2id PHC string that verifies the right password and
/// rejects a wrong one, that the plaintext was never stored, and that the public
/// DTO carries no secret; then delete the row (ignoring cleanup errors).
#[tokio::test]
async fn accounts_round_trips_against_real_postgres() {
    let Some(dsn) = test_dsn() else {
        return;
    };

    let cfg = test_config(&dsn);
    let db = Arc::new(connect(&cfg).expect("the DORM handle builds from the test DSN"));

    // 1. Ensure the table exists (idempotent DDL, autocommitted in the session).
    with_session(db.clone(), async { ensure_ddl(&users_table_ddl()).await })
        .await
        .expect("the accounts_users table is created");

    // 2. Build a user with a real Argon2id hash, exactly as the application layer
    //    would: the domain and repository only ever see the PHC string.
    let password = "correct horse battery staple";
    let password_hash = hash_password(password).expect("argon2id hashing succeeds");
    let suffix = unique_suffix();
    let username = format!("live-user-{suffix}");
    let id = u128::from_be_bytes(UuidIdGenerator.new_id().0);
    let user =
        User::new(id, username.clone(), password_hash).expect("the user satisfies the rules");

    // 3. Persist through the real repository, inside a transaction (as the
    //    unit-of-work would) and **under a tenant scope** (the repository model is
    //    tenant-scoped now, SG1 P0-2b — a save with no tenant in scope is refused).
    let repo = DormCredentialRepository;
    with_session(
        db.clone(),
        db::with_tenant("roundtrip-tenant", async {
            db::atomic(|_tx| async {
                repo.save(&user)
                    .await
                    .map_err(|e| dorm_core::Error::Config(e.to_string()))
            })
            .await
        }),
    )
    .await
    .expect("the user is saved and the transaction commits");

    // 4. Read it back through the real repository (same tenant scope) and assert
    //    the invariants. The `tenant = 'roundtrip-tenant'` predicate is injected by
    //    `scope.rs`, not named here.
    let found = with_session(
        db.clone(),
        db::with_tenant("roundtrip-tenant", async {
            DormCredentialRepository.find_by_username(&username).await
        }),
    )
    .await
    .expect("the read-back query runs")
    .expect("the saved user is found by username");

    assert_eq!(found.id, id, "the id round-trips through TEXT");
    assert_eq!(found.username, username);
    assert!(
        found.password_hash.starts_with("$argon2id$"),
        "the stored credential must be an argon2id PHC string, got: {}",
        found.password_hash
    );
    assert_ne!(
        found.password_hash, password,
        "the plaintext password must never be stored"
    );
    assert!(
        verify_password(password, &found.password_hash).expect("the PHC string parses"),
        "the stored hash verifies the correct password"
    );
    assert!(
        !verify_password("the-wrong-password", &found.password_hash)
            .expect("the PHC string parses"),
        "the stored hash rejects a wrong password"
    );

    // The value crossing the module boundary is the public DTO, which has only an
    // id and a username — there is structurally nowhere for a secret to sit.
    let dto = UserDto {
        id: found.id,
        username: found.username.clone(),
    };
    assert_eq!(dto.id, id);
    assert_eq!(dto.username, username);
    assert_ne!(dto.username, password, "the DTO carries no plaintext");

    // 5. Clean up the row we created. Failures here must not fail the test.
    let _ = with_session(db.clone(), async {
        db::run(
            &format!("DELETE FROM {USERS_TABLE} WHERE username = $1"),
            &[Value::Text(username.clone())],
        )
        .await
    })
    .await;
}

/// The optional deliverable: a published outbox event is forwarded by one live
/// relay pass to the `Publisher`.
///
/// The `dorm-outbox` schema is cheap to create ([`dorm_outbox::migrations`]
/// returns the `CREATE TABLE IF NOT EXISTS` statements), so this proves the full
/// `write → outbox → relay → publisher` path live. A per-run-unique topic and
/// consumer keep the cursor at zero so the freshly published event is always
/// seen, and avoid colliding with other runs on the shared tables.
#[tokio::test]
async fn outbox_relay_forwards_a_published_event_against_real_postgres() {
    let Some(dsn) = test_dsn() else {
        return;
    };

    let cfg = test_config(&dsn);
    let db = Arc::new(connect(&cfg).expect("the DORM handle builds from the test DSN"));

    let suffix = unique_suffix();
    let topic = format!("accounts.user_created.{suffix}");
    let consumer = format!("dorm-e2e-relay-{suffix}");

    // 1. Create the outbox/inbox/cursor/dead tables (idempotent).
    with_session(db.clone(), async {
        for ddl in dorm_outbox::migrations() {
            ensure_ddl(&ddl).await?;
        }
        Ok::<(), dorm_core::Error>(())
    })
    .await
    .expect("the dorm-outbox tables are created");

    // 2. Publish one event into the outbox, inside a transaction (the outbox
    //    refuses a publish outside one — that is what makes it transactional).
    let event = CloudEvent::new(
        format!("evt-{suffix}"),
        "/accounts",
        topic.clone(),
        serde_json::json!({ "username": format!("live-{suffix}") }),
    );
    let payload = event.to_json();
    with_session(db.clone(), async {
        db::atomic(|_tx| async { dorm_outbox::publish(&topic, &payload).await.map(|_| ()) }).await
    })
    .await
    .expect("the event is written to the outbox");

    // 3. Run exactly one relay pass (shutdown is already resolved), bound to the
    //    session so the relay's db:: calls run against our handle, and record
    //    what it forwards into a LoggingPublisher we still hold.
    let publisher = Arc::new(LoggingPublisher::new());
    let settings = RelaySettings {
        consumer,
        topic: topic.clone(),
        interval: Duration::ZERO,
        drain_threshold: 0,
        ..RelaySettings::default()
    };
    let report = with_session(
        db.clone(),
        run_relay(settings, async {}, SharedPublisher(publisher.clone())),
    )
    .await;

    assert!(report.passes >= 1, "at least one relay pass runs");
    assert_eq!(
        report.processed, 1,
        "the single published event is forwarded"
    );
    assert_eq!(report.errors, 0, "the live pass does not error");

    let sent = publisher.sent();
    assert_eq!(sent.len(), 1, "the publisher recorded exactly one event");
    assert_eq!(
        sent[0].id, event.id,
        "the forwarded event is the one published"
    );
    assert_eq!(sent[0].ty, topic);

    // 4. Clean up the rows we created for this unique topic. Ignore errors.
    let _ = with_session(db.clone(), async {
        db::run(
            &format!("DELETE FROM {} WHERE topic = $1", dorm_outbox::OUTBOX),
            &[Value::Text(topic.clone())],
        )
        .await?;
        db::run(
            &format!("DELETE FROM {} WHERE topic = $1", dorm_outbox::CURSOR),
            &[Value::Text(topic.clone())],
        )
        .await?;
        Ok::<(), dorm_core::Error>(())
    })
    .await;
}

/// The headline end-to-end proof: drive the REAL `Accounts::create_user` against
/// live Postgres UNDER A TENANT (SG1 P0-2c). A `Ctx` in tenant "acme" supplies the
/// scope (server-side, as the HTTP transport would); the use case hashes the
/// password, persists the user under tenant "acme" AND writes the
/// `accounts.user_created` event to the transactional outbox in ONE transaction
/// (its `DormUnitOfWork` opens its own session); a single relay pass then forwards
/// that event. The read-back is tenant-scoped (no `with_system_scope`), and a
/// second create under tenant "globex" with the SAME username proves the two
/// coexist, isolated. This exercises the whole module use case — not the
/// repository by hand — and only works now that the use case publishes a JSON
/// event payload (the DORM outbox publisher parses the bytes as JSON).
///
/// The topic is the use case's own fixed `accounts.user_created`, so the test
/// first clears that topic's outbox/cursor rows and uses a per-run-unique relay
/// consumer, making the "exactly one forwarded" assertion deterministic.
#[tokio::test]
async fn create_user_use_case_persists_and_outboxes_against_real_postgres() {
    let Some(dsn) = test_dsn() else {
        return;
    };

    let cfg = test_config(&dsn);
    let db = Arc::new(connect(&cfg).expect("the DORM handle builds from the test DSN"));
    let topic = "accounts.user_created";

    // 1. Create the tables the use case touches (users + the outbox set), then
    //    clear this fixed topic so the relay later forwards exactly this run's
    //    event regardless of leftovers from a previous run.
    with_session(db.clone(), async {
        ensure_ddl(&users_table_ddl()).await?;
        for ddl in dorm_outbox::migrations() {
            ensure_ddl(&ddl).await?;
        }
        db::run(
            &format!("DELETE FROM {} WHERE topic = $1", dorm_outbox::OUTBOX),
            &[Value::Text(topic.to_string())],
        )
        .await?;
        db::run(
            &format!("DELETE FROM {} WHERE topic = $1", dorm_outbox::CURSOR),
            &[Value::Text(topic.to_string())],
        )
        .await?;
        Ok::<(), dorm_core::Error>(())
    })
    .await
    .expect("the tables are created and the topic is cleared");

    let suffix = unique_suffix();
    let username = format!("uc-user-{suffix}");
    let password = "correct horse battery staple";

    // 2. Drive the REAL use case under a TENANT (SG1 P0-2c). The request context
    //    is a `Ctx` carrying a `Principal` in tenant "acme" — exactly what the HTTP
    //    transport injects; the tenant `Scope` is derived from it server-side (never
    //    from the body), precisely as the interface's `scope_of` does. The use case
    //    now takes that `Scope` and binds every statement to it, so its write lands
    //    under tenant "acme". Its `DormUnitOfWork` opens its own session and
    //    transaction, so this runs outside any session we hold.
    let acme_ctx = Ctx::new(Principal::in_tenant("clerk", "acme", ["accounts.create"]));
    let acme_scope = Scope::tenant(acme_ctx.tenant().expect("the ctx carries a tenant"))
        .expect("a non-empty tenant");
    let service = accounts_service(connect(&cfg).expect("the service handle builds"));
    let dto = service
        .create_user(
            acme_scope.clone(),
            CreateUser {
                username: username.clone(),
                password: password.to_string(),
            },
        )
        .await
        .expect("create_user succeeds end to end against live DORM");
    assert_eq!(dto.username, username);

    // 3. The user was persisted UNDER TENANT "acme" and its credential verifies.
    //    The read-back runs under the SAME tenant scope (no `with_system_scope`):
    //    because the write landed with tenant="acme" (not empty), a tenant-scoped
    //    read under "acme" resolves it — if the row had gone in unscoped/global it
    //    would NOT match the `tenant = 'acme'` predicate the scope injects. So this
    //    read succeeding is itself the proof the row's tenant is "acme".
    let found = scoped_session(acme_scope.clone(), db.clone(), async {
        DormCredentialRepository.find_by_username(&username).await
    })
    .await
    .expect("the read-back query runs")
    .expect("the use case persisted the user under tenant \"acme\"");
    assert!(
        verify_password(password, &found.password_hash).expect("the PHC string parses"),
        "the hash the use case stored verifies the password"
    );

    // 4. One relay pass forwards the event the use case wrote to the outbox.
    let publisher = Arc::new(LoggingPublisher::new());
    let settings = RelaySettings {
        consumer: format!("dorm-e2e-uc-{suffix}"),
        topic: topic.to_string(),
        interval: Duration::ZERO,
        drain_threshold: 0,
        ..RelaySettings::default()
    };
    let report = with_session(
        db.clone(),
        run_relay(settings, async {}, SharedPublisher(publisher.clone())),
    )
    .await;
    assert_eq!(report.errors, 0, "the live relay pass does not error");
    assert_eq!(
        report.processed, 1,
        "exactly this run's user_created event is forwarded"
    );
    let sent = publisher.sent();
    assert_eq!(sent.len(), 1, "the publisher recorded exactly one event");
    assert_eq!(sent[0].ty, topic);
    assert!(
        sent[0].to_json().to_string().contains(&username),
        "the forwarded event carries the created user's public identity"
    );

    // 4b. COEXISTENCE (SG1 P0-2c): the SAME use case, driven under a DIFFERENT
    //     tenant ("globex") with the SAME username, creates a SEPARATE row — it
    //     does not collide with acme's. Run AFTER the relay pass above so this
    //     second event does not perturb the "exactly one forwarded" assertion; its
    //     outbox row is removed by the topic-scoped cleanup below.
    let globex_ctx = Ctx::new(Principal::in_tenant("other", "globex", ["accounts.create"]));
    let globex_scope = Scope::tenant(globex_ctx.tenant().expect("the ctx carries a tenant"))
        .expect("a non-empty tenant");
    let globex_dto = service
        .create_user(
            globex_scope.clone(),
            CreateUser {
                username: username.clone(),
                password: password.to_string(),
            },
        )
        .await
        .expect("the same username creates cleanly under a second tenant");
    assert_eq!(globex_dto.username, username);

    // Each tenant's scoped read resolves to ITS OWN row: the same username is a
    // different account per tenant (unique on (tenant, username), never username
    // alone). Both reads are tenant-scoped — no `with_system_scope` anywhere.
    let from_acme = scoped_session(acme_scope.clone(), db.clone(), async {
        DormCredentialRepository.find_by_username(&username).await
    })
    .await
    .expect("the acme read runs")
    .expect("acme still has its user");
    let from_globex = scoped_session(globex_scope.clone(), db.clone(), async {
        DormCredentialRepository.find_by_username(&username).await
    })
    .await
    .expect("the globex read runs")
    .expect("globex has its own user");
    assert_ne!(
        from_acme.id, from_globex.id,
        "the same username is a DIFFERENT row per tenant — the two coexist, isolated"
    );
    assert_eq!(from_acme.id, dto.id, "acme's scoped read sees acme's user");
    assert_eq!(
        from_globex.id, globex_dto.id,
        "globex's scoped read sees globex's user"
    );

    // 5. Clean up: the user row and the outbox/cursor rows for the fixed topic.
    let _ = with_session(db.clone(), async {
        db::run(
            &format!("DELETE FROM {USERS_TABLE} WHERE username = $1"),
            &[Value::Text(username.clone())],
        )
        .await?;
        db::run(
            &format!("DELETE FROM {} WHERE topic = $1", dorm_outbox::OUTBOX),
            &[Value::Text(topic.to_string())],
        )
        .await?;
        db::run(
            &format!("DELETE FROM {} WHERE topic = $1", dorm_outbox::CURSOR),
            &[Value::Text(topic.to_string())],
        )
        .await?;
        Ok::<(), dorm_core::Error>(())
    })
    .await;
}

/// ADR 0029 (BOLA) — the live counterpart of the `scope-policy` lint, on a
/// **notes-type module**: two tenants holding the **same note title** are isolated
/// **by construction**, so tenant A never reads tenant B's row. This is what the
/// migration of `examples/notes` off a fixed `Scope::Global` buys at run time — the
/// use case now runs under the caller's tenant `Scope`, and `dorm_core::scope`
/// injects the `tenant = <current>` predicate from the ambient `with_tenant` scope
/// (reads) / forces the column (inserts). The `NoteRow` model is `tenant_scoped`
/// and `unique_together(tenant, title)`, so the same title coexists under both
/// tenants (a global-unique title would reject the second save) and each tenant's
/// scoped read resolves to its own row. Skips cleanly when `DORM_TEST_DSN` is unset.
#[tokio::test]
async fn notes_two_tenants_with_the_same_title_are_isolated_against_real_postgres() {
    let Some(dsn) = test_dsn() else {
        return;
    };
    let cfg = test_config(&dsn);
    let db = Arc::new(connect(&cfg).expect("the DORM handle builds from the test DSN"));

    with_session(db.clone(), async { ensure_ddl(&notes_table_ddl()).await })
        .await
        .expect("the notes table is created");

    let repo = DormNoteRepository;
    // Per-run-unique tenants + one shared title, so concurrent runs never collide
    // and the SAME title lands under two different tenants.
    let suffix = unique_suffix();
    let acme = format!("acme-{suffix}");
    let globex = format!("globex-{suffix}");
    let title = format!("shared-note-{suffix}");

    // Save the same title under two tenants — both succeed only because the table is
    // unique on (tenant, title), not on title alone. The repository never names the
    // tenant; the ambient `with_tenant` scope forces the column.
    for (tenant, id) in [(&acme, 1u128), (&globex, 2u128)] {
        with_session(
            db.clone(),
            db::with_tenant(tenant.clone(), async {
                db::atomic(|_tx| async {
                    repo.save(id, &title)
                        .await
                        .map_err(dorm_core::Error::Config)
                })
                .await
            }),
        )
        .await
        .expect("the save under the tenant commits");
    }

    // Read the title under acme: must resolve to acme's row (id 1), never globex's.
    let from_acme = with_session(
        db.clone(),
        db::with_tenant(acme.clone(), async { repo.find_id_by_title(&title).await }),
    )
    .await
    .expect("the acme read runs")
    .expect("acme has its note");
    assert_eq!(from_acme, 1, "acme must see ITS note, not globex's");

    // Read the title under globex: must resolve to globex's row (id 2).
    let from_globex = with_session(
        db.clone(),
        db::with_tenant(globex.clone(), async {
            repo.find_id_by_title(&title).await
        }),
    )
    .await
    .expect("the globex read runs")
    .expect("globex has its note");
    assert_eq!(from_globex, 2, "globex must see ITS note, not acme's");

    // The decisive cross-tenant assertion: the SAME title resolved to DIFFERENT rows
    // per tenant — tenant A does not read tenant B's row. Isolation is injected by
    // `scope.rs`, not by the repository (which filtered only by title).
    assert_ne!(
        from_acme, from_globex,
        "the same title is a different row per tenant — tenant A never reads tenant B's note"
    );

    // Best-effort cleanup: both rows share the title.
    let _ = with_session(db.clone(), async {
        db::run(
            &format!("DELETE FROM {NOTES_TABLE} WHERE title = $1"),
            &[Value::Text(title.clone())],
        )
        .await
    })
    .await;
}

/// SG1 P0-2b — the headline proof: two tenants holding the **same username** are
/// isolated **by construction**. The repository never names the tenant;
/// `dorm_core::scope` injects the `tenant = <current>` predicate from the ambient
/// `with_tenant` scope on reads and forces the column on inserts. So a read under
/// tenant A can never return tenant B's row, and `unique_together(tenant,
/// username)` lets the same username exist under both tenants — a global-unique
/// username would reject the second save.
#[tokio::test]
async fn two_tenants_with_the_same_username_are_isolated_against_real_postgres() {
    let Some(dsn) = test_dsn() else {
        return;
    };
    let cfg = test_config(&dsn);
    let db = Arc::new(connect(&cfg).expect("the DORM handle builds from the test DSN"));

    with_session(db.clone(), async { ensure_ddl(&users_table_ddl()).await })
        .await
        .expect("the accounts_users table is created");

    let repo = DormCredentialRepository;
    let hash = hash_password("correct horse battery staple").expect("argon2id hashing succeeds");
    // Per-run-unique tenants + one shared username, so concurrent runs never
    // collide and the SAME username lands under two different tenants.
    let suffix = unique_suffix();
    let acme = format!("acme-{suffix}");
    let globex = format!("globex-{suffix}");
    let username = format!("alice-{suffix}");
    let acme_user = User::new(1, username.clone(), hash.clone()).expect("valid user");
    let globex_user = User::new(2, username.clone(), hash.clone()).expect("valid user");

    // Save the same username under two tenants — both succeed only because the
    // table is unique on (tenant, username), not on username alone.
    for (tenant, user) in [(&acme, &acme_user), (&globex, &globex_user)] {
        with_session(
            db.clone(),
            db::with_tenant(tenant.clone(), async {
                db::atomic(|_tx| async {
                    repo.save(user)
                        .await
                        .map_err(|e| dorm_core::Error::Config(e.to_string()))
                })
                .await
            }),
        )
        .await
        .expect("the save under the tenant commits");
    }

    // Read "alice" under acme: must resolve to acme's row (id 1), never globex's.
    let from_acme = with_session(
        db.clone(),
        db::with_tenant(acme.clone(), async {
            repo.find_by_username(&username).await
        }),
    )
    .await
    .expect("the acme read runs")
    .expect("acme has an alice");
    assert_eq!(from_acme.id, 1, "acme must see ITS alice, not globex's");

    // Read "alice" under globex: must resolve to globex's row (id 2).
    let from_globex = with_session(
        db.clone(),
        db::with_tenant(globex.clone(), async {
            repo.find_by_username(&username).await
        }),
    )
    .await
    .expect("the globex read runs")
    .expect("globex has an alice");
    assert_eq!(from_globex.id, 2, "globex must see ITS alice, not acme's");

    // The decisive cross-tenant assertion: the SAME username resolved to DIFFERENT
    // rows per tenant — no leakage, isolation injected by `scope.rs`, not by the
    // repository (which filtered only by username).
    assert_ne!(
        from_acme.id, from_globex.id,
        "the same username is a different row per tenant — auto-scoped isolation"
    );

    // Best-effort cleanup: both rows share the username.
    let _ = with_session(db.clone(), async {
        db::run(
            &format!("DELETE FROM {USERS_TABLE} WHERE username = $1"),
            &[Value::Text(username.clone())],
        )
        .await
    })
    .await;
}
