//! Login data that an app keeps in some tables of a larger SQLite database
//! (OpenCode 2.x keeps its credentials beside sessions and projects). A
//! snapshot is every row of those tables as JSON; restoring one replaces
//! the rows of exactly those tables in one transaction, leaving the rest of
//! the database alone. A prefix filter narrows that to the rows whose key
//! starts with it (Cursor-based apps keep their login as `cursorAuth/…`
//! rows of a key-value table that holds every other setting too).

use anyhow::{bail, Context, Result};
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value};
use std::path::Path;
use std::time::Duration;

/// How long to wait for another program's write to finish.
const BUSY: Duration = Duration::from_secs(5);

/// Only the rows whose text in `column` starts with `prefix`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowFilter {
    pub column: String,
    pub prefix: String,
}

impl RowFilter {
    /// ` WHERE …` matching the rows, with `?1` bound to the prefix. A
    /// prefix compare rather than LIKE, whose `_` and `%` are wildcards.
    fn clause(&self) -> String {
        format!(
            " WHERE substr(CAST({} AS TEXT), 1, {}) = ?1",
            quote(&self.column),
            self.prefix.chars().count()
        )
    }

    fn keeps(&self, row: &Map<String, Value>) -> bool {
        row.get(&self.column)
            .and_then(Value::as_str)
            .is_some_and(|key| key.starts_with(&self.prefix))
    }
}

/// The filter's clause and parameter, or nothing.
fn filter_sql(filter: Option<&RowFilter>) -> (String, Vec<Sql>) {
    match filter {
        Some(f) => (f.clause(), vec![Sql::Text(f.prefix.clone())]),
        None => (String::new(), Vec::new()),
    }
}

fn table_exists(db: &Connection, table: &str) -> Result<bool> {
    Ok(db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |row| row.get::<_, i64>(0),
        )?
        > 0)
}

fn columns(db: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = db.prepare(&format!("PRAGMA table_info({})", quote(table)))?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(names)
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn to_json(value: Sql) -> Value {
    match value {
        Sql::Null => Value::Null,
        Sql::Integer(i) => Value::from(i),
        Sql::Real(f) => Value::from(f),
        Sql::Text(t) => Value::String(t),
        Sql::Blob(b) => {
            let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
            serde_json::json!({ "$blob": hex })
        }
    }
}

fn from_json(value: &Value) -> Result<Sql> {
    Ok(match value {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Sql::Integer(i),
            None => Sql::Real(n.as_f64().context("number out of range")?),
        },
        Value::String(s) => Sql::Text(s.clone()),
        Value::Object(o) if o.len() == 1 && o.contains_key("$blob") => {
            let hex = o["$blob"].as_str().context("$blob is not text")?;
            if hex.len() % 2 != 0 {
                bail!("$blob has an odd length");
            }
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
                .collect::<std::result::Result<Vec<_>, _>>()
                .context("$blob is not hex")?;
            Sql::Blob(bytes)
        }
        other => bail!("cannot store {other} in a table cell"),
    })
}

/// Every row of `tables` (that `filter` keeps), as
/// `{"table": [{"column": value, …}, …], …}`. `None` when the database
/// does not exist or holds no such rows.
pub fn read(path: &Path, tables: &[String], filter: Option<&RowFilter>) -> Result<Option<Vec<u8>>> {
    if !path.is_file() {
        return Ok(None);
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("opening {}", path.display()))?;
    db.busy_timeout(BUSY)?;
    let mut snapshot = Map::new();
    let mut rows_seen = 0;
    for table in tables {
        if !table_exists(&db, table)? {
            continue;
        }
        let cols = columns(&db, table)?;
        // A stable order, so that an unchanged login gives the same bytes.
        let order = cols.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ");
        let (clause, params) = filter_sql(filter);
        let mut stmt =
            db.prepare(&format!("SELECT * FROM {}{clause} ORDER BY {order}", quote(table)))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(params), |row| {
                let mut object = Map::new();
                for (i, col) in cols.iter().enumerate() {
                    object.insert(col.clone(), to_json(row.get::<_, Sql>(i)?));
                }
                Ok(Value::Object(object))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows_seen += rows.len();
        snapshot.insert(table.clone(), Value::Array(rows));
    }
    if rows_seen == 0 {
        return Ok(None);
    }
    Ok(Some(serde_json::to_vec_pretty(&Value::Object(snapshot))?))
}

/// Replace the rows of `tables` (those `filter` keeps) with those of a
/// snapshot, or remove them when `data` is `None`. All in one transaction:
/// either every table is replaced or nothing changes. Tables or columns the
/// database no longer has are skipped, and so are saved rows outside the
/// filter.
pub fn write(path: &Path, tables: &[String], filter: Option<&RowFilter>, data: Option<&[u8]>) -> Result<()> {
    let snapshot: Map<String, Value> = match data {
        Some(bytes) => serde_json::from_slice(bytes).context("the saved rows are not a JSON object")?,
        None => Map::new(),
    };
    if !path.is_file() {
        if snapshot.values().all(|rows| rows.as_array().is_none_or(|r| r.is_empty())) {
            return Ok(()); // nothing to remove, nothing to add
        }
        bail!("{} does not exist yet; start the app once so it creates it", path.display());
    }
    let mut db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    db.busy_timeout(BUSY)?;
    let tx = db.transaction()?;
    // Remove in reverse order, insert in order, so rows that point at rows
    // of an earlier table find them.
    for table in tables.iter().rev() {
        if table_exists(&tx, table)? {
            let (clause, params) = filter_sql(filter);
            tx.execute(
                &format!("DELETE FROM {}{clause}", quote(table)),
                rusqlite::params_from_iter(params),
            )?;
        }
    }
    for table in tables {
        let Some(rows) = snapshot.get(table).and_then(Value::as_array) else {
            continue;
        };
        if !table_exists(&tx, table)? {
            continue;
        }
        let known = columns(&tx, table)?;
        for row in rows {
            let object = row.as_object().context("a saved row is not a JSON object")?;
            if filter.is_some_and(|f| !f.keeps(object)) {
                continue;
            }
            let cols: Vec<&String> = object.keys().filter(|c| known.contains(c)).collect();
            if cols.is_empty() {
                continue;
            }
            let names = cols.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ");
            let marks = (1..=cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
            let values = cols
                .iter()
                .map(|c| from_json(&object[*c]))
                .collect::<Result<Vec<_>>>()?;
            tx.execute(
                &format!("INSERT INTO {} ({names}) VALUES ({marks})", quote(table)),
                rusqlite::params_from_iter(values),
            )
            .with_context(|| format!("restoring a row of {table}"))?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// The first text a query returns, for reading an identity out of a row.
pub fn query_text(path: &Path, sql: &str) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.busy_timeout(BUSY).ok()?;
    db.query_row(sql, [], |row| row.get::<_, Option<String>>(0))
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(path: &Path) -> Connection {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE credential (id TEXT PRIMARY KEY, integration_id TEXT, value TEXT NOT NULL, active INTEGER, raw BLOB);
             CREATE TABLE session (id TEXT PRIMARY KEY, title TEXT);
             PRAGMA journal_mode = WAL;",
        )
        .unwrap();
        db
    }

    #[test]
    fn swaps_only_the_named_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.db");
        let conn = db(&path);
        let tables = vec!["credential".to_string(), "missing".to_string()];
        assert_eq!(read(&path, &tables, None).unwrap(), None, "no rows yet");

        conn.execute(
            "INSERT INTO credential VALUES ('a', 'x', '{\"t\":1}', 1, x'00ff')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO session VALUES ('s1', 'hello')", []).unwrap();
        let alice = read(&path, &tables, None).unwrap().unwrap();

        conn.execute("DELETE FROM credential", []).unwrap();
        conn.execute("INSERT INTO credential VALUES ('b', 'x', '{\"t\":2}', 1, NULL)", [])
            .unwrap();
        let bob = read(&path, &tables, None).unwrap().unwrap();
        assert_ne!(alice, bob);

        write(&path, &tables, None, Some(&alice)).unwrap();
        assert_eq!(read(&path, &tables, None).unwrap().unwrap(), alice, "byte for byte");
        let blob: Vec<u8> = conn
            .query_row("SELECT raw FROM credential", [], |r| r.get(0))
            .unwrap();
        assert_eq!(blob, [0, 255]);
        let title: String = conn
            .query_row("SELECT title FROM session", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "hello", "other tables are untouched");

        write(&path, &tables, None, None).unwrap();
        assert_eq!(read(&path, &tables, None).unwrap(), None, "logged out");
        assert_eq!(
            query_text(&path, "SELECT title FROM session").as_deref(),
            Some("hello")
        );
    }

    #[test]
    fn a_bad_row_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.db");
        let conn = db(&path);
        conn.execute("INSERT INTO credential VALUES ('a', 'x', 'v', 1, NULL)", []).unwrap();
        let tables = vec!["credential".to_string()];
        let before = read(&path, &tables, None).unwrap();
        // `value` is NOT NULL: the second row fails, so the first must not stay.
        let bad = br#"{"credential":[{"id":"b","value":"ok"},{"id":"c","value":null}]}"#;
        assert!(write(&path, &tables, None, Some(bad)).is_err());
        assert_eq!(read(&path, &tables, None).unwrap(), before);
    }

    #[test]
    fn a_prefix_filter_swaps_only_those_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.vscdb");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
             PRAGMA journal_mode = WAL;
             INSERT INTO ItemTable VALUES ('cursorAuth/cachedEmail', 'a@x.io');
             INSERT INTO ItemTable VALUES ('cursorAuth/accessToken', 'token-a');
             INSERT INTO ItemTable VALUES ('cursorAuthX', 'not the login');
             INSERT INTO ItemTable VALUES ('cursorAut_/odd', 'LIKE would match this');
             INSERT INTO ItemTable VALUES ('workbench.theme', 'dark');",
        )
        .unwrap();
        let tables = vec!["ItemTable".to_string()];
        let filter = RowFilter { column: "key".into(), prefix: "cursorAuth/".into() };
        let a = read(&path, &tables, Some(&filter)).unwrap().unwrap();
        let saved: Value = serde_json::from_slice(&a).unwrap();
        assert_eq!(saved["ItemTable"].as_array().unwrap().len(), 2);

        // Another account signs in: one key changes, one is gone, one is new.
        conn.execute_batch(
            "DELETE FROM ItemTable WHERE key = 'cursorAuth/accessToken';
             INSERT INTO ItemTable VALUES ('cursorAuth/cachedEmail', 'b@x.io');
             INSERT INTO ItemTable VALUES ('cursorAuth/dpopJkt', 'b-only');
             UPDATE ItemTable SET value = 'light' WHERE key = 'workbench.theme';",
        )
        .unwrap();

        // A stray row outside the prefix in a snapshot is not written.
        let mut with_stray = saved.clone();
        with_stray["ItemTable"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"key": "workbench.theme", "value": "stray"}));
        write(&path, &tables, Some(&filter), Some(&serde_json::to_vec(&with_stray).unwrap())).unwrap();
        assert_eq!(read(&path, &tables, Some(&filter)).unwrap().unwrap(), a, "a's rows exactly");
        let get = |key: &str| query_text(&path, &format!("SELECT value FROM ItemTable WHERE key = '{key}'"));
        assert_eq!(get("workbench.theme").as_deref(), Some("light"), "other settings untouched");
        assert_eq!(get("cursorAuthX").as_deref(), Some("not the login"));
        assert_eq!(get("cursorAut_/odd").as_deref(), Some("LIKE would match this"));
        assert_eq!(get("cursorAuth/dpopJkt"), None, "b's extra row is gone");

        write(&path, &tables, Some(&filter), None).unwrap();
        assert_eq!(read(&path, &tables, Some(&filter)).unwrap(), None, "signed out");
        assert_eq!(get("workbench.theme").as_deref(), Some("light"));
    }

    #[test]
    fn reads_a_closed_wal_database() {
        // After the last connection closes, SQLite removes the -wal and -shm
        // files. A read-only connection cannot recreate -shm, so a plain
        // read-only open of such a database fails.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.vscdb");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
                 INSERT INTO ItemTable VALUES ('cursorAuth/refreshToken', 'rt');",
            )
            .unwrap();
        }
        assert!(!dir.path().join("state.vscdb-shm").exists(), "sidecars removed on close");
        let tables = vec!["ItemTable".to_string()];
        let filter = RowFilter { column: "key".into(), prefix: "cursorAuth/".into() };
        assert!(read(&path, &tables, Some(&filter)).unwrap().is_some());
        assert_eq!(
            query_text(&path, "SELECT value FROM ItemTable").as_deref(),
            Some("rt")
        );
    }
}
