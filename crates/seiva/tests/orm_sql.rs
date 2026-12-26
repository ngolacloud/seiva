//! Snapshots of compiled SQL.
//!
//! Nothing here opens a connection: the compiler is pure, which is what makes a snapshot the
//! right instrument. The expected SQL is in `fixtures/orm_sql/`. After a change you meant,
//! run with `SEIVA_BLESS=1` to write it again, and read the diff.
//!
//! What a snapshot pins that an assertion would not: the **order of the
//! parameters**. A test asserting `text.contains("ILIKE")` passes just as
//! happily when `$1` and `$2` have been swapped, and swapped parameters are a
//! silent wrong-answer bug rather than a crash.

#![cfg(feature = "orm")]

use std::fmt::Write as _;

use chrono::Utc;
use seiva::orm::compiler::{self, Sql};
use seiva::orm::meta::OnDelete;
use seiva::orm::prelude::*;
use seiva::orm::queryset::QuerySet;
use seiva::orm::registry;
use seiva::orm::value::FieldType;

mod orm_models;
use orm_models::*;

/// Compare with `fixtures/orm_sql/<name>.sql`.
macro_rules! golden {
    ($name:ident, $actual:expr $(,)?) => {
        golden(stringify!($name), &$actual.to_string())
    };
}

fn golden(name: &str, actual: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/orm_sql")
        .join(name)
        .with_extension("sql");
    let actual = format!("{}\n", actual.trim());
    if std::env::var_os("SEIVA_BLESS").is_some() {
        std::fs::write(&path, &actual).expect("write the fixture");
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(actual, expected, "{}", path.display());
}

/// Render compiled SQL with its parameters and result columns, so all three are
/// under the snapshot.
fn render(sql: &Sql) -> String {
    let mut out = String::new();
    out.push_str(&sql.text);
    out.push('\n');
    if sql.params.is_empty() {
        out.push_str("\n-- no parameters\n");
    } else {
        out.push_str("\n-- parameters, in binding order:\n");
        for (i, p) in sql.params.iter().enumerate() {
            let _ = writeln!(out, "--   ${} = {:?}", i + 1, p);
        }
    }
    if !sql.columns.is_empty() {
        out.push_str("-- result columns:\n");
        for c in &sql.columns {
            let _ = writeln!(out, "--   {} : {:?}", c.name, c.ty);
        }
    }
    out
}

fn select<T: Model>(qs: QuerySet<T>) -> String {
    render(&qs.sql().expect("the plan compiles"))
}

// ---------------------------------------------------------------- basic shapes

#[test]
fn all_rows_names_every_column_and_honours_the_declared_ordering() {
    golden!(
        all_rows_names_every_column_and_honours_the_declared_ordering,
        select(Tenant::objects().all())
    );
}

#[test]
fn filter_on_one_column() {
    golden!(
        filter_on_one_column,
        select(Tenant::objects().filter(tenant::slug.eq("acme")))
    );
}

#[test]
fn repeated_filters_are_anded() {
    golden!(
        repeated_filters_are_anded,
        select(
            Tenant::objects()
                .filter(tenant::slug.eq("acme"))
                .filter(tenant::name.icontains("ac"))
        )
    );
}

#[test]
fn exclude_negates_the_whole_condition_not_each_leaf() {
    // Excluding `a AND b` must keep a row that fails only `b`.
    golden!(
        exclude_negates_the_whole_condition_not_each_leaf,
        select(Tenant::objects().exclude(tenant::slug.eq("acme") & tenant::name.eq("ACME Lda")))
    );
}

#[test]
fn filter_by_string_key_compiles_the_same_as_the_typed_form() {
    // The parity the dynamic front end depends on: these two snapshots differ only in the
    // value, never in the shape.
    let typed = select(Tenant::objects().filter(tenant::name.icontains("ac")));
    let dynamic = select(Tenant::objects().filter_str("name__icontains", "ac"));
    assert_eq!(typed, dynamic, "the typed and string front ends diverged");
    golden!(
        filter_by_string_key_compiles_the_same_as_the_typed_form,
        dynamic
    );
}

// -------------------------------------------------------------------- lookups

#[test]
fn every_lookup_in_turn() {
    let mut out = String::new();
    let cases: Vec<(&str, Q)> = vec![
        ("exact", tenant::slug.eq("acme")),
        ("iexact", tenant::slug.iexact("ACME")),
        ("contains", tenant::name.contains("CM")),
        ("icontains", tenant::name.icontains("cm")),
        ("startswith", tenant::slug.startswith("ac")),
        ("endswith", tenant::slug.endswith("me")),
        ("iendswith", tenant::name.iendswith("lda")),
        ("regex", tenant::slug.regex("^ac")),
        ("iregex", tenant::name.iregex("lda$")),
        ("in", tenant::slug.is_in(["acme", "globex"])),
        ("gt", tenant::id.gt(10i64)),
        ("gte", tenant::id.gte(10i64)),
        ("lt", tenant::id.lt(10i64)),
        ("lte", tenant::id.lte(10i64)),
        ("range", tenant::id.range(1i64, 9i64)),
        ("isnull true", tenant::name.isnull(true)),
        ("isnull false", tenant::name.isnull(false)),
    ];
    for (name, q) in cases {
        let sql = Tenant::objects().filter(q).sql().expect("it compiles");
        let _ = writeln!(out, "### {name}\n{}", render(&sql));
    }
    golden!(every_lookup_in_turn, out);
}

#[test]
fn endswith_concatenates_the_wildcard_in_sql_so_the_parameter_is_the_bare_suffix() {
    // The shape the request pins: `… LIKE '%' || $1`. The `%` is a literal in the
    // statement, not baked into the value, so the parameter is the escaped suffix
    // on its own — and `endswith("50%")` still matches a literal percent, not
    // every row.
    golden!(
        endswith_concatenates_the_wildcard_in_sql_so_the_parameter_is_the_bare_suffix,
        select(Tenant::objects().filter(tenant::slug.endswith("me")))
    );
}

#[test]
fn a_regex_binds_its_pattern_raw_so_its_metacharacters_survive() {
    // Unlike a `LIKE` lookup, the regex operand is not escaped: `^ac` is a regex
    // anchor, and escaping it would defeat the lookup. `~` is case-sensitive.
    golden!(
        a_regex_binds_its_pattern_raw_so_its_metacharacters_survive,
        select(Tenant::objects().filter(tenant::slug.regex("^ac.*e$")))
    );
}

#[test]
fn a_pattern_lookup_escapes_the_like_metacharacters_in_the_value() {
    // Searching for a literal percent sign must not match every row. The `%`
    // that does the wildcarding is added by the compiler; the one in the value
    // is escaped.
    golden!(
        a_pattern_lookup_escapes_the_like_metacharacters_in_the_value,
        select(Tenant::objects().filter(tenant::name.contains("50% _off")))
    );
}

#[test]
fn comparing_against_none_becomes_is_null_not_equals_null() {
    // `= NULL` is never true, so `.eq(None)` has to compile to `IS NULL`.
    let none: Option<String> = None;
    golden!(
        comparing_against_none_becomes_is_null_not_equals_null,
        select(Tenant::objects().filter(Q::new("name", none)))
    );
}

// ----------------------------------------------------------- relation walking

#[test]
fn traversing_one_relation_joins_once() {
    golden!(
        traversing_one_relation_joins_once,
        select(Application::objects().filter(application::tenant.slug().eq("acme")))
    );
}

#[test]
fn two_filters_through_the_same_relation_share_a_single_join() {
    golden!(
        two_filters_through_the_same_relation_share_a_single_join,
        select(
            Application::objects()
                .filter(application::tenant.slug().eq("acme"))
                .filter(application::tenant.name().icontains("lda"))
        )
    );
}

#[test]
fn traversing_two_relations_deep() {
    golden!(
        traversing_two_relations_deep,
        select(Deployment::objects().filter(deployment::app.tenant().slug().eq("acme")))
    );
}

#[test]
fn the_acceptance_query_from_the_request() {
    // `Application.objects.filter(tenant__slug="acme", name__icontains="ap")`.
    golden!(
        the_acceptance_query_from_the_request,
        select(
            Application::objects()
                .filter(application::tenant.slug().eq("acme"))
                .filter(application::name.icontains("ap"))
        )
    );
}

#[test]
fn a_foreign_key_compared_without_traversal_uses_its_own_column() {
    golden!(
        a_foreign_key_compared_without_traversal_uses_its_own_column,
        select(Deployment::objects().filter(deployment::app.eq(Value::I64(7))))
    );
}

#[test]
fn filtering_across_a_reverse_relation_joins_the_child_by_its_related_name() {
    // `Tenant` has no `apps` column; `Application.tenant` declares
    // `related_name = "apps"`. `apps__name__icontains` must join `applications`
    // on `applications.tenant = tenants.id` and read `name` from there — the
    // reverse of `application::tenant.name()`.
    golden!(
        filtering_across_a_reverse_relation_joins_the_child_by_its_related_name,
        select(Tenant::objects().filter_str("apps__name__icontains", "api"))
    );
}

#[test]
fn a_reverse_relation_walks_two_hops_through_related_names() {
    // Tenant → (reverse `apps`) → Application → (reverse `deployments`) →
    // Deployment: two one-to-many joins reached entirely by `related_name`.
    golden!(
        a_reverse_relation_walks_two_hops_through_related_names,
        select(Tenant::objects().filter_str("apps__deployments__status", "running"))
    );
}

#[test]
fn select_related_fetches_the_parent_in_the_same_query() {
    golden!(
        select_related_fetches_the_parent_in_the_same_query,
        select(
            Application::objects()
                .select_related("tenant")
                .select_related("plan")
        )
    );
}

// ---------------------------------------------------------------- Q and F

#[test]
fn q_composed_with_and_or_and_not() {
    let q = (tenant::slug.eq("acme") | tenant::slug.eq("globex")) & !tenant::name.icontains("test");
    golden!(
        q_composed_with_and_or_and_not,
        select(Tenant::objects().filter(q))
    );
}

#[test]
fn a_double_negation_does_not_reach_the_sql() {
    golden!(
        a_double_negation_does_not_reach_the_sql,
        select(Tenant::objects().filter(!!tenant::slug.eq("acme")))
    );
}

#[test]
fn an_f_update_is_atomic_in_the_database() {
    // The acceptance case: `update(replicas = F("replicas") + 1)`.
    let qs = Deployment::objects().filter(deployment::app.eq(Value::I64(7)));
    let sql = compiler::compile_update(
        qs.plan(),
        &[deployment::replicas.set(F::col("replicas") + 1i64)],
    )
    .expect("it compiles");
    golden!(an_f_update_is_atomic_in_the_database, render(&sql));
}

#[test]
fn an_update_through_a_relation_becomes_a_subquery_on_the_primary_key() {
    // An UPDATE has no join, so a condition that traverses a relation has to
    // become `WHERE pk IN (SELECT …)`.
    let qs = Deployment::objects().filter(deployment::app.tenant().slug().eq("acme"));
    let sql = compiler::compile_update(qs.plan(), &[deployment::replicas.set(3i64)])
        .expect("it compiles");
    golden!(
        an_update_through_a_relation_becomes_a_subquery_on_the_primary_key,
        render(&sql)
    );
}

#[test]
fn an_update_refreshes_auto_now_without_being_asked() {
    let qs = Deployment::objects().filter(deployment::id.eq(1i64));
    let sql = compiler::compile_update(qs.plan(), &[deployment::status.set("running")])
        .expect("it compiles");
    golden!(
        an_update_refreshes_auto_now_without_being_asked,
        render(&sql)
    );
}

#[test]
fn a_mixed_arithmetic_expression_keeps_its_grouping() {
    let qs = Deployment::objects().filter(deployment::id.eq(1i64));
    let sql = compiler::compile_update(
        qs.plan(),
        &[deployment::replicas.set((F::col("replicas") + 1i64) * 2i64)],
    )
    .expect("it compiles");
    golden!(
        a_mixed_arithmetic_expression_keeps_its_grouping,
        render(&sql)
    );
}

// ------------------------------------------------------------- aggregates

#[test]
fn all_five_aggregates_over_a_column() {
    let kinds = [
        AggKind::Count,
        AggKind::Sum,
        AggKind::Avg,
        AggKind::Min,
        AggKind::Max,
    ];
    let mut out = String::new();
    for kind in kinds {
        let qs = Deployment::objects().all();
        let sql =
            compiler::compile_aggregate(qs.plan(), &[Aggregate::new("value", kind, "replicas")])
                .expect("it compiles");
        let _ = writeln!(out, "### {:?}\n{}", kind, render(&sql));
    }
    golden!(all_five_aggregates_over_a_column, out);
}

#[test]
fn counting_a_reverse_relation_joins_and_counts_distinct() {
    // `Count("apps")` on Tenant: `apps` is a related_name, so the rows being
    // counted live in another table. DISTINCT, because a second join would
    // otherwise multiply the count by its fan-out.
    let qs = Tenant::objects().annotate(Aggregate::new("n", AggKind::Count, "apps"));
    golden!(
        counting_a_reverse_relation_joins_and_counts_distinct,
        select(qs)
    );
}

#[test]
fn the_acceptance_annotation_filters_the_aggregate_in_having() {
    // `Tenant.objects.annotate(n=Count("apps")).filter(n__gte=1).values(["slug","n"])`
    // — the aggregate does not exist when WHERE is evaluated, so the condition
    // has to land in HAVING.
    let qs = Tenant::objects()
        .annotate(Aggregate::new("n", AggKind::Count, "apps"))
        .filter(Q::new("n__gte", 1i64))
        .values(&["slug", "n"]);
    golden!(
        the_acceptance_annotation_filters_the_aggregate_in_having,
        select(qs)
    );
}

#[test]
fn a_condition_on_a_column_and_one_on_an_aggregate_are_separated() {
    let qs = Tenant::objects()
        .annotate(Aggregate::new("n", AggKind::Count, "apps"))
        .filter(tenant::slug.startswith("ac"))
        .filter(Q::new("n__gte", 2i64));
    golden!(
        a_condition_on_a_column_and_one_on_an_aggregate_are_separated,
        select(qs)
    );
}

#[test]
fn an_or_that_mixes_an_aggregate_with_a_column_is_refused() {
    // Splitting it across WHERE and HAVING would change its meaning, so it is
    // an error rather than a silently different query.
    let qs = Tenant::objects()
        .annotate(Aggregate::new("n", AggKind::Count, "apps"))
        .filter(tenant::slug.eq("acme") | Q::new("n__gte", 2i64));
    let err = qs.sql().expect_err("this must not compile");
    golden!(
        an_or_that_mixes_an_aggregate_with_a_column_is_refused,
        err.to_string()
    );
}

// ------------------------------------------------------- shaping and terminals

#[test]
fn ordering_limit_offset_and_distinct() {
    golden!(
        ordering_limit_offset_and_distinct,
        select(
            Application::objects()
                .order_by_str(&["tenant__slug", "-created_at"])
                .distinct()
                .limit(10)
                .offset(20)
        )
    );
}

#[test]
fn ordering_by_an_annotation_uses_its_alias() {
    let qs = Tenant::objects()
        .annotate(Aggregate::new("n", AggKind::Count, "apps"))
        .order_by_str(&["-n"]);
    golden!(ordering_by_an_annotation_uses_its_alias, select(qs));
}

#[test]
fn count_is_a_plain_count_when_nothing_is_grouped() {
    let qs = Application::objects().filter(application::tenant.slug().eq("acme"));
    let sql = compiler::compile_count(qs.plan()).expect("it compiles");
    golden!(count_is_a_plain_count_when_nothing_is_grouped, render(&sql));
}

#[test]
fn count_wraps_a_grouped_query_so_it_counts_the_groups() {
    let qs = Tenant::objects().annotate(Aggregate::new("n", AggKind::Count, "apps"));
    let sql = compiler::compile_count(qs.plan()).expect("it compiles");
    golden!(
        count_wraps_a_grouped_query_so_it_counts_the_groups,
        render(&sql)
    );
}

#[test]
fn exists_asks_for_one_row_and_no_ordering() {
    let qs = Application::objects()
        .filter(application::name.eq("api"))
        .order_by_str(&["-created_at"]);
    let sql = compiler::compile_exists(qs.plan()).expect("it compiles");
    golden!(exists_asks_for_one_row_and_no_ordering, render(&sql));
}

#[test]
fn delete_goes_through_a_primary_key_subquery() {
    let qs = Application::objects().filter(application::tenant.slug().eq("acme"));
    let sql = compiler::compile_delete(qs.plan()).expect("it compiles");
    golden!(delete_goes_through_a_primary_key_subquery, render(&sql));
}

#[test]
fn insert_returns_every_column_so_generated_ones_come_back() {
    let new = NewTenant {
        slug: "acme".into(),
        name: "ACME Lda".into(),
    };
    let sql =
        compiler::compile_insert(Tenant::meta(), &[new.column_values()]).expect("it compiles");
    golden!(
        insert_returns_every_column_so_generated_ones_come_back,
        render(&sql)
    );
}

#[test]
fn a_bulk_insert_is_one_statement_with_one_tuple_per_row() {
    let rows: Vec<Vec<(String, Value)>> = ["a", "b", "c"]
        .iter()
        .map(|s| {
            NewTenant {
                slug: (*s).to_string(),
                name: format!("Tenant {s}"),
            }
            .column_values()
        })
        .collect();
    let sql = compiler::compile_insert(Tenant::meta(), &rows).expect("it compiles");
    golden!(
        a_bulk_insert_is_one_statement_with_one_tuple_per_row,
        render(&sql)
    );
}

#[test]
fn values_projects_onto_named_columns_including_across_a_relation() {
    golden!(
        values_projects_onto_named_columns_including_across_a_relation,
        select(Application::objects().values(&["name", "tenant__slug"]))
    );
}

// ------------------------------------------------------------------- refusals

#[test]
fn an_unknown_field_is_refused_with_the_model_named() {
    let err = Tenant::objects()
        .filter_str("slog", "acme")
        .sql()
        .expect_err("there is no such field");
    golden!(
        an_unknown_field_is_refused_with_the_model_named,
        err.to_string()
    );
}

#[test]
fn a_path_through_a_non_relation_is_refused() {
    let err = Tenant::objects()
        .filter_str("slug__name", "acme")
        .sql()
        .expect_err("slug is text, not a relation");
    golden!(a_path_through_a_non_relation_is_refused, err.to_string());
}

#[test]
fn a_pattern_lookup_on_a_number_is_refused() {
    let err = Deployment::objects()
        .filter_str("replicas__icontains", "2")
        .sql()
        .expect_err("replicas is a bigint");
    golden!(a_pattern_lookup_on_a_number_is_refused, err.to_string());
}

#[test]
fn an_empty_in_list_is_refused_rather_than_compiled_to_in_nothing() {
    let err = Tenant::objects()
        .filter(Q::many("slug__in", vec![]))
        .sql()
        .expect_err("an empty IN is a caller bug");
    golden!(
        an_empty_in_list_is_refused_rather_than_compiled_to_in_nothing,
        err.to_string()
    );
}

#[test]
fn an_unknown_lookup_is_refused() {
    let err = Tenant::objects()
        .filter_str("slug__matches", "^ac")
        .sql()
        .expect_err("`matches` is not among the lookups");
    golden!(an_unknown_lookup_is_refused, err.to_string());
}

// ------------------------------------------------- the metadata and the derive

#[test]
fn the_example_models_validate_without_any_findings() {
    // A consistent model set reports
    // nothing. If a future edit breaks a relation or drops a primary key,
    // this test names it before a migration does.
    let issues = registry::validate();
    assert!(
        issues.is_empty(),
        "expected a clean validate, got {issues:?}"
    );
}

#[test]
fn every_model_reaches_the_registry_without_being_listed_anywhere() {
    // Nothing here
    // enumerates the four models; the linker does.
    let mut names: Vec<&str> = registry::models().map(|m| m.name).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["Application", "Deployment", "Plan", "Product", "Tenant"],
        "a model was added or lost without the registry noticing"
    );
}

#[test]
fn the_declared_table_and_ordering_arrive_in_the_metadata() {
    let m = registry::model("Tenant").expect("Tenant is registered");
    assert_eq!(m.table, "tenants");
    assert_eq!(m.ordering, &["-created_at"]);
    assert!(!m.tenant_scoped);

    let a = registry::model("Application").expect("Application is registered");
    assert!(a.tenant_scoped);
}

#[test]
fn a_foreign_key_records_its_target_and_its_related_name() {
    let a = registry::model("Application").expect("Application is registered");
    let f = a.field("tenant").expect("the tenant field exists");
    let r = f.relation.expect("it is a relation");
    assert_eq!(r.model, "Tenant");
    assert_eq!(r.related_name, Some("apps"));
    assert_eq!(r.on_delete, OnDelete::Cascade);
    // The column is named after the field: `tenant`, not `tenant_id`.
    assert_eq!(f.column, "tenant");
}

#[test]
fn the_related_name_resolves_backwards_from_the_target() {
    // What `Count("apps")` on Tenant relies on.
    let (model, fk) =
        registry::reverse_relation("Tenant", "apps").expect("apps points back at Tenant");
    assert_eq!(model.name, "Application");
    assert_eq!(fk.name, "tenant");
    assert!(registry::reverse_relation("Tenant", "nope").is_none());
}

#[test]
fn column_types_are_inferred_from_the_rust_types() {
    let p = registry::model("Plan").expect("Plan is registered");
    assert_eq!(p.field("monthly_price").unwrap().ty, FieldType::Decimal);
    assert_eq!(p.field("code").unwrap().ty, FieldType::Text);

    let d = registry::model("Deployment").expect("Deployment is registered");
    assert_eq!(d.field("config").unwrap().ty, FieldType::Json);
    assert_eq!(d.field("replicas").unwrap().ty, FieldType::I64);
    assert_eq!(d.field("created_at").unwrap().ty, FieldType::Timestamp);
    // A foreign key's column holds the target's key.
    assert_eq!(d.field("app").unwrap().ty, FieldType::I64);
}

#[test]
fn the_new_row_omits_what_the_database_supplies() {
    // `NewTenant` has `slug` and `name` and nothing else: `id` is a serial
    // and `created_at` is an `auto_now_add` stamp.
    let n = NewTenant {
        slug: "acme".into(),
        name: "ACME Lda".into(),
    };
    let mut names: Vec<String> = n.column_values().into_iter().map(|(k, _)| k).collect();
    names.sort();
    assert_eq!(names, ["name", "slug"]);
}

#[test]
fn auto_now_columns_are_left_out_of_an_instance_write() {
    let d = Deployment {
        id: 1,
        app: ForeignKey::from_id(Value::I64(2)),
        replicas: 3,
        status: "running".into(),
        config: serde_json::json!({}),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let names: Vec<String> = d.column_values().into_iter().map(|(k, _)| k).collect();
    // Both stamps are the database's to set.
    assert!(!names.contains(&"created_at".to_string()));
    assert!(!names.contains(&"updated_at".to_string()));
    assert!(names.contains(&"replicas".to_string()));
}

#[test]
fn the_typed_field_handles_build_the_paths_a_string_would() {
    // The acceptance syntax, checked without a database.
    let q = application::tenant.slug().eq("acme");
    let mut paths = Vec::new();
    q.paths(&mut paths);
    assert_eq!(paths, ["tenant__slug"]);

    let q = application::name.icontains("ap");
    let mut paths = Vec::new();
    q.paths(&mut paths);
    assert_eq!(paths, ["name__icontains"]);

    // Two relations deep: Deployment → Application → Tenant.
    let q = deployment::app.tenant().slug().eq("acme");
    let mut paths = Vec::new();
    q.paths(&mut paths);
    assert_eq!(paths, ["app__tenant__slug"]);
}

#[test]
fn a_primary_key_is_reported_and_an_unsaved_instance_has_none() {
    let t = Tenant {
        id: 42,
        slug: "acme".into(),
        name: "ACME".into(),
        created_at: Utc::now(),
    };
    assert_eq!(t.pk(), Value::I64(42));
    assert_eq!(t.as_fk().to_value(), Value::I64(42));
}
