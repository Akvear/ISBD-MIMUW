//! Executor: runs a query in the background and moves it through the statuses.

use std::sync::{Arc, Mutex, RwLock};

use crate::metastore::Metastore;
use crate::model::QueryId;
use crate::query::QueryRegistry;

/// Started with `tokio::spawn` right after the query is registered.
pub async fn run_query(
    queries: Arc<Mutex<QueryRegistry>>,
    metastore: Arc<RwLock<Metastore>>,
    id: QueryId,
) {
    queries
        .lock()
        .unwrap()
        .set_status(&id, crate::model::QueryStatus::Planning);

    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    queries
        .lock()
        .unwrap()
        .set_status(&id, crate::model::QueryStatus::Running);

    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    queries
        .lock()
        .unwrap()
        .set_status(&id, crate::model::QueryStatus::Completed);
}
