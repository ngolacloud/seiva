//! The library on PostgreSQL, through its use cases. `SEIVA_ORM_EXAMPLE_DSN` names the
//! database; each test has a schema of its own in it.

use books::application::BookService;
use books::facade::{AddBook, BookError, Books, LendBook};
use books::infrastructure::OrmBookRepository;
use futures_util::future::join_all;
use seiva::orm::{types::Uuid, Database};
use seiva::persistence::sqlx::{SqlxOutboxPublisher, SqlxUnitOfWork};
use seiva_core::testing::SequenceIdGenerator;
use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::AssertSqlSafe;

type Library =
    BookService<OrmBookRepository, SequenceIdGenerator, SqlxUnitOfWork, SqlxOutboxPublisher>;

async fn library(schema: &'static str) -> Option<(Library, PgPool)> {
    let Ok(dsn) = std::env::var("SEIVA_ORM_EXAMPLE_DSN") else {
        eprintln!("skipping: set SEIVA_ORM_EXAMPLE_DSN to run the example on PostgreSQL");
        return None;
    };
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .after_connect(move |connection, _| {
            Box::pin(async move {
                let path = format!("SET search_path TO books_{schema}");
                sqlx::query(AssertSqlSafe(path)).execute(connection).await?;
                Ok(())
            })
        })
        .connect(&dsn)
        .await
        .expect("the database");
    let fresh =
        format!("DROP SCHEMA IF EXISTS books_{schema} CASCADE; CREATE SCHEMA books_{schema};");
    let outbox = seiva::persistence::sqlx::outbox_migrations().join(";\n");
    let tables = include_str!("../migrations/20261226000000_create_books.up.sql");
    for sql in [fresh, outbox, tables.to_owned()] {
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .expect("the tables");
    }
    let service = BookService {
        repository: OrmBookRepository::new(Database::new(pool.clone())),
        ids: SequenceIdGenerator::new(),
        uow: SqlxUnitOfWork::new(pool.clone()),
        events: SqlxOutboxPublisher,
    };
    Some((service, pool))
}

fn add(title: &str, author: &str, copies: u32) -> AddBook {
    AddBook {
        title: title.into(),
        author: author.into(),
        copies,
    }
}

async fn count(pool: &PgPool, table: &'static str) -> i64 {
    let sql = format!("SELECT count(*) FROM {table}");
    sqlx::query_scalar(AssertSqlSafe(sql))
        .fetch_one(pool)
        .await
        .expect("a count")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_is_lent_once_however_many_ask() {
    let Some((library, pool)) = library("lend").await else {
        return;
    };
    let book = library.create(add("Mayombe", "Pepetela", 5)).await.unwrap();
    let ask = |n: usize| {
        let reader = format!("reader {n}");
        library.lend(LendBook {
            book: book.id,
            reader,
        })
    };
    let answers = join_all((0..20).map(ask)).await;
    let lent = answers.iter().filter(|a| a.is_ok()).count();
    assert_eq!(lent, 5);
    let none = BookError::Conflict("every copy is lent".into());
    assert_eq!(
        answers.iter().filter(|a| **a == Err(none.clone())).count(),
        15
    );

    assert_eq!(library.list().await.unwrap().items[0].available, 0);
    assert_eq!(count(&pool, "loans").await, 5);
    assert_eq!(
        count(&pool, "seiva_outbox").await,
        5,
        "one event for a loan"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_loan_puts_the_copy_back() {
    let Some((library, pool)) = library("refused").await else {
        return;
    };
    let book = library.create(add("Mayombe", "Pepetela", 3)).await.unwrap();
    let ana = |book| LendBook {
        book,
        reader: "Ana".into(),
    };
    library.lend(ana(book.id)).await.unwrap();
    let twice = library.lend(ana(book.id)).await;
    assert_eq!(
        twice,
        Err(BookError::Conflict("this reader already has a copy".into()))
    );
    assert_eq!(library.list().await.unwrap().items[0].available, 2);
    assert_eq!(count(&pool, "seiva_outbox").await, 1);

    let unknown = Uuid::from_u128(u128::MAX).as_u128();
    assert_eq!(library.lend(ana(unknown)).await, Err(BookError::NotFound));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_author_is_made_once_and_read_with_the_book() {
    let Some((library, pool)) = library("authors").await else {
        return;
    };
    let titles = [
        "Mayombe",
        "Predadores",
        "Yaka",
        "Lueji",
        "A Geração da Utopia",
    ];
    let added = join_all(titles.map(|t| library.create(add(t, "Pepetela", 1)))).await;
    assert!(added.iter().all(Result::is_ok), "{added:?}");
    assert_eq!(count(&pool, "authors").await, 1);

    let books = library.list().await.unwrap().items;
    assert_eq!(books.len(), 5);
    assert_eq!(books[0].title, "A Geração da Utopia", "by title");
    assert!(books.iter().all(|b| b.author == "Pepetela"));

    let again = library.create(add("Yaka", "Pepetela", 1)).await;
    let listed = BookError::Conflict("the library already has this book".into());
    assert_eq!(again, Err(listed));
}
