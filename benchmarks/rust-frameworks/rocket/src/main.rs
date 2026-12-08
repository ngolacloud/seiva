//! Rocket 0.5 with its release-profile defaults (log level `critical`).
//! Same contract as every app in `benchmarks/rust-frameworks` (see its
//! README). Rocket runs on the tokio runtime built here, so `WORKERS` is
//! applied exactly as for the other tokio-based apps.

use rocket::serde::json::Json;
use rocket::{get, post, routes, Responder, State};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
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

#[derive(Responder)]
enum Created {
    #[response(status = 201)]
    Created(Json<Note>),
    #[response(status = 422)]
    Invalid(Json<ApiError>),
}

#[get("/health")]
fn health() -> Json<Health> {
    Json(Health { status: "ok" })
}

#[post("/v1/notes", format = "json", data = "<note>")]
fn create(store: &State<Store>, note: Json<NewNote>) -> Created {
    let note = note.into_inner();
    if note.title.trim().is_empty() {
        return Created::Invalid(Json(ApiError {
            error: "title must not be empty",
        }));
    }
    let id = store.insert(&note.title);
    Created::Created(Json(Note {
        id,
        title: note.title,
    }))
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
    let port = env_or("PORT", 18093);
    let figment = rocket::Config::figment()
        .merge(("address", "127.0.0.1"))
        .merge(("port", port as u16))
        .merge(("workers", workers));
    let server = rocket::custom(figment)
        .manage(Store::default())
        .mount("/", routes![health, create]);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("build the tokio runtime")
        .block_on(async move {
            server.launch().await.expect("serve");
        });
}
