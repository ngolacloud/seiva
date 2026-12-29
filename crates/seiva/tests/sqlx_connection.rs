//! The connections of a pool when the server changes role, or the network stops answering.
//! Live, on `SEIVA_SQLX_TEST_DSN`.
//!
//! Losing a network needs packets that vanish, so the last test also wants `SEIVA_CUT_WITH`:
//! the `iptables` command to run, such as `sudo -n iptables`. It cuts this machine off the
//! server for some seconds, so run it alone.

#![cfg(all(feature = "sqlx", feature = "testing"))]

use std::time::{Duration, Instant};

use seiva::persistence::sqlx::{
    connect, connect_with, with_current_tx, CommitOutcomeUnknown, PgPool, PoolLimits, SqlxConfig,
    SqlxUnitOfWork,
};
use seiva_core::ports::{PortResult, Scope, UnitOfWork as _};

fn config(pool_max: u32) -> Option<SqlxConfig> {
    let Ok(dsn) = std::env::var("SEIVA_SQLX_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the connection proofs");
        return None;
    };
    Some(SqlxConfig { dsn, pool_max })
}

async fn pid(pool: &PgPool) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn read_only(pool: &PgPool) {
    sqlx::raw_sql("SET default_transaction_read_only = on")
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_connection_that_stopped_accepting_writes_is_replaced() {
    let Some(config) = config(1) else { return };
    let pool = connect(&config).await.unwrap();
    let before = pid(&pool).await;
    assert_eq!(pid(&pool).await, before, "a good connection is kept");
    // What a session sees when its server is no longer the primary.
    read_only(&pool).await;
    sqlx::query("CREATE TEMPORARY TABLE seiva_writable ()")
        .execute(&pool)
        .await
        .expect("the write got a connection that accepts it");
    assert_ne!(pid(&pool).await, before);
}

#[tokio::test]
async fn a_pool_on_a_read_replica_keeps_its_connections() {
    let Some(mut config) = config(1) else { return };
    let separator = if config.dsn.contains('?') { '&' } else { '?' };
    config.dsn += &format!("{separator}options=-c%20default_transaction_read_only%3Don");
    let pool = connect(&config).await.unwrap();
    let before = pid(&pool).await;
    assert_eq!(pid(&pool).await, before);
}

#[tokio::test]
async fn the_wait_for_a_connection_is_configurable() {
    let Some(config) = config(1) else { return };
    // Long enough to open the first connection on a busy machine.
    let limits = PoolLimits::default().acquire_timeout(Duration::from_secs(3));
    let pool = connect_with(&config, limits).await.unwrap();
    let _held = pool.acquire().await.unwrap();
    let start = Instant::now();
    assert!(matches!(
        pool.acquire().await,
        Err(sqlx::Error::PoolTimedOut)
    ));
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn a_statement_slower_than_the_network_limit_is_not_cut() {
    let Some(config) = config(2) else { return };
    let limits = PoolLimits::default().network_timeout(Duration::from_secs(4));
    let pool = connect_with(&config, limits).await.unwrap();
    let big = sqlx::query_scalar::<_, String>("SELECT repeat('x', 5000000)").fetch_one(&pool);
    assert_eq!(big.await.unwrap().len(), 5_000_000);
    sqlx::query("SELECT pg_sleep(6)")
        .execute(&pool)
        .await
        .expect("the server is slow, and it is there");
    pool.close().await;
}

/// Runs `sql` in a unit of work, and returns what its end says.
async fn commit(pool: &PgPool, sql: &'static str) -> PortResult<()> {
    SqlxUnitOfWork::new(pool.clone())
        .transaction(Scope::Global, || {
            with_current_tx(move |tx| {
                Box::pin(async move {
                    sqlx::raw_sql(sql).execute(&mut **tx).await?;
                    Ok(())
                })
            })
        })
        .await
}

#[tokio::test]
async fn a_commit_without_an_answer_is_told_apart_from_a_refused_one() {
    let Some(config) = config(1) else { return };
    let pool = connect(&config).await.unwrap();
    let refused = commit(
        &pool,
        "CREATE TEMPORARY TABLE seiva_once (i int UNIQUE DEFERRABLE INITIALLY DEFERRED); \
         INSERT INTO seiva_once VALUES (1), (1)",
    );
    let refused = refused.await.unwrap_err();
    assert!(!refused.is::<CommitOutcomeUnknown>(), "{refused}");

    // The session is ended while the commit runs.
    let lost = commit(
        &pool,
        "CREATE TEMPORARY TABLE seiva_end (i int); \
         CREATE FUNCTION pg_temp.seiva_end() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN PERFORM pg_terminate_backend(pg_backend_pid()); RETURN NULL; END $$; \
         CREATE CONSTRAINT TRIGGER seiva_end AFTER INSERT ON seiva_end \
           DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION pg_temp.seiva_end(); \
         INSERT INTO seiva_end VALUES (1)",
    );
    let lost = lost.await.unwrap_err();
    assert!(lost.is::<CommitOutcomeUnknown>(), "{lost}");
}

/// Drops every packet to and from the server, until it is dropped itself.
struct Cut {
    command: Vec<String>,
    port: String,
}

impl Cut {
    fn new(command: &str, port: u16) -> Self {
        let cut = Self {
            command: command.split_whitespace().map(str::to_owned).collect(),
            port: port.to_string(),
        };
        assert!(cut.rules("-I"), "`{command}` could not cut the network");
        cut
    }

    fn rules(&self, action: &str) -> bool {
        [("OUTPUT", "--dport"), ("INPUT", "--sport")]
            .iter()
            .all(|(chain, side)| {
                std::process::Command::new(&self.command[0])
                    .args(&self.command[1..])
                    .args([action, chain, "-p", "tcp", side, &self.port, "-j", "DROP"])
                    .status()
                    .is_ok_and(|status| status.success())
            })
    }
}

impl Drop for Cut {
    fn drop(&mut self) {
        self.rules("-D");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_statement_on_a_network_that_went_away_ends_in_an_error() {
    let Some(config) = config(2) else { return };
    let Ok(command) = std::env::var("SEIVA_CUT_WITH") else {
        eprintln!("to cut the network, set SEIVA_CUT_WITH to an iptables command");
        return;
    };
    let options: sqlx::postgres::PgConnectOptions = config.dsn.parse().unwrap();
    let limits = PoolLimits::default().network_timeout(Duration::from_secs(4));
    let limited = connect_with(&config, limits).await.unwrap();
    let endless = connect(&config).await.unwrap();
    let sleep = |pool: PgPool, seconds: u64| {
        let sleep = async move {
            let statement = sqlx::query("SELECT pg_sleep(1)").execute(&pool).await;
            statement.map(|_| ())
        };
        tokio::spawn(tokio::time::timeout(Duration::from_secs(seconds), sleep))
    };
    let (waits, ends) = (sleep(endless, 15), sleep(limited.clone(), 15));
    // This one is idle inside a transaction, and sends its statement into the void.
    let mut open = limited.begin().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    let cut = Cut::new(&command, options.get_port());
    let sent = sqlx::query("SELECT 1").execute(&mut *open);
    let sent = tokio::time::timeout(Duration::from_secs(15), sent).await;
    assert!(sent.expect("the statement ended").is_err());
    assert!(ends.await.unwrap().expect("the statement ended").is_err());
    assert!(waits.await.unwrap().is_err(), "without a limit it waits");
    drop((cut, open));

    // The network is back, and so is the pool.
    let back = tokio::time::timeout(Duration::from_secs(10), pid(&limited)).await;
    assert!(back.is_ok());
}

/// With the feature `sqlx-tls`, a server that offers TLS gets a handshake, and not the
/// startup message in clear text.
#[cfg(feature = "sqlx-tls")]
#[tokio::test]
async fn the_connection_to_a_server_that_offers_tls_is_encrypted() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    let config = seiva::persistence::sqlx::SqlxConfig {
        dsn: format!("postgres://u:p@127.0.0.1:{port}/x"),
        pool_max: 1,
    };
    let first = async {
        let (mut client, _) = server.accept().await.unwrap();
        // `SSLRequest`: the length, and the code 80877103.
        let mut asked = [0; 8];
        client.read_exact(&mut asked).await.unwrap();
        assert_eq!(asked, [0, 0, 0, 8, 4, 210, 22, 47]);
        client.write_all(b"S").await.unwrap();
        client.read_u8().await.unwrap()
    };
    let first = tokio::select! {
        first = first => first,
        refused = seiva::persistence::sqlx::connect(&config) => panic!("{refused:?}"),
    };
    assert_eq!(first, 0x16, "this is not a TLS handshake");
}
