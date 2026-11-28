use std::collections::HashMap;

use crate::model::{Problem, ShallowTable, TableId, TableSchema};

#[derive(Debug, Clone)]
pub struct TableMeta {
    pub id: TableId,
    pub schema: TableSchema,
}

#[derive(Debug, Default)]
pub struct Metastore {
    tables: HashMap<TableId, TableMeta>,
}

impl Metastore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new table in the metastore. Returns the table ID on success, or a list of problems on failure.
    pub fn create_table(&mut self, schema: TableSchema) -> Result<TableId, Vec<Problem>> {
        // This does not allocate until something is pushed so it's fine to create it like this.
        let mut errors = Vec::new();
        if schema.name.is_empty() {
            errors.push(Problem::new("Table name is empty", None));
        }
        if self
            .tables
            .values()
            .any(|meta| meta.schema.name == schema.name)
        {
            errors.push(Problem::new("Table name is already taken", None));
        }
        if schema.columns.is_empty() {
            errors.push(Problem::new("Table has no columns", None));
        }
        let mut column_names = std::collections::HashSet::new();
        for column in &schema.columns {
            if column.name.is_empty() {
                errors.push(Problem::new("Column name is empty", None));
            }
            if !column_names.insert(&column.name) {
                errors.push(Problem::new(
                    "Column name is duplicated",
                    Some(column.name.clone()),
                ));
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.tables.insert(
            id.clone(),
            TableMeta {
                id: id.clone(),
                schema,
            },
        );
        Ok(id)
    }

    /// Lists all tables in the metastore as `ShallowTable` objects.
    pub fn list_tables(&self) -> Vec<ShallowTable> {
        self.tables
            .values()
            .map(|meta| ShallowTable {
                table_id: meta.id.clone(),
                name: meta.schema.name.clone(),
            })
            .collect()
    }

    pub fn get_table(&self, id: &str) -> Option<&TableMeta> {
        self.tables.get(id)
    }

    /// Removes a table from the metastore. Returns `true` if the table existed, `false` otherwise.
    pub fn drop_table(&mut self, id: &str) -> bool {
        self.tables.remove(id).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Column, LogicalColumnType, TableSchema};

    #[test]
    fn table_roundtrip() {
        let mut metastore = Metastore::new();
        let schema = TableSchema {
            name: "test".to_string(),
            columns: vec![Column {
                name: "col".to_string(),
                ty: LogicalColumnType::Int64,
            }],
        };
        let id = metastore.create_table(schema.clone()).unwrap();
        let meta = metastore.get_table(&id).unwrap();
        assert_eq!(meta.schema.name, schema.name);
        assert_eq!(meta.schema.columns.len(), schema.columns.len());

        assert!(metastore.drop_table(&id));
        assert!(!metastore.drop_table(&id));
    }

    #[test]
    fn duplicate_table_name() {
        let mut metastore = Metastore::new();
        let schema = TableSchema {
            name: "test".to_string(),
            columns: vec![Column {
                name: "col".to_string(),
                ty: LogicalColumnType::Int64,
            }],
        };
        let _ = metastore.create_table(schema.clone()).unwrap();
        let result = metastore.create_table(schema.clone());
        assert!(result.is_err());
        let errors = result.err().unwrap();
        assert!(
            errors
                .iter()
                .any(|e| e.error == "Table name is already taken")
        );
    }

    #[test]
    fn duplicate_column_name() {
        let mut metastore = Metastore::new();
        let schema = TableSchema {
            name: "test".to_string(),
            columns: vec![
                Column {
                    name: "col".to_string(),
                    ty: LogicalColumnType::Int64,
                },
                Column {
                    name: "col".to_string(),
                    ty: LogicalColumnType::Varchar,
                },
            ],
        };
        let result = metastore.create_table(schema.clone());
        assert!(result.is_err());
        let errors = result.err().unwrap();
        assert!(
            errors
                .iter()
                .any(|e| e.error == "Column name is duplicated")
        );
    }
}
