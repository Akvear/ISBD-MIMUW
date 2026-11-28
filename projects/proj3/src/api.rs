//! HTTP Endpoints for the Rest API.

use std::time::Instant;

use axum::{Json, Router, extract::State, routing::get};
use serde::Serialize;

#[derive(Clone)]
struct AppState {
    started: Instant,
}

pub fn router() -> Router {
    let state = AppState {
        started: Instant::now(),
    };
    Router::new()
        .route("/system/info", get(system_info))
        .with_state(state)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemInformation {
    interface_version: &'static str,
    version: &'static str,
    author: &'static str,
    uptime: u64,
}

async fn system_info(State(state): State<AppState>) -> Json<SystemInformation> {
    Json(SystemInformation {
        interface_version: "2.1.0",
        version: env!("CARGO_PKG_VERSION"),
        author: "Akvear",
        uptime: state.started.elapsed().as_secs(),
    })
}
