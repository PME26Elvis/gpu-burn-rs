//! Real executable/process tests. Every worker uses explicit CPU simulation and
//! every database lives in a temporary directory; these tests never initialize CUDA.
use gpu_burn_rs::{
    engine::EngineConfig,
    history::{Session, SessionStatus},
    process::FileLock,
    session::Manager,
};
use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

struct Fixture {
    manager: Manager,
    _directory: TempDir,
}
impl Fixture {
    fn new() -> Self {
        let directory = TempDir::new().unwrap();
        let mut manager =
            Manager::new(directory.path(), EngineConfig::default(), vec![], true).unwrap();
        manager.executable = PathBuf::from(assert_cmd::cargo::cargo_bin!("gpu-burn-rs"));
        manager.defaults.stop_grace_secs = 1;
        Self {
            manager,
            _directory: directory,
        }
    }
    fn wait_record(
        &self,
        id: &str,
        predicate: impl Fn(&Session) -> bool,
        timeout: Duration,
    ) -> Session {
        let deadline = Instant::now() + timeout;
        loop {
            self.manager.recover().unwrap();
            let record = self.manager.store.get(id).unwrap().unwrap();
            if predicate(&record) {
                return record;
            }
            if Instant::now() >= deadline {
                let log = std::fs::read_to_string(
                    self.manager
                        .data_dir
                        .join("logs")
                        .join(format!("{id}.supervisor.log")),
                )
                .unwrap_or_default();
                panic!("Timed out waiting for session {record:?}; supervisor log: {log}");
            }
            thread::sleep(Duration::from_millis(30));
        }
    }
    fn ended(&self, id: &str) -> Session {
        self.wait_record(id, |s| !s.status.is_active(), Duration::from_secs(20))
    }
    fn wait_unlock(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let run = FileLock::try_exclusive(&self.manager.data_dir.join("run.lock")).unwrap();
            let workers =
                FileLock::try_exclusive(&self.manager.data_dir.join("workers.lock")).unwrap();
            if run.is_some() && workers.is_some() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "Workers or supervisor retained a lock after shutdown"
            );
            thread::sleep(Duration::from_millis(30));
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        // Tests may fail while a detached worker is running. Request stop first,
        // then force only this fixture's supervisor if it fails to shut down.
        if let Ok(Some(session)) = self.manager.store.active() {
            let _ = self.manager.stop(&session.id);
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if FileLock::try_exclusive(&self.manager.data_dir.join("run.lock"))
                    .ok()
                    .flatten()
                    .is_some()
                {
                    break;
                }
                if Instant::now() >= deadline {
                    if let Some(pid) = session.worker_pid {
                        let _ = kill_process(pid);
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(30));
            }
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let _ = self.manager.recover();
            if FileLock::try_exclusive(&self.manager.data_dir.join("workers.lock"))
                .ok()
                .flatten()
                .is_some()
            {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
    }
}

fn kill_process(pid: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        // SAFETY: the PID was read from the test's own fresh temporary database.
        if unsafe { libc::kill(pid as i32, libc::SIGKILL) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
        };
        // SAFETY: the handle is owned here and always closed. Only this test's
        // detached supervisor is terminated; its Job Object cleans up children.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if handle.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let result = TerminateProcess(handle, 99);
            let error = std::io::Error::last_os_error();
            CloseHandle(handle);
            if result == 0 {
                return Err(error);
            }
        }
    }
    Ok(())
}

#[test]
fn completed_and_interrupted_processes_share_actual_counter() {
    let fixture = Fixture::new();
    let first = fixture.manager.start(1, None).unwrap();
    let done = fixture.ended(&first.id);
    assert_eq!(done.status, SessionStatus::Completed);
    assert!(
        done.elapsed >= 0.8,
        "Completion must reflect actual execution time"
    );
    fixture.wait_unlock();
    let second = fixture.manager.start(60, None).unwrap();
    fixture.wait_record(&second.id, |s| s.elapsed >= 0.5, Duration::from_secs(5));
    assert!(fixture.manager.stop(&second.id).unwrap());
    let stopped = fixture.ended(&second.id);
    assert_eq!(stopped.status, SessionStatus::Interrupted);
    assert!(stopped.elapsed < 60.0);
    let state = fixture.manager.store.snapshot(None).unwrap();
    assert_eq!(state.count, 2);
    assert!((state.total - done.elapsed - stopped.elapsed).abs() < 0.000001);
    assert!(fixture.manager.data_dir.join("total.txt").is_file());
    fixture.wait_unlock();
}

#[test]
fn blocked_text_export_does_not_abort_session_or_lose_history() {
    let fixture = Fixture::new();
    let csv_path = fixture.manager.data_dir.join("history.csv");
    // A directory deterministically blocks replacement on Windows and Unix.
    std::fs::create_dir(&csv_path).unwrap();
    let session = fixture.manager.start(2, None).unwrap();
    let done = fixture.ended(&session.id);
    assert_eq!(done.status, SessionStatus::Completed);
    assert!(done.elapsed >= 1.5);
    let snapshot = fixture.manager.store.snapshot(None).unwrap();
    assert_eq!(snapshot.count, 1);
    assert_eq!(snapshot.total, done.elapsed);
    fixture.wait_unlock();
    let log = std::fs::read_to_string(
        fixture
            .manager
            .data_dir
            .join("logs")
            .join(format!("{}.supervisor.log", session.id)),
    )
    .unwrap();
    assert!(log.contains("could not refresh text exports"));
    std::fs::remove_dir(&csv_path).unwrap();
    fixture.manager.store.refresh_exports();
    let csv = std::fs::read_to_string(csv_path).unwrap();
    assert!(csv.contains(&session.id));
    assert!(csv.contains("completed"));
}

#[test]
fn concurrent_start_and_stale_stop_cannot_overlap_sessions() {
    let fixture = Fixture::new();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let manager = fixture.manager.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                manager.start(60, None)
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(fixture.manager.store.snapshot(None).unwrap().count, 1);
    let first = fixture.manager.store.active().unwrap().unwrap();
    fixture.manager.stop(&first.id).unwrap();
    assert_eq!(fixture.ended(&first.id).status, SessionStatus::Interrupted);
    fixture.wait_unlock();
    let second = fixture.manager.start(60, None).unwrap();
    assert!(!fixture.manager.stop(&first.id).unwrap());
    assert_eq!(
        fixture.manager.store.active().unwrap().unwrap().id,
        second.id
    );
    fixture.manager.stop(&second.id).unwrap();
    assert_eq!(fixture.ended(&second.id).status, SessionStatus::Interrupted);
}

#[test]
fn supervisor_crash_reaps_worker_and_recovers_last_checkpoint() {
    let fixture = Fixture::new();
    let session = fixture.manager.start(60, None).unwrap();
    let checkpoint = fixture.wait_record(&session.id, |s| s.elapsed >= 1.0, Duration::from_secs(6));
    kill_process(checkpoint.worker_pid.unwrap()).unwrap();
    let recovered = fixture.ended(&session.id);
    assert_eq!(recovered.status, SessionStatus::Interrupted);
    assert!(recovered.elapsed >= checkpoint.elapsed);
    assert!(recovered.elapsed - checkpoint.elapsed < 1.5);
    fixture.wait_unlock(); // Job Object/PDEATH cleanup actually releases worker locks.
    thread::sleep(Duration::from_millis(180));
    assert_eq!(
        fixture.manager.store.snapshot(None).unwrap().total,
        recovered.elapsed
    );
    let next = fixture.manager.start(1, None).unwrap();
    assert_eq!(fixture.ended(&next.id).status, SessionStatus::Completed);
    assert_eq!(fixture.manager.store.snapshot(None).unwrap().count, 2);
}

#[test]
fn reported_corruption_and_initialization_failure_never_count_as_success() {
    let mut fixture = Fixture::new();
    fixture.manager.defaults.simulation_fault = Some("startup-error".into());
    let startup = fixture.manager.start(1, None).unwrap();
    let failed = fixture.ended(&startup.id);
    assert_eq!(failed.status, SessionStatus::Failed);
    assert_eq!(failed.elapsed, 0.0);
    fixture.wait_unlock();
    fixture.manager.defaults.simulation_fault = Some("corruption".into());
    let corrupt = fixture.manager.start(1, None).unwrap();
    let failed = fixture.ended(&corrupt.id);
    assert_eq!(failed.status, SessionStatus::Failed);
    assert!(failed.detail.contains("inconsistent"));
    assert!(failed.elapsed > 0.0);
}

#[test]
fn watchdog_stops_a_worker_that_sends_no_progress() {
    let mut fixture = Fixture::new();
    fixture.manager.defaults.engine.timeout_secs = 1;
    fixture.manager.defaults.simulation_fault = Some("hang".into());
    let session = fixture.manager.start(60, None).unwrap();
    let failed = fixture.ended(&session.id);
    assert_eq!(failed.status, SessionStatus::Failed);
    assert!(failed.detail.contains("watchdog"));
    fixture.wait_unlock();
}

#[test]
fn immediate_stop_during_startup_never_produces_positive_time_without_start() {
    let fixture = Fixture::new();
    for _ in 0..4 {
        let session = fixture.manager.start(60, None).unwrap();
        fixture.manager.stop(&session.id).unwrap();
        let stopped = fixture.ended(&session.id);
        assert_eq!(stopped.status, SessionStatus::Interrupted);
        assert!(stopped.elapsed == 0.0 || stopped.started_at.is_some());
        fixture.wait_unlock();
    }
}
