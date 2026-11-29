//! SELECT execution: reads the plan's data files and builds the JSON result.

use std::fs::File;

use klakier::column::Column;
use klakier::file::FileReader;

use crate::model::{Problem, QueryResultBatch, ResultColumn};
use crate::planner::SelectPlan;

/// Reads all files of the plan and returns one `QueryResultBatch` per file batch.
/// Row order is not specified by the project, file order is good enough.
pub fn execute_select(plan: &SelectPlan) -> Result<Vec<QueryResultBatch>, Problem> {
    let mut batches = Vec::new();
    for file in plan.files.iter() {
        let mut file_reader = FileReader::open(File::open(file.path())?)?;
        for batch in file_reader.batches() {
            let batch = batch?;
            let row_count = batch.num_rows() as i32;
            let columns = plan
                .columns
                .iter()
                .map(|&i| to_result_column(batch.column(i)))
                .collect::<Result<Vec<_>, _>>()?;
            batches.push(QueryResultBatch { row_count, columns });
        }
    }

    Ok(batches)
}

/// Physical column (klakier) -> result column (JSON array).
fn to_result_column(column: &Column) -> Result<ResultColumn, Problem> {
    match column {
        Column::Int64(values) => Ok(ResultColumn::Int64(values.clone())),
        Column::Varchar(v) => {
            let mut result = Vec::new();
            for bytes in v.iter() {
                let s =
                    String::from_utf8(bytes.to_vec()).map_err(|_| Problem::new("Invalid UTF-8"))?;
                result.push(s);
            }
            Ok(ResultColumn::Varchar(result))
        }
        Column::Bool(values) => Ok(ResultColumn::Boolean(values.clone())),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use klakier::batch::Batch;
    use klakier::column::Varchar;
    use klakier::file::FileWriter;
    use klakier::schema::{DataType, Schema, TableColumn};
    use serde_json::json;

    use super::*;
    use crate::metastore::DataFile;

    /// Writes a file with columns `id INT64, name VARCHAR, flag BOOL`, one batch.
    fn write_file(path: &Path, ids: &[i64], names: &[&str], flags: &[bool]) {
        let schema = Arc::new(Schema::new(vec![
            TableColumn::new("id", DataType::Int64),
            TableColumn::new("name", DataType::Varchar),
            TableColumn::new("flag", DataType::Bool),
        ]));
        let mut varchar = Varchar::new();
        for name in names {
            varchar.push(name.as_bytes());
        }
        let batch = Batch::try_new(
            Arc::clone(&schema),
            vec![
                Column::Int64(ids.to_vec()),
                Column::Varchar(varchar),
                Column::Bool(flags.to_vec()),
            ],
        )
        .unwrap();
        let mut writer = FileWriter::new(File::create(path).unwrap(), schema).unwrap();
        writer.write_batch(&batch).unwrap();
        writer.finish().unwrap();
    }

    fn data_file(path: PathBuf) -> Arc<DataFile> {
        Arc::new(DataFile::new("test.klk".to_string(), path))
    }

    /// Result as JSON — checks the exact shape returned by `/result`.
    fn run(paths: Vec<PathBuf>, columns: Vec<usize>) -> serde_json::Value {
        let files = paths.into_iter().map(data_file).collect();
        let result = execute_select(&SelectPlan { files, columns }).unwrap();
        serde_json::to_value(result).unwrap()
    }

    #[test]
    fn projection_order() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.klk");
        write_file(&file, &[1, 2], &["Jan", "Ilona"], &[true, false]);

        assert_eq!(
            run(vec![file], vec![2, 1, 0]),
            json!([{"rowCount": 2, "columns": [[true, false], ["Jan", "Ilona"], [1, 2]]}])
        );
    }

    #[test]
    fn multiple_files() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.klk"), dir.path().join("b.klk"));
        write_file(&a, &[1], &["Jan"], &[true]);
        write_file(&b, &[2, 3], &["Ilona", "Ola"], &[false, true]);

        assert_eq!(
            run(vec![a, b], vec![0]),
            json!([
                {"rowCount": 1, "columns": [[1]]},
                {"rowCount": 2, "columns": [[2, 3]]},
            ])
        );
    }

    #[test]
    fn no_files_is_empty_result() {
        assert_eq!(run(vec![], vec![0]), json!([]));
    }

    #[test]
    fn missing_file_is_error() {
        let plan = SelectPlan {
            files: vec![data_file(PathBuf::from("/nonexistent/a.klk"))],
            columns: vec![0],
        };
        assert!(execute_select(&plan).is_err());
    }
}
