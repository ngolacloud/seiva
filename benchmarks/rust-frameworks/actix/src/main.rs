//! actix-web with its defaults. Same contract as every app in
//! `benchmarks/rust-frameworks` (see its README). actix runs one
//! single-threaded runtime per worker; `WORKERS` sets how many.

use actix_web::{web, App, HttpResponse, HttpServer};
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

async fn health() -> HttpResponse {
    HttpResponse::Ok().json(Health { status: "ok" })
}

async fn create(store: web::Data<Store>, note: web::Json<NewNote>) -> HttpResponse {
    let note = note.into_inner();
    if note.title.trim().is_empty() {
        return HttpResponse::UnprocessableEntity().json(ApiError {
            error: "title must not be empty",
        });
    }
    let id = store.insert(&note.title);
    HttpResponse::Created().json(Note {
        id,
        title: note.title,
    })
}

fn env_or(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    let workers = env_or(
        "WORKERS",
        std::thread::available_parallelism().map_or(1, |n| n.get()),
    );
    let port = env_or("PORT", 18091) as u16;
    let store = web::Data::new(Store::default());
    HttpServer::new(move || {
        App::new()
            .app_data(store.clone())
            .route("/health", web::get().to(health))
            .route("/v1/notes", web::post().to(create))
    })
    .workers(workers)
    .bind(("127.0.0.1", port))?
    .run()
    .await
}
