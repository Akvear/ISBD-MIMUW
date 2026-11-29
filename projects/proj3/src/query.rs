//! Query registry: in memory only, since server start (not persisted).

use std::collections::HashMap;

use crate::model::{
    Problem, Query, QueryDefinition, QueryId, QueryResultBatch, QueryStatus, ShallowQuery,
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
}
