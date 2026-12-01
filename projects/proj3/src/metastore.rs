use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::model::{Problem, ShallowTable, TableId, TableSchema};

#[derive(Debug, Clone)]
pub struct TableMeta {
    pub id: TableId,
    pub schema: TableSchema,
    /// Data files of the table. Shared with running SELECTs.
    pub files: Vec<Arc<DataFile>>,
}

/// One `.klk` data file of a table.
///
/// Dropping a table must not break SELECTs that are already running
/// so its files are not deleted right away.
#[derive(Debug)]
pub struct DataFile {
    name: String,
    path: PathBuf,
    /// Set by `drop_table`; checked in `Drop`.
    deleted: AtomicBool,
}

impl DataFile {
    pub fn new(name: String, path: PathBuf) -> Self {
        Self {
            name,
            path,
            deleted: AtomicBool::new(false),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Delete the file from disk once nobody uses it any more.
    fn mark_deleted(&self) {
        self.deleted.store(true, Ordering::Relaxed);
    }
}

impl Drop for DataFile {
    fn drop(&mut self) {
        if *self.deleted.get_mut() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// `TableMeta` as stored in `metastore.json`: files as plain names.
#[derive(serde::Deserialize, serde::Serialize)]
struct StoredTable {
    id: TableId,
    schema: TableSchema,
    #[serde(default)]
    files: Vec<String>,
}

/// Error of an operation that modifies the metastore.
#[derive(Debug)]
pub enum MetastoreError {
    /// Invalid request (-> 400).
    Invalid(Vec<Problem>),
    /// IO issue (-> 500).
    Io(io::Error),
}

impl From<io::Error> for MetastoreError {
    fn from(e: io::Error) -> Self {
        MetastoreError::Io(e)
    }
}

#[derive(Debug, Default)]
pub struct Metastore {
    tables: HashMap<TableId, TableMeta>,
    data_dir: PathBuf,
    metastore_file: PathBuf,
}

impl Metastore {
    pub fn new(data_dir: PathBuf) -> Self {
        let metastore_file = data_dir.join("metastore.json");
        let tables = if !metastore_file.exists() {
            std::fs::write(&metastore_file, "{}").expect("failed to create metastore.json");
            HashMap::new()
        } else {
            // Load the metastore from the file if exists
            let data =
                std::fs::read_to_string(&metastore_file).expect("failed to read metastore.json");
            let stored: HashMap<TableId, StoredTable> =
                serde_json::from_str(&data).unwrap_or_else(|e| {
                    panic!(
                        "failed to parse {}: {e} (fix or remove the file)",
                        metastore_file.display()
                    );
                });
            stored
                .into_iter()
                .map(|(id, table)| {
                    let files = table
                        .files
                        .into_iter()
                        .map(|name| {
                            let path = data_dir.join(&name);
                            Arc::new(DataFile::new(name, path))
                        })
                        .collect();
                    let meta = TableMeta {
                        id: table.id,
                        schema: table.schema,
                        files,
                    };
                    (id, meta)
                })
                .collect()
        };

        let metastore = Self {
            tables,
            data_dir,
            metastore_file,
        };
        metastore.remove_orphan_files();
        metastore
    }

    /// Removes `.klk` files that no table references.
    fn remove_orphan_files(&self) {
        let referenced: HashSet<&str> = self
            .tables
            .values()
            .flat_map(|meta| meta.files.iter().map(|f| f.name()))
            .collect();
        let entries = match std::fs::read_dir(&self.data_dir) {
            Ok(entries) => entries,
            Err(e) => {
                eprintln!("failed to list {}: {e}", self.data_dir.display());
                return;
            }
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.ends_with(".klk") && !referenced.contains(name) {
                if let Err(e) = std::fs::remove_file(entry.path()) {
                    eprintln!("failed to remove orphan file {name}: {e}");
                }
            }
        }
    }

    /// Creates a new table in the metastore. Returns the table ID on success, or a list of problems on failure.
    pub fn create_table(&mut self, schema: TableSchema) -> Result<TableId, MetastoreError> {
        // This does not allocate until something is pushed so it's fine to create it like this.
        let mut errors = Vec::new();
        if schema.name.is_empty() {
            errors.push(Problem::new("Table name is empty"));
        }
        if self
            .tables
            .values()
            .any(|meta| meta.schema.name == schema.name)
        {
            errors.push(Problem::new("Table name is already taken"));
        }
        if schema.columns.is_empty() {
            errors.push(Problem::new("Table has no columns"));
        }
        let mut column_names = std::collections::HashSet::new();
        for column in &schema.columns {
            if column.name.is_empty() {
                errors.push(Problem::new("Column name is empty"));
            }
            if !column_names.insert(&column.name) {
                errors.push(
                    Problem::new("Column name is duplicated").with_context(column.name.clone()),
                );
            }
        }
        if !errors.is_empty() {
            return Err(MetastoreError::Invalid(errors));
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.tables.insert(
            id.clone(),
            TableMeta {
                id: id.clone(),
                schema,
                files: Vec::new(),
            },
        );
        // Rollback if save fails
        if let Err(e) = self.save() {
            self.tables.remove(&id);
            return Err(e.into());
        }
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

    /// Looks up a table by its name.
    pub fn find_table_by_name(&self, name: &str) -> Option<&TableMeta> {
        self.tables.values().find(|meta| meta.schema.name == name)
    }

    /// Marks a table for deletion in the metastore. Returns `true` if the table existed, `false` otherwise.
    pub fn drop_table(&mut self, id: &str) -> io::Result<bool> {
        let Some(meta) = self.tables.remove(id) else {
            return Ok(false);
        };
        if let Err(e) = self.save() {
            self.tables.insert(meta.id.clone(), meta);
            return Err(e);
        }
        for file in &meta.files {
            file.mark_deleted();
        }
        Ok(true)
    }

    pub fn new_file_name(&self) -> String {
        format!("{}.klk", uuid::Uuid::new_v4())
    }

    /// Full path of a data file: `data_dir` + name.
    pub fn file_path(&self, name: &str) -> PathBuf {
        PathBuf::from(&self.data_dir).join(name)
    }

    /// Registers a finished data file in table `id` and saves the metastore.
    /// This is the COPY "commit": only after it do SELECTs see the new data.
    pub fn add_file(&mut self, id: &str, name: String) -> io::Result<bool> {
        let Some(meta) = self.tables.get_mut(id) else {
            return Ok(false);
        };
        let path = self.data_dir.join(&name);
        meta.files.push(Arc::new(DataFile::new(name, path)));
        if let Err(e) = self.save() {
            if let Some(meta) = self.tables.get_mut(id) {
                meta.files.pop();
            }
            return Err(e);
        }
        Ok(true)
    }

    /// Atomically writes the metastore to disk: write to a temporary file, then `rename`.
    fn save(&self) -> io::Result<()> {
        let tmp = self.metastore_file.with_extension("json.tmp");
        let stored: HashMap<&TableId, StoredTable> = self
            .tables
            .iter()
            .map(|(id, meta)| {
                let table = StoredTable {
                    id: meta.id.clone(),
                    schema: meta.schema.clone(),
                    files: meta.files.iter().map(|f| f.name().to_string()).collect(),
                };
                (id, table)
            })
            .collect();
        let data = serde_json::to_vec_pretty(&stored)?;
        let mut file = std::fs::File::create(&tmp)?;
        io::Write::write_all(&mut file, &data)?;
        file.sync_all()?;
        std::fs::rename(&tmp, &self.metastore_file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Column, LogicalColumnType, TableSchema};

    #[test]
    fn table_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut metastore = Metastore::new(dir.path().to_path_buf());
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

        assert!(metastore.drop_table(&id).unwrap());
        assert!(!metastore.drop_table(&id).unwrap());
    }

    #[test]
    fn duplicate_table_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut metastore = Metastore::new(dir.path().to_path_buf());
        let schema = TableSchema {
            name: "test".to_string(),
            columns: vec![Column {
                name: "col".to_string(),
                ty: LogicalColumnType::Int64,
            }],
        };
        let _ = metastore.create_table(schema.clone()).unwrap();
        let Err(MetastoreError::Invalid(errors)) = metastore.create_table(schema.clone()) else {
            panic!("expected validation error");
        };
        assert!(
            errors
                .iter()
                .any(|e| e.error == "Table name is already taken")
        );
    }

    #[test]
    fn duplicate_column_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut metastore = Metastore::new(dir.path().to_path_buf());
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
        let Err(MetastoreError::Invalid(errors)) = metastore.create_table(schema.clone()) else {
            panic!("expected validation error");
        };
        assert!(
            errors
                .iter()
                .any(|e| e.error == "Column name is duplicated")
        );
    }

    #[test]
    fn survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let schema = TableSchema {
            name: "test".to_string(),
            columns: vec![Column {
                name: "col".to_string(),
                ty: LogicalColumnType::Int64,
            }],
        };
        let mut metastore = Metastore::new(dir.path().to_path_buf());
        let kept = metastore.create_table(schema.clone()).unwrap();
        let dropped = metastore
            .create_table(TableSchema {
                name: "other".to_string(),
                ..schema.clone()
            })
            .unwrap();
        metastore.drop_table(&dropped).unwrap();

        let reopened = Metastore::new(dir.path().to_path_buf());
        assert_eq!(reopened.get_table(&kept).unwrap().schema, schema);
        assert!(reopened.get_table(&dropped).is_none());
    }

    #[test]
    fn reopen_removes_orphan_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut metastore = Metastore::new(dir.path().to_path_buf());
        let id = metastore
            .create_table(TableSchema {
                name: "test".to_string(),
                columns: vec![Column {
                    name: "col".to_string(),
                    ty: LogicalColumnType::Int64,
                }],
            })
            .unwrap();
        std::fs::write(dir.path().join("kept.klk"), "").unwrap();
        metastore.add_file(&id, "kept.klk".to_string()).unwrap();
        std::fs::write(dir.path().join("orphan.klk"), "").unwrap();
        drop(metastore);

        Metastore::new(dir.path().to_path_buf());
        assert!(dir.path().join("kept.klk").exists());
        assert!(!dir.path().join("orphan.klk").exists());
        assert!(dir.path().join("metastore.json").exists());
    }

    #[test]
    fn find_table_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut metastore = Metastore::new(dir.path().to_path_buf());
        let schema = TableSchema {
            name: "test".to_string(),
            columns: vec![Column {
                name: "col".to_string(),
                ty: LogicalColumnType::Int64,
            }],
        };
        let id = metastore.create_table(schema.clone()).unwrap();
        let meta = metastore.find_table_by_name("test").unwrap();
        assert_eq!(meta.id, id);
        assert!(metastore.find_table_by_name("nonexistent").is_none());
    }

    #[test]
    fn add_file_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let mut metastore = Metastore::new(dir.path().to_path_buf());
        let id = metastore
            .create_table(TableSchema {
                name: "test".to_string(),
                columns: vec![Column {
                    name: "col".to_string(),
                    ty: LogicalColumnType::Int64,
                }],
            })
            .unwrap();
        let name = metastore.new_file_name();
        assert!(metastore.add_file(&id, name.clone()).unwrap());

        let reopened = Metastore::new(dir.path().to_path_buf());
        let files = &reopened.get_table(&id).unwrap().files;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name(), name);
        assert_eq!(files[0].path(), dir.path().join(&name));
    }

    /// Table with one data file that really exists on disk.
    fn table_with_file(metastore: &mut Metastore) -> (TableId, PathBuf) {
        let id = metastore
            .create_table(TableSchema {
                name: "test".to_string(),
                columns: vec![Column {
                    name: "col".to_string(),
                    ty: LogicalColumnType::Int64,
                }],
            })
            .unwrap();
        let name = metastore.new_file_name();
        let path = metastore.file_path(&name);
        std::fs::write(&path, b"data").unwrap();
        assert!(metastore.add_file(&id, name).unwrap());
        (id, path)
    }

    #[test]
    fn drop_table_deletes_unused_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut metastore = Metastore::new(dir.path().to_path_buf());
        let (id, path) = table_with_file(&mut metastore);

        assert!(metastore.drop_table(&id).unwrap());
        assert!(!path.exists());
    }

    #[test]
    fn dropped_file_lives_while_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let mut metastore = Metastore::new(dir.path().to_path_buf());
        let (id, path) = table_with_file(&mut metastore);
        // Mimic SELECT: keep a clone of the file's `Arc`.
        let in_use = Arc::clone(&metastore.get_table(&id).unwrap().files[0]);

        assert!(metastore.drop_table(&id).unwrap());
        assert!(path.exists(), "a running query still reads the file");

        drop(in_use); // the query finished
        assert!(!path.exists());
    }

    #[test]
    fn add_file_unknown_table() {
        let dir = tempfile::tempdir().unwrap();
        let mut metastore = Metastore::new(dir.path().to_path_buf());
        assert!(!metastore.add_file("nope", "a.klk".to_string()).unwrap());
    }
}
