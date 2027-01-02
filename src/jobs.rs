use crate::{
    folders, receipts,
    server::{ApiError, App},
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
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

type Database = Arc<Mutex<Connection>>;
const DAY: i64 = 86_400;

const MIGRATION: &str = "
    CREATE TABLE IF NOT EXISTS jobs (
        id TEXT PRIMARY KEY, cadence TEXT NOT NULL DEFAULT 'manual',
        enabled INTEGER NOT NULL DEFAULT 0, next_due INTEGER
    );
    CREATE TABLE IF NOT EXISTS job_runs (
        id TEXT PRIMARY KEY, job_id TEXT NOT NULL REFERENCES jobs(id),
        origin TEXT NOT NULL, status TEXT NOT NULL, created_at INTEGER NOT NULL,
        started_at INTEGER, result TEXT
    );
    CREATE UNIQUE INDEX IF NOT EXISTS active_run_per_job ON job_runs(job_id)
    WHERE status IN ('needs_approval', 'running');
    INSERT OR IGNORE INTO jobs (id) VALUES ('pdfs'), ('sales'), ('summary');
";

pub(crate) fn migrate(db: &mut Connection) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    tx.execute_batch(MIGRATION)?;
    tx.commit()
}

#[derive(Serialize)]
pub(crate) struct Board {
    jobs: Vec<Job>,
    runs: Vec<Run>,
    summary: Option<Run>,
    pdf_preview: folders::Preview,
}

#[derive(Serialize)]
struct Job {
    id: String,
    cadence: String,
    enabled: bool,
    next_due: Option<i64>,
    rule: Option<String>,
}

#[derive(Serialize)]
struct Run {
    id: String,
    job_id: String,
    origin: String,
    status: String,
    created_at: i64,
    result: Option<String>,
    output_id: Option<String>,
    can_undo: bool,
    files: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Cadence {
    Manual,
    Daily,
    Weekly,
}

impl Cadence {
    fn schedule(&self) -> (&'static str, Option<i64>) {
        match self {
            Self::Manual => ("manual", None),
            Self::Daily => ("daily", Some(DAY)),
            Self::Weekly => ("weekly", Some(7 * DAY)),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Settings {
    cadence: Cadence,
    enabled: bool,
}

#[derive(Deserialize)]
pub(crate) struct TryOnce {
    id: Uuid,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn error(detail: impl std::fmt::Display) -> ApiError {
    eprintln!("Jobs: {detail}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not update local jobs.",
    )
}

async fn database<T: Send + 'static>(
    db: Database,
    operation: impl FnOnce(&mut Connection) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(move || {
        let mut connection = db.lock().map_err(error)?;
        operation(&mut connection)
    })
    .await
    .map_err(error)?
}

fn queue_due(db: &mut Connection, now: i64) -> rusqlite::Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE job_runs SET status = 'failed', result = 'This run was interrupted. Use Try once to start again.'
         WHERE status = 'running' AND started_at <= ?1 - 600", [now],
    )?;
    tx.execute(
        "INSERT INTO job_runs (id, job_id, origin, status, created_at)
         SELECT lower(hex(randomblob(16))), id, 'scheduled', 'needs_approval', ?1
         FROM jobs WHERE enabled = 1 AND next_due <= ?1
         AND NOT EXISTS (SELECT 1 FROM job_runs
             WHERE job_id = jobs.id AND status IN ('needs_approval','running'))",
        [now],
    )?;
    tx.execute(
        "UPDATE jobs SET next_due = ?1 + CASE cadence WHEN 'daily' THEN ?2 ELSE ?3 END
         WHERE enabled = 1 AND next_due <= ?1",
        params![now, DAY, 7 * DAY],
    )?;
    tx.commit()
}

pub(crate) fn start_scheduler(db: &Database) {
    let weak: Weak<Mutex<Connection>> = Arc::downgrade(db);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(15));
        loop {
            timer.tick().await;
            let Some(db) = weak.upgrade() else { break };
            let _ = database(db, |db| queue_due(db, now()).map_err(error)).await;
        }
    });
}

pub(crate) async fn board(State(app): State<App>) -> Result<Json<Board>, ApiError> {
    database(app.db, |db| {
        let mut settings = db
            .prepare("SELECT id, cadence, enabled, next_due, rule FROM jobs
                      LEFT JOIN next_rules ON scope = 'job' AND target = jobs.id")
            .map_err(error)?;
        let jobs = settings
            .query_map([], |row| {
                Ok(Job {
                    id: row.get(0)?,
                    cadence: row.get(1)?,
                    enabled: row.get(2)?,
                    next_due: row.get(3)?,
                    rule: row.get(4)?,
                })
            })
            .map_err(error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(error)?;
        let mut history = db
            .prepare(
                "SELECT id, job_id, origin, status, created_at, result, job_receipts.receipt_id,
                    receipt_copies.receipt_id IS NOT NULL, receipt_copies.manifest FROM job_runs
             LEFT JOIN job_receipts ON job_receipts.run_id = job_runs.id
             LEFT JOIN receipt_copies ON receipt_copies.receipt_id = job_receipts.receipt_id
             ORDER BY CASE status WHEN 'needs_approval' THEN 0 WHEN 'running' THEN 1 ELSE 2 END,
                      created_at DESC, job_runs.rowid DESC LIMIT 50",
            )
            .map_err(error)?;
        let runs = history
            .query_map([], |row| {
                Ok(Run {
                    id: row.get(0)?,
                    job_id: row.get(1)?,
                    origin: row.get(2)?,
                    status: row.get(3)?,
                    created_at: row.get(4)?,
                    result: row.get(5)?,
                    output_id: row.get(6)?,
                    can_undo: row.get(7)?,
                    files: row.get::<_, Option<String>>(8)?
                        .and_then(|manifest| serde_json::from_str::<Vec<folders::CopyRecord>>(&manifest).ok())
                        .unwrap_or_default().into_iter().take(8).map(|record| record.name).collect(),
                })
            })
            .map_err(error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(error)?;
        let summary = db.query_row(
            "SELECT id, job_id, origin, status, created_at, result FROM job_runs
             WHERE job_id = 'summary' AND status = 'done' ORDER BY created_at DESC, rowid DESC LIMIT 1",
            [], |row| Ok(Run {
                id: row.get(0)?, job_id: row.get(1)?, origin: row.get(2)?, status: row.get(3)?,
                created_at: row.get(4)?, result: row.get(5)?, output_id: None, can_undo: false, files: Vec::new(),
            }),
        ).optional().map_err(error)?;
        Ok(Json(Board { jobs, runs, summary, pdf_preview: folders::sample_preview() }))
    })
    .await
}

pub(crate) async fn configure(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(settings): Json<Settings>,
) -> Result<StatusCode, ApiError> {
    database(app.db, move |db| {
        let (cadence, interval) = settings.cadence.schedule();
        let next_due = interval.filter(|_| settings.enabled).map(|interval| now() + interval);
        let changed = db.execute(
            "UPDATE jobs SET next_due = CASE WHEN cadence = ?1 AND enabled = ?2 THEN next_due ELSE ?3 END,
                              cadence = ?1, enabled = ?2 WHERE id = ?4",
            params![cadence, settings.enabled, next_due, id],
        ).map_err(error)?;
        if changed == 0 { return Err((StatusCode::NOT_FOUND, "Job not found.")); }
        Ok(StatusCode::NO_CONTENT)
    }).await
}

const UNAVAILABLE: ApiError = (
    StatusCode::CONFLICT,
    "A run for this job is already waiting or running. Check run history.",
);

fn claim_approval(db: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    db.query_row(
        "UPDATE job_runs SET status = 'running', started_at = ?2
         WHERE id = ?1 AND status = 'needs_approval' RETURNING job_id",
        params![id, now()],
        |row| row.get(0),
    )
    .optional()
}

pub(crate) async fn approve(
    State(app): State<App>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    execute_run(app.db, app.demo_dir, id, |db, id| {
        claim_approval(db, id)
            .map_err(error)?
            .ok_or((StatusCode::CONFLICT, "This run is already resolved."))
    })
    .await
}

pub(crate) async fn try_once(
    State(app): State<App>,
    Path(job): Path<String>,
    Json(input): Json<TryOnce>,
) -> Result<StatusCode, ApiError> {
    execute_run(app.db, app.demo_dir, input.id.to_string(), move |db, id| {
        let inserted = db.execute(
            "INSERT OR IGNORE INTO job_runs (id, job_id, origin, status, created_at, started_at)
             SELECT ?1, id, 'manual', 'running', ?3, ?3 FROM jobs WHERE id = ?2",
            params![id, job, now()],
        ).map_err(error)?;
        if inserted == 0 {
            return Err(UNAVAILABLE);
        }
        Ok(job)
    })
    .await
}

async fn execute_run(
    db: Database,
    demo: PathBuf,
    id: String,
    claim: impl FnOnce(&Connection, &str) -> Result<String, ApiError> + Send + 'static,
) -> Result<StatusCode, ApiError> {
    tokio::task::spawn_blocking(move || {
        let job = {
            let connection = db.lock().map_err(error)?;
            claim(&connection, &id)?
        };
        let outcome = run_sample(&demo, &job);
        let (status, result, mut receipt) = match outcome {
            Ok((result, receipt)) => ("done", result, receipt),
            Err(err) => {
                eprintln!("Job run: {err}");
                (
                    "failed",
                    "Could not complete the sample job. Check local storage and try again."
                        .to_owned(),
                    None,
                )
            }
        };
        let mut db = db.lock().map_err(error)?;
        let tx = db.transaction().map_err(error)?;
        if let Some(receipt) = &mut receipt {
            receipts::remember(&tx, receipt);
            if let Some(output_id) = receipt.output_id {
                tx.execute(
                    "INSERT INTO job_receipts (run_id, receipt_id) VALUES (?1, ?2)",
                    params![id, output_id.to_string()],
                )
                .map_err(error)?;
            }
        }
        tx.execute(
            "UPDATE job_runs SET status = ?1, result = ?2 WHERE id = ?3 AND status = 'running'",
            params![status, result, id],
        )
        .map_err(error)?;
        tx.commit().map_err(error)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
    .map_err(error)?
}

fn run_sample(
    demo: &std::path::Path,
    job: &str,
) -> std::io::Result<(String, Option<folders::Report>)> {
    match job {
        "pdfs" => {
            let report = folders::sample(demo)?;
            Ok((format!("{} sample PDFs copied into monthly folders.{}",
                report.copied,
                if report.failed > 0 { " Some files could not be copied." } else { "" }),
                Some(report)))
        }
        "sales" => Ok(("Sample inquiry: A customer needs two replacement pumps this month.\n\nDraft reply: Thanks for reaching out. Could you share the pump model, delivery location, and target date so we can confirm availability?".to_owned(), None)),
        "summary" => Ok(("Sample daily summary\n• Two orders ready for review\n• One delivery awaiting a tracking number\n• Next step: confirm the delivery update".to_owned(), None)),
        _ => Err(std::io::Error::other("Unknown sample job.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_preserves_legacy_data_and_config() -> rusqlite::Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE workspace (id INTEGER PRIMARY KEY, revision INTEGER, data TEXT);
             INSERT INTO workspace VALUES (1, 12, 'legacy chat');",
        )?;
        migrate(&mut db)?;
        db.execute(
            "UPDATE jobs SET cadence='weekly', enabled=1, next_due=99 WHERE id='sales'",
            [],
        )?;
        migrate(&mut db)?;
        assert_eq!(
            db.query_row("SELECT data FROM workspace WHERE revision=12", [], |r| {
                r.get::<_, String>(0)
            })?,
            "legacy chat"
        );
        assert_eq!(
            db.query_row("SELECT next_due FROM jobs WHERE id='sales'", [], |r| r
                .get::<_, i64>(0))?,
            99
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, i64>(0))?,
            3
        );
        Ok(())
    }

    #[test]
    fn scheduler_queues_only_due_jobs_and_claims_each_approval_once() -> rusqlite::Result<()> {
        let mut db = Connection::open_in_memory()?;
        migrate(&mut db)?;
        db.execute_batch(
            "UPDATE jobs SET cadence='daily', enabled=1, next_due=100 WHERE id='pdfs';
             UPDATE jobs SET cadence='weekly', enabled=1, next_due=100 WHERE id='sales';
             UPDATE jobs SET cadence='daily', enabled=0, next_due=100 WHERE id='summary';",
        )?;
        queue_due(&mut db, 99)?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM job_runs", [], |r| r.get::<_, i64>(0))?,
            0
        );
        queue_due(&mut db, 100)?;
        queue_due(&mut db, 100 + DAY)?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM job_runs WHERE status='needs_approval' AND result IS NULL",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            2
        );
        assert_eq!(
            db.query_row("SELECT next_due FROM jobs WHERE id='sales'", [], |r| r
                .get::<_, i64>(0))?,
            100 + 7 * DAY
        );
        let id: String = db.query_row("SELECT id FROM job_runs WHERE job_id='pdfs'", [], |r| {
            r.get(0)
        })?;
        assert_eq!(claim_approval(&db, &id)?.as_deref(), Some("pdfs"));
        assert_eq!(claim_approval(&db, &id)?, None);
        queue_due(&mut db, 100 + 2 * DAY)?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM job_runs WHERE job_id='pdfs'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn sample_operation_is_not_replayed_and_scheduled_work_waits() {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().join("data.sqlite3");
        let (listener, router, url) = crate::server::start(path.clone(), Default::default())
            .await
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let (origin, token) = url.split_once('#').unwrap();
        let client = reqwest::Client::new();
        let post = |route: &str| {
            client
                .post(format!("{origin}{route}"))
                .header("x-openkait-session", token)
        };
        let db = Connection::open(path).unwrap();
        db.execute(
            "INSERT INTO job_runs (id, job_id, origin, status, created_at) VALUES ('pending', 'pdfs', 'scheduled', 'needs_approval', ?1)",
            [now()],
        ).unwrap();
        assert!(!base.path().join("Folder Demo").exists());
        let try_id = Uuid::new_v4();
        let sample = || post("api/jobs/sales/try").json(&serde_json::json!({"id":try_id}));
        assert_eq!(
            sample().send().await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            sample().send().await.unwrap().status(),
            StatusCode::CONFLICT
        );
        assert!(!base.path().join("Folder Demo").exists());
        assert_eq!(
            post("api/job-runs/pending/approve")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            post("api/job-runs/pending/approve")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            std::fs::read_dir(base.path().join("Folder Demo"))
                .unwrap()
                .count(),
            1
        );
        let board: serde_json::Value = client
            .get(format!("{origin}api/jobs"))
            .header("x-openkait-session", token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let run = board["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|run| run["id"] == "pending")
            .unwrap();
        assert_eq!(run["status"], "done");
        assert_eq!(run["can_undo"], true);
        assert!(run["output_id"].is_string());
        assert_eq!(board["pdf_preview"]["changes"].as_array().unwrap().len(), 3);
        server.abort();
    }
}
