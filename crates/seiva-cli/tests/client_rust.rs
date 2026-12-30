//! The client that `seiva client generate --lang rust` writes, compiled and called. That
//! `fixtures/client_rust/api.rs` is what the generator writes is a test of the generator.

use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

#[allow(dead_code)]
mod api {
    include!("fixtures/client_rust/api.rs");
}

use api::types::{
    JobsCreateHeaders, JobsListQuery, JobsListQueryFilter, JobsUpdateRequest, NewJob, NewJobKind,
    State,
};
use api::{BoxError, Client, Error, Headers, Request, Response, Transport};

/// The answer of a call. Nothing here waits, so one poll is enough. `Send`, because an
/// application spawns its calls.
fn now<T>(call: impl Future<Output = T> + Send) -> T {
    let mut context = Context::from_waker(Waker::noop());
    match pin!(call).poll(&mut context) {
        Poll::Ready(answer) => answer,
        Poll::Pending => panic!("the client waited for something else than its transport"),
    }
}

/// Answers every request with `answer`, and keeps the last one.
struct Server {
    answer: Response,
    sent: Mutex<Option<Request>>,
}

impl Transport for &Server {
    async fn send(&self, request: Request) -> Result<Response, BoxError> {
        *self.sent.lock().unwrap() = Some(request);
        match self.answer.status {
            0 => Err("the network is down".into()),
            _ => Ok(self.answer.clone()),
        }
    }
}

impl Server {
    fn new(status: u16, body: &str) -> Self {
        let headers = Headers(vec![("Retry-After".to_owned(), "7".to_owned())]);
        let body = body.as_bytes().to_vec();
        let answer = Response {
            status,
            headers,
            body,
        };
        Self {
            answer,
            sent: Mutex::default(),
        }
    }

    fn client(&self) -> Client<&Server> {
        Client::new(self, "http://service.test/").with_token("t0")
    }

    fn sent(&self) -> Request {
        self.sent
            .lock()
            .unwrap()
            .take()
            .expect("a request was sent")
    }
}

const JOB: &str = r#"{ "id": 340282366920938463463374607431768211455, "state": "paused",
    "labels": { "team": "core" }, "owner": null, "added_later": [1],
    "parent": { "id": 1, "state": "queued", "labels": {}, "owner": "ana" } }"#;

fn new_job() -> NewJob {
    NewJob {
        kind: NewJobKind::Import,
        extra: None,
    }
}

fn key() -> JobsCreateHeaders {
    JobsCreateHeaders {
        idempotency_key: "k1".to_owned(),
        x_trace: None,
    }
}

#[test]
fn a_call_sends_what_the_document_says_and_reads_a_newer_answer() {
    let server = Server::new(202, JOB);
    let client = server.client();
    let answer = now(client.jobs_create("a/b ç", &key(), &new_job())).unwrap();
    assert_eq!(
        (answer.status, answer.headers.get("retry-after")),
        (202, Some("7"))
    );
    let job = answer.data;
    assert_eq!(job.id, u128::MAX);
    assert_eq!(job.state, State::Unknown("paused".to_owned()));
    assert_eq!(job.labels["team"], "core");
    assert_eq!(job.parent.unwrap().state, State::Queued);

    let sent = server.sent();
    assert_eq!(sent.method, "POST");
    assert_eq!(
        sent.url,
        "http://service.test/v1/projects/a%2Fb%20%C3%A7/jobs"
    );
    assert_eq!(sent.body.unwrap(), br#"{"kind":"import"}"#);
    let headers = Headers(sent.headers);
    assert_eq!(headers.get("idempotency-key"), Some("k1"));
    assert_eq!(headers.get("authorization"), Some("Bearer t0"));
    assert_eq!(headers.get("x-trace"), None);
}

#[test]
fn the_query_sends_its_object_as_fields() {
    let server = Server::new(200, r#"{ "items": [] }"#);
    let query = JobsListQuery {
        after: Some("x&y".to_owned()),
        filter: Some(JobsListQueryFilter {
            limit: Some(5),
            state: Some(State::DoneOk),
        }),
    };
    now(server.client().jobs_list("p", &query)).unwrap();
    let sent = server.sent();
    let url = "http://service.test/v1/projects/p/jobs?after=x%26y&limit=5&state=done-ok";
    assert_eq!((sent.url.as_str(), sent.body), (url, None));
    now(server.client().jobs_list("p", &JobsListQuery::default())).unwrap();
    assert!(server.sent().url.ends_with("/jobs"));
}

#[test]
fn a_field_that_accepts_null_has_three_states() {
    let server = Server::new(200, JOB);
    for (due, body) in [
        (None, "{}"),
        (Some(None), r#"{"due":null}"#),
        (Some(Some("today".to_owned())), r#"{"due":"today"}"#),
    ] {
        let update = JobsUpdateRequest { due, title: None };
        now(server.client().jobs_update(7, &update)).unwrap();
        assert_eq!(server.sent().body.unwrap(), body.as_bytes());
        assert_eq!(
            serde_json::from_str::<JobsUpdateRequest>(body).unwrap(),
            update
        );
    }
}

#[test]
fn an_error_keeps_its_status_whatever_its_body_is() {
    for (body, title) in [
        ("<html>Bad gateway</html>", None),
        ("", None),
        (r#"{"title":"cut"#, None),
        (r#"{"title":"Slow down","status":502}"#, Some("Slow down")),
    ] {
        let server = Server::new(502, body);
        let error = now(server.client().jobs_delete(7)).unwrap_err();
        assert_eq!(error.status(), Some(502));
        let Error::Status {
            problem, headers, ..
        } = error
        else {
            panic!("got {error:?}")
        };
        assert_eq!(problem.and_then(|p| p.title).as_deref(), title);
        assert_eq!(headers.get("Retry-After"), Some("7"));
    }
    let server = Server::new(200, "<html>Sign in</html>");
    let error = now(server
        .client()
        .jobs_update(7, &JobsUpdateRequest::default()));
    assert!(
        matches!(error, Err(Error::Body { status: 200, .. })),
        "{error:?}"
    );
    let server = Server::new(0, "");
    let error = now(server.client().jobs_delete(7)).unwrap_err();
    assert!(matches!(error, Error::Transport(_)), "{error:?}");
    let server = Server::new(204, "");
    assert_eq!(now(server.client().jobs_delete(7)).unwrap().status, 204);
}
