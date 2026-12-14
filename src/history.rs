//! Durable session accounting. SQLite is authoritative; text files are snapshots.
//!
//! Elapsed time is supplied by the supervisor from its monotonic clock. This module
//! never estimates missing time from the wall clock, a PID, or a recovery timestamp.

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::{NamedTempFile, TempDir};
use uuid::Uuid;

const SESSION_COLUMNS: &str = "id, created_at, started_at, ended_at, target, elapsed, status, stop_requested, worker_pid, worker_identity, exit_code, detail, mode";
const ACTIVE_SQL: &str = "status IN ('starting','running','stopping')";
const MAX_IMPORT_BYTES: u64 = 256 * 1024 * 1024;
// Validation bound, not a session-duration limit: reject corrupt or malicious data.
const MAX_RECORDED_SECONDS: f64 = 100.0 * 366.0 * 24.0 * 3600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Starting,
    Running,
    Stopping,
    Completed,
    Interrupted,
    Failed,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Completed => "completed",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Stopping)
    }

    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "starting" => Self::Starting,
            "running" => Self::Running,
            "stopping" => Self::Stopping,
            "completed" => Self::Completed,
            "interrupted" => Self::Interrupted,
            "failed" => Self::Failed,
            _ => bail!("Unknown session status: {value}"),
        })
    }
}

impl std::fmt::Display for SessionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub created_at: String,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub target: u64,
    pub elapsed: f64,
    pub status: SessionStatus,
    pub stop_requested: bool,
    pub worker_pid: Option<u32>,
    pub worker_identity: Option<String>,
    pub exit_code: Option<i32>,
    pub detail: String,
    pub mode: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistorySnapshot {
    pub total: f64,
    pub count: u64,
    pub scope_since: Option<String>,
    pub scope_total: f64,
    pub scope_count: u64,
    pub session: Option<Session>,
    pub last: Option<Session>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportReport {
    pub imported: u64,
    pub skipped: u64,
    pub normalized_active: u64,
}

#[derive(Debug, Clone)]
pub struct Store {
    data_dir: PathBuf,
    db_path: PathBuf,
}

fn timestamp(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Micros, true)
}

/// Require an explicit UTC offset. Local calendar dates must be converted by the
/// caller using the browser's timezone; assuming the machine's timezone is wrong.
pub fn parse_since(value: &str) -> Result<DateTime<Utc>> {
    ensure!(
        value.len() <= 64 && value.contains('T'),
        "Start date must be an RFC3339 timestamp with an explicit timezone"
    );
    DateTime::parse_from_rfc3339(value)
        .map(|x| x.with_timezone(&Utc))
        .context("Invalid start date; include a timezone, for example 2026-08-11T16:00:00Z")
}

fn validate_elapsed(elapsed: f64) -> Result<()> {
    ensure!(
        elapsed.is_finite() && (0.0..=MAX_RECORDED_SECONDS).contains(&elapsed),
        "Elapsed seconds must be finite and nonnegative"
    );
    Ok(())
}

fn read_session(row: &Row<'_>) -> rusqlite::Result<Session> {
    let status: String = row.get(6)?;
    let parsed = SessionStatus::parse(&status).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            6,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                e.to_string(),
            )),
        )
    })?;
    Ok(Session {
        id: row.get(0)?,
        created_at: row.get(1)?,
        started_at: row.get(2)?,
        ended_at: row.get(3)?,
        target: row.get(4)?,
        elapsed: row.get(5)?,
        status: parsed,
        stop_requested: row.get(7)?,
        worker_pid: row.get(8)?,
        worker_identity: row.get(9)?,
        exit_code: row.get(10)?,
        detail: row.get(11)?,
        mode: row.get(12)?,
    })
}

fn query_session(conn: &Connection, id: &str) -> Result<Option<Session>> {
    Ok(conn
        .query_row(
            &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id=?1"),
            [id],
            read_session,
        )
        .optional()?)
}

fn rows(conn: &Connection) -> Result<Vec<Session>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SESSION_COLUMNS} FROM sessions ORDER BY julianday(created_at), rowid"
    ))?;
    let records = stmt
        .query_map([], read_session)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for record in &records {
        validate_elapsed(record.elapsed)?;
    }
    Ok(records)
}

/// Mirrors the v2 counter: map saved monotonic elapsed time onto the UTC start
/// instant. `ended_at` is deliberately unused; it may be the crash recovery date.
pub fn scoped_totals(sessions: &[Session], since: Option<DateTime<Utc>>) -> Result<(f64, u64)> {
    let mut total = 0.0;
    let mut count = 0;
    for session in sessions {
        validate_elapsed(session.elapsed)?;
        match since {
            None => {
                total += session.elapsed;
                count += 1;
            }
            Some(cutoff) => {
                if session.elapsed == 0.0 {
                    continue;
                }
                let start =
                    parse_since(session.started_at.as_deref().unwrap_or(&session.created_at))?;
                let offset = (cutoff.timestamp() as f64 - start.timestamp() as f64)
                    + (cutoff.timestamp_subsec_nanos() as f64
                        - start.timestamp_subsec_nanos() as f64)
                        / 1e9;
                let overlap = (session.elapsed - offset.max(0.0)).max(0.0);
                if overlap > 0.0 {
                    total += overlap;
                    count += 1;
                }
            }
        }
    }
    ensure!(total.is_finite(), "Recorded total is not finite");
    Ok((total, count))
}

fn snapshot_from(sessions: &[Session], since: Option<&str>) -> Result<HistorySnapshot> {
    let parsed = since.map(parse_since).transpose()?;
    let (total, count) = scoped_totals(sessions, None)?;
    let (scope_total, scope_count) = scoped_totals(sessions, parsed)?;
    Ok(HistorySnapshot {
        total,
        count,
        scope_since: since.map(str::to_owned),
        scope_total,
        scope_count,
        session: sessions.iter().find(|s| s.status.is_active()).cloned(),
        last: sessions.last().cloned(),
    })
}

fn total_text_from(snapshot: &HistorySnapshot) -> String {
    let range = match &snapshot.scope_since {
        Some(value) => format!("Since {value}"),
        None => "All time".to_owned(),
    };
    format!(
        "Total hours: {:.4}\nSessions: {}\nRange: {}\nUpdated (UTC): {}\n",
        snapshot.scope_total / 3600.0,
        snapshot.scope_count,
        range,
        timestamp(Utc::now())
    )
}

pub fn format_elapsed(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    format!(
        "{:02}:{:02}:{:02}",
        whole / 3600,
        (whole / 60) % 60,
        whole % 60
    )
}

fn csv_from(sessions: &[Session]) -> Result<Vec<u8>> {
    let mut out = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    out.write_record([
        "session_id",
        "started_utc",
        "ended_utc",
        "target_seconds",
        "elapsed_seconds",
        "elapsed_hms",
        "status",
        "exit_code",
        "target_hours",
        "elapsed_hours",
        "mode",
    ])?;
    for session in sessions {
        out.write_record([
            session.id.clone(),
            session
                .started_at
                .clone()
                .unwrap_or_else(|| session.created_at.clone()),
            session.ended_at.clone().unwrap_or_default(),
            session.target.to_string(),
            format!("{:.3}", session.elapsed),
            format_elapsed(session.elapsed),
            session.status.to_string(),
            session.exit_code.map(|n| n.to_string()).unwrap_or_default(),
            format!("{:.4}", session.target as f64 / 3600.0),
            format!("{:.6}", session.elapsed / 3600.0),
            session.mode.clone(),
        ])?;
    }
    out.flush()?;
    Ok(out.into_inner()?)
}

fn atomic_write(path: &Path, contents: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .context("Export path has no parent directory")?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(contents)?;
    temp.as_file_mut().sync_all()?;
    // tempfile::persist atomically replaces existing targets on Windows and Unix.
    temp.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

impl Store {
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self> {
        fs::create_dir_all(data_dir.as_ref()).context("Cannot create history directory")?;
        let data_dir = data_dir.as_ref().canonicalize()?;
        let this = Self {
            db_path: data_dir.join("sessions.sqlite3"),
            data_dir,
        };
        let mut conn = this.connect()?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY, created_at TEXT NOT NULL, started_at TEXT,
                ended_at TEXT, target INTEGER NOT NULL CHECK(target > 0),
                elapsed REAL NOT NULL DEFAULT 0 CHECK(elapsed >= 0),
                status TEXT NOT NULL, stop_requested INTEGER NOT NULL DEFAULT 0,
                worker_pid INTEGER, worker_identity TEXT, exit_code INTEGER,
                detail TEXT NOT NULL DEFAULT '', mode TEXT NOT NULL DEFAULT 'maximum'
             );
             CREATE UNIQUE INDEX IF NOT EXISTS one_active ON sessions ((1))
                WHERE status IN ('starting','running','stopping');
             CREATE TABLE IF NOT EXISTS legacy_imports (
                source_key TEXT PRIMARY KEY, content_hash TEXT NOT NULL,
                session_id TEXT NOT NULL UNIQUE REFERENCES sessions(id), imported_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS app_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT OR IGNORE INTO app_meta(key,value) VALUES ('application','gpu-burn-rs');",
        )?;
        // Compatible with an explicitly selected old v2 data directory; records
        // are not rewritten. Normal migration uses the read-only importer instead.
        let columns: Vec<String> = {
            let mut stmt = tx.prepare("PRAGMA table_info(sessions)")?;
            stmt.query_map([], |r| r.get(1))?
                .collect::<rusqlite::Result<_>>()?
        };
        if !columns.iter().any(|c| c == "worker_identity") {
            tx.execute_batch("ALTER TABLE sessions ADD COLUMN worker_identity TEXT")?;
        }
        if !columns.iter().any(|c| c == "mode") {
            tx.execute_batch(
                "ALTER TABLE sessions ADD COLUMN mode TEXT NOT NULL DEFAULT 'legacy'",
            )?;
        }
        tx.commit()?;
        Ok(this)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn connect(&self) -> Result<Connection> {
        let conn = Connection::open(&self.db_path).context("Cannot open session database")?;
        conn.busy_timeout(Duration::from_secs(10))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "trusted_schema", false)?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        Ok(conn)
    }

    pub fn create(&self, target: u64, mode: &str) -> Result<Session> {
        ensure!(
            target > 0 && target <= MAX_RECORDED_SECONDS as u64,
            "Invalid target duration"
        );
        let mode = if mode == "max" { "maximum" } else { mode };
        ensure!(
            matches!(mode, "maximum" | "friendly" | "simulation" | "mock"),
            "Invalid session mode"
        );
        let id = Uuid::new_v4().to_string();
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO sessions(id,created_at,target,status,mode) VALUES (?1,?2,?3,'starting',?4)",
            params![id, timestamp(Utc::now()), target, mode],
        ).context("A session may already be active; only one session is allowed")?;
        query_session(&conn, &id)?.context("Created session not found")
    }

    pub fn mark_running(&self, id: &str, started_at: DateTime<Utc>) -> Result<bool> {
        let conn = self.connect()?;
        Ok(conn.execute(
            "UPDATE sessions SET started_at=?2,status='running' WHERE id=?1 AND status='starting' AND stop_requested=0",
            params![id, timestamp(started_at)],
        )? == 1)
    }

    pub fn set_worker(&self, id: &str, pid: u32, identity: &str) -> Result<()> {
        ensure!(
            pid > 0 && !identity.is_empty() && identity.len() <= 4096,
            "Invalid worker identity"
        );
        let conn = self.connect()?;
        ensure!(conn.execute(
            &format!("UPDATE sessions SET worker_pid=?2,worker_identity=?3 WHERE id=?1 AND {ACTIVE_SQL}"),
            params![id, pid, identity],
        )? == 1, "Active session not found");
        Ok(())
    }

    pub fn checkpoint(&self, id: &str, elapsed: f64) -> Result<()> {
        validate_elapsed(elapsed)?;
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let session = query_session(&tx, id)?.context("Session not found")?;
        ensure!(
            session.status.is_active(),
            "Cannot checkpoint a finished session"
        );
        ensure!(
            elapsed >= session.elapsed,
            "Elapsed time cannot move backwards"
        );
        ensure!(
            elapsed == 0.0 || session.started_at.is_some(),
            "A positive elapsed time requires a recorded start instant"
        );
        tx.execute(
            "UPDATE sessions SET elapsed=?2 WHERE id=?1",
            params![id, elapsed],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn finish(
        &self,
        id: &str,
        elapsed: f64,
        status: SessionStatus,
        exit_code: Option<i32>,
        detail: &str,
    ) -> Result<Session> {
        validate_elapsed(elapsed)?;
        ensure!(!status.is_active(), "Finish requires a terminal status");
        ensure!(detail.len() <= 65536, "Session detail is too long");
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous = query_session(&tx, id)?.context("Session not found")?;
        ensure!(previous.status.is_active(), "Session has already finished");
        ensure!(
            elapsed >= previous.elapsed,
            "Elapsed time cannot move backwards"
        );
        ensure!(
            elapsed == 0.0 || previous.started_at.is_some(),
            "A positive elapsed time requires a recorded start instant"
        );
        tx.execute(
            "UPDATE sessions SET elapsed=?2,status=?3,ended_at=?4,exit_code=?5,detail=?6 WHERE id=?1",
            params![id, elapsed, status.as_str(), timestamp(Utc::now()), exit_code, detail],
        )?;
        let session = query_session(&tx, id)?.context("Finished session missing")?;
        tx.commit()?;
        Ok(session)
    }

    pub fn request_stop(&self, id: &str) -> Result<bool> {
        let conn = self.connect()?;
        Ok(conn.execute(
            &format!("UPDATE sessions SET stop_requested=1,status='stopping' WHERE id=?1 AND {ACTIVE_SQL}"),
            [id],
        )? == 1)
    }

    pub fn get(&self, id: &str) -> Result<Option<Session>> {
        query_session(&self.connect()?, id)
    }

    pub fn active(&self) -> Result<Option<Session>> {
        Ok(self
            .connect()?
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE {ACTIVE_SQL} LIMIT 1"),
                [],
                read_session,
            )
            .optional()?)
    }

    pub fn latest(&self) -> Result<Option<Session>> {
        Ok(self.connect()?.query_row(
            &format!("SELECT {SESSION_COLUMNS} FROM sessions ORDER BY julianday(created_at) DESC, rowid DESC LIMIT 1"),
            [], read_session,
        ).optional()?)
    }

    pub fn snapshot(&self, since: Option<&str>) -> Result<HistorySnapshot> {
        // Parse before touching the database, and read the entire snapshot with
        // one SELECT so total and active session cannot describe different commits.
        since.map(parse_since).transpose()?;
        snapshot_from(&rows(&self.connect()?)?, since)
    }

    pub fn list(&self, limit: usize, offset: usize) -> Result<Vec<Session>> {
        ensure!(
            limit <= 10000 && offset <= i64::MAX as usize,
            "Invalid history page"
        );
        let conn = self.connect()?;
        let mut stmt = conn.prepare(&format!("SELECT {SESSION_COLUMNS} FROM sessions ORDER BY julianday(created_at) DESC, rowid DESC LIMIT ?1 OFFSET ?2"))?;
        Ok(stmt
            .query_map(params![limit as i64, offset as i64], read_session)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn total_text(&self, since: Option<&str>) -> Result<String> {
        Ok(total_text_from(&self.snapshot(since)?))
    }

    pub fn csv(&self) -> Result<Vec<u8>> {
        csv_from(&rows(&self.connect()?)?)
    }

    /// Serialize competing exporters and writers with a short database lock.
    /// A crash between the two replacements can leave mismatched text snapshots;
    /// both are regenerated from SQLite on the next export.
    pub fn export(&self) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let records = rows(&tx)?;
        let total = total_text_from(&snapshot_from(&records, None)?);
        let csv = csv_from(&records)?;
        atomic_write(&self.data_dir.join("total.txt"), total.as_bytes())?;
        atomic_write(&self.data_dir.join("history.csv"), &csv)?;
        tx.commit()?;
        Ok(())
    }

    /// Refresh derived text files without treating a blocked destination as a
    /// session failure. Callers must still propagate database checkpoint errors.
    /// A later checkpoint, shutdown, or dashboard startup retries the exports.
    pub fn refresh_exports(&self) {
        if let Err(error) = self.export() {
            eprintln!(
                "Warning: could not refresh text exports (SQLite remains authoritative): {error:#}"
            );
        }
    }

    /// Caller must first prove the supervisor is no longer alive by acquiring its
    /// exclusive OS lock. Never call this simply because the HTTP server restarted.
    pub fn recover_active(&self, detail: &str) -> Result<u64> {
        ensure!(detail.len() <= 65536, "Session detail is too long");
        let conn = self.connect()?;
        Ok(conn.execute(
            &format!(
                "UPDATE sessions SET status='interrupted',ended_at=?1,detail=?2 WHERE {ACTIVE_SQL}"
            ),
            params![timestamp(Utc::now()), detail],
        )? as u64)
    }

    /// Import v2 records without opening the original database through SQLite.
    /// This prevents even creation/modification of source WAL/SHM sidecars.
    pub fn import_legacy(&self, source: impl AsRef<Path>) -> Result<ImportReport> {
        let source = source
            .as_ref()
            .canonicalize()
            .context("Legacy database does not exist")?;
        ensure!(source.is_file(), "Legacy source must be a SQLite file");
        ensure!(
            source != self.db_path.canonicalize()?,
            "Cannot import the destination database into itself"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let a = fs::metadata(&source)?;
            let b = fs::metadata(&self.db_path)?;
            ensure!(
                (a.dev(), a.ino()) != (b.dev(), b.ino()),
                "Cannot import the destination database through a hard link"
            );
        }
        let (_temp_dir, snapshot) = copy_stable_snapshot(&source)?;
        let source_db = Connection::open(&snapshot)?;
        source_db.pragma_update(None, "trusted_schema", false)?;
        source_db.pragma_update(None, "query_only", true)?;
        let app: Option<String> = source_db
            .query_row(
                "SELECT value FROM app_meta WHERE key='application'",
                [],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or_default();
        ensure!(
            app.as_deref() != Some("gpu-burn-rs"),
            "This is a native gpu-burn-rs database, not a legacy WSL dashboard database"
        );
        let integrity: String = source_db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        ensure!(
            integrity == "ok",
            "Legacy SQLite integrity check failed: {integrity}"
        );
        let imported = read_legacy(&source_db)?;
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut report = ImportReport::default();
        for legacy in imported {
            let prior: Option<String> = tx
                .query_row(
                    "SELECT content_hash FROM legacy_imports WHERE source_key=?1",
                    [&legacy.source_key],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(prior) = prior {
                ensure!(
                    prior == legacy.content_hash,
                    "Legacy session {} has changed since its earlier import; refusing to overwrite or double-count it",
                    legacy.original_id
                );
                report.skipped += 1;
                continue;
            }
            let record = legacy.session;
            tx.execute(
                "INSERT INTO sessions(id,created_at,started_at,ended_at,target,elapsed,status,stop_requested,exit_code,detail,mode)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,0,?8,?9,'legacy')",
                params![record.id, record.created_at, record.started_at, record.ended_at, record.target, record.elapsed,
                    record.status.as_str(), record.exit_code, record.detail],
            )?;
            tx.execute("INSERT INTO legacy_imports(source_key,content_hash,session_id,imported_at) VALUES(?1,?2,?3,?4)",
                params![legacy.source_key, legacy.content_hash, record.id, timestamp(Utc::now())])?;
            report.imported += 1;
            report.normalized_active += u64::from(legacy.was_active);
        }
        tx.commit()?;
        Ok(report)
    }
}

fn read_capped(path: &Path) -> Result<Vec<u8>> {
    ensure!(
        fs::metadata(path)?.len() <= MAX_IMPORT_BYTES,
        "Legacy file exceeds the 256 MiB import limit: {}",
        path.display()
    );
    // Bound the actual read as well if another process grows the file meanwhile.
    use std::io::Read;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_IMPORT_BYTES,
        "Legacy file grew beyond import limit"
    );
    Ok(bytes)
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::metadata(path) {
        Ok(_) => Ok(Some(read_capped(path)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn copy_stable_snapshot(source: &Path) -> Result<(TempDir, PathBuf)> {
    let mut wal_name = source.as_os_str().to_owned();
    wal_name.push("-wal");
    let wal = PathBuf::from(wal_name);
    let mut journal_name = source.as_os_str().to_owned();
    journal_name.push("-journal");
    let journal = PathBuf::from(journal_name);
    ensure!(
        read_optional(&journal)?
            .is_none_or(|bytes| bytes.is_empty() || bytes.iter().all(|byte| *byte == 0)),
        "Legacy rollback journal exists. Cleanly close the old dashboard before importing"
    );
    let first_db = read_capped(source)?;
    let first_wal = read_optional(&wal)?;
    let second_db = read_capped(source)?;
    let second_wal = read_optional(&wal)?;
    ensure!(
        first_db == second_db && first_wal == second_wal,
        "Legacy database is changing. Stop the old dashboard and session, then import again"
    );
    let temp = TempDir::new()?;
    let snapshot = temp.path().join("legacy.sqlite3");
    fs::write(&snapshot, first_db)?;
    if let Some(bytes) = first_wal {
        fs::write(temp.path().join("legacy.sqlite3-wal"), bytes)?;
    }
    Ok((temp, snapshot))
}

struct LegacyRow {
    original_id: String,
    source_key: String,
    content_hash: String,
    session: Session,
    was_active: bool,
}

fn fingerprint(parts: &[&[u8]]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update((part.len() as u64).to_le_bytes());
        digest.update(part);
    }
    format!("{:x}", digest.finalize())
}

fn normalized_date(value: &str) -> Result<String> {
    Ok(timestamp(parse_since(value)?))
}

fn read_legacy(conn: &Connection) -> Result<Vec<LegacyRow>> {
    let mut stmt = conn.prepare("SELECT id,created_at,started_at,ended_at,target,elapsed,status,exit_code,detail FROM sessions ORDER BY rowid")
        .context("Source is not a compatible v1/v2 dashboard database")?;
    let mut cursor = stmt.query([])?;
    let mut output = Vec::new();
    while let Some(row) = cursor.next()? {
        let id: String = row.get(0)?;
        ensure!(
            !id.is_empty() && id.len() <= 1024,
            "Invalid legacy session identifier"
        );
        let created: String = row.get(1)?;
        let started: Option<String> = row.get(2)?;
        let ended: Option<String> = row.get(3)?;
        let target: i64 = row.get(4)?;
        let elapsed: f64 = row.get(5)?;
        let state: String = row.get(6)?;
        let exit_code: Option<i32> = row.get(7)?;
        let detail: String = row.get(8)?;
        ensure!(
            target > 0 && target as f64 <= MAX_RECORDED_SECONDS,
            "Invalid legacy target duration in session {id}"
        );
        validate_elapsed(elapsed)
            .with_context(|| format!("Invalid legacy duration in session {id}"))?;
        ensure!(detail.len() <= 65536, "Legacy session detail is too long");
        let status = SessionStatus::parse(&state)?;
        let created_at = normalized_date(&created)?;
        let started_at = started.as_deref().map(normalized_date).transpose()?;
        let ended_at = ended.as_deref().map(normalized_date).transpose()?;
        // Old v1 may not have recorded a start for very early failure. Its own
        // scoped counter falls back to created_at; retain that behavior.
        let source_key = fingerprint(&[b"sessions-v1-v2", id.as_bytes(), created_at.as_bytes()]);
        let content_hash = fingerprint(&[
            id.as_bytes(),
            created_at.as_bytes(),
            started_at.as_deref().unwrap_or("").as_bytes(),
            ended_at.as_deref().unwrap_or("").as_bytes(),
            &target.to_le_bytes(),
            &elapsed.to_bits().to_le_bytes(),
            state.as_bytes(),
            exit_code
                .map(|n| n.to_string())
                .unwrap_or_default()
                .as_bytes(),
            detail.as_bytes(),
        ]);
        let was_active = status.is_active();
        output.push(LegacyRow {
            original_id: id,
            source_key: source_key.clone(),
            content_hash,
            was_active,
            session: Session {
                id: format!("legacy-{source_key}"),
                created_at,
                started_at,
                ended_at: if was_active {
                    Some(timestamp(Utc::now()))
                } else {
                    ended_at
                },
                target: target as u64,
                elapsed,
                status: if was_active {
                    SessionStatus::Interrupted
                } else {
                    status
                },
                stop_requested: false,
                worker_pid: None,
                worker_identity: None,
                exit_code,
                detail: if was_active {
                    "Imported interrupted legacy snapshot; last recorded elapsed time retained."
                        .to_owned()
                } else {
                    detail
                },
                mode: "legacy".to_owned(),
            },
        });
    }
    Ok(output)
}
