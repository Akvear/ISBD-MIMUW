//! Planner: checks the query against the metastore.

use std::collections::HashSet;

use crate::{
    metastore::{DataFile, Metastore},
    model::ColumnExpression,
};
use std::path::PathBuf;
use std::sync::Arc;

use crate::model::{CopyQuery, Problem, QueryDefinition, SelectQuery, TableId, TableSchema};

/// Checks everything that can be checked without reading files.
/// Collect all problems at once, like in `create_table`.
pub fn validate(definition: &QueryDefinition, metastore: &Metastore) -> Result<(), Vec<Problem>> {
    let problems = match definition {
        QueryDefinition::Copy(copy) => validate_copy(copy, metastore),
        QueryDefinition::Select(select) => validate_select(select, metastore),
    };
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

#[derive(Debug, Clone)]
pub enum Plan {
    Copy(CopyPlan),
    Select(SelectPlan),
}

#[derive(Debug, Clone)]
pub struct SelectPlan {
    /// Snapshot of the table's data files at planning time.
    pub files: Vec<Arc<DataFile>>,
    /// Projection: `columns[i]` = index of the table column returned as result column `i`
    pub columns: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct CopyPlan {
    pub table_id: TableId,
    /// Snapshot of the table schema at planning time.
    pub schema: TableSchema,
    /// `mapping[i]` = index of the table column that receives CSV column `i`.
    pub mapping: Vec<usize>,
    pub source: PathBuf,
    pub has_header: bool,
    /// Whether CSV rows may have more fields than `mapping.len()` (the extra ones,
    /// at the end of the row, are skipped).
    pub allow_extra_fields: bool,
    pub file_name: String,
    pub file_path: PathBuf,
}

/// Builds the plan. Called by the executor in the PLANNING phase.
///
/// Validation is repeated here on purpose: between `POST /query` and planning
/// something might have changed in the metadata.
pub fn plan(definition: &QueryDefinition, metastore: &Metastore) -> Result<Plan, Vec<Problem>> {
    match definition {
        QueryDefinition::Copy(copy) => plan_copy(copy, metastore).map(Plan::Copy),
        QueryDefinition::Select(select) => plan_select(select, metastore).map(Plan::Select),
    }
}

fn plan_copy(copy: &CopyQuery, metastore: &Metastore) -> Result<CopyPlan, Vec<Problem>> {
    let problems = validate_copy(copy, metastore);
    if !problems.is_empty() {
        return Err(problems);
    }
    let table_meta = metastore
        .find_table_by_name(&copy.destination_table_name)
        .expect("table must exist after validation");
    let mapping = if let Some(columns) = &copy.destination_columns {
        columns
            .iter()
            .map(|col| {
                table_meta
                    .schema
                    .columns
                    .iter()
                    .position(|c| c.name == *col)
                    .expect("column must exist after validation")
            })
            .collect()
    } else {
        (0..table_meta.schema.columns.len()).collect()
    };
    let file_name = metastore.new_file_name();
    let file_path = metastore.file_path(&file_name);
    Ok(CopyPlan {
        table_id: table_meta.id.clone(),
        schema: table_meta.schema.clone(),
        mapping,
        source: PathBuf::from(&copy.source_filepath),
        has_header: copy.does_csv_contain_header,
        allow_extra_fields: copy.destination_columns.is_some(),
        file_name,
        file_path,
    })
}

fn plan_select(select: &SelectQuery, metastore: &Metastore) -> Result<SelectPlan, Vec<Problem>> {
    let problems = validate_select(select, metastore);
    if !problems.is_empty() {
        return Err(problems);
    }
    let mut columns = Vec::with_capacity(select.column_clauses.len());
    let table_name =
        if let Some(ColumnExpression::ColumnReference(expr)) = &select.column_clauses.first() {
            expr.table_name.clone().unwrap()
        } else {
            // validation ensures each column expression has a valid table name
            unreachable!()
        };
    let table_meta = metastore.find_table_by_name(&table_name).unwrap();
    for expression in &select.column_clauses {
        match expression {
            ColumnExpression::ColumnReference(expr) => {
                let position = table_meta
                    .schema
                    .columns
                    .iter()
                    .position(|c| c.name == expr.column_name)
                    .expect("column must exist after validation");
                columns.push(position);
            }
            // unreachable after validation
            _ => {}
        }
    }

    let files = table_meta.files.clone();

    Ok(SelectPlan { files, columns })
}

/// COPY
fn validate_copy(copy: &CopyQuery, metastore: &Metastore) -> Vec<Problem> {
    let mut problems = Vec::new();
    if let Some(table_meta) = metastore.find_table_by_name(&copy.destination_table_name) {
        if let Some(columns) = &copy.destination_columns {
            let mut seen = std::collections::HashSet::new();
            for col in columns {
                if !table_meta.schema.columns.iter().any(|c| c.name == *col) {
                    problems.push(Problem::new(format!(
                        "Column {col} does not exist in table"
                    )));
                }
                if !seen.insert(col) {
                    problems.push(Problem::new(format!(
                        "Duplicate column {col} in destinationColumns"
                    )));
                }
            }
            // Since .klk does not have NULLs, every column in the table must be covered by destinationColumns.
            for column in &table_meta.schema.columns {
                if !seen.contains(&column.name) {
                    problems.push(Problem::new(format!(
                        "Column {} has no source in destinationColumns",
                        column.name
                    )));
                }
            }
        }
    } else {
        problems.push(Problem::new(format!(
            "Table {} does not exist",
            copy.destination_table_name
        )));
    }
    problems
}

/// SELECT (`SELECT cols FROM t`):
fn validate_select(select: &SelectQuery, metastore: &Metastore) -> Vec<Problem> {
    let mut problems = Vec::new();
    if select.where_clause.is_some()
        || select.limit_clause.is_some()
        || select.order_by_clause.is_some()
    {
        problems.push(Problem::new(
            "WHERE/LIMIT/ORDER BY clause is not supported in project 3".to_string(),
        ));
    }
    if select.column_clauses.is_empty() {
        problems.push(Problem::new(
            "SELECT must have at least one column".to_string(),
        ));
    } else {
        let mut table_set = HashSet::new();
        for expression in &select.column_clauses {
            match &expression {
                crate::model::ColumnExpression::ColumnReference(expression) => {
                    let column_name = &expression.column_name;
                    let table_name = &expression.table_name;
                    if let Some(table_name) = table_name {
                        table_set.insert(table_name);
                        if let Some(table_meta) = metastore.find_table_by_name(table_name) {
                            if !table_meta
                                .schema
                                .columns
                                .iter()
                                .any(|c| c.name == *column_name)
                            {
                                problems.push(Problem::new(format!(
                                    "Column {column_name} does not exist in table {table_name}"
                                )));
                            }
                        } else {
                            problems
                                .push(Problem::new(format!("Table {table_name} does not exist")));
                        }
                    } else {
                        problems.push(Problem::new("Table name is required in SELECT".to_string()));
                    }
                }
                _ => {
                    problems.push(Problem::new("Unsupported expression in SELECT".to_string()));
                }
            }
        }
        if table_set.len() > 1 {
            problems.push(Problem::new(
                "SELECT must reference only one table".to_string(),
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        Column, ColumnExpression, ColumnReferenceExpression, LogicalColumnType, TableSchema,
    };

    /// Metastore with tables `people(id INT64, name VARCHAR)` and `other(x INT64)`.
    /// `TempDir` is returned so the directory lives as long as the test.
    fn metastore() -> (tempfile::TempDir, Metastore) {
        let dir = tempfile::tempdir().unwrap();
        let mut metastore = Metastore::new(dir.path().to_path_buf());
        let column = |name: &str, ty| Column {
            name: name.to_string(),
            ty,
        };
        metastore
            .create_table(TableSchema {
                name: "people".to_string(),
                columns: vec![
                    column("id", LogicalColumnType::Int64),
                    column("name", LogicalColumnType::Varchar),
                ],
            })
            .unwrap();
        metastore
            .create_table(TableSchema {
                name: "other".to_string(),
                columns: vec![column("x", LogicalColumnType::Int64)],
            })
            .unwrap();
        (dir, metastore)
    }

    /// COPY from `/data/a.csv` into `table`, optionally with `destinationColumns`.
    fn copy(table: &str, destination_columns: Option<&[&str]>) -> QueryDefinition {
        QueryDefinition::Copy(CopyQuery {
            source_filepath: "/data/a.csv".to_string(),
            destination_table_name: table.to_string(),
            destination_columns: destination_columns
                .map(|cols| cols.iter().map(|c| c.to_string()).collect()),
            does_csv_contain_header: false,
        })
    }

    /// Column reference `table.column`.
    fn col(table: &str, column: &str) -> ColumnExpression {
        ColumnExpression::ColumnReference(ColumnReferenceExpression {
            table_name: Some(table.to_string()),
            column_name: column.to_string(),
        })
    }

    /// `SELECT <columns>` without any other clauses.
    fn select(columns: Vec<ColumnExpression>) -> SelectQuery {
        SelectQuery {
            column_clauses: columns,
            where_clause: None,
            order_by_clause: None,
            limit_clause: None,
        }
    }

    #[test]
    fn copy_valid() {
        let (_dir, m) = metastore();
        assert!(validate(&copy("people", None), &m).is_ok());
        assert!(validate(&copy("people", Some(&["name", "id"])), &m).is_ok());
    }

    #[test]
    fn copy_unknown_table() {
        let (_dir, m) = metastore();
        assert!(validate(&copy("nope", None), &m).is_err());
    }

    #[test]
    fn copy_bad_destination_columns() {
        let (_dir, m) = metastore();
        let problems =
            validate(&copy("people", Some(&["id", "id", "nonexistent"])), &m).unwrap_err();
        // duplicate `id` + unknown `nonexistent` + `name` not covered, reported together
        assert_eq!(problems.len(), 3);
    }

    #[test]
    fn copy_destination_columns_must_cover_table() {
        let (_dir, m) = metastore();
        assert!(validate(&copy("people", Some(&["id"])), &m).is_err());
    }

    #[test]
    fn select_valid() {
        let (_dir, m) = metastore();
        let query = select(vec![col("people", "name"), col("people", "id")]);
        assert!(validate(&QueryDefinition::Select(query), &m).is_ok());
    }

    #[test]
    fn select_unknown_table_or_column() {
        let (_dir, m) = metastore();
        let without_table = ColumnExpression::ColumnReference(ColumnReferenceExpression {
            table_name: None,
            column_name: "id".to_string(),
        });
        for columns in [
            vec![col("nope", "id")],
            vec![col("people", "nope")],
            vec![without_table],
            vec![],
        ] {
            let query = QueryDefinition::Select(select(columns));
            assert!(validate(&query, &m).is_err(), "{query:?}");
        }
    }

    #[test]
    fn select_multiple_tables() {
        let (_dir, m) = metastore();
        let query = select(vec![col("people", "id"), col("other", "x")]);
        assert!(validate(&QueryDefinition::Select(query), &m).is_err());
    }

    #[test]
    fn plan_copy_mapping() {
        let (_dir, m) = metastore();
        if let Plan::Copy(copy_plan) = plan(&copy("people", None), &m).unwrap() {
            assert_eq!(copy_plan.mapping, vec![0, 1]);
        } else {
            panic!("expected COPY plan");
        }
        if let Plan::Copy(copy_plan) = plan(&copy("people", Some(&["name", "id"])), &m).unwrap() {
            assert_eq!(copy_plan.mapping, vec![1, 0]);
        } else {
            panic!("expected COPY plan");
        }
        assert!(plan(&copy("nope", None), &m).is_err());
    }

    #[test]
    fn plan_select() {
        let (_dir, mut m) = metastore();
        let query = select(vec![col("people", "name"), col("people", "id")]);
        if let Plan::Select(select_plan) =
            plan(&QueryDefinition::Select(query.clone()), &m).unwrap()
        {
            assert_eq!(select_plan.columns, vec![1, 0]);
            assert!(select_plan.files.is_empty());
        } else {
            panic!("expected SELECT plan");
        }

        let id = m.find_table_by_name("people").unwrap().id.clone();
        assert!(m.add_file(&id, "a.klk".into()).unwrap());
        if let Plan::Select(select_plan) = plan(&QueryDefinition::Select(query), &m).unwrap() {
            assert_eq!(select_plan.files.len(), 1);
            assert_eq!(select_plan.files[0].path(), m.file_path("a.klk"));
        } else {
            panic!("expected SELECT plan");
        }
    }
}
