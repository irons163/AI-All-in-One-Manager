//! Login data that an app keeps in some tables of a larger SQLite database
//! (OpenCode 2.x keeps its credentials beside sessions and projects). A
//! snapshot is every row of those tables as JSON; restoring one replaces
//! the rows of exactly those tables in one transaction, leaving the rest of
//! the database alone.

use anyhow::{bail, Context, Result};
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value};
use std::path::Path;
use std::time::Duration;

/// How long to wait for another program's write to finish.
const BUSY: Duration = Duration::from_secs(5);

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

/// Every row of `tables`, as `{"table": [{"column": value, …}, …], …}`.
/// `None` when the database does not exist or the tables hold no rows.
pub fn read(path: &Path, tables: &[String]) -> Result<Option<Vec<u8>>> {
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
        let mut stmt = db.prepare(&format!("SELECT * FROM {} ORDER BY {order}", quote(table)))?;
        let rows = stmt
            .query_map([], |row| {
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

/// Replace the rows of `tables` with those of a snapshot, or empty them
/// when `data` is `None`. All in one transaction: either every table is
/// replaced or nothing changes. Tables or columns the database no longer
/// has are skipped.
pub fn write(path: &Path, tables: &[String], data: Option<&[u8]>) -> Result<()> {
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
            tx.execute(&format!("DELETE FROM {}", quote(table)), [])?;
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
        assert_eq!(read(&path, &tables).unwrap(), None, "no rows yet");

        conn.execute(
            "INSERT INTO credential VALUES ('a', 'x', '{\"t\":1}', 1, x'00ff')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO session VALUES ('s1', 'hello')", []).unwrap();
        let alice = read(&path, &tables).unwrap().unwrap();

        conn.execute("DELETE FROM credential", []).unwrap();
        conn.execute("INSERT INTO credential VALUES ('b', 'x', '{\"t\":2}', 1, NULL)", [])
            .unwrap();
        let bob = read(&path, &tables).unwrap().unwrap();
        assert_ne!(alice, bob);

        write(&path, &tables, Some(&alice)).unwrap();
        assert_eq!(read(&path, &tables).unwrap().unwrap(), alice, "byte for byte");
        let blob: Vec<u8> = conn
            .query_row("SELECT raw FROM credential", [], |r| r.get(0))
            .unwrap();
        assert_eq!(blob, [0, 255]);
        let title: String = conn
            .query_row("SELECT title FROM session", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "hello", "other tables are untouched");

        write(&path, &tables, None).unwrap();
        assert_eq!(read(&path, &tables).unwrap(), None, "logged out");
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
        let before = read(&path, &tables).unwrap();
        // `value` is NOT NULL: the second row fails, so the first must not stay.
        let bad = br#"{"credential":[{"id":"b","value":"ok"},{"id":"c","value":null}]}"#;
        assert!(write(&path, &tables, Some(bad)).is_err());
        assert_eq!(read(&path, &tables).unwrap(), before);
    }
}
