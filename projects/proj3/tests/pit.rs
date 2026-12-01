//! Public interface tests (PIT): black-box tests of the running database over HTTP.
//!
//! They need a live server (normally the Docker image), so `cargo test` skips them.
//! Run all of it with `make pit`, or by hand against a running server:
//!
//! ```sh
//! DB_URL=http://localhost:7777 cargo test --test pit -- --ignored --test-threads=1
//! ```
//!
//! - `DB_URL`: server address (default `http://localhost:7777`),
//! - `PIT_CONTAINER`: container name for the restart test (default `klakier-pit`).
//! - CSV paths are as seen by the server: `tests/data` is mounted as `/data`.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use serde_json::{Value, json};

fn base_url() -> String {
    std::env::var("DB_URL").unwrap_or_else(|_| "http://localhost:7777".to_string())
}

fn url(path: &str) -> String {
    format!("{}{path}", base_url())
}

fn client() -> Client {
    Client::new()
}

/// `GET {base}{path}`.
fn get(path: &str) -> Response {
    client().get(url(path)).send().unwrap()
}

/// Table name that no other test (or earlier run on the same volume) uses.
fn unique(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}

/// `PUT /table` with a raw body (for tests expecting errors).
fn put_table(body: Value) -> Response {
    client().put(url("/table")).json(&body).send().unwrap()
}

/// `PUT /table` with columns `[(name, type)]`, asserts 200, returns the table id.
fn create_table(name: &str, columns: &[(&str, &str)]) -> String {
    let columns: Vec<Value> = columns
        .iter()
        .map(|(name, ty)| json!({"name": name, "type": ty}))
        .collect();
    let resp = put_table(json!({"name": name, "columns": columns}));
    assert_eq!(resp.status(), StatusCode::OK);
    // The API returns the id itself as a JSON string.
    resp.json::<String>().unwrap()
}

/// `POST /query` with `{"queryDefinition": definition}` (for tests expecting errors).
fn post_query(definition: Value) -> Response {
    client()
        .post(url("/query"))
        .json(&json!({"queryDefinition": definition}))
        .send()
        .unwrap()
}

/// `POST /query`, asserts 200, returns the query id.
fn submit(definition: Value) -> String {
    let resp = post_query(definition);
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json::<String>().unwrap()
}

/// Polls `GET /query/{id}` until the status is COMPLETED or FAILED and returns it.
fn wait(query_id: &str) -> String {
    let start = Instant::now();
    loop {
        let resp = get(&format!("/query/{query_id}"));
        assert_eq!(resp.status(), StatusCode::OK);
        let status = resp.json::<Value>().unwrap()["status"]
            .as_str()
            .unwrap()
            .to_string();
        if status == "COMPLETED" || status == "FAILED" {
            return status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "query {query_id} stuck in {status}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// COPY definition for `/data/{file}` into `table`.
fn copy_query(table: &str, file: &str, header: bool) -> Value {
    json!({
        "sourceFilepath": format!("/data/{file}"),
        "destinationTableName": table,
        "doesCsvContainHeader": header,
    })
}

/// COPY `/data/{file}` into `table`, waits, returns `(query id, final status)`.
fn copy(table: &str, file: &str, header: bool) -> (String, String) {
    let id = submit(copy_query(table, file, header));
    let status = wait(&id);
    (id, status)
}

/// SELECT definition: `columns` of `table`.
fn select_query(table: &str, columns: &[&str]) -> Value {
    let clauses: Vec<Value> = columns
        .iter()
        .map(|c| json!({"tableName": table, "columnName": c}))
        .collect();
    json!({"columnClauses": clauses})
}

/// SELECT and wait for COMPLETED, returns the query id.
fn run_select(table: &str, columns: &[&str]) -> String {
    let id = submit(select_query(table, columns));
    assert_eq!(wait(&id), "COMPLETED");
    id
}

/// `GET /result/{id}`, optionally with a JSON body (reqwest sends a GET body fine).
fn get_result(query_id: &str, body: Option<Value>) -> Response {
    let request = client().get(url(&format!("/result/{query_id}")));
    match body {
        Some(body) => request.json(&body),
        None => request,
    }
    .send()
    .unwrap()
}

/// SELECT `columns` from `table`, returns the whole result as JSON.
fn select(table: &str, columns: &[&str]) -> Value {
    let resp = get_result(&run_select(table, columns), None);
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().unwrap()
}

/// Total number of rows in a `QueryResult` (sum of `rowCount` over batches).
fn row_count(result: &Value) -> i64 {
    result
        .as_array()
        .unwrap()
        .iter()
        .map(|batch| batch["rowCount"].as_i64().unwrap())
        .sum()
}

/// Values of result column `i`, concatenated over all batches.
fn column(result: &Value, i: usize) -> Vec<Value> {
    result
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|batch| batch["columns"][i].as_array().unwrap().clone())
        .collect()
}

/// Ids (INT64 column `i`) sorted — row order is not specified by the project.
fn sorted_ids(result: &Value, i: usize) -> Vec<i64> {
    let mut ids: Vec<i64> = column(result, i)
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    ids.sort();
    ids
}

/// Waits until `GET /system/info` answers (after start or restart).
fn wait_ready() {
    let start = Instant::now();
    loop {
        if let Ok(resp) = client().get(url("/system/info")).send()
            && resp.status() == StatusCode::OK
        {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "server did not come up"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Asserts a 400 `MultipleProblemsError` with a problem whose `error` contains `expected`.
/// Other problems may be reported too (validation collects all of them at once).
fn assert_problem(resp: Response, expected: &str) {
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: Value = resp.json().unwrap();
    let found = body["problems"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["error"].as_str().unwrap().contains(expected));
    assert!(found, "no problem containing {expected:?} in {body}");
}

// --- tests ----------------------------------------------------------------
// Table used by most tests: people(id INT64, name VARCHAR, surname VARCHAR,
// age INT64, active BOOLEAN) — the layout of tests/data/people*.csv.

const PEOPLE: &[(&str, &str)] = &[
    ("id", "INT64"),
    ("name", "VARCHAR"),
    ("surname", "VARCHAR"),
    ("age", "INT64"),
    ("active", "BOOLEAN"),
];

/// New `people` table filled from `people.csv` (5 rows, ids 1..=5). Returns its name.
fn people_table() -> String {
    let table = unique("people");
    create_table(&table, PEOPLE);
    assert_eq!(copy(&table, "people.csv", true).1, "COMPLETED");
    table
}

#[test]
#[ignore]
fn system_info() {
    let resp = get("/system/info");
    assert_eq!(resp.status(), StatusCode::OK);
    let info: Value = resp.json().unwrap();
    assert!(info["version"].is_string(), "{info}");
    assert!(info["author"].is_string(), "{info}");
}

#[test]
#[ignore]
fn table_lifecycle() {
    let name = unique("lifecycle");
    let id = create_table(&name, PEOPLE);

    let tables: Value = get("/tables").json().unwrap();
    assert!(
        tables
            .as_array()
            .unwrap()
            .contains(&json!({"tableId": id, "name": name}))
    );

    let resp = get(&format!("/table/{id}"));
    assert_eq!(resp.status(), StatusCode::OK);
    let schema: Value = resp.json().unwrap();
    assert_eq!(schema["name"], name);
    assert_eq!(
        schema["columns"][4],
        json!({"name": "active", "type": "BOOLEAN"})
    );

    let delete = || {
        client()
            .delete(url(&format!("/table/{id}")))
            .send()
            .unwrap()
    };
    assert_eq!(delete().status(), StatusCode::OK);
    assert_eq!(delete().status(), StatusCode::NOT_FOUND);
    assert_eq!(get(&format!("/table/{id}")).status(), StatusCode::NOT_FOUND);
    let tables: Value = get("/tables").json().unwrap();
    assert!(
        !tables
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["tableId"] == id)
    );
}

#[test]
#[ignore]
fn table_validation() {
    let name = unique("validation");
    create_table(&name, PEOPLE);

    assert_problem(
        put_table(json!({"name": name, "columns": [{"name": "a", "type": "INT64"}]})),
        "Table name is already taken",
    );
    assert_problem(
        put_table(json!({"name": unique("dup"), "columns": [
            {"name": "a", "type": "INT64"}, {"name": "a", "type": "VARCHAR"}]})),
        "Column name is duplicated",
    );
    assert_problem(
        put_table(json!({"name": unique("empty"), "columns": []})),
        "Table has no columns",
    );
    assert_problem(
        put_table(json!({"name": unique("type"), "columns": [{"name": "a", "type": "FLOAT"}]})),
        "unknown variant `FLOAT`",
    );
    // not JSON at all
    let resp = client()
        .put(url("/table"))
        .header("content-type", "application/json")
        .body("not json")
        .send()
        .unwrap();
    assert_problem(resp, "Failed to parse the request body as JSON");
}

#[test]
#[ignore]
fn copy_and_select() {
    let table = people_table();

    // projection in a different order than the table
    let id = run_select(&table, &["name", "id", "active"]);
    let query: Value = get(&format!("/query/{id}")).json().unwrap();
    assert_eq!(query["isResultAvailable"], true);

    let result: Value = get_result(&id, None).json().unwrap();
    assert_eq!(row_count(&result), 5);
    // one COPY = one file, rows come back in file order
    assert_eq!(
        column(&result, 0),
        vec![
            json!("Jan"),
            json!("Ilona"),
            json!("Piotr"),
            json!("Anna"),
            json!("Marek")
        ]
    );
    assert_eq!(
        column(&result, 1),
        vec![json!(1), json!(2), json!(3), json!(4), json!(5)]
    );
    assert_eq!(column(&result, 2)[..2], [json!(true), json!(false)]);

    // headless file into the same table: now 10 rows
    assert_eq!(copy(&table, "people_headless.csv", false).1, "COMPLETED");
    assert_eq!(row_count(&select(&table, &["id"])), 10);
}

#[test]
#[ignore]
fn copy_with_destination_columns() {
    let table = unique("people");
    create_table(&table, PEOPLE);

    // CSV columns in another order: surname, name, id, age, active
    let mut reordered = copy_query(&table, "people_reordered.csv", true);
    reordered["destinationColumns"] = json!(["surname", "name", "id", "age", "active"]);
    assert_eq!(wait(&submit(reordered)), "COMPLETED");

    // CSV wider than the table: trailing city, salary are skipped
    let mut wide = copy_query(&table, "people_wide.csv", true);
    wide["destinationColumns"] = json!(["id", "name", "surname", "age", "active"]);
    assert_eq!(wait(&submit(wide)), "COMPLETED");

    let result = select(&table, &["id", "name"]);
    assert_eq!(sorted_ids(&result, 0), vec![6, 7, 8, 9]);
    // id 6 is "Ewa" in people_reordered.csv: name went to the right column
    let ids = column(&result, 0);
    let names = column(&result, 1);
    let ewa = ids.iter().position(|id| id == &json!(6)).unwrap();
    assert_eq!(names[ewa], "Ewa");
}

#[test]
#[ignore]
fn copy_failures() {
    let table = unique("people");
    create_table(&table, PEOPLE);

    for file in ["bad_int.csv", "bad_fields.csv", "empty.csv", "missing.csv"] {
        let (id, status) = copy(&table, file, true);
        assert_eq!(status, "FAILED", "{file}");
        let error = get(&format!("/error/{id}"));
        assert_eq!(error.status(), StatusCode::OK, "{file}");
        let body: Value = error.json().unwrap();
        assert!(!body["problems"].as_array().unwrap().is_empty(), "{file}");
    }

    // bad_fields.csv has a valid first row: a failed COPY must not leave it behind
    assert_eq!(row_count(&select(&table, &["id"])), 0);

    // /error of a query that did not fail -> 400
    let (ok, _) = copy(&table, "people.csv", true);
    assert_eq!(
        get(&format!("/error/{ok}")).status(),
        StatusCode::BAD_REQUEST
    );
}

#[test]
#[ignore]
fn query_validation() {
    let table = unique("people");
    create_table(&table, PEOPLE);

    let missing = unique("nope");
    assert_problem(
        post_query(copy_query(&missing, "people.csv", true)),
        &format!("Table {missing} does not exist"),
    );

    let mut partial = copy_query(&table, "people.csv", true);
    partial["destinationColumns"] = json!(["id", "name"]);
    assert_problem(post_query(partial), "Column surname has no source");

    assert_problem(
        post_query(select_query(&table, &["nope"])),
        "Column nope does not exist",
    );
    let mut limited = select_query(&table, &["id"]);
    limited["limitClause"] = json!({"limit": 1});
    assert_problem(
        post_query(limited),
        "WHERE/LIMIT/ORDER BY clause is not supported",
    );
    assert_problem(
        post_query(json!({"columnClauses": [{"value": 1}]})),
        "Unsupported expression",
    );

    // unknown query id
    assert_eq!(get("/query/nope").status(), StatusCode::NOT_FOUND);
    assert_eq!(get("/result/nope").status(), StatusCode::NOT_FOUND);
    assert_eq!(get("/error/nope").status(), StatusCode::NOT_FOUND);
}

#[test]
#[ignore]
fn result_limit_and_flush() {
    let table = people_table();
    let id = run_select(&table, &["id"]);

    let limited: Value = get_result(&id, Some(json!({"rowLimit": 2})))
        .json()
        .unwrap();
    assert_eq!(row_count(&limited), 2);
    assert_eq!(column(&limited, 0).len(), 2);

    let zero: Value = get_result(&id, Some(json!({"rowLimit": 0})))
        .json()
        .unwrap();
    assert_eq!(row_count(&zero), 0);

    let negative = get_result(&id, Some(json!({"rowLimit": -1})));
    assert_eq!(negative.status(), StatusCode::BAD_REQUEST);

    // the result is still there after limited reads; the flush returns it once more
    let flushed = get_result(&id, Some(json!({"flushResult": true})));
    assert_eq!(flushed.status(), StatusCode::OK);
    assert_eq!(row_count(&flushed.json().unwrap()), 5);

    assert_eq!(get_result(&id, None).status(), StatusCode::BAD_REQUEST);
    let query: Value = get(&format!("/query/{id}")).json().unwrap();
    assert_eq!(query["isResultAvailable"], false);

    // COPY has no result
    let (copy_id, _) = copy(&table, "people.csv", true);
    assert_eq!(get_result(&copy_id, None).status(), StatusCode::BAD_REQUEST);
}

#[test]
#[ignore]
fn survives_restart() {
    let container = std::env::var("PIT_CONTAINER").unwrap_or_else(|_| "klakier-pit".to_string());
    let table = people_table();
    let before = select(&table, &["id", "surname"]);

    let status = Command::new("docker")
        .args(["restart", &container])
        .stdout(Stdio::null())
        .status()
        .expect("failed to run docker");
    assert!(status.success(), "docker restart {container} failed");
    wait_ready();

    let tables: Value = get("/tables").json().unwrap();
    assert!(
        tables
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == table)
    );
    assert_eq!(select(&table, &["id", "surname"]), before);
}
