//! The analytical read port over a real DuckDB (ADR 0057, D2).
#![cfg(feature = "analytics")]

use seiva_analytics::analytics::{Analytics, AskError};
use seiva_analytics::bulk::Engine;
use seiva_core::ports::{AnalyticalQueries, Question, Value};
use tempfile::TempDir;

/// An engine with a small usage table in it.
fn seeded() -> Engine {
    let engine = Engine::in_memory().expect("DuckDB starts");
    engine
        .execute_raw(
            "CREATE TABLE usage (tenant VARCHAR, day BIGINT, consumed BIGINT, cost DECIMAL(12,2))",
        )
        .expect("the table is created");
    engine
        .execute_raw(
            "INSERT INTO usage VALUES
                 ('acme', 1, 10, 12.34),
                 ('acme', 2, 20, 56.78),
                 ('globex', 1, 30, 90.12)",
        )
        .expect("the rows land");
    engine
}

/// The one question most of these tests ask.
fn consumption(engine: Engine) -> Analytics {
    Analytics::over(engine)
        .question(
            "consumption",
            "SELECT tenant, sum(consumed) AS consumed, sum(cost) AS cost
             FROM usage WHERE tenant = ? GROUP BY tenant",
            &["tenant"],
        )
        .build()
}

#[tokio::test]
async fn a_registered_question_is_answered() {
    let port = consumption(seeded());
    let answer = port
        .ask(&Question::named("consumption").with("tenant", Value::Text("acme".into())))
        .await
        .expect("the question is answered");

    assert_eq!(answer.columns(), ["tenant", "consumed", "cost"]);
    assert_eq!(answer.rows().len(), 1);
    assert_eq!(
        answer.get(0, "consumed").and_then(Value::as_int),
        Some(30),
        "10 + 20"
    );
}

#[tokio::test]
async fn the_argument_really_reaches_the_statement() {
    // The control for the test above: a different argument must give a
    // different answer, or the binding proves nothing.
    let port = consumption(seeded());
    let answer = port
        .ask(&Question::named("consumption").with("tenant", Value::Text("globex".into())))
        .await
        .expect("the question is answered");
    assert_eq!(answer.get(0, "consumed").and_then(Value::as_int), Some(30));
    assert_eq!(
        answer.get(0, "tenant").and_then(Value::as_text),
        Some("globex")
    );
}

#[tokio::test]
async fn an_unknown_question_is_refused_and_names_what_is_known() {
    let port = consumption(seeded());
    let refusal = port
        .ask(&Question::named("consumtion").with("tenant", Value::Text("acme".into())))
        .await
        .expect_err("a typo is not an empty answer");
    let said = refusal.to_string();
    assert!(said.contains("consumtion"), "{said}");
    assert!(said.contains("consumption"), "{said}");
}

#[tokio::test]
async fn the_arguments_must_be_the_ones_the_question_takes() {
    let port = consumption(seeded());

    // Missing.
    let missing = port
        .ask(&Question::named("consumption"))
        .await
        .expect_err("no arguments at all");
    assert!(missing.to_string().contains("takes (tenant)"), "{missing}");

    // Extra.
    let extra = port
        .ask(
            &Question::named("consumption")
                .with("tenant", Value::Text("acme".into()))
                .with("since", Value::Int(1)),
        )
        .await
        .expect_err("an argument the question does not take");
    assert!(extra.to_string().contains("tenant, since"), "{extra}");

    // Misspelt — the same count, so only the NAME catches it.
    let misspelt = port
        .ask(&Question::named("consumption").with("tenat", Value::Text("acme".into())))
        .await
        .expect_err("a misspelt argument is not bound anyway");
    assert!(misspelt.to_string().contains("tenat"), "{misspelt}");
}

#[tokio::test]
async fn a_decimal_comes_back_exact_and_not_as_a_float() {
    // The headline for `Value::Decimal`. 12.34 + 56.78 is 69.12 exactly, and a
    // report that adds a million of these must not be a cent out.
    let port = consumption(seeded());
    let answer = port
        .ask(&Question::named("consumption").with("tenant", Value::Text("acme".into())))
        .await
        .expect("the question is answered");

    let cost = answer.get(0, "cost").expect("the column is there");
    let Value::Decimal { units, scale } = cost else {
        panic!("cost came back as {cost:?}, not a decimal");
    };
    assert_eq!((*units, *scale), (6_912, 2), "12.34 + 56.78");
}

#[tokio::test]
async fn a_decimal_argument_binds_exactly_too() {
    // Binding matters more than reading: a filter bound to an approximation
    // silently selects the wrong rows — or the wrong number of them.
    //
    // The value is deliberately past what an `f64` can hold. A probe that bound
    // the decimal as `units as f64 / 10^scale` and asked for 12.34 changed no
    // test result here, because 12.34 survives the round trip through a double
    // closely enough for DuckDB's comparison. 123456789012345678.91 does not:
    // the nearest double is 123456789012345680, which is neither row. The
    // neighbouring row one cent away is the other half of the trap — an
    // approximation that rounds instead of missing matches `other`, and the
    // tenant assertion catches that too.
    let engine = Engine::in_memory().expect("DuckDB starts");
    engine
        .execute_raw("CREATE TABLE wide (tenant TEXT, cost DECIMAL(38,2))")
        .expect("the table is created");
    engine
        .execute_raw(
            "INSERT INTO wide VALUES \
             ('acme', 123456789012345678.91), ('other', 123456789012345678.92)",
        )
        .expect("the rows go in");

    let port = Analytics::over(engine)
        .question(
            "at_exactly",
            "SELECT tenant FROM wide WHERE cost = ?",
            &["cost"],
        )
        .build();

    let answer = port
        .ask(&Question::named("at_exactly").with(
            "cost",
            Value::Decimal {
                units: 12_345_678_901_234_567_891,
                scale: 2,
            },
        ))
        .await
        .expect("the question is answered");
    assert_eq!(
        answer.rows().len(),
        1,
        "123456789012345678.91 matched wrong"
    );
    assert_eq!(
        answer.get(0, "tenant").and_then(Value::as_text),
        Some("acme")
    );
}

#[tokio::test]
async fn an_instant_binds_and_comes_back() {
    let engine = Engine::in_memory().expect("DuckDB starts");
    engine
        .execute_raw("CREATE TABLE events (happened_at TIMESTAMP)")
        .expect("the table is created");
    engine
        .execute_raw("INSERT INTO events VALUES (TIMESTAMP '2026-12-20 10:00:00')")
        .expect("the row lands");
    let port = Analytics::over(engine)
        .question(
            "after",
            "SELECT happened_at FROM events WHERE happened_at >= ?",
            &["since"],
        )
        .build();

    let since = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_766_000_000);
    let answer = port
        .ask(&Question::named("after").with("since", Value::Instant(since)))
        .await
        .expect("the question is answered");
    assert_eq!(answer.rows().len(), 1);
    let at = answer.get(0, "happened_at").expect("the column is there");
    assert!(
        matches!(at, Value::Instant(_)),
        "the timestamp came back as {at:?}"
    );

    // The control: a cutoff after the row excludes it, so the bound value is
    // really being compared and not ignored.
    let later = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
    let none = port
        .ask(&Question::named("after").with("since", Value::Instant(later)))
        .await
        .expect("the question is answered");
    assert_eq!(none.rows().len(), 0);
}

#[tokio::test]
async fn an_empty_answer_still_carries_its_columns() {
    // No rows means no row to read the column names from, so they have to come
    // from the statement. A report cannot render an empty table without them.
    let port = consumption(seeded());
    let answer = port
        .ask(&Question::named("consumption").with("tenant", Value::Text("nobody".into())))
        .await
        .expect("an empty answer is an answer");

    assert_eq!(answer.rows().len(), 0);
    assert_eq!(answer.columns(), ["tenant", "consumed", "cost"]);
}

#[tokio::test]
async fn a_number_too_wide_for_the_port_fails_instead_of_wrapping() {
    // A report that silently answers i64::MAX is worse than one that fails.
    let port = Analytics::over(Engine::in_memory().expect("DuckDB starts"))
        .question(
            "huge",
            "SELECT 170141183460469231731687303715884105727::HUGEINT AS n",
            &[],
        )
        .build();

    let refusal = port
        .ask(&Question::named("huge"))
        .await
        .expect_err("a HUGEINT past i64 has no port shape");
    assert!(refusal.to_string().contains("`n`"), "{refusal}");
}

#[tokio::test]
async fn a_nested_type_fails_rather_than_being_flattened() {
    let port = Analytics::over(Engine::in_memory().expect("DuckDB starts"))
        .question("nested", "SELECT [1, 2, 3] AS items", &[])
        .build();

    let refusal = port
        .ask(&Question::named("nested"))
        .await
        .expect_err("a LIST has no port shape");
    assert!(refusal.to_string().contains("items"), "{refusal}");

    // The control: the same engine answers a flat question fine, so it is the
    // TYPE that is refused and not the adapter.
    let flat = Analytics::over(Engine::in_memory().expect("DuckDB starts"))
        .question("flat", "SELECT 3 AS items", &[])
        .build();
    assert_eq!(
        flat.ask(&Question::named("flat"))
            .await
            .expect("a flat answer")
            .get(0, "items")
            .and_then(Value::as_int),
        Some(3)
    );
}

#[tokio::test]
async fn a_question_can_read_an_attached_read_only_store() {
    // Where D2 meets D5, and the first of the two ways D2 names: the analytical
    // query runs in DuckDB over data that lives in somebody else's store, and
    // that store is attached READ_ONLY.
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("theirs.duckdb");
    {
        let owner = Engine::in_memory().expect("DuckDB starts");
        owner
            .execute_raw(&format!("ATTACH '{}' AS mine", file.display()))
            .expect("the owner attaches its own file");
        owner
            .execute_raw("CREATE TABLE mine.usage (tenant VARCHAR, consumed BIGINT)")
            .expect("the owner creates its table");
        owner
            .execute_raw("INSERT INTO mine.usage VALUES ('acme', 7)")
            .expect("the owner writes its row");
        owner.execute_raw("DETACH mine").expect("the owner lets go");
    }

    let engine = Engine::in_memory().expect("DuckDB starts");
    engine
        .attach_read_only(&file, "theirs")
        .expect("a foreign store attaches read-only");
    let port = Analytics::over(engine)
        .question(
            "their_consumption",
            "SELECT tenant, consumed FROM theirs.usage WHERE tenant = ?",
            &["tenant"],
        )
        .build();

    let answer = port
        .ask(&Question::named("their_consumption").with("tenant", Value::Text("acme".into())))
        .await
        .expect("the question is answered over the foreign store");
    assert_eq!(answer.get(0, "consumed").and_then(Value::as_int), Some(7));
}

#[tokio::test]
async fn a_question_can_read_exported_parquet() {
    // The second of the two ways D2 names: read Parquet an export has already
    // written. D4 produced it, D2 answers from it.
    use seiva_analytics::bulk::Format;
    let dir = TempDir::new().expect("a temporary directory");
    let file = dir.path().join("usage.parquet");
    seeded()
        .export("SELECT * FROM usage", &file, Format::Parquet)
        .expect("the export runs");

    let engine = Engine::in_memory().expect("DuckDB starts");
    engine
        .create_from("usage", &file, Format::Parquet)
        .expect("the import runs");
    let port = consumption(engine);

    let answer = port
        .ask(&Question::named("consumption").with("tenant", Value::Text("acme".into())))
        .await
        .expect("the question is answered over the Parquet");
    assert_eq!(answer.get(0, "consumed").and_then(Value::as_int), Some(30));
}

#[test]
fn debug_prints_the_question_names_and_not_their_sql() {
    let port = consumption(seeded());
    let printed = format!("{port:?}");
    assert!(printed.contains("consumption"), "{printed}");
    assert!(
        !printed.contains("SELECT"),
        "a deployment's statements ended up in a log line: {printed}"
    );
    assert_eq!(port.questions(), ["consumption"]);
}

#[test]
fn the_blocking_half_answers_without_a_runtime() {
    // `ask_blocking` is public because a batch job, a CLI or a migration has no
    // runtime and should not have to start one to ask a question.
    let port = consumption(seeded());
    let answer = port
        .ask_blocking(&Question::named("consumption").with("tenant", Value::Text("acme".into())))
        .expect("the question is answered");
    assert_eq!(answer.get(0, "consumed").and_then(Value::as_int), Some(30));

    let refusal = port.ask_blocking(&Question::named("nope"));
    assert!(matches!(refusal, Err(AskError::Unknown { .. })));
}
