//! Poem with its defaults. Same contract as every app in
//! `benchmarks/rust-frameworks` (see its README).

use poem::http::StatusCode;
use poem::listener::TcpListener;
use poem::web::{Data, Json};
use poem::{get, handler, post, EndpointExt, IntoResponse, Response, Route, Server};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::sync::Mutex;

/// The app's state: an id counter and the notes it has stored. Storing in a
/// `Mutex<HashMap>` matches the write the Seiva scaffold's in-memory
/// repository performs (`Arc<Mutex<HashMap<u128, Record>>>`).
#[derive(Default)]
struct Store {
    ids: AtomicU64,
    notes: Mutex<HashMap<u64, String>>,
}

impl Store {
    fn insert(&self, title: &str) -> u64 {
        let id = self.ids.fetch_add(1, Ordering::Relaxed) + 1;
        self.notes
            .lock()
            .expect("notes lock")
            .insert(id, title.to_owned());
        id
    }
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

#[derive(Deserialize)]
struct NewNote {
    title: String,
}

#[derive(Serialize)]
struct Note {
    id: u64,
    title: String,
}

#[derive(Serialize)]
struct ApiError {
    error: &'static str,
}

#[handler]
fn health() -> Json<Health> {
    Json(Health { status: "ok" })
}

#[handler]
fn create(Data(store): Data<&Arc<Store>>, Json(note): Json<NewNote>) -> Response {
    if note.title.trim().is_empty() {
        return Json(ApiError {
            error: "title must not be empty",
        })
        .with_status(StatusCode::UNPROCESSABLE_ENTITY)
        .into_response();
    }
    let id = store.insert(&note.title);
    Json(Note {
        id,
        title: note.title,
    })
    .with_status(StatusCode::CREATED)
    .into_response()
}

fn env_or(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn main() {
    let workers = env_or(
        "WORKERS",
        std::thread::available_parallelism().map_or(1, |n| n.get()),
    );
    let port = env_or("PORT", 18092);
    let app = Route::new()
        .at("/health", get(health))
        .at("/v1/notes", post(create))
        .data(Arc::new(Store::default()));
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("build the tokio runtime")
        .block_on(async move {
            Server::new(TcpListener::bind(format!("127.0.0.1:{port}")))
                .run(app)
                .await
                .expect("serve");
        });
}
