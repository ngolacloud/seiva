//! The deadline on a network that stops answering.
//!
//! sqlx opens its own sockets, and gives no way to set their options. So a pool with
//! [`PoolLimits::network_timeout`](super::PoolLimits) reaches the server through a relay inside
//! this process, whose socket has the options: TCP keepalive, and `TCP_USER_TIMEOUT` where the
//! system has it. The kernel of the server answers the keepalive while a query runs, so a slow
//! statement is never cut. When the network is gone, the relay closes the side of sqlx, and the
//! statement ends in an error.
//!
//! The relay listens on the loopback address and passes bytes only. TLS and the password stay
//! between sqlx and the server, and a local process that finds the port gets no further than
//! one that connects to the server by itself.

use std::io::{Error, ErrorKind, Result};
use std::net::Ipv4Addr;
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use sqlx::postgres::PgConnectOptions;
use sqlx::ConnectOptions as _;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};

/// Keepalive counts in whole seconds: one of silence, then three unanswered probes.
const SHORTEST: Duration = Duration::from_secs(4);
const PROBES: u32 = 3;

pub(super) struct Relay {
    listener: TcpListener,
    host: String,
    port: u16,
    /// Of silence from the network, until the connection is closed.
    silence: Duration,
    /// How long a server that is starting is waited for, as sqlx itself does.
    connect: Duration,
}

/// Where sqlx connects over the network: `hostaddr`, or else the host.
pub(super) fn address(options: &PgConnectOptions) -> String {
    let host = options.get_host();
    let bare = host.trim_matches(['[', ']']);
    // `to_url_lossy` panics on a host that no URL can hold: a socket, `db:5433`, `fe80::1%en0`.
    let named = |c: char| c.is_ascii_alphanumeric() || ".-_".contains(c);
    let in_url =
        !host.is_empty() && host.chars().all(named) || bare.parse::<std::net::Ipv6Addr>().is_ok();
    if in_url {
        let url = options.to_url_lossy();
        let hostaddr = url.query_pairs().find(|(name, _)| name == "hostaddr");
        if let Some((_, address)) = hostaddr {
            return address.into_owned();
        }
    }
    bare.to_owned()
}

impl Relay {
    /// The relay, and the options that go through it. `None` for a Unix socket, which has no
    /// network to lose.
    pub(super) async fn bind(
        options: PgConnectOptions,
        silence: Duration,
        connect: Duration,
    ) -> Result<(Option<Self>, PgConnectOptions)> {
        if options.get_socket().is_some() || options.get_host().starts_with('/') {
            return Ok((None, options));
        }
        let host = address(&options);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let local = listener.local_addr()?.port();
        let relay = Self {
            listener,
            host,
            port: options.get_port(),
            silence: silence.max(SHORTEST),
            connect,
        };
        // `hostaddr` changes where sqlx connects, not the name that TLS verifies.
        let through = options.hostaddr(Ipv4Addr::LOCALHOST).port(local);
        Ok((Some(relay), through))
    }

    /// Serves the connections of the pool until `closed`.
    pub(super) async fn run(self, closed: impl std::future::Future<Output = ()>) {
        let accept = async {
            loop {
                match self.listener.accept().await {
                    Ok((local, _)) => {
                        let server = self.server();
                        tokio::spawn(async move {
                            match server.await {
                                Ok(server) => pass(local, server).await,
                                Err(error) => {
                                    tracing::warn!(%error, "could not connect to PostgreSQL");
                                }
                            }
                        });
                    }
                    // Out of file descriptors, which pass.
                    Err(error) => {
                        tracing::warn!(%error, "the PostgreSQL relay could not accept");
                        sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        };
        tokio::select! {
            () = accept => {}
            () = closed => {}
        }
    }

    /// Connects to the server, and waits for one that refuses because it is starting.
    fn server(&self) -> impl std::future::Future<Output = Result<TcpStream>> + Send + use<> {
        let (host, port, silence) = (self.host.clone(), self.port, self.silence);
        let connect = async move {
            loop {
                match TcpStream::connect((host.as_str(), port)).await {
                    Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
                        sleep(Duration::from_millis(100)).await;
                    }
                    other => break other,
                }
            }
        };
        let limit = self.connect;
        async move {
            let server = timeout(limit, connect)
                .await
                .map_err(|_| Error::from(ErrorKind::TimedOut))??;
            limit_silence(&server, silence)?;
            Ok(server)
        }
    }
}

fn limit_silence(server: &TcpStream, silence: Duration) -> Result<()> {
    let probe = (silence / (2 * PROBES)).max(Duration::from_secs(1));
    let keepalive = TcpKeepalive::new()
        .with_time(silence.saturating_sub(probe * PROBES))
        .with_interval(probe)
        .with_retries(PROBES);
    let socket = SockRef::from(server);
    socket.set_tcp_keepalive(&keepalive)?;
    // Data that nobody acknowledges is not covered by the keepalive.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    socket.set_tcp_user_timeout(Some(silence))?;
    Ok(())
}

async fn pass(mut local: TcpStream, mut server: TcpStream) {
    let _ = (local.set_nodelay(true), server.set_nodelay(true));
    if let Err(error) = copy_bidirectional(&mut local, &mut server).await {
        tracing::warn!(%error, "a PostgreSQL connection was lost");
    }
}
