//! Live proof that the `Catalog` module's five CRUD operations work end to end
//! over a real PostgreSQL through `seiva::orm`, **tenant-scoped** and with a
//! **masked field** (ADR 0006/0009). Gated on `SEIVA_SQLX_TEST_DSN`; skips when
//! unset. It drives the `CatalogController` operations directly (the same ones the
//! console calls over HTTP), passing a `&Ctx` built from a `Principal` — exactly
//! what the generated controller injects from the request.

use std::sync::Arc;

use admin_data_e2e::{
    create_tables, Catalog, CatalogController, CreateItem, DeleteItem, ListQuery, UpdateItem,
};
use seiva::http::{Ctx, IdempotencyKey, Principal};
use seiva::persistence::sqlx::{SqlxIdempotencyStore, SqlxUnitOfWork};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// The controller over a new schema of the calling test alone, or `None` with no database.
async fn catalog(schema: &'static str) -> Option<CatalogController> {
    let Ok(dsn) = std::env::var("SEIVA_SQLX_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the live catalog proofs");
        return None;
    };
    let options: PgConnectOptions = dsn.parse().expect("SEIVA_SQLX_TEST_DSN is a URL");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options.options([("search_path", schema)]))
        .await
        .expect("connect to the test database");
    for sql in [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .expect("a new schema");
    }
    create_tables(&pool).await.expect("table setup");
    Some(CatalogController::new(
        Arc::new(SqlxUnitOfWork::new(pool.clone())),
        Arc::new(SqlxIdempotencyStore::new(pool)),
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_catalog_crud_tenant_scoped_and_masked() {
    let Some(catalog) = catalog("catalog_crud").await else {
        return;
    };

    // Two tenants; acme's principal also holds the cost-view permission.
    let acme = Ctx::new(Principal::in_tenant(
        "clerk",
        "acme",
        [
            "catalog.read",
            "catalog.create",
            "catalog.change",
            "catalog.delete",
            "catalog.cost.view",
        ],
    ));
    let acme_no_cost = Ctx::new(Principal::in_tenant("clerk2", "acme", ["catalog.read"]));
    let globex = Ctx::new(Principal::in_tenant(
        "other",
        "globex",
        ["catalog.read", "catalog.create"],
    ));

    // CREATE in acme, with a cost.
    let created = catalog
        .create(
            &acme,
            CreateItem {
                name: "widget".into(),
                price: 100,
                cost: Some(60),
            },
        )
        .await
        .expect("create");
    let id = created.id;
    assert_eq!(
        created.cost,
        Some(60),
        "the creator (cost.view) sees the cost"
    );

    // MASKING: acme_no_cost reads the same row but the cost is masked away.
    let masked = catalog.get(&acme_no_cost, id).await.expect("get masked");
    assert_eq!(masked.name, "widget");
    assert_eq!(
        masked.cost, None,
        "a caller without cost.view must not receive the cost"
    );

    // TENANT ISOLATION: globex cannot see or touch acme's row.
    assert!(
        catalog.get(&globex, id).await.is_err(),
        "another tenant cannot read the row"
    );
    assert!(
        catalog
            .list(&globex, ListQuery::default())
            .await
            .expect("globex list")
            .is_empty(),
        "globex sees no acme rows"
    );
    // globex has its own, separate row.
    catalog
        .create(
            &globex,
            CreateItem {
                name: "gx".into(),
                price: 5,
                cost: None,
            },
        )
        .await
        .expect("globex create");
    assert_eq!(
        catalog
            .list(&acme, ListQuery::default())
            .await
            .expect("acme list")
            .len(),
        1,
        "acme still sees only its own"
    );
    assert_eq!(
        catalog
            .list(&globex, ListQuery::default())
            .await
            .expect("globex list")
            .len(),
        1
    );

    // UPDATE + DELETE within acme.
    let updated = catalog
        .update(
            &acme,
            UpdateItem {
                id,
                version: created.version,
                name: "widget2".into(),
                price: 150,
                cost: Some(70),
            },
        )
        .await
        .expect("update");
    assert_eq!(updated.name, "widget2");
    assert_eq!(updated.cost, Some(70));
    assert_eq!(
        updated.version,
        created.version + 1,
        "update bumps the version"
    );

    // OPTIMISTIC CONCURRENCY: a second update with the now-stale version is a 409.
    let stale = catalog
        .update(
            &acme,
            UpdateItem {
                id,
                version: created.version, // stale: the row is now at created.version + 1
                name: "widget3".into(),
                price: 200,
                cost: Some(80),
            },
        )
        .await
        .expect_err("a stale-version update must be rejected");
    assert_eq!(
        stale.status,
        axum::http::StatusCode::CONFLICT,
        "a stale-version update is a 409"
    );
    // The rejected update did not change the row.
    let current = catalog.get(&acme, id).await.expect("get after conflict");
    assert_eq!(
        current.name, "widget2",
        "the conflicting update did not apply"
    );
    // globex cannot delete acme's row (tenant scope): the delete affects nothing,
    // so acme's row survives.
    catalog
        .delete(&globex, DeleteItem { id })
        .await
        .expect("globex delete is a no-op row-wise");
    assert!(
        catalog.get(&acme, id).await.is_ok(),
        "cross-tenant delete must not remove the row"
    );
    // acme deletes its own row.
    catalog
        .delete(&acme, DeleteItem { id })
        .await
        .expect("delete");
    assert!(catalog.get(&acme, id).await.is_err(), "deleted");
}

/// Live proof that a retried `create` carrying the same `Idempotency-Key` inserts
/// exactly once (the retry replays the stored response), and that reusing the key
/// with different content is a `409` (ADR 0011). Drives the controller directly
/// with a `&Ctx` carrying the key, exactly what the generated handler injects from
/// the request header. Gated on `SEIVA_SQLX_TEST_DSN`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_catalog_create_is_idempotent() {
    let Some(catalog) = catalog("catalog_idempotency").await else {
        return;
    };
    let principal = Principal::in_tenant(
        "clerk",
        "acme",
        ["catalog.create", "catalog.read", "catalog.cost.view"],
    );
    let key = IdempotencyKey::parse("order-42").expect("valid key");
    let ctx = Ctx::new(principal).with_request("POST", "/v1/catalogs", Some(key.clone()));

    let body = CreateItem {
        name: "widget".into(),
        price: 100,
        cost: Some(60),
    };

    // First call inserts.
    let first = catalog
        .create(&ctx, body.clone())
        .await
        .expect("first create");
    // Retry with the SAME key and SAME content replays the stored response.
    let replay = catalog
        .create(&ctx, body.clone())
        .await
        .expect("retry replays");
    assert_eq!(
        first, replay,
        "a retry returns the identical stored response"
    );

    // Exactly one row exists for the tenant.
    let count = catalog
        .list(&ctx, ListQuery::default())
        .await
        .expect("list")
        .len();
    assert_eq!(count, 1, "the retried create inserted exactly once");

    // Reusing the key with DIFFERENT content is a 409 conflict (not a second row).
    let conflicting = CreateItem {
        name: "widget".into(),
        price: 999, // different content under the same key
        cost: Some(60),
    };
    let err = catalog
        .create(&ctx, conflicting)
        .await
        .expect_err("mismatched content under a used key must be rejected");
    assert_eq!(
        err.status,
        axum::http::StatusCode::CONFLICT,
        "a key reused with different content is a 409"
    );
    assert_eq!(
        catalog
            .list(&ctx, ListQuery::default())
            .await
            .expect("list after mismatch")
            .len(),
        1,
        "the rejected mismatch did not insert"
    );
}

/// Live proof of the list query controls: tenant-scoped **search**, **ordering**
/// and **pagination**, all driven from the registered allow-lists (ADR 0009).
/// Gated on `SEIVA_SQLX_TEST_DSN`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_catalog_list_search_order_paginate() {
    let Some(catalog) = catalog("catalog_list").await else {
        return;
    };
    let acme = Ctx::new(Principal::in_tenant(
        "clerk",
        "acme",
        ["catalog.read", "catalog.create"],
    ));
    for name in ["banana", "apple", "cherry", "avocado"] {
        catalog
            .create(
                &acme,
                CreateItem {
                    name: name.into(),
                    price: 1,
                    cost: None,
                },
            )
            .await
            .expect("seed");
    }

    let names = |items: &[admin_data_e2e::ItemDto]| {
        items.iter().map(|i| i.name.clone()).collect::<Vec<_>>()
    };

    // ORDER by name ascending.
    let asc = catalog
        .list(
            &acme,
            ListQuery {
                order: Some("name".into()),
                ..Default::default()
            },
        )
        .await
        .expect("ordered list");
    assert_eq!(names(&asc), ["apple", "avocado", "banana", "cherry"]);

    // ORDER by name descending.
    let desc = catalog
        .list(
            &acme,
            ListQuery {
                order: Some("name".into()),
                desc: Some(true),
                ..Default::default()
            },
        )
        .await
        .expect("desc list");
    assert_eq!(names(&desc), ["cherry", "banana", "avocado", "apple"]);

    // SEARCH (substring, case-insensitive).
    let found = catalog
        .list(
            &acme,
            ListQuery {
                search: Some("AV".into()),
                order: Some("name".into()),
                ..Default::default()
            },
        )
        .await
        .expect("search list");
    assert_eq!(
        names(&found),
        ["avocado"],
        "search matches a substring, case-insensitively"
    );

    // PAGINATION: page_size 2, ordered by name.
    let page0 = catalog
        .list(
            &acme,
            ListQuery {
                order: Some("name".into()),
                page: Some(0),
                page_size: Some(2),
                ..Default::default()
            },
        )
        .await
        .expect("page 0");
    assert_eq!(names(&page0), ["apple", "avocado"]);
    let page1 = catalog
        .list(
            &acme,
            ListQuery {
                order: Some("name".into()),
                page: Some(1),
                page_size: Some(2),
                ..Default::default()
            },
        )
        .await
        .expect("page 1");
    assert_eq!(names(&page1), ["banana", "cherry"]);
}
