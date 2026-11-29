//! COPY execution: CSV -> a new `.klk` file, according to a `CopyPlan`.

use std::fs::File;
use std::sync::Arc;

use klakier::batch::{Batch, MAX_BATCH_SIZE};
use klakier::column::{Column, Varchar};
use klakier::file::FileWriter;
use klakier::schema::{DataType, Schema, TableColumn};

use crate::model::{LogicalColumnType, Problem, TableSchema};
use crate::planner::CopyPlan;

pub fn to_data_type(ty: LogicalColumnType) -> DataType {
    match ty {
        LogicalColumnType::Int64 => DataType::Int64,
        LogicalColumnType::Varchar => DataType::Varchar,
        LogicalColumnType::Boolean => DataType::Bool,
    }
}

pub fn to_klakier_schema(schema: &TableSchema) -> Arc<Schema> {
    let mut columns = Vec::with_capacity(schema.columns.len());
    for column in &schema.columns {
        let data_type = to_data_type(column.ty);
        let table_column = TableColumn::new(column.name.clone(), data_type);
        columns.push(table_column);
    }
    let klakier_schema = Schema::new(columns);
    Arc::new(klakier_schema)
}

/// Values of one table column collected until the batch is full.
enum ColumnBuffer {
    Int64(Vec<i64>),
    Varchar(Varchar),
    Bool(Vec<bool>),
}

impl ColumnBuffer {
    fn new(ty: LogicalColumnType) -> Self {
        match ty {
            LogicalColumnType::Int64 => ColumnBuffer::Int64(Vec::with_capacity(MAX_BATCH_SIZE)),
            LogicalColumnType::Varchar => ColumnBuffer::Varchar(Varchar::new()),
            LogicalColumnType::Boolean => ColumnBuffer::Bool(Vec::with_capacity(MAX_BATCH_SIZE)),
        }
    }

    /// Parses one CSV field and appends it.
    fn push(&mut self, field: &str) -> Result<(), String> {
        match self {
            ColumnBuffer::Int64(vec) => {
                let value = field
                    .trim()
                    .parse::<i64>()
                    .map_err(|e| format!("Invalid INT64 value: {e}"))?;
                vec.push(value);
                Ok(())
            }
            ColumnBuffer::Varchar(varchar) => {
                varchar.push(field.as_bytes());
                Ok(())
            }
            ColumnBuffer::Bool(vec) => {
                vec.push(parse_bool(field)?);
                Ok(())
            }
        }
    }

    /// Takes the collected values as a klakier `Column`, leaving the buffer empty.
    fn take(&mut self) -> Column {
        match self {
            ColumnBuffer::Int64(vec) => Column::Int64(std::mem::take(vec)),
            ColumnBuffer::Bool(vec) => Column::Bool(std::mem::take(vec)),
            ColumnBuffer::Varchar(varchar) => {
                let new_varchar = Varchar::new();
                let old_varchar = std::mem::replace(varchar, new_varchar);
                Column::Varchar(old_varchar)
            }
        }
    }

    fn len(&self) -> usize {
        match self {
            ColumnBuffer::Int64(vec) => vec.len(),
            ColumnBuffer::Varchar(varchar) => varchar.len(),
            ColumnBuffer::Bool(vec) => vec.len(),
        }
    }
}

fn parse_bool(field: &str) -> Result<bool, String> {
    let field = field.trim();
    if field.eq_ignore_ascii_case("true") {
        Ok(true)
    } else if field.eq_ignore_ascii_case("false") {
        Ok(false)
    } else {
        Err(format!(
            "Invalid BOOLEAN value: {field:?} (expected true or false)"
        ))
    }
}

/// Runs the COPY and returns the number of written rows.
///
/// Reads the CSV row by row into per-column buffers and writes a batch every
/// `MAX_BATCH_SIZE` rows, so at most one batch is kept in memory.
pub fn execute_copy(plan: &CopyPlan) -> Result<u64, Problem> {
    let schema = to_klakier_schema(&plan.schema);
    let mut csv_reader = csv::ReaderBuilder::new()
        .has_headers(plan.has_header)
        .flexible(true)
        .from_path(&plan.source)?;

    let mut writer = FileWriter::new(File::create(&plan.file_path)?, Arc::clone(&schema))?;

    // One buffer per table column, reused for every batch.
    let mut buffers: Vec<ColumnBuffer> = plan
        .schema
        .columns
        .iter()
        .map(|col| ColumnBuffer::new(col.ty))
        .collect();
    let mut rows: u64 = 0;

    for record in csv_reader.records() {
        let record = record?;

        if record.len() < plan.mapping.len()
            || (record.len() > plan.mapping.len() && !plan.allow_extra_fields)
        {
            return Err(Problem::new(format!(
                "Row has {} fields, expected {}",
                record.len(),
                plan.mapping.len()
            ))
            .with_context(line(record.position())));
        }
        for (i, &target) in plan.mapping.iter().enumerate() {
            buffers[target].push(&record[i]).map_err(|e| {
                let column = &plan.schema.columns[target].name;
                Problem::new(format!("{e} in column {column}"))
                    .with_context(line(record.position()))
            })?;
        }
        rows += 1;

        if buffers[0].len() == MAX_BATCH_SIZE {
            flush(&mut writer, &schema, &mut buffers)?;
        }
    }

    if rows == 0 {
        return Err(Problem::new("CSV file contains no data rows"));
    }
    if buffers[0].len() > 0 {
        flush(&mut writer, &schema, &mut buffers)?;
    }
    writer.finish()?.sync_all()?;
    Ok(rows)
}

fn line(position: Option<&csv::Position>) -> String {
    position.map_or_else(
        || "unknown line".to_string(),
        |p| format!("line {}", p.line()),
    )
}

/// Builds a batch from the buffers and writes it to the file.
fn flush(
    writer: &mut FileWriter<File>,
    schema: &Arc<Schema>,
    buffers: &mut [ColumnBuffer],
) -> Result<(), Problem> {
    let columns: Vec<Column> = buffers.iter_mut().map(ColumnBuffer::take).collect();
    let batch = Batch::try_new(Arc::clone(schema), columns)?;
    writer.write_batch(&batch)?;
    Ok(())
}

impl From<std::io::Error> for Problem {
    fn from(e: std::io::Error) -> Self {
        Problem::new(format!("I/O error: {e}"))
    }
}

impl From<csv::Error> for Problem {
    fn from(e: csv::Error) -> Self {
        let problem = Problem::new(format!("CSV error: {e}"));
        match e.position() {
            Some(position) => problem.with_context(line(Some(position))),
            None => problem,
        }
    }
}

impl From<klakier::KlakierError> for Problem {
    fn from(e: klakier::KlakierError) -> Self {
        Problem::new(format!("Failed to write data file: {e}"))
    }
}

impl From<klakier::batch::BatchError> for Problem {
    fn from(e: klakier::batch::BatchError) -> Self {
        Problem::new(format!("Failed to build batch: {e:?}"))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use klakier::file::FileReader;

    use super::*;
    use crate::model::Column as TableColumnDef;

    /// Plan for COPY into `people(id INT64, name VARCHAR)`, CSV at `dir/in.csv`.
    fn plan(dir: &Path, mapping: Vec<usize>, has_header: bool) -> CopyPlan {
        let column = |name: &str, ty| TableColumnDef {
            name: name.to_string(),
            ty,
        };
        CopyPlan {
            table_id: "t".to_string(),
            schema: TableSchema {
                name: "people".to_string(),
                columns: vec![
                    column("id", LogicalColumnType::Int64),
                    column("name", LogicalColumnType::Varchar),
                ],
            },
            mapping,
            source: dir.join("in.csv"),
            has_header,
            allow_extra_fields: false,
            file_name: "out.klk".to_string(),
            file_path: dir.join("out.klk"),
        }
    }

    /// Reads the whole file back as `(ids, names)`.
    fn read_back(path: &Path) -> (Vec<i64>, Vec<String>) {
        let mut reader = FileReader::open(File::open(path).unwrap()).unwrap();
        let (mut ids, mut names) = (Vec::new(), Vec::new());
        for batch in reader.batches() {
            let batch = batch.unwrap();
            ids.extend_from_slice(batch.column(0).as_int64().unwrap());
            for name in batch.column(1).as_varchar().unwrap().iter() {
                names.push(String::from_utf8(name.to_vec()).unwrap());
            }
        }
        (ids, names)
    }

    #[test]
    fn copy_with_header_and_mapping() {
        let dir = tempfile::tempdir().unwrap();
        // CSV columns in a different order than the table: name, id
        std::fs::write(
            dir.path().join("in.csv"),
            "name,id\nSmerfetka,1\nPapaSmerf,2\n",
        )
        .unwrap();
        let plan = plan(dir.path(), vec![1, 0], true);

        assert_eq!(execute_copy(&plan).unwrap(), 2);
        let (ids, names) = read_back(&plan.file_path);
        assert_eq!(ids, vec![1, 2]);
        assert_eq!(names, vec!["Smerfetka", "PapaSmerf"]);
    }

    #[test]
    fn copy_more_rows_than_one_batch() {
        let dir = tempfile::tempdir().unwrap();
        let rows = MAX_BATCH_SIZE + 1;
        let csv: String = (0..rows).map(|i| format!("{i},n{i}\n")).collect();
        std::fs::write(dir.path().join("in.csv"), csv).unwrap();
        let plan = plan(dir.path(), vec![0, 1], false);

        assert_eq!(execute_copy(&plan).unwrap(), rows as u64);
        let (ids, _) = read_back(&plan.file_path);
        assert_eq!(ids, (0..rows as i64).collect::<Vec<_>>());
    }

    #[test]
    fn copy_invalid_int() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("in.csv"), "1,Wazniak\nabc,Gargamel\n").unwrap();
        let problem = execute_copy(&plan(dir.path(), vec![0, 1], false)).unwrap_err();
        assert_eq!(problem.context.as_deref(), Some("line 2"));
    }

    #[test]
    fn copy_empty_csv() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("in.csv"), "id,name\n").unwrap();
        assert!(execute_copy(&plan(dir.path(), vec![0, 1], true)).is_err());
    }
}
