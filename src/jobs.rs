use crate::{
    examples, folders,
    server::{ApiError, App},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

type Database = Arc<Mutex<Connection>>;
const DAY: i64 = 86_400;
const MORNING: i64 = 8 * 3_600;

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
    CREATE TABLE IF NOT EXISTS job_clock (
        id INTEGER PRIMARY KEY CHECK (id = 1), utc_offset INTEGER NOT NULL
    );
    INSERT OR IGNORE INTO job_clock VALUES (1, 0);
    INSERT OR IGNORE INTO jobs (id) VALUES ('pdfs'), ('sales'), ('summary');
";

pub(crate) fn migrate(db: &mut Connection) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    tx.execute_batch(MIGRATION)?;
    tx.execute_batch(examples::MIGRATION)?;
    tx.commit()
}

#[derive(Serialize)]
pub(crate) struct Board {
    jobs: Vec<Job>,
    runs: Vec<Run>,
}

#[derive(Serialize)]
struct Job {
    id: String,
    cadence: String,
    enabled: bool,
    next_due: Option<i64>,
    card: Option<CardInfo>,
}

#[derive(Serialize)]
struct CardInfo {
    name: String,
    task: String,
    format: String,
    file_name: String,
    tried: bool,
}

#[derive(Serialize)]
struct Run {
    id: String,
    job_id: String,
    origin: String,
    status: String,
    created_at: i64,
    result: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Cadence {
    Manual,
    Weekdays,
    Daily,
    Weekly,
}

impl Cadence {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Weekdays => "weekdays",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
        }
    }

    fn next_due(&self, now: i64, utc_offset: i64) -> Option<i64> {
        match self {
            Self::Manual => None,
            Self::Weekdays => Some(next_weekday_morning(now, utc_offset)),
            Self::Daily => Some(now + DAY),
            Self::Weekly => Some(now + 7 * DAY),
        }
    }
}

/// The next Monday to Friday at 08:00 local time, strictly after `now`.
fn next_weekday_morning(now: i64, utc_offset: i64) -> i64 {
    let local = now + utc_offset * 60;
    let mut day = local.div_euclid(DAY);
    if local >= day * DAY + MORNING {
        day += 1;
    }
    // Day 0 was a Thursday, so this counts Monday as 0 and the weekend as 5 and 6.
    while (day + 3).rem_euclid(7) > 4 {
        day += 1;
    }
    day * DAY + MORNING - utc_offset * 60
}

fn utc_offset(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row("SELECT utc_offset FROM job_clock", [], |row| row.get(0))
}

#[derive(Deserialize)]
pub(crate) struct Clock {
    utc_offset: i64,
}

/// Records the local time zone. Moves weekday jobs along when it changes, so 08:00 stays 08:00.
fn set_clock(db: &mut Connection, offset: i64) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    tx.execute(
        "UPDATE jobs SET next_due = next_due + 60 * ((SELECT utc_offset FROM job_clock) - ?1)
         WHERE cadence = 'weekdays' AND next_due IS NOT NULL",
        [offset],
    )?;
    tx.execute("UPDATE job_clock SET utc_offset = ?1", [offset])?;
    tx.commit()
}

pub(crate) async fn clock(
    State(app): State<App>,
    Json(clock): Json<Clock>,
) -> Result<StatusCode, ApiError> {
    if clock.utc_offset.abs() > 14 * 60 {
        return Err((StatusCode::BAD_REQUEST, "Unknown time zone."));
    }
    database(app.db, move |db| {
        set_clock(db, clock.utc_offset).map_err(error)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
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

pub(crate) fn error(detail: impl std::fmt::Display) -> ApiError {
    eprintln!("Jobs: {detail}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not update local jobs.",
    )
}

pub(crate) async fn database<T: Send + 'static>(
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
    let weekday = next_weekday_morning(now, utc_offset(&tx)?);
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
        "UPDATE jobs SET next_due = ?1 + CASE cadence WHEN 'daily' THEN ?2
             WHEN 'weekdays' THEN ?4 - ?1 ELSE ?3 END
         WHERE enabled = 1 AND next_due <= ?1",
        params![now, DAY, 7 * DAY, weekday],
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
            .prepare(
                "SELECT id, cadence, enabled, next_due, name, task, format, file_name, tried
                 FROM jobs LEFT JOIN job_cards ON job_id = id ORDER BY jobs.rowid",
            )
            .map_err(error)?;
        let jobs = settings
            .query_map([], |row| {
                Ok(Job {
                    id: row.get(0)?,
                    cadence: row.get(1)?,
                    enabled: row.get(2)?,
                    next_due: row.get(3)?,
                    card: match row.get::<_, Option<String>>(4)? {
                        None => None,
                        Some(name) => Some(CardInfo {
                            name,
                            task: row.get(5)?,
                            format: row.get(6)?,
                            file_name: row.get(7)?,
                            tried: row.get(8)?,
                        }),
                    },
                })
            })
            .map_err(error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(error)?;
        let mut history = db
            .prepare(
                "SELECT id, job_id, origin, status, created_at, result FROM job_runs
             ORDER BY CASE status WHEN 'needs_approval' THEN 0 WHEN 'running' THEN 1 ELSE 2 END,
                      created_at DESC, rowid DESC LIMIT 50",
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
                })
            })
            .map_err(error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(error)?;
        Ok(Json(Board { jobs, runs }))
    })
    .await
}

pub(crate) async fn configure(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(settings): Json<Settings>,
) -> Result<StatusCode, ApiError> {
    database(app.db, move |db| {
        if settings.enabled && examples::needs_try(db, &id).map_err(error)? {
            return Err((StatusCode::CONFLICT, "Try this job with the sample before turning it on."));
        }
        let cadence = settings.cadence.name();
        let next_due = settings.cadence.next_due(now(), utc_offset(db).map_err(error)?)
            .filter(|_| settings.enabled);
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
        let (job, card) = {
            let connection = db.lock().map_err(error)?;
            let job = claim(&connection, &id)?;
            let card = examples::load(&connection, &job).map_err(error)?;
            (job, card)
        };
        let outcome = match &card {
            Some(card) => card.run().map_err(std::io::Error::other),
            None => run_sample(&demo, &job),
        };
        let (status, report) = match outcome {
            Ok(report) => ("done", report),
            Err(err) => {
                eprintln!("Job run: {err}");
                (
                    "failed",
                    "Could not complete the sample job. Check local storage and try again."
                        .to_owned(),
                )
            }
        };
        let connection = db.lock().map_err(error)?;
        if card.is_some() && status == "done" {
            examples::mark_tried(&connection, &job).map_err(error)?;
        }
        connection
            .execute(
                "UPDATE job_runs SET status = ?1, result = ?2 WHERE id = ?3 AND status = 'running'",
                params![status, report, id],
            )
            .map_err(error)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
    .map_err(error)?
}

fn run_sample(demo: &std::path::Path, job: &str) -> std::io::Result<String> {
    match job {
        "pdfs" => {
            let report = folders::sample(demo)?;
            if report.failed > 0 { return Err(std::io::Error::other("Sample PDFs could not be copied.")); }
            Ok(format!("{} sample PDFs copied into monthly folders.\nSaved to {}", report.copied, report.paths.output.unwrap_or_default().display()))
        }
        "sales" => Ok("Sample inquiry: A customer needs two replacement pumps this month.\n\nDraft reply: Thanks for reaching out. Could you share the pump model, delivery location, and target date so we can confirm availability?".to_owned()),
        "summary" => Ok("Sample daily summary\n• Two orders ready for review\n• One delivery awaiting a tracking number\n• Next step: confirm the delivery update".to_owned()),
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

    #[test]
    fn weekday_mornings_follow_local_time() -> rusqlite::Result<()> {
        // 2027-01-01 was a Friday. Times below are local, eight hours ahead of UTC.
        const FRIDAY: i64 = 1_798_761_600 - 8 * 3_600;
        let at = |day: i64, hour: i64| FRIDAY + day * DAY + hour * 3_600;
        assert_eq!(next_weekday_morning(at(0, 7), 480), at(0, 8));
        assert_eq!(next_weekday_morning(at(0, 8), 480), at(3, 8));
        assert_eq!(next_weekday_morning(at(2, 23), 480), at(3, 8));
        assert_eq!(next_weekday_morning(at(3, 9), 480), at(4, 8));

        let mut db = Connection::open_in_memory()?;
        migrate(&mut db)?;
        set_clock(&mut db, 480)?;
        db.execute(
            "UPDATE jobs SET cadence='weekdays', enabled=1, next_due=?1 WHERE id='sales'",
            [at(0, 8)],
        )?;
        queue_due(&mut db, at(0, 8) + 5)?;
        let due = |db: &Connection| {
            db.query_row(
                "SELECT next_due, (SELECT count(*) FROM job_runs) FROM jobs WHERE id='sales'",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
        };
        assert_eq!(due(&db)?, (at(3, 8), 1));
        set_clock(&mut db, 540)?;
        assert_eq!(due(&db)?.0, at(3, 7));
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
        server.abort();
    }
}
