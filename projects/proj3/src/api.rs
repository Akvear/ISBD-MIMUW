//! HTTP Endpoints for the Rest API.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{get, put},
};
use serde::Serialize;

use crate::metastore::{Metastore, MetastoreError};
use crate::model::{
    ErrorMessage, MultipleProblemsError, Problem, ShallowTable, TableId, TableSchema,
};

#[derive(Clone)]
struct AppState {
    started: Instant,
    metastore: Arc<RwLock<Metastore>>,
}

type ApiError<T> = (StatusCode, Json<T>);

/// Body that failed to parse -> 400 + MultipleProblemsError.
fn bad_body(rejection: JsonRejection) -> ApiError<MultipleProblemsError> {
    (
        StatusCode::BAD_REQUEST,
        Json(MultipleProblemsError {
            problems: vec![Problem::new(rejection.body_text(), None)],
        }),
    )
}

pub fn router(data_dir: PathBuf) -> Router {
    let state = AppState {
        started: Instant::now(),
        metastore: Arc::new(RwLock::new(Metastore::new(data_dir))),
    };
    Router::new()
        .route("/system/info", get(system_info))
        .route("/tables", get(get_tables))
        .route("/table", put(create_table))
        .route("/table/{table_id}", get(get_table).delete(delete_table))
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

/// GET /tables -> 200 + ShallowTable list.
async fn get_tables(State(state): State<AppState>) -> Json<Vec<ShallowTable>> {
    let metastore = state.metastore.read().unwrap();
    let tables = metastore.list_tables();
    Json(tables)
}

/// GET /table/{id} -> 200 + TableSchema, or 404 + ErrorMessage.
async fn get_table(
    State(state): State<AppState>,
    Path(table_id): Path<String>,
) -> Result<Json<TableSchema>, ApiError<ErrorMessage>> {
    let metastore = state.metastore.read().unwrap();
    if let Some(meta) = metastore.get_table(&table_id) {
        Ok(Json(meta.schema.clone()))
    } else {
        Err((
            StatusCode::NOT_FOUND,
            Json(ErrorMessage {
                message: format!("Table {table_id} not found"),
            }),
        ))
    }
}

/// PUT /table -> 200 + id, or 400 + MultipleProblemsError.
async fn create_table(
    State(state): State<AppState>,
    payload: Result<Json<TableSchema>, JsonRejection>,
) -> Result<Json<TableId>, ApiError<MultipleProblemsError>> {
    let Json(schema) = payload.map_err(bad_body)?;
    let mut metastore = state.metastore.write().unwrap();
    match metastore.create_table(schema) {
        Ok(id) => Ok(Json(id)),
        Err(MetastoreError::Invalid(problems)) => Err((
            StatusCode::BAD_REQUEST,
            Json(MultipleProblemsError { problems }),
        )),
        Err(MetastoreError::Io(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(MultipleProblemsError {
                problems: vec![Problem::new(
                    "Failed to save metastore",
                    Some(e.to_string()),
                )],
            }),
        )),
    }
}

/// DELETE /table/{id} -> 200, or 404 + ErrorMessage.
async fn delete_table(
    State(state): State<AppState>,
    Path(table_id): Path<String>,
) -> Result<StatusCode, ApiError<ErrorMessage>> {
    let mut metastore = state.metastore.write().unwrap();
    match metastore.drop_table(&table_id) {
        Ok(true) => Ok(StatusCode::OK),
        Ok(false) => Err((
            StatusCode::NOT_FOUND,
            Json(ErrorMessage {
                message: format!("Table {table_id} not found"),
            }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorMessage {
                message: format!("Failed to save metastore: {e}"),
            }),
        )),
    }
}
