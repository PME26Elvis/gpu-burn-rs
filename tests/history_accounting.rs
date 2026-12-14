use chrono::{DateTime, TimeZone, Utc};
use gpu_burn_rs::history::{SessionStatus, Store, parse_since};
use rusqlite::{Connection, params};
use std::fs;
use tempfile::TempDir;

fn instant(value: &str) -> DateTime<Utc> {
    parse_since(value).unwrap()
}

fn finished(store: &Store, start: &str, elapsed: f64, status: SessionStatus) -> String {
    let session = store.create(18000, "maximum").unwrap();
    store.mark_running(&session.id, instant(start)).unwrap();
    store.checkpoint(&session.id, elapsed).unwrap();
    store
        .finish(&session.id, elapsed, status, Some(0), "test fixture")
        .unwrap();
    session.id
}

#[test]
fn interrupted_four_hours_and_completed_five_hours_equal_nine() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    finished(
        &store,
        "2026-08-11T14:00:00Z",
        14400.0,
        SessionStatus::Interrupted,
    );
    finished(
        &store,
        "2026-08-12T08:00:00Z",
        18000.0,
        SessionStatus::Completed,
    );
    let snapshot = store.snapshot(None).unwrap();
    assert_eq!(snapshot.total, 32400.0);
    assert_eq!(snapshot.scope_total / 3600.0, 9.0);
    assert_eq!(snapshot.count, 2);
    let after_midnight = store.snapshot(Some("2026-08-12T00:00:00+08:00")).unwrap();
    assert_eq!(after_midnight.scope_total, 25200.0);
    assert_eq!(after_midnight.scope_count, 2);
    assert_eq!(after_midnight.total, snapshot.total);
    assert_eq!(
        store
            .snapshot(Some("2026-08-12T13:00:00Z"))
            .unwrap()
            .scope_total,
        0.0
    );
    assert!(
        store
            .total_text(Some("2026-08-12T00:00:00+08:00"))
            .unwrap()
            .contains("Total hours: 7.0000")
    );
    store.export().unwrap();
    let total = fs::read_to_string(dir.path().join("total.txt")).unwrap();
    assert!(total.contains("Total hours: 9.0000"));
    assert!(!total.contains("Total seconds"));
    let mut csv = csv::Reader::from_path(dir.path().join("history.csv")).unwrap();
    let headers = csv.headers().unwrap().clone();
    let elapsed_hours = headers.iter().position(|v| v == "elapsed_hours").unwrap();
    let records: Vec<_> = csv.records().map(Result::unwrap).collect();
    assert_eq!(&records[0][elapsed_hours], "4.000000");
    assert_eq!(&records[1][elapsed_hours], "5.000000");
    // The CSV reader owns an open destination handle. Windows may reject
    // MoveFileEx replacement until that handle closes, even after EOF.
    drop(csv);
    // Atomic replacement works when the exports already exist (also on Windows).
    store.export().unwrap();
    assert!(
        fs::read_to_string(dir.path().join("total.txt"))
            .unwrap()
            .contains("9.0000")
    );
}

#[test]
fn source_start_plus_saved_elapsed_controls_scope_not_recovery_date() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let record = store.create(18000, "friendly").unwrap();
    store
        .mark_running(&record.id, instant("2026-08-11T14:00:00Z"))
        .unwrap();
    store.checkpoint(&record.id, 14400.0).unwrap();
    let active = store.snapshot(Some("2026-08-11T16:00:00Z")).unwrap();
    assert_eq!(active.scope_total, 7200.0);
    assert!(active.session.is_some());
    assert_eq!(store.recover_active("supervisor has exited").unwrap(), 1);
    let reopened = Store::open(dir.path()).unwrap();
    let recovered = reopened.get(&record.id).unwrap().unwrap();
    assert_eq!(recovered.status, SessionStatus::Interrupted);
    assert_eq!(recovered.elapsed, 14400.0);
    assert_eq!(
        reopened
            .snapshot(Some("2026-08-12T00:00:00Z"))
            .unwrap()
            .scope_total,
        0.0
    );
    assert_eq!(reopened.snapshot(None).unwrap().total, 14400.0);
    assert_eq!(reopened.recover_active("idempotent").unwrap(), 0);
}

#[test]
fn stop_and_checkpoint_are_separate_and_stale_stops_do_not_affect_next_session() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let a = store.create(18000, "friendly").unwrap();
    assert!(store.create(43200, "maximum").is_err());
    assert!(store.request_stop(&a.id).unwrap());
    assert!(!store.mark_running(&a.id, Utc::now()).unwrap());
    assert!(store.checkpoint(&a.id, 1.0).is_err());
    store
        .finish(
            &a.id,
            0.0,
            SessionStatus::Interrupted,
            None,
            "stopped during startup",
        )
        .unwrap();
    let b = store.create(43200, "maximum").unwrap();
    assert!(!store.request_stop(&a.id).unwrap());
    assert!(!store.request_stop("not-a-session").unwrap());
    assert!(store.mark_running(&b.id, Utc::now()).unwrap());
    assert!(store.request_stop(&b.id).unwrap());
    store.checkpoint(&b.id, 2.5).unwrap();
    let active = store.active().unwrap().unwrap();
    assert_eq!(active.status, SessionStatus::Stopping);
    assert!(active.stop_requested);
    assert_eq!(active.elapsed, 2.5);
    assert!(store.checkpoint(&b.id, 2.0).is_err());
    assert!(store.checkpoint(&b.id, f64::NAN).is_err());
    assert!(store.checkpoint(&b.id, f64::INFINITY).is_err());
    assert!(
        store
            .finish(&b.id, -1.0, SessionStatus::Failed, None, "bad")
            .is_err()
    );
    assert_eq!(store.get(&b.id).unwrap().unwrap().elapsed, 2.5);
    store
        .finish(&b.id, 3.0, SessionStatus::Interrupted, None, "stopped")
        .unwrap();
}

#[test]
fn date_offsets_precision_and_invalid_inputs() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    finished(
        &store,
        "2026-08-11T16:00:00.500Z",
        2.5,
        SessionStatus::Completed,
    );
    assert_eq!(
        store
            .snapshot(Some("2026-08-12T00:00:01.000+08:00"))
            .unwrap()
            .scope_total,
        2.0
    );
    assert_eq!(
        store
            .snapshot(Some("2026-08-11T16:00:03Z"))
            .unwrap()
            .scope_count,
        0
    );
    for input in [
        "2026-08-12",
        "2026-08-12T00:00:00",
        "2026-02-30T00:00:00Z",
        "garbage",
        "",
    ] {
        assert!(
            store.snapshot(Some(input)).is_err(),
            "should reject {input:?}"
        );
    }
    // DST transition is represented by the explicit offset, not assumed local zone.
    assert_eq!(
        parse_since("2026-03-08T00:00:00-05:00").unwrap(),
        Utc.with_ymd_and_hms(2026, 3, 8, 5, 0, 0).unwrap()
    );
}

fn legacy_db(path: &std::path::Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("CREATE TABLE sessions(id TEXT PRIMARY KEY,created_at TEXT NOT NULL,started_at TEXT,ended_at TEXT,target INTEGER,elapsed REAL,status TEXT,exit_code INTEGER,detail TEXT NOT NULL DEFAULT '');").unwrap();
    conn
}

fn legacy_insert(conn: &Connection, id: &str, elapsed: f64, status: &str) {
    conn.execute("INSERT INTO sessions(id,created_at,started_at,ended_at,target,elapsed,status,detail) VALUES(?1,'2026-08-11T14:00:00+00:00','2026-08-11T14:00:00+00:00','2026-08-14T00:00:00+00:00',18000,?2,?3,'legacy fixture')", params![id, elapsed, status]).unwrap();
}

#[test]
fn import_is_read_only_namespaced_idempotent_and_preserves_checkpoint() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("legacy.sqlite3");
    let source_db = legacy_db(&source);
    legacy_insert(&source_db, "original", 14400.0, "running");
    drop(source_db);
    let before = fs::read(&source).unwrap();
    let store = Store::open(dir.path().join("new")).unwrap();
    let imported = store.import_legacy(&source).unwrap();
    assert_eq!(imported.imported, 1);
    assert_eq!(imported.normalized_active, 1);
    assert_eq!(fs::read(&source).unwrap(), before);
    assert!(!dir.path().join("legacy.sqlite3-shm").exists());
    assert!(!dir.path().join("legacy.sqlite3-wal").exists());
    let record = store.latest().unwrap().unwrap();
    assert!(record.id.starts_with("legacy-"));
    assert_eq!(record.mode, "legacy");
    assert_eq!(record.status, SessionStatus::Interrupted);
    assert_eq!(record.elapsed, 14400.0);
    assert_eq!(
        store
            .snapshot(Some("2026-08-12T00:00:00+08:00"))
            .unwrap()
            .scope_total,
        7200.0
    );
    assert_eq!(
        store
            .snapshot(Some("2026-08-13T00:00:00Z"))
            .unwrap()
            .scope_total,
        0.0
    );
    let second = store.import_legacy(&source).unwrap();
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 1);
    // Reimporting a copy from a different filename does not duplicate history.
    let copy = dir.path().join("copy.sqlite3");
    fs::copy(&source, &copy).unwrap();
    assert_eq!(store.import_legacy(&copy).unwrap().skipped, 1);
    assert_eq!(store.snapshot(None).unwrap().total, 14400.0);
    assert!(store.import_legacy(store.db_path()).is_err());
}

#[test]
fn malformed_import_rolls_back_all_rows_and_changed_duplicates_do_not_double_count() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("legacy.sqlite3");
    let source_db = legacy_db(&source);
    legacy_insert(&source_db, "good", 14400.0, "completed");
    legacy_insert(&source_db, "bad", -4.0, "failed");
    let store = Store::open(dir.path().join("new")).unwrap();
    assert!(store.import_legacy(&source).is_err());
    assert_eq!(store.snapshot(None).unwrap().count, 0);
    source_db
        .execute("DELETE FROM sessions WHERE id='bad'", [])
        .unwrap();
    assert_eq!(store.import_legacy(&source).unwrap().imported, 1);
    legacy_insert(&source_db, "new-first", 10.0, "completed");
    source_db
        .execute("UPDATE sessions SET elapsed=15000 WHERE id='good'", [])
        .unwrap();
    assert!(store.import_legacy(&source).is_err());
    assert_eq!(store.snapshot(None).unwrap().count, 1);
    assert_eq!(store.snapshot(None).unwrap().total, 14400.0);
}

#[test]
fn wal_source_is_imported_from_private_copy_without_checkpointing_source() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("legacy.sqlite3");
    let source_db = legacy_db(&source);
    source_db
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    source_db
        .pragma_update(None, "wal_autocheckpoint", 0)
        .unwrap();
    legacy_insert(&source_db, "in-wal", 18000.0, "completed");
    let wal = dir.path().join("legacy.sqlite3-wal");
    let shm = dir.path().join("legacy.sqlite3-shm");
    let before = (
        fs::read(&source).unwrap(),
        fs::read(&wal).unwrap(),
        fs::read(&shm).unwrap(),
    );
    let store = Store::open(dir.path().join("new")).unwrap();
    assert_eq!(store.import_legacy(&source).unwrap().imported, 1);
    assert_eq!(store.snapshot(None).unwrap().total, 18000.0);
    assert_eq!(
        (
            fs::read(&source).unwrap(),
            fs::read(&wal).unwrap(),
            fs::read(&shm).unwrap()
        ),
        before
    );
}

#[test]
fn competing_connections_enforce_one_active_session() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let store = store.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                store.create(18000, "friendly").is_ok()
            })
        })
        .collect();
    assert_eq!(
        threads
            .into_iter()
            .map(|t| usize::from(t.join().unwrap()))
            .sum::<usize>(),
        1
    );
    assert_eq!(store.snapshot(None).unwrap().count, 1);
}

#[test]
fn importing_old_history_during_new_session_keeps_active_and_latest_identity() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path().join("new")).unwrap();
    let native = store.create(60, "max").unwrap();
    assert_eq!(native.mode, "maximum");
    store.mark_running(&native.id, Utc::now()).unwrap();
    store.checkpoint(&native.id, 3.0).unwrap();
    let source = dir.path().join("legacy.sqlite3");
    let source_db = legacy_db(&source);
    legacy_insert(&source_db, "old", 100.0, "completed");
    assert_eq!(store.import_legacy(&source).unwrap().imported, 1);
    let snapshot = store.snapshot(None).unwrap();
    assert_eq!(snapshot.total, 103.0);
    assert_eq!(snapshot.session.unwrap().id, native.id);
    assert_eq!(snapshot.last.unwrap().id, native.id);
    assert_eq!(store.latest().unwrap().unwrap().id, native.id);
}

#[test]
fn live_rollback_journal_and_native_database_import_are_refused() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("legacy.sqlite3");
    let source_db = legacy_db(&source);
    legacy_insert(&source_db, "old", 60.0, "completed");
    source_db
        .execute_batch("BEGIN IMMEDIATE; UPDATE sessions SET elapsed=120;")
        .unwrap();
    let store = Store::open(dir.path().join("new")).unwrap();
    assert!(store.import_legacy(&source).is_err());
    assert_eq!(store.snapshot(None).unwrap().count, 0);
    source_db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(store.import_legacy(&source).unwrap().imported, 1);
    let other = Store::open(dir.path().join("another-native")).unwrap();
    assert!(other.import_legacy(store.db_path()).is_err());
}
