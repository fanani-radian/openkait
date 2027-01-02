use crate::{
    folders::{self, CopyRecord, Report},
    server::{ApiError, App, remember_output},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

type Database = Arc<Mutex<Connection>>;

pub(crate) fn migrate(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS receipt_copies (
          receipt_id TEXT PRIMARY KEY, manifest TEXT NOT NULL,
          undone_at INTEGER, removed INTEGER, retained INTEGER
        );
        CREATE TABLE IF NOT EXISTS next_rules (
          scope TEXT NOT NULL, target TEXT NOT NULL, rule TEXT NOT NULL,
          PRIMARY KEY (scope, target)
        );
        CREATE TABLE IF NOT EXISTS job_receipts (
          run_id TEXT PRIMARY KEY, receipt_id TEXT NOT NULL
        );
    ",
    )
}

pub(crate) fn remember(db: &Connection, report: &mut Report) {
    report.output_id = report
        .paths
        .output
        .as_deref()
        .and_then(|path| remember_output(db, path));
    if let Some(id) = report.output_id
        && !report.copies.is_empty()
        && let Ok(manifest) = serde_json::to_string(&report.copies)
    {
        report.can_undo = db
            .execute(
                "INSERT INTO receipt_copies (receipt_id, manifest) VALUES (?1, ?2)",
                params![id.to_string(), manifest],
            )
            .is_ok();
    }
}

#[derive(Serialize)]
pub(crate) struct UndoStatus {
    attempted: bool,
    removed: i64,
    retained: i64,
}

const UNKNOWN: ApiError = (StatusCode::NOT_FOUND, "No undo history for this receipt.");

pub(crate) async fn undo_status(
    State(app): State<App>,
    Path(id): Path<Uuid>,
) -> Result<Json<UndoStatus>, ApiError> {
    database(app.db, move |db| read_status(db, &id.to_string()).map(Json)).await
}

fn read_status(db: &Connection, id: &str) -> Result<UndoStatus, ApiError> {
    db.query_row(
        "SELECT undone_at IS NOT NULL, coalesce(removed, 0), coalesce(retained, 0)
         FROM receipt_copies WHERE receipt_id = ?1",
        [id],
        |row| {
            Ok(UndoStatus {
                attempted: row.get(0)?,
                removed: row.get(1)?,
                retained: row.get(2)?,
            })
        },
    )
    .optional()
    .map_err(failure)?
    .ok_or(UNKNOWN)
}

pub(crate) async fn undo(
    State(app): State<App>,
    Path(id): Path<Uuid>,
) -> Result<Json<UndoStatus>, ApiError> {
    database(app.db, move |db| {
        undo_receipt(db, &id.to_string()).map(Json)
    })
    .await
}

fn undo_receipt(db: &mut Connection, id: &str) -> Result<UndoStatus, ApiError> {
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(failure)?;
    let status = read_status(&tx, id)?;
    if status.attempted {
        return Ok(status);
    }
    let (root, manifest): (String, String) = tx
        .query_row(
            "SELECT canonical_path, manifest FROM receipt_folders JOIN receipt_copies
         ON receipt_folders.id = receipt_copies.receipt_id WHERE receipt_folders.id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(failure)?;
    let root = PathBuf::from(root);
    let records: Vec<CopyRecord> = serde_json::from_str(&manifest).map_err(failure)?;
    let mut removed = 0;
    let mut retained = 0;
    for record in &records {
        match folders::undo_copy(&root, record) {
            Ok(()) => removed += 1,
            Err(_) => retained += 1,
        }
    }
    tx.execute(
        "UPDATE receipt_copies SET undone_at = unixepoch(), removed = ?2, retained = ?3 WHERE receipt_id = ?1",
        params![id, removed, retained],
    ).map_err(failure)?;
    tx.commit().map_err(failure)?;
    Ok(UndoStatus {
        attempted: true,
        removed,
        retained,
    })
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Rule {
    rule: String,
}

fn read_rule(db: &Connection, scope: &str, id: &str) -> Result<Option<String>, ApiError> {
    db.query_row(
        "SELECT rule FROM next_rules WHERE scope = ?1 AND target = ?2",
        params![scope, id],
        |row| row.get(0),
    )
    .optional()
    .map_err(failure)
}

pub(crate) async fn load_agent_rule(db: Database, id: String) -> Result<Option<String>, ApiError> {
    database(db, move |db| read_rule(db, "agent", &id)).await
}

pub(crate) async fn load_job_rule(db: Database, id: String) -> Result<Option<String>, ApiError> {
    database(db, move |db| read_rule(db, "job", &id)).await
}

pub(crate) async fn agent_rule(
    State(app): State<App>,
    Path(id): Path<String>,
) -> Result<Json<Rule>, ApiError> {
    Ok(Json(Rule {
        rule: load_agent_rule(app.db, id).await?.unwrap_or_default(),
    }))
}

pub(crate) async fn save_agent_rule(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(input): Json<Rule>,
) -> Result<Json<Rule>, ApiError> {
    save_rule(app.db, "agent", id, input).await
}

pub(crate) async fn save_job_rule(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(input): Json<Rule>,
) -> Result<Json<Rule>, ApiError> {
    save_rule(app.db, "job", id, input).await
}

async fn save_rule(
    db: Database,
    scope: &'static str,
    id: String,
    input: Rule,
) -> Result<Json<Rule>, ApiError> {
    database(db, move |db| {
        let rule = input.rule.trim().to_owned();
        if rule.chars().count() > 240 || rule.contains(['\n', '\r']) {
            return Err((
                StatusCode::BAD_REQUEST,
                "Use one line of up to 240 characters.",
            ));
        }
        let exists: bool = if scope == "agent" {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace, json_each(workspace.data, '$.profiles')
                 WHERE json_extract(json_each.value, '$.id') = ?1)",
                [&id],
                |row| row.get(0),
            )
        } else {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE id = ?1)",
                [&id],
                |row| row.get(0),
            )
        }
        .map_err(failure)?;
        if !exists {
            return Err((StatusCode::NOT_FOUND, "This agent or job is unavailable."));
        }
        if rule.is_empty() {
            db.execute(
                "DELETE FROM next_rules WHERE scope = ?1 AND target = ?2",
                params![scope, id],
            )
            .map_err(failure)?;
        } else {
            db.execute(
                "INSERT INTO next_rules (scope, target, rule) VALUES (?1, ?2, ?3)
                 ON CONFLICT(scope, target) DO UPDATE SET rule = excluded.rule",
                params![scope, id, rule],
            )
            .map_err(failure)?;
        }
        Ok(Json(Rule { rule }))
    })
    .await
}

async fn database<T: Send + 'static>(
    db: Database,
    operation: impl FnOnce(&mut Connection) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(move || {
        let mut db = db.lock().map_err(|_| failure("Workspace database lock"))?;
        operation(&mut db)
    })
    .await
    .map_err(failure)?
}

fn failure(error: impl std::fmt::Display) -> ApiError {
    eprintln!("Receipts: {error}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not update the local workspace.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn receipt_undo_survives_restart_and_keeps_modified_copies_and_originals() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("workspace.sqlite");
        let db = Connection::open(&database).unwrap();
        db.execute_batch(
            "CREATE TABLE receipt_folders (id TEXT PRIMARY KEY, path TEXT, canonical_path TEXT)",
        )
        .unwrap();
        migrate(&db).unwrap();
        let mut report = folders::sample(dir.path()).unwrap();
        remember(&db, &mut report);
        assert!(report.can_undo);
        let id = report.output_id.unwrap().to_string();
        let output = report.paths.output.unwrap();
        let input = report.paths.source.unwrap();
        let changed = output.join(&report.copies[0].name);
        fs::write(&changed, b"edited after the run").unwrap();
        drop(db);

        let mut db = Connection::open(database).unwrap();
        let status = undo_receipt(&mut db, &id).unwrap();
        assert_eq!(
            (status.attempted, status.removed, status.retained),
            (true, 2, 1)
        );
        assert_eq!(fs::read(changed).unwrap(), b"edited after the run");
        assert_eq!(fs::read_dir(input).unwrap().count(), 3);
        for record in &report.copies[1..] {
            assert!(!output.join(&record.name).exists());
        }
        assert_eq!(undo_receipt(&mut db, &id).unwrap().removed, 2);
        assert_eq!(
            undo_receipt(&mut db, &Uuid::new_v4().to_string()).err(),
            Some(UNKNOWN)
        );
    }
}
