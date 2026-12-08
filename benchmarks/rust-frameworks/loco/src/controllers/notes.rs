//! The benchmark contract, written the Loco way (see the README of
//! `benchmarks/rust-frameworks`). The store is a process-wide static: the
//! same counter and `Mutex<HashMap>` write as the state of the other apps.

use axum::http::StatusCode;
use axum::Json;
use loco_rs::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

static IDS: AtomicU64 = AtomicU64::new(0);
static NOTES: LazyLock<Mutex<HashMap<u64, String>>> = LazyLock::new(Mutex::default);

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

#[derive(Deserialize)]
pub struct NewNote {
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

#[debug_handler]
async fn health() -> Result<Response> {
    format::json(Health { status: "ok" })
}

#[debug_handler]
async fn create(Json(note): Json<NewNote>) -> Result<Response> {
    if note.title.trim().is_empty() {
        return format::render()
            .status(StatusCode::UNPROCESSABLE_ENTITY)
            .json(ApiError {
                error: "title must not be empty",
            });
    }
    let id = IDS.fetch_add(1, Ordering::Relaxed) + 1;
    NOTES
        .lock()
        .expect("notes lock")
        .insert(id, note.title.clone());
    format::render().status(StatusCode::CREATED).json(Note {
        id,
        title: note.title,
    })
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/health", get(health))
        .add("/v1/notes", post(create))
}
