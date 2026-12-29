//! The connection loop: axum's own, plus a limit on how long a request head may take.
//!
//! `axum::serve` gives hyper no timer, so hyper's header timeout never runs there, and the
//! request timeout of `seiva::http` starts only once a whole head has arrived. A client that
//! sends half a request and stops would keep its socket for as long as it liked.

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::{pin, Pin};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::middleware::AddExtension;
use axum::response::Response;
use axum::serve::Listener;
use axum::{Extension, Router};
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{timeout, Sleep};
use tower::{Layer, Service, ServiceExt};

/// Environment variable with the seconds a client has to send a whole request
/// head. The same limit closes an idle keep-alive connection, so keep it above
/// the idle timeout of the load balancer in front (60 s on most).
pub const HEADER_TIMEOUT_SECS_VAR: &str = "SEIVA_HTTP_HEADER_TIMEOUT_SECS";

/// The header timeout when [`HEADER_TIMEOUT_SECS_VAR`] is unset.
pub const DEFAULT_HEADER_TIMEOUT: Duration = Duration::from_secs(75);

/// Environment variable with the seconds that open connections have to finish, once the drain
/// delay is over and no new one is accepted. Those left are then closed.
pub const SHUTDOWN_GRACE_SECS_VAR: &str = "SEIVA_SHUTDOWN_GRACE_SECS";

/// The limit when [`SHUTDOWN_GRACE_SECS_VAR`] is unset. With the default drain delay it ends
/// before the 30 seconds that Kubernetes gives a pod.
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(20);

/// How many bytes tell HTTP/2 from HTTP/1: the length of the HTTP/2 preface.
const PREFACE: usize = 24;

/// How long the connections of a server may take.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// To send a whole request head.
    header: Duration,
    /// To finish, once the server stops.
    grace: Duration,
}

impl Limits {
    pub(crate) fn from_process_env() -> io::Result<Self> {
        let read =
            |name, default, max| parse(name, std::env::var(name).ok().as_deref(), default, max);
        Ok(Self {
            header: read(HEADER_TIMEOUT_SECS_VAR, DEFAULT_HEADER_TIMEOUT, 3600)?,
            grace: read(SHUTDOWN_GRACE_SECS_VAR, DEFAULT_SHUTDOWN_GRACE, 86_400)?,
        })
    }
}

fn parse(name: &str, value: Option<&str>, default: Duration, max: u64) -> io::Result<Duration> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(default);
    };
    match value.parse() {
        Ok(seconds) if (1..=max).contains(&seconds) => Ok(Duration::from_secs(seconds)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name} must be from 1 to {max} seconds, not `{value}`"),
        )),
    }
}

/// Sends what is written at once. Without it the end of an answer that goes out in two
/// writes (its head, then a file) waits about 40 ms for the client to acknowledge the first.
pub(crate) fn send_at_once(socket: &TcpStream) {
    if let Err(error) = socket.set_nodelay(true) {
        tracing::debug!(%error, "TCP_NODELAY was not set");
    }
}

/// The service of a plain TCP connection: `router`, told who is calling.
pub(crate) fn plain(
    router: Router,
) -> impl Fn(&TcpStream, SocketAddr) -> AddExtension<Router, ConnectInfo<SocketAddr>> {
    move |socket, peer| {
        send_at_once(socket);
        Extension(ConnectInfo(peer)).layer(router.clone())
    }
}

/// Serves every connection of `listener` until `shutdown`, then lets the
/// requests in flight finish, within the grace of `limits`. `connect` makes the service of one connection.
pub(crate) async fn serve<L, S>(
    mut listener: L,
    connect: impl Fn(&L::Io, SocketAddr) -> S,
    limits: Limits,
    shutdown: impl Future<Output = ()> + Send + 'static,
) where
    L: Listener<Addr = SocketAddr>,
    S: Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send,
{
    // Dropping the receiver tells every connection to finish; the second channel
    // closes once the last of them has.
    let (stopping, running) = watch::channel(());
    tokio::spawn(async move {
        shutdown.await;
        drop(running);
    });
    let (finished, open) = watch::channel(());
    // The same again, for the connections that do not finish by themselves.
    let (cutting, uncut) = watch::channel(());

    loop {
        let (io, peer) = tokio::select! {
            connection = listener.accept() => connection,
            () = stopping.closed() => break,
        };
        let service =
            connect(&io, peer).map_request(|request: Request<Incoming>| request.map(Body::new));
        let service = TowerToHyperService::new(service);
        let io = TokioIo::new(Opening::new(io, limits.header));
        let (stopping, cutting, open) = (stopping.clone(), cutting.clone(), open.clone());
        tokio::spawn(async move {
            let mut builder = Builder::new(TokioExecutor::new());
            builder
                .http1()
                .timer(TokioTimer::new())
                .header_read_timeout(limits.header);
            #[cfg(feature = "http2")]
            builder
                .http2()
                .timer(TokioTimer::new())
                .enable_connect_protocol();
            let mut connection = pin!(builder.serve_connection_with_upgrades(io, service));
            let mut stopped = pin!(stopping.closed());
            let mut cut = pin!(cutting.closed());
            let mut told = false;
            loop {
                tokio::select! {
                    result = connection.as_mut() => {
                        if let Err(error) = result {
                            tracing::trace!(%peer, %error, "connection ended");
                        }
                        break;
                    }
                    () = &mut stopped, if !told => {
                        told = true;
                        connection.as_mut().graceful_shutdown();
                    }
                    () = &mut cut => break,
                }
            }
            drop(open);
        });
    }

    drop(open);
    drop(listener);
    if timeout(limits.grace, finished.closed()).await.is_err() {
        // A stream of events, most likely: it has no end of its own.
        tracing::warn!(
            connections = finished.receiver_count(),
            grace_secs = limits.grace.as_secs(),
            "closing the connections that did not finish"
        );
        drop(uncut);
        // They end at their next step. One whose handler blocks its thread is not waited for.
        let _ = timeout(Duration::from_secs(1), finished.closed()).await;
    }
}

/// The first bytes of a connection, which must come within a time. hyper's own
/// timer starts only once these have told it which HTTP this is.
struct Opening<T> {
    io: T,
    missing: usize,
    deadline: Option<Pin<Box<Sleep>>>,
}

impl<T> Opening<T> {
    fn new(io: T, within: Duration) -> Self {
        Self {
            io,
            missing: PREFACE,
            deadline: Some(Box::pin(tokio::time::sleep(within))),
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Opening<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let read = Pin::new(&mut this.io).poll_read(cx, buf);
        let Some(deadline) = &mut this.deadline else {
            return read;
        };
        if read.is_pending() {
            return match deadline.as_mut().poll(cx) {
                Poll::Ready(()) => Poll::Ready(Err(io::ErrorKind::TimedOut.into())),
                Poll::Pending => Poll::Pending,
            };
        }
        this.missing = this.missing.saturating_sub(buf.filled().len() - before);
        if this.missing == 0 {
            this.deadline = None;
        }
        read
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Opening<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        // An answer: whatever was asked, it was short and it was whole.
        this.deadline = None;
        Pin::new(&mut this.io).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        this.deadline = None;
        Pin::new(&mut this.io).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;
    use tokio::time::sleep;

    const LIMIT: Duration = Duration::from_millis(400);

    async fn start() -> (SocketAddr, oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
        let router =
            Router::new()
                .route(
                    "/",
                    get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move {
                        peer.ip().to_string()
                    }),
                )
                .route(
                    "/slow",
                    get(|| async {
                        sleep(LIMIT * 3).await;
                        "done"
                    }),
                )
                .route(
                    "/events",
                    get(|| async {
                        Body::from_stream(futures_util::stream::unfold((), |()| async {
                            sleep(LIMIT / 8).await;
                            Some((Ok::<_, Infallible>("tick\n"), ()))
                        }))
                    }),
                )
                .route("/echo", post(|body: String| async move { body }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let limits = Limits {
            header: LIMIT,
            grace: LIMIT * 5,
        };
        let running = tokio::spawn(serve(listener, plain(router), limits, async {
            let _ = stopped.await;
        }));
        (address, stop, running)
    }

    /// What the server says until it closes the connection.
    async fn rest(socket: &mut TcpStream) -> String {
        let mut said = Vec::new();
        let read = timeout(LIMIT * 8, socket.read_to_end(&mut said)).await;
        read.expect("the server kept the connection").ok();
        String::from_utf8_lossy(&said).into_owned()
    }

    #[tokio::test]
    async fn an_answer_in_two_writes_is_not_held_back() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, peer) = listener.accept().await.unwrap();
        assert!(!socket.nodelay().unwrap(), "the system's default");
        let _service = plain(Router::new())(&socket, peer);
        assert!(socket.nodelay().unwrap());
    }

    #[tokio::test]
    async fn half_a_head_is_not_waited_for() {
        let (address, _stop, _running) = start().await;
        for half in [
            "",
            "P",
            "PRI * HTTP/2.0\r\n",
            "GET / HTTP/1.1\r\nHost: x\r\nX-Slow: ",
        ] {
            let mut socket = TcpStream::connect(address).await.unwrap();
            socket.write_all(half.as_bytes()).await.unwrap();
            assert!(!rest(&mut socket).await.contains("200 OK"), "{half:?}");
        }
    }

    #[tokio::test]
    async fn nor_half_of_a_second_one() {
        let (address, _stop, _running) = start().await;
        let mut socket = TcpStream::connect(address).await.unwrap();
        socket
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\nGET / HT")
            .await
            .unwrap();
        let said = rest(&mut socket).await;
        assert_eq!(said.matches("200 OK").count(), 1, "{said}");
        assert!(said.contains("127.0.0.1"), "{said}");
    }

    #[tokio::test]
    async fn a_slow_answer_and_a_slow_body_are_no_slow_head() {
        let (address, _stop, _running) = start().await;
        let mut socket = TcpStream::connect(address).await.unwrap();
        socket
            .write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        assert!(rest(&mut socket).await.ends_with("done"));

        let mut socket = TcpStream::connect(address).await.unwrap();
        socket.write_all(b"POST /echo HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 4\r\n\r\nab").await.unwrap();
        sleep(LIMIT * 2).await;
        socket.write_all(b"cd").await.unwrap();
        assert!(rest(&mut socket).await.ends_with("abcd"));
    }

    #[tokio::test]
    async fn stopping_lets_a_request_finish() {
        let (address, stop, running) = start().await;
        let mut socket = TcpStream::connect(address).await.unwrap();
        socket
            .write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        sleep(LIMIT / 2).await;
        stop.send(()).unwrap();
        assert!(rest(&mut socket).await.ends_with("done"));
        timeout(LIMIT * 4, running)
            .await
            .expect("the loop ended")
            .unwrap();
        assert!(TcpStream::connect(address).await.is_err());
    }

    #[tokio::test]
    async fn a_stream_without_end_does_not_hold_the_shutdown() {
        let (address, stop, running) = start().await;
        let mut events = TcpStream::connect(address).await.unwrap();
        let mut slow = TcpStream::connect(address).await.unwrap();
        for (socket, path) in [(&mut events, "events"), (&mut slow, "slow")] {
            let request = format!("GET /{path} HTTP/1.1\r\nHost: x\r\n\r\n");
            socket.write_all(request.as_bytes()).await.unwrap();
        }
        let mut first = [0; 512];
        assert_ne!(events.read(&mut first).await.unwrap(), 0);
        stop.send(()).unwrap();
        let stopped = std::time::Instant::now();
        // What does end is left to end.
        assert!(rest(&mut slow).await.ends_with("done"));
        timeout(LIMIT * 8, running)
            .await
            .expect("the stream held the shutdown")
            .unwrap();
        assert!(stopped.elapsed() >= LIMIT * 5, "{:?}", stopped.elapsed());
        assert!(rest(&mut events).await.contains("tick"));
    }

    #[cfg(feature = "http2")]
    #[tokio::test]
    async fn http2_is_served_without_tls() {
        let (address, _stop, _running) = start().await;
        let mut socket = TcpStream::connect(address).await.unwrap();
        // The preface and an empty SETTINGS frame; the server opens with its own.
        socket
            .write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0")
            .await
            .unwrap();
        let mut head = [0; 9];
        socket.read_exact(&mut head).await.unwrap();
        assert_eq!(head[3], 4, "a SETTINGS frame: {head:?}");
    }

    #[test]
    fn the_limit_is_a_number_of_seconds() {
        let parse = |value| parse("X", value, LIMIT, 3600);
        assert_eq!(parse(None).unwrap(), LIMIT);
        assert_eq!(parse(Some(" 20 ")).unwrap(), Duration::from_secs(20));
        for wrong in ["0", "-1", "3601", "10s"] {
            assert!(parse(Some(wrong)).is_err(), "{wrong}");
        }
    }
}
