//! Query registry: in memory only, since server start (not persisted).

use std::collections::HashMap;

use crate::model::{
    Problem, Query, QueryDefinition, QueryId, QueryResultBatch, QueryStatus, ResultColumn,
    ShallowQuery,
};

#[derive(Debug, Clone)]
pub struct QueryEntry {
    pub id: QueryId,
    pub definition: QueryDefinition,
    pub status: QueryStatus,
    pub problems: Vec<Problem>,
    pub result: Option<Vec<QueryResultBatch>>,
}

impl QueryEntry {
    pub fn is_result_available(&self) -> bool {
        match self.status {
            QueryStatus::Completed => self.result.is_some(),
            _ => false,
        }
    }

    pub fn to_query(&self) -> Query {
        Query {
            query_id: self.id.clone(),
            status: self.status,
            is_result_available: self.is_result_available(),
            query_definition: self.definition.clone(),
        }
    }
}

#[derive(Debug, Default)]
pub struct QueryRegistry {
    queries: HashMap<QueryId, QueryEntry>,
}

impl QueryRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new query with status `CREATED` and returns its id.
    pub fn insert(&mut self, definition: QueryDefinition) -> QueryId {
        let id = uuid::Uuid::new_v4().to_string();
        let entry = QueryEntry {
            id: id.clone(),
            definition,
            status: QueryStatus::Created,
            problems: Vec::new(),
            result: None,
        };
        self.queries.insert(id.clone(), entry);
        id
    }

    pub fn get(&self, id: &str) -> Option<&QueryEntry> {
        self.queries.get(id)
    }

    /// All queries as `ShallowQuery`.
    pub fn list(&self) -> Vec<ShallowQuery> {
        self.queries
            .values()
            .map(|entry| ShallowQuery {
                query_id: entry.id.clone(),
                status: entry.status,
            })
            .collect()
    }

    pub fn set_status(&mut self, id: &str, status: QueryStatus) {
        // TODO: reconsider whether to return a Result instead of silently ignoring unknown ids
        if let Some(entry) = self.queries.get_mut(id) {
            entry.status = status;
        }
    }

    /// Sets `FAILED` and stores the problems.
    pub fn fail(&mut self, id: &str, problems: Vec<Problem>) {
        if let Some(entry) = self.queries.get_mut(id) {
            entry.status = QueryStatus::Failed;
            entry.problems = problems;
        }
    }

    /// Stores the result of a SELECT and sets `COMPLETED`.
    pub fn complete_with_result(&mut self, id: &str, result: Vec<QueryResultBatch>) {
        if let Some(entry) = self.queries.get_mut(id) {
            entry.status = QueryStatus::Completed;
            entry.result = Some(result);
        }
    }

    /// Result for `GET /result/{id}`.
    pub fn read_result(
        &mut self,
        id: &str,
        row_limit: Option<i32>,
        flush: bool,
    ) -> Result<Vec<QueryResultBatch>, ResultError> {
        let Some(entry) = self.queries.get_mut(id) else {
            return Err(ResultError::NotFound);
        };
        if !entry.is_result_available() {
            return Err(ResultError::NotAvailable);
        }
        if flush {
            let result = entry.result.take().unwrap();
            if let Some(limit) = row_limit {
                Ok(limit_rows(result, limit))
            } else {
                Ok(result)
            }
        } else {
            let result = entry.result.as_ref().unwrap().clone();
            if let Some(limit) = row_limit {
                Ok(limit_rows(result, limit))
            } else {
                Ok(result)
            }
        }
    }
}

/// Why `read_result` cannot return a result.
#[derive(Debug, PartialEq, Eq)]
pub enum ResultError {
    /// No query with this id (-> 404).
    NotFound,
    /// The query exists but has no result to return (-> 400).
    NotAvailable,
}

/// Keeps only the first `limit` rows across all batches.
fn limit_rows(batches: Vec<QueryResultBatch>, limit: i32) -> Vec<QueryResultBatch> {
    debug_assert!(limit >= 0, "rowLimit is validated in the handler");
    let mut remaining = limit;
    let mut result = Vec::new();
    for mut batch in batches {
        if remaining == 0 {
            break;
        }
        if batch.row_count <= remaining {
            remaining -= batch.row_count;
            result.push(batch);
        } else {
            for column in &mut batch.columns {
                truncate_column(column, remaining);
            }
            batch.row_count = remaining;
            result.push(batch);
            break;
        }
    }
    result
}

/// Shortens a result column to `len` values (`Vec::truncate` in every variant).
fn truncate_column(column: &mut ResultColumn, len: i32) {
    // `len` comes from `remaining`, which is never negative for a non-negative limit.
    let len = len as usize;
    match column {
        ResultColumn::Int64(values) => values.truncate(len),
        ResultColumn::Varchar(values) => values.truncate(len),
        ResultColumn::Boolean(values) => values.truncate(len),
    }
}
