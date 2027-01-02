//! `seiva::orm` against a real PostgreSQL: what it stores, and what concurrent callers can
//! rely on. Gated on `SEIVA_SQLX_TEST_DSN`.
//!
//! Each test has a schema of its own, so they run at the same time.

#![cfg(feature = "orm")]

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use seiva::orm::db;
use seiva::orm::prelude::*;
use seiva::orm::types::{DateTime, Decimal, IpNet, MacAddress, Utc, Uuid};
use seiva::persistence::sqlx::{
    outbox_migrations, with_current_tx, SqlxOutboxPublisher, SqlxUnitOfWork,
};
use seiva_core::ports::{BoxError, EventPublisher, Scope, UnitOfWork};
use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::AssertSqlSafe;
use tokio::sync::Barrier;

#[derive(Model, Debug, Clone)]
#[model(table = "account", tenant_scoped)]
pub struct Account {
    #[field(primary_key)]
    pub id: i64,
    pub tenant: String,
    #[field(unique)]
    pub email: String,
    pub balance: i64,
    #[field(version)]
    pub version: i64,
}

#[derive(Model, Debug, Clone)]
#[model(table = "task", ordering = "id")]
pub struct Task {
    #[field(primary_key)]
    pub id: i64,
    pub state: String,
}

#[derive(Model, Debug, Clone)]
#[model(table = "label")]
pub struct Label {
    #[field(primary_key)]
    pub code: String,
}

/// A junction keyed by the pair it joins, one of them a text.
#[derive(Model, Debug, Clone)]
#[model(table = "task_label")]
pub struct TaskLabel {
    #[field(primary_key, foreign_key = "Task")]
    pub task: ForeignKey<Task>,
    #[field(primary_key, foreign_key = "Label")]
    pub label: ForeignKey<Label>,
}

/// Columns the database can fill in, and that a caller can change all the same.
#[derive(Model, Debug, Clone)]
#[model(table = "setting")]
pub struct Setting {
    #[field(primary_key)]
    pub id: i64,
    #[field(default = "0")]
    pub level: i64,
    #[field(default = "'none'")]
    pub note: Option<String>,
}

#[derive(Model, Debug, Clone)]
#[model(table = "every_type")]
pub struct EveryType {
    #[field(primary_key)]
    pub id: Uuid,
    pub small: i32,
    pub ratio: f64,
    pub flag: bool,
    pub price: Decimal,
    pub at: DateTime<Utc>,
    pub doc: serde_json::Value,
    pub raw: Vec<u8>,
    pub host: std::net::IpAddr,
    pub net: IpNet,
    pub mac: MacAddress,
    pub tags: Vec<String>,
    pub ids: Vec<i64>,
    #[field(enum_type = "mood", enum_variants = "calm, happy")]
    pub mood: String,
    pub note: Option<String>,
    pub maybe: Option<i64>,
}

const TABLES: &[&str] = &[
    "CREATE TABLE account (id BIGSERIAL PRIMARY KEY, tenant TEXT NOT NULL, \
     email TEXT NOT NULL UNIQUE, balance BIGINT NOT NULL, version BIGINT NOT NULL DEFAULT 1)",
    "CREATE TABLE task (id BIGSERIAL PRIMARY KEY, state TEXT NOT NULL)",
    "CREATE TABLE setting (id BIGSERIAL PRIMARY KEY, level BIGINT NOT NULL DEFAULT 0, \
     note TEXT DEFAULT 'none')",
    "CREATE TABLE label (code TEXT PRIMARY KEY)",
    "CREATE TABLE task_label (task BIGINT NOT NULL REFERENCES task, \
     label TEXT NOT NULL REFERENCES label, PRIMARY KEY (task, label))",
    "CREATE TYPE mood AS ENUM ('calm', 'happy')",
    "CREATE TABLE every_type (id UUID PRIMARY KEY, small INT NOT NULL, \
     ratio DOUBLE PRECISION NOT NULL, flag BOOLEAN NOT NULL, price NUMERIC NOT NULL, \
     at TIMESTAMPTZ NOT NULL, doc JSONB NOT NULL, raw BYTEA NOT NULL, host INET NOT NULL, \
     net CIDR NOT NULL, mac MACADDR NOT NULL, tags TEXT[] NOT NULL, ids BIGINT[] NOT NULL, \
     mood mood NOT NULL, note TEXT, maybe BIGINT)",
];

async fn pool(schema: &str, size: u32) -> Option<PgPool> {
    let Ok(dsn) = std::env::var("SEIVA_SQLX_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the ORM against PostgreSQL");
        return None;
    };
    let path = format!("SET search_path TO orm_live_{schema}");
    let pool = PgPoolOptions::new()
        .max_connections(size)
        .after_connect(move |connection, _| {
            let path = path.clone();
            Box::pin(async move {
                sqlx::query(AssertSqlSafe(path)).execute(connection).await?;
                Ok(())
            })
        })
        .connect(&dsn)
        .await
        .expect("connect to the ORM test database");
    Some(pool)
}

/// A database with the tables of this file, in a new schema named after the test.
async fn database(schema: &str) -> Option<Database> {
    let pool = pool(schema, 12).await?;
    let reset = [
        format!("DROP SCHEMA IF EXISTS orm_live_{schema} CASCADE"),
        format!("CREATE SCHEMA orm_live_{schema}"),
    ];
    let ddl = TABLES.iter().map(|t| (*t).to_owned());
    for sql in reset.into_iter().chain(ddl).chain(outbox_migrations()) {
        sqlx::query(AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .expect("DDL applies");
    }
    Some(Database::new(pool))
}

fn acme() -> Scope {
    Scope::tenant("acme").expect("a tenant")
}

fn new_account(email: &str, balance: i64) -> NewAccount {
    NewAccount {
        tenant: "acme".into(),
        email: email.into(),
        balance,
        version: 1,
    }
}

async fn tasks(n: usize) -> Vec<Task> {
    let rows = (0..n)
        .map(|_| NewTask {
            state: "todo".into(),
        })
        .collect();
    Task::objects().bulk_create(rows).await.expect("the tasks")
}

/// Run `body` in `n` tasks that start together, each on its own connection.
async fn race<T, Fut>(n: usize, db: &Database, body: impl Fn(usize) -> Fut) -> Vec<T>
where
    T: Send + 'static,
    Fut: std::future::Future<Output = T> + Send + 'static,
{
    let start = Arc::new(Barrier::new(n));
    let running: Vec<_> = (0..n)
        .map(|i| {
            let (db, start, work) = (db.clone(), Arc::clone(&start), body(i));
            tokio::spawn(async move {
                start.wait().await;
                db.scope(with_scope(acme(), work)).await
            })
        })
        .collect();
    let mut out = Vec::new();
    for task in running {
        out.push(task.await.expect("no task panics"));
    }
    out
}

// ---------------------------------------------------------------- what it stores

#[tokio::test]
async fn every_column_type_survives_a_round_trip() {
    let Some(db) = database("types").await else {
        return;
    };
    db.scope(async {
        let id = Uuid::from_u128(7);
        let sent = NewEveryType {
            id,
            small: -3,
            ratio: 0.5,
            flag: true,
            price: "19.990".parse().unwrap(),
            at: "2026-12-26T10:00:00Z".parse().unwrap(),
            doc: serde_json::json!({"a": [1, null]}),
            raw: vec![0, 255],
            host: "10.0.0.7".parse().unwrap(),
            net: "10.0.0.0/24".parse().unwrap(),
            mac: "02:00:00:00:00:01".parse().unwrap(),
            tags: vec!["x".into(), String::new()],
            ids: vec![1, -1],
            mood: "calm".into(),
            note: None,
            maybe: None,
        };
        let mut row = EveryType::objects().create(sent).await.expect("the insert");
        assert_eq!(
            (row.id, row.small, row.ratio, row.flag),
            (id, -3, 0.5, true)
        );
        assert_eq!(row.price.to_string(), "19.990");
        assert_eq!(row.at.to_rfc3339(), "2026-12-26T10:00:00+00:00");
        assert_eq!(row.doc, serde_json::json!({"a": [1, null]}));
        assert_eq!(row.raw, [0, 255]);
        assert_eq!(row.host.to_string(), "10.0.0.7");
        assert_eq!(row.net.to_string(), "10.0.0.0/24");
        assert_eq!(row.mac.to_string().to_lowercase(), "02:00:00:00:00:01");
        assert_eq!((row.tags.len(), &row.ids[..]), (2, &[1, -1][..]));
        assert_eq!(
            (row.mood.as_str(), &row.note, row.maybe),
            ("calm", &None, None)
        );

        // An enum is compared as an enum, and a `NULL` is written into any type.
        row.mood = "happy".into();
        row.maybe = Some(4);
        row.save().await.expect("the update");
        let happy = EveryType::objects().filter(every_type::mood.eq("happy"));
        assert_eq!(happy.get().await.expect("found by enum").maybe, Some(4));
        // The same through the fields, from the types a struct holds.
        let this = EveryType::objects().filter(every_type::id.eq(id));
        this.clone()
            .update(vec![
                every_type::maybe.set(Some(5_i64)),
                every_type::note.set(Some("x".to_owned())),
                every_type::ratio.set(0.25),
                every_type::at.set(row.at + std::time::Duration::from_secs(1)),
                every_type::doc.set(serde_json::json!([])),
                every_type::raw.set(vec![7_u8]),
            ])
            .await
            .expect("typed values");
        let changed = this.clone().get().await.expect("the row");
        assert_eq!(
            (changed.maybe, changed.note.as_deref()),
            (Some(5), Some("x"))
        );
        assert_eq!((changed.ratio, &changed.raw[..]), (0.25, &[7][..]));
        assert_eq!(changed.doc, serde_json::json!([]));
        assert!(changed.at > row.at);
        this.clone()
            .update(vec![every_type::note.set(None::<String>)])
            .await
            .expect("a null");
        assert_eq!(this.get().await.expect("the row").note, None);

        row.maybe = None;
        row.save().await.expect("a null into a BIGINT");
        assert_eq!(
            EveryType::objects()
                .get(every_type::id.eq(id))
                .await
                .unwrap()
                .maybe,
            None
        );
    })
    .await;
}

#[tokio::test]
async fn a_broken_rule_has_an_error_the_caller_can_match() {
    let Some(db) = database("errors").await else {
        return;
    };
    db.scope(with_scope(acme(), async {
        let objects = Account::objects();
        objects
            .create(new_account("a@x", 1))
            .await
            .expect("the first");
        match objects.create(new_account("a@x", 1)).await {
            Err(Error::Unique { constraint, .. }) => {
                assert_eq!(constraint.as_deref(), Some("account_email_key"));
            }
            other => panic!("expected Unique, got {other:?}"),
        }
        let mut gone = objects.get(account::email.eq("a@x")).await.unwrap();
        gone.delete().await.expect("the delete");
        gone.balance = 5;
        let saved = gone.save().await;
        assert!(
            saved.is_err(),
            "saving a deleted row said it worked: {saved:?}"
        );
    }))
    .await;
    assert!(matches!(
        Task::objects().all().all().await,
        Err(Error::NoDatabase)
    ));
}

// ------------------------------------------------------------ concurrent writers

#[tokio::test]
async fn a_save_writes_the_columns_that_have_a_default() {
    let Some(db) = database("defaults").await else {
        return;
    };
    db.scope(async {
        let new = NewSetting {
            level: None,
            note: None,
        };
        let mut row = Setting::objects().create(new).await.expect("created");
        assert_eq!((row.level, row.note.as_deref()), (0, Some("none")));

        row.level = 7;
        row.note = None;
        row.save().await.expect("saved");
        let kept = Setting::objects().get(setting::id.eq(row.id)).await;
        let kept = kept.expect("the row");
        assert_eq!((kept.level, kept.note), (7, None));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_saves_of_one_version_exactly_one_wins() {
    let Some(db) = database("version").await else {
        return;
    };
    let open = db.scope(with_scope(
        acme(),
        Account::objects().create(new_account("v@x", 0)),
    ));
    let row = open.await.expect("the row");
    for round in 1..=20 {
        let outcomes = race(4, &db, |_| {
            let mut mine = row.clone();
            async move {
                mine.refresh().await?;
                tokio::time::sleep(Duration::from_millis(2)).await;
                mine.balance += 1;
                mine.save().await
            }
        })
        .await;
        let won = outcomes.iter().filter(|o| o.is_ok()).count() as i64;
        assert!(won >= 1, "round {round}: nobody won: {outcomes:?}");
        for lost in outcomes.iter().filter_map(|o| o.as_ref().err()) {
            assert!(
                matches!(lost, Error::Conflict { .. }),
                "round {round}: {lost}"
            );
        }
        // Every save that said it worked is in the balance.
        let expected = race(1, &db, |_| Account::objects().get(account::email.eq("v@x")))
            .await
            .remove(0)
            .unwrap();
        assert_eq!(expected.balance, expected.version - 1, "a write was lost");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn updates_with_f_add_up_and_a_balance_never_goes_below_its_rule() {
    let Some(db) = database("f_expr").await else {
        return;
    };
    let open = db.scope(with_scope(
        acme(),
        Account::objects().create(new_account("f@x", 70)),
    ));
    open.await.expect("the row");
    let taken = race(10, &db, |_| async {
        Account::objects()
            .filter(account::email.eq("f@x") & account::balance.gte(10))
            .update(vec![account::balance.set(F::col("balance") - 10)])
            .await
            .expect("the update")
    })
    .await;
    assert_eq!(
        taken.iter().sum::<u64>(),
        7,
        "70 pays for exactly seven tens"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_or_create_and_add_leave_one_row_whoever_races() {
    let Some(db) = database("get_or_create").await else {
        return;
    };
    let made = race(10, &db, |_| async {
        let new = new_account("one@x", 0);
        Account::objects()
            .get_or_create(account::email.eq("one@x"), new)
            .await
    })
    .await;
    let made: Vec<_> = made
        .into_iter()
        .map(|r| r.expect("no caller fails"))
        .collect();
    assert_eq!(made.iter().filter(|(_, created)| *created).count(), 1);
    assert!(made.iter().all(|(a, _)| a.id == made[0].0.id));

    let task = db.scope(async {
        Label::objects()
            .create(NewLabel { code: "hot".into() })
            .await
            .unwrap();
        tasks(1).await.remove(0)
    });
    let id = task.await.id;
    let labels = move || {
        ManyToMany::on::<TaskLabel>("task", "label")
            .unwrap()
            .bind(Value::I64(id))
    };
    let added = race(10, &db, |_| async move {
        // In a transaction, which losing the race must not abort.
        atomic(|| async {
            labels().add(Value::Text("hot".into())).await?;
            labels().count().await
        })
        .await
    })
    .await;
    assert!(added.iter().all(|n| matches!(n, Ok(1))), "{added:?}");
    let keys = db
        .scope(async { labels().keys::<String>().await.unwrap() })
        .await;
    assert_eq!(keys, ["hot"]);
    let link = db
        .scope(TaskLabel::objects().all().get())
        .await
        .expect("a text foreign key");
    assert_eq!(link.label.id(), &Value::Text("hot".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn workers_that_skip_locked_rows_never_take_the_same_one() {
    let Some(db) = database("skip_locked").await else {
        return;
    };
    db.scope(tasks(40)).await;
    let taken = race(8, &db, |_| async {
        let mut mine = Vec::new();
        loop {
            let next = atomic(|| async {
                let next = Task::objects()
                    .filter(task::state.eq("todo"))
                    .limit(1)
                    .select_for_update()
                    .skip_locked()
                    .all()
                    .await?;
                let Some(mut next) = next.into_iter().next() else {
                    return Ok(None);
                };
                tokio::time::sleep(Duration::from_millis(1)).await;
                next.state = "done".into();
                next.save().await?;
                Ok(Some(next.id))
            });
            match next.await.expect("the worker") {
                Some(id) => mine.push(id),
                None => return mine,
            }
        }
    })
    .await;
    let mut all: Vec<i64> = taken.concat();
    all.sort_unstable();
    all.dedup();
    assert_eq!((all.len(), taken.concat().len()), (40, 40));
}

#[tokio::test]
async fn a_lock_is_real_and_needs_a_transaction() {
    let Some(db) = database("nowait").await else {
        return;
    };
    db.scope(async {
        tasks(1).await;
        let outside = Task::objects().select_for_update().all().await;
        assert!(matches!(outside, Err(Error::Config(_))), "{outside:?}");
        atomic(|| async {
            Task::objects().select_for_update().all().await?;
            let other = db.clone();
            let refused = tokio::spawn(async move {
                other
                    .scope(atomic(|| {
                        Task::objects().select_for_update().nowait().all()
                    }))
                    .await
            });
            let refused = refused.await.unwrap();
            assert!(
                matches!(refused, Err(Error::LockNotAvailable(_))),
                "{refused:?}"
            );
            Ok(())
        })
        .await
        .unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn serializable_keeps_a_rule_over_several_rows() {
    let Some(db) = database("serializable").await else {
        return;
    };
    for round in 0..10 {
        db.scope(async {
            Task::objects().all().delete().await.unwrap();
            for _ in 0..2 {
                Task::objects()
                    .create(NewTask {
                        state: "on call".into(),
                    })
                    .await
                    .unwrap();
            }
        })
        .await;
        // Two leave at once; each may only if somebody else stays.
        let left = race(2, &db, |i| async move {
            serializable(10, || async {
                let mut on = Task::objects()
                    .filter(task::state.eq("on call"))
                    .all()
                    .await?;
                tokio::time::sleep(Duration::from_millis(5)).await;
                if on.len() < 2 {
                    return Ok(false);
                }
                on[i].state = "off".into();
                on[i].save().await?;
                Ok(true)
            })
            .await
            .expect("a retry settles it")
        })
        .await;
        assert_eq!(
            left.iter().filter(|l| **l).count(),
            1,
            "round {round}: {left:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_outside_a_transaction_run_at_the_same_time() {
    let Some(db) = database("parallel").await else {
        return;
    };
    db.scope(async {
        let nap = || db::sql("SELECT pg_sleep(0.3)", &[]);
        // Opened first, so that connecting is not measured.
        let _ = tokio::join!(nap(), nap(), nap(), nap());
        let began = std::time::Instant::now();
        let _ = tokio::join!(nap(), nap(), nap(), nap());
        assert!(
            began.elapsed() < Duration::from_millis(900),
            "{:?}",
            began.elapsed()
        );
    })
    .await;
}

// ----------------------------------------------------------------- transactions

#[tokio::test]
async fn a_nested_failure_undoes_only_its_own_work() {
    let Some(db) = database("nested").await else {
        return;
    };
    db.scope(async {
        atomic(|| async {
            tasks(1).await;
            // A sibling writes while the nested one is open. It must not be undone with it.
            let (failed, sibling) = tokio::join!(
                atomic(|| async {
                    tasks(5).await;
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    Err::<(), _>(Error::Config("no".into()))
                }),
                async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    tasks(1).await
                },
            );
            assert!(matches!(failed, Err(Error::Config(_))));
            assert_eq!(sibling.len(), 1);
            Ok(())
        })
        .await
        .expect("the outer one commits");
        assert_eq!(Task::objects().all().count().await.unwrap(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_nested_transaction_dropped_halfway_never_commits_by_halves() {
    let Some(db) = database("cancelled").await else {
        return;
    };
    db.scope(async {
        let outcome = atomic(|| async {
            tasks(1).await;
            let slow = atomic(|| async {
                tasks(1).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok(())
            });
            let _ = tokio::time::timeout(Duration::from_millis(50), slow).await;
            Ok(())
        })
        .await;
        assert!(
            matches!(outcome, Err(Error::TransactionLost)),
            "{outcome:?}"
        );
        assert_eq!(Task::objects().all().count().await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn an_ignored_failure_is_not_reported_as_a_commit() {
    let Some(db) = database("ignored").await else {
        return;
    };
    db.scope(async {
        let outcome = atomic(|| async {
            tasks(1).await;
            let _ = db::execute("SELECT 1 / 0", &[]).await;
            Ok(())
        })
        .await;
        assert!(
            matches!(outcome, Err(Error::TransactionAborted)),
            "{outcome:?}"
        );
        assert_eq!(Task::objects().all().count().await.unwrap(), 0);
        // In a nested one the failure is contained, and the rest commits.
        atomic(|| async {
            tasks(1).await;
            let inner = atomic(|| db::execute("SELECT 1 / 0", &[])).await;
            assert!(inner.is_err());
            Ok(())
        })
        .await
        .expect("the outer one commits");
        assert_eq!(Task::objects().all().count().await.unwrap(), 1);
    })
    .await;
}

#[tokio::test]
async fn it_shares_the_transaction_of_the_unit_of_work_with_the_outbox_and_raw_sql() {
    let Some(db) = database("uow").await else {
        return;
    };
    let uow = SqlxUnitOfWork::new(db.writer().clone());
    let write = |email: &'static str, fail: bool| {
        uow.transaction(acme(), move || async move {
            // No `with_scope` and no `Database`: both come from the unit of work.
            Account::objects().create(new_account(email, 1)).await?;
            with_current_tx(|tx| {
                Box::pin(async move {
                    sqlx::query("UPDATE account SET balance = balance + 1")
                        .execute(&mut **tx)
                        .await
                        .map(|_| ())
                        .map_err(|e| Box::new(e) as BoxError)
                })
            })
            .await?;
            SqlxOutboxPublisher.publish("account.opened", b"{}").await?;
            if fail {
                return Err("the use case refused".into());
            }
            Ok::<(), BoxError>(())
        })
    };
    write("kept@x", false).await.expect("commits");
    write("lost@x", true).await.expect_err("rolls back");
    let (rows, events): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM account WHERE balance = 2), \
         (SELECT count(*) FROM seiva_outbox)",
    )
    .fetch_one(db.writer())
    .await
    .unwrap();
    assert_eq!((rows, events), (1, 1));
}

/// `with_current_tx` lends the one connection to its closure. A call that needs it again from
/// in there used to wait for itself, for ever.
#[tokio::test]
async fn a_call_inside_with_current_tx_is_refused_and_does_not_hang() {
    let Some(db) = database("lent").await else {
        return;
    };
    let uow = SqlxUnitOfWork::new(db.writer().clone());
    let work = uow.transaction(acme(), || async {
        with_current_tx(|_tx| {
            Box::pin(async {
                let query = Task::objects().all().count().await;
                assert!(matches!(query, Err(Error::Config(_))), "{query:?}");
                let nested = atomic(|| async { Ok(()) }).await;
                assert!(matches!(nested, Err(Error::Config(_))), "{nested:?}");
                let raw = with_current_tx(|_tx| Box::pin(async { Ok(()) })).await;
                let refused = raw.expect_err("the connection is lent").to_string();
                assert!(refused.contains("with_current_tx"), "{refused}");
                Ok(())
            })
        })
        .await?;
        // Nothing reached the server, so the transaction goes on. A sibling is not inside the
        // closure: it waits for its turn, as before.
        let (lent, sibling) = tokio::join!(
            with_current_tx(|_tx| {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    Ok(())
                })
            }),
            tasks(1),
        );
        lent?;
        assert_eq!(sibling.len(), 1);
        Ok::<(), BoxError>(())
    });
    tokio::time::timeout(Duration::from_secs(5), work)
        .await
        .expect("it must not wait for itself")
        .expect("commits");
    let kept = db.scope(Task::objects().all().count()).await.unwrap();
    assert_eq!(kept, 1);
}

// ------------------------------------------------------------- where a query goes

#[tokio::test]
async fn a_tenant_sees_and_changes_only_its_own_rows() {
    let Some(db) = database("tenant").await else {
        return;
    };
    let globex = || Scope::tenant("globex").expect("a tenant");
    db.scope(async {
        let mine = with_scope(acme(), Account::objects().create(new_account("t@x", 1)))
            .await
            .expect("the row");
        let none = Account::objects().all().count().await;
        assert!(
            matches!(none, Err(Error::TenantScopeMissing(_))),
            "{none:?}"
        );
        let inside = atomic(|| Account::objects().all().count()).await;
        assert!(
            matches!(inside, Err(Error::TenantScopeMissing(_))),
            "{inside:?}"
        );
        with_scope(globex(), async {
            assert_eq!(Account::objects().all().count().await.unwrap(), 0);
            assert_eq!(Account::objects().all().delete().await.unwrap(), 0);
            let mut stolen = mine.clone();
            stolen.balance = 1_000;
            stolen.save().await.expect_err("another tenant's row");
            // A row says whose it is by the scope, not by what the caller wrote in it.
            let forged = Account::objects().create(new_account("forged@x", 1)).await;
            assert!(
                !matches!(&forged, Ok(a) if a.tenant == "acme"),
                "{forged:?}"
            );
        })
        .await;
        let kept = with_scope(
            Scope::Global,
            Account::objects().get(account::id.eq(mine.id)),
        );
        assert_eq!(kept.await.unwrap().balance, 1);
    })
    .await;
}

#[tokio::test]
async fn reads_go_to_the_readers_and_what_must_be_fresh_does_not() {
    let Some(db) = database("writer").await else {
        return;
    };
    // The "replica" is another schema, so which one answered can be seen.
    let Some(replica) = database("reader").await else {
        return;
    };
    replica.scope(tasks(3)).await;
    let db = db.with_readers([replica.writer().clone()]);
    db.scope(async {
        tasks(1).await;
        assert_eq!(Task::objects().all().count().await.unwrap(), 3);
        assert_eq!(Task::objects().all().on_writer().count().await.unwrap(), 1);
        assert_eq!(atomic(|| Task::objects().all().count()).await.unwrap(), 1);
        let crossed = atomic(|| async { replica.scope(tasks_count()).await }).await;
        assert!(
            matches!(crossed, Err(Error::AnotherDatabase)),
            "{crossed:?}"
        );
        let same = atomic(|| async { db.scope(tasks_count()).await }).await;
        assert_eq!(same.unwrap(), 1);
    })
    .await;
}

async fn tasks_count() -> Result<i64> {
    Task::objects().all().count().await
}

#[tokio::test]
async fn a_stream_reads_everything_and_gives_its_connection_back() {
    let Some(db) = database("stream").await else {
        return;
    };
    db.scope(tasks(500)).await;
    let one = Database::new(pool("stream", 1).await.expect("the same database"));
    one.scope(async {
        let all: Vec<_> = Task::objects().all().stream().unwrap().collect().await;
        assert_eq!(all.iter().filter(|r| r.is_ok()).count(), 500);
        // Left halfway, on a pool of one connection: the next query needs it back.
        let mut halfway = Task::objects().all().stream().unwrap();
        halfway.next().await.expect("a row").expect("it decodes");
        drop(halfway);
        let next = tokio::time::timeout(Duration::from_secs(5), tasks_count()).await;
        assert_eq!(next.expect("the connection came back").unwrap(), 500);
        let inside = atomic(|| async { Task::objects().all().stream().map(|_| ()) }).await;
        assert!(matches!(inside, Err(Error::Config(_))), "{inside:?}");
    })
    .await;
}
