//! HTTP Endpoints for the Rest API.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{get, post, put},
};
use serde::Serialize;

use crate::metastore::{Metastore, MetastoreError};
use crate::model::{
    ErrorMessage, ExecuteQueryRequest, GetQueryResultRequest, MultipleProblemsError, Problem,
    Query, QueryId, QueryResultBatch, ShallowQuery, ShallowTable, TableId, TableSchema,
};
use crate::query::{QueryRegistry, ResultError};

#[derive(Clone)]
struct AppState {
    started: Instant,
    metastore: Arc<RwLock<Metastore>>,
    queries: Arc<Mutex<QueryRegistry>>,
}

type ApiError<T> = (StatusCode, Json<T>);

/// Body that failed to parse -> 400 + MultipleProblemsError.
fn bad_body(rejection: JsonRejection) -> ApiError<MultipleProblemsError> {
    (
        StatusCode::BAD_REQUEST,
        Json(MultipleProblemsError {
            problems: vec![Problem::new(rejection.body_text())],
        }),
    )
}

pub fn router(data_dir: PathBuf) -> Router {
    let state = AppState {
        started: Instant::now(),
        metastore: Arc::new(RwLock::new(Metastore::new(data_dir))),
        queries: Arc::new(Mutex::new(QueryRegistry::new())),
    };
    Router::new()
        .route("/system/info", get(system_info))
        .route("/tables", get(get_tables))
        .route("/table", put(create_table))
        .route("/table/{table_id}", get(get_table).delete(delete_table))
        .route("/query", post(submit_query))
        .route("/queries", get(get_queries))
        .route("/query/{query_id}", get(get_query))
        .route("/error/{query_id}", get(get_query_error))
        .route("/result/{query_id}", get(get_query_result))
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
                problems: vec![
                    Problem::new("Failed to save metastore").with_context(e.to_string()),
                ],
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

/// POST /query -> 200 + QueryId, or 400 + MultipleProblemsError.
async fn submit_query(
    State(state): State<AppState>,
    payload: Result<Json<ExecuteQueryRequest>, JsonRejection>,
) -> Result<Json<QueryId>, ApiError<MultipleProblemsError>> {
    let Json(request) = payload.map_err(bad_body)?;
    let definition = request.query_definition;
    match crate::planner::validate(&definition, &state.metastore.read().unwrap()) {
        Ok(()) => {
            let id = state.queries.lock().unwrap().insert(definition);
            let queries = Arc::clone(&state.queries);
            let metastore = Arc::clone(&state.metastore);
            let id_clone = id.clone();
            tokio::spawn(
                async move { crate::executor::run_query(queries, metastore, id_clone).await },
            );
            Ok(Json(id))
        }
        Err(problems) => Err((
            StatusCode::BAD_REQUEST,
            Json(MultipleProblemsError { problems }),
        )),
    }
}

/// GET /queries -> 200 + list of ShallowQuery.
async fn get_queries(State(state): State<AppState>) -> Json<Vec<ShallowQuery>> {
    let queries = state.queries.lock().unwrap();
    Json(queries.list())
}

/// GET /query/{id} -> 200 + Query, or 404 + ErrorMessage.
async fn get_query(
    State(state): State<AppState>,
    Path(query_id): Path<String>,
) -> Result<Json<Query>, ApiError<ErrorMessage>> {
    let queries = state.queries.lock().unwrap();
    if let Some(entry) = queries.get(&query_id) {
        Ok(Json(entry.to_query()))
    } else {
        Err((
            StatusCode::NOT_FOUND,
            Json(ErrorMessage {
                message: format!("Query {query_id} not found"),
            }),
        ))
    }
}

/// GET /error/{id} -> 200 + MultipleProblemsError,
/// 400 + ErrorMessage when the query is not FAILED, 404 when it does not exist.
async fn get_query_error(
    State(state): State<AppState>,
    Path(query_id): Path<String>,
) -> Result<Json<MultipleProblemsError>, ApiError<ErrorMessage>> {
    let queries = state.queries.lock().unwrap();
    if let Some(entry) = queries.get(&query_id) {
        if entry.status == crate::model::QueryStatus::Failed {
            Ok(Json(MultipleProblemsError {
                problems: entry.problems.clone(),
            }))
        } else {
            Err((
                StatusCode::BAD_REQUEST,
                Json(ErrorMessage {
                    message: format!("Query {query_id} is not in FAILED status"),
                }),
            ))
        }
    } else {
        Err((
            StatusCode::NOT_FOUND,
            Json(ErrorMessage {
                message: format!("Query {query_id} not found"),
            }),
        ))
    }
}

/// GET /result/{id} -> 200 + QueryResult, 404 when the query does not exist,
/// 400 when its result is not available or the body is invalid.
async fn get_query_result(
    State(state): State<AppState>,
    Path(query_id): Path<String>,
    payload: Result<Option<Json<GetQueryResultRequest>>, JsonRejection>,
) -> Result<Json<Vec<QueryResultBatch>>, ApiError<ErrorMessage>> {
    let request = match payload {
        Ok(Some(Json(request))) => request,
        Ok(None) => GetQueryResultRequest::default(),
        Err(rejection) => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(ErrorMessage {
                    message: rejection.body_text(),
                }),
            ));
        }
    };
    if let Some(limit) = request.row_limit
        && limit < 0
    {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ErrorMessage {
                message: format!("rowLimit must be non-negative, got {limit}"),
            }),
        ));
    }

    let result = state.queries.lock().unwrap().read_result(
        &query_id,
        request.row_limit,
        request.flush_result,
    );
    match result {
        Ok(batches) => Ok(Json(batches)),
        Err(ResultError::NotFound) => Err((
            StatusCode::NOT_FOUND,
            Json(ErrorMessage {
                message: format!("Query {query_id} not found"),
            }),
        )),
        Err(ResultError::NotAvailable) => Err((
            StatusCode::BAD_REQUEST,
            Json(ErrorMessage {
                message: format!("Result of query {query_id} is not available"),
            }),
        )),
    }
}
