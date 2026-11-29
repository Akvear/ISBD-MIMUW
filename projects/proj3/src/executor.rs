//! Executor: runs a query in the background and moves it through the statuses.

use std::sync::{Arc, Mutex, RwLock};

use crate::copy::execute_copy;
use crate::metastore::Metastore;
use crate::model::{Problem, QueryId};
use crate::planner::Plan;
use crate::query::QueryRegistry;
use crate::select::execute_select;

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

    let definition = queries.lock().unwrap().get(&id).unwrap().definition.clone();
    let plan = crate::planner::plan(&definition, &metastore.read().unwrap());
    let plan = match plan {
        Ok(plan) => plan,
        Err(e) => {
            queries.lock().unwrap().fail(&id, e);
            return;
        }
    };

    queries
        .lock()
        .unwrap()
        .set_status(&id, crate::model::QueryStatus::Running);

    match plan {
        Plan::Copy(copy_plan) => {
            let file_name = copy_plan.file_name.clone();
            let table_id = copy_plan.table_id.clone();
            let file_path = copy_plan.file_path.clone();
            match tokio::task::spawn_blocking(move || execute_copy(&copy_plan)).await {
                Ok(Ok(_rows)) => {
                    let result = metastore.write().unwrap().add_file(&table_id, file_name);
                    match result {
                        Ok(true) => {
                            queries
                                .lock()
                                .unwrap()
                                .set_status(&id, crate::model::QueryStatus::Completed);
                        }
                        Ok(false) => {
                            // Table was dropped while the query was running, remove the file and fail
                            let _ = std::fs::remove_file(&file_path);
                            queries.lock().unwrap().fail(
                                &id,
                                vec![Problem::new(
                                    "Table was dropped while the query was running",
                                )],
                            );
                        }
                        Err(io) => {
                            let _ = std::fs::remove_file(&file_path);
                            queries.lock().unwrap().fail(
                                &id,
                                vec![Problem::new(format!(
                                    "Failed to add file to metastore: {io}"
                                ))],
                            );
                        }
                    }
                }
                Ok(Err(problem)) => {
                    let _ = std::fs::remove_file(&file_path);
                    queries.lock().unwrap().fail(&id, vec![problem]);
                }
                Err(join_error) => {
                    let _ = std::fs::remove_file(&file_path);
                    queries.lock().unwrap().fail(
                        &id,
                        vec![Problem::new(format!("Query failed: {join_error}"))],
                    );
                }
            }
        }
        Plan::Select(select_plan) => {
            match tokio::task::spawn_blocking(move || execute_select(&select_plan)).await {
                Ok(Ok(result)) => {
                    queries.lock().unwrap().complete_with_result(&id, result);
                }
                Ok(Err(problem)) => {
                    queries.lock().unwrap().fail(&id, vec![problem]);
                }
                Err(join_error) => {
                    queries.lock().unwrap().fail(
                        &id,
                        vec![Problem::new(format!("Query failed: {join_error}"))],
                    );
                }
            }
        }
    }
}
