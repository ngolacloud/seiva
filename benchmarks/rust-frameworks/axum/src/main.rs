//! Bare axum: the reference point. Same contract as every app in
//! `benchmarks/rust-frameworks` (see its README).

use axum::{extract::State, http::StatusCode, routing::get, routing::post, Json, Router};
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

async fn health() -> Json<Health> {
    Json(Health { status: "ok" })
}

async fn create(
    State(store): State<Arc<Store>>,
    Json(note): Json<NewNote>,
) -> Result<(StatusCode, Json<Note>), (StatusCode, Json<ApiError>)> {
    if note.title.trim().is_empty() {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(ApiError {
                error: "title must not be empty",
            }),
        ));
    }
    let id = store.insert(&note.title);
    Ok((
        StatusCode::CREATED,
        Json(Note {
            id,
            title: note.title,
        }),
    ))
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
    let port = env_or("PORT", 18090);
    let app = Router::new()
        .route("/health", get(health))
        .route("/v1/notes", post(create))
        .with_state(Arc::new(Store::default()));
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("build the tokio runtime")
        .block_on(async move {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", port as u16))
                .await
                .expect("bind the listen port");
            axum::serve(listener, app).await.expect("serve");
        });
}
