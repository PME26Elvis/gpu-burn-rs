//! Durable sessions are supervised by a separate process. The HTTP server can
//! exit/restart without stopping an active session. Only supervisors own run.lock.
use crate::{
    engine::{self, BurnMode, EngineConfig},
    history::{Session, SessionStatus, Store},
    process::{self, FileLock, ManagedChild, WorkerGroup},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub const MAX_SECONDS: u64 = 720 * 3600;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSpec {
    pub session_id: String,
    pub seconds: u64,
    pub engine: EngineConfig,
    pub devices: Vec<u32>,
    pub simulate: bool,
    pub simulation_fault: Option<String>,
    pub stop_grace_secs: u64,
    pub startup_timeout_secs: u64,
}
#[derive(Clone)]
pub struct Manager {
    pub store: Store,
    pub data_dir: PathBuf,
    pub executable: PathBuf,
    pub defaults: RunSpec,
}
impl Manager {
    pub fn new(
        data_dir: &Path,
        engine: EngineConfig,
        devices: Vec<u32>,
        simulate: bool,
    ) -> Result<Self> {
        fs::create_dir_all(data_dir)?;
        let data_dir = data_dir.canonicalize()?;
        fs::create_dir_all(data_dir.join("runs"))?;
        fs::create_dir_all(data_dir.join("logs"))?;
        let store = Store::open(&data_dir)?;
        Ok(Self {
            store,
            data_dir,
            executable: std::env::current_exe()?,
            defaults: RunSpec {
                session_id: String::new(),
                seconds: 60,
                engine,
                devices,
                simulate,
                simulation_fault: None,
                stop_grace_secs: 8,
                startup_timeout_secs: 120,
            },
        })
    }
    pub fn recover(&self) -> Result<()> {
        let Some(_control) = FileLock::try_exclusive(&self.data_dir.join("control.lock"))? else {
            return Ok(());
        };
        let Some(_run) = FileLock::try_exclusive(&self.data_dir.join("run.lock"))? else {
            return Ok(());
        };
        let Some(_workers) = FileLock::try_exclusive(&self.data_dir.join("workers.lock"))? else {
            return Ok(());
        };
        self.store
            .recover_active("Supervisor no longer running; retained last durable checkpoint.")?;
        Ok(())
    }
    pub fn start(&self, seconds: u64, mode: Option<BurnMode>) -> Result<Session> {
        ensure!(
            (1..=MAX_SECONDS).contains(&seconds),
            "Duration must be between 1 second and 720 hours"
        );
        let _control = FileLock::exclusive(&self.data_dir.join("control.lock"))?;
        let run = FileLock::try_exclusive(&self.data_dir.join("run.lock"))?
            .context("A session is already active")?;
        let workers = FileLock::try_exclusive(&self.data_dir.join("workers.lock"))?
            .context("Previous GPU workers are still shutting down")?;
        self.store
            .recover_active("Recovered after unexpected supervisor termination.")?;
        let mut spec = self.defaults.clone();
        spec.seconds = seconds;
        if let Some(mode) = mode {
            spec.engine.mode = mode;
        }
        spec.engine.validate()?;
        let mode_name = if self.defaults.simulate {
            "simulation"
        } else {
            match spec.engine.mode {
                BurnMode::Maximum => "max",
                BurnMode::Friendly => "friendly",
            }
        };
        let session = self.store.create(seconds, mode_name)?;
        spec.session_id = session.id.clone();
        let spec_path = self
            .data_dir
            .join("runs")
            .join(format!("{}.json", session.id));
        let prepared = (|| -> Result<Command> {
            fs::write(&spec_path, serde_json::to_vec(&spec)?)?;
            let output = File::create(
                self.data_dir
                    .join("logs")
                    .join(format!("{}.supervisor.log", session.id)),
            )?;
            let mut command = Command::new(&self.executable);
            command
                .arg("__supervise")
                .arg("--data-dir")
                .arg(&self.data_dir)
                .arg("--spec")
                .arg(&spec_path)
                .stdin(Stdio::null())
                .stdout(output.try_clone()?)
                .stderr(output);
            process::detach(&mut command);
            Ok(command)
        })();
        let mut command = match prepared {
            Ok(command) => command,
            Err(error) => {
                self.store.finish(
                    &session.id,
                    0.,
                    SessionStatus::Failed,
                    None,
                    &format!("Could not prepare supervisor: {error:#}"),
                )?;
                return Err(error);
            }
        };
        drop(workers);
        drop(run);
        let spawned = command.spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) => {
                self.store.finish(
                    &session.id,
                    0.,
                    SessionStatus::Failed,
                    None,
                    &format!("Could not start supervisor: {e}"),
                )?;
                return Err(e.into());
            }
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let current = self
                .store
                .get(&session.id)?
                .context("Session record disappeared")?;
            if current.worker_pid.is_some() {
                thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(current);
            }
            if let Some(status) = child.try_wait()? {
                if current.status.is_active() {
                    self.store.finish(
                        &session.id,
                        0.,
                        SessionStatus::Failed,
                        status.code(),
                        "Supervisor exited before startup handshake",
                    )?;
                }
                bail!("Supervisor could not start; inspect the session log");
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                self.store.finish(
                    &session.id,
                    0.,
                    SessionStatus::Failed,
                    None,
                    "Supervisor handshake timed out",
                )?;
                bail!("Supervisor startup timed out");
            }
            thread::sleep(Duration::from_millis(40));
        }
    }
    pub fn stop(&self, id: &str) -> Result<bool> {
        self.store.request_stop(id)
    }
}

struct Worker {
    child: ManagedChild,
    device: u32,
    last_progress: Instant,
    ready: bool,
    report: Option<Value>,
    exit: Option<std::process::ExitStatus>,
}

#[derive(Clone, Copy)]
enum EventPhase {
    Live,
    AfterExit { user_stopped: bool },
}

fn handle_worker_event(
    worker: &mut Worker,
    event: &Value,
    phase: EventPhase,
    store: &Store,
    id: &str,
    clock: &mut Option<Instant>,
    pending_fault: &mut Option<String>,
) -> Result<()> {
    match event.get("type").and_then(Value::as_str) {
        Some("ready") => {
            worker.ready = true;
            worker.last_progress = Instant::now();
            // A late pipe-reader may deliver Ready only after process exit.
            // Backdate that case from the bounded completion report below.
            if matches!(phase, EventPhase::Live)
                && clock.is_none()
                && store.mark_running(id, Utc::now())?
            {
                *clock = Some(Instant::now());
            }
        }
        Some("progress") => worker.last_progress = Instant::now(),
        Some("finished") => {
            worker.last_progress = Instant::now();
            worker.report = event.get("report").cloned();
        }
        Some("error") if !matches!(phase, EventPhase::AfterExit { user_stopped: true }) => {
            *pending_fault = Some(format!(
                "Device {}: {}",
                worker.device,
                event
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Worker error")
            ));
        }
        _ => {}
    }
    Ok(())
}

fn bounded_report_elapsed<'a>(reports: impl Iterator<Item = &'a Value>, cap: Duration) -> Duration {
    let seconds = reports
        .filter_map(|report| report.get("elapsed_seconds").and_then(Value::as_f64))
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.)
        .fold(0_f64, f64::max)
        .min(cap.as_secs_f64());
    Duration::from_secs_f64(seconds)
}

pub fn supervise(data_dir: &Path, spec_path: &Path) -> Result<()> {
    let _run = FileLock::try_exclusive(&data_dir.join("run.lock"))?
        .context("Another supervisor owns this data directory")?;
    let spec: RunSpec = serde_json::from_slice(&fs::read(spec_path)?)?;
    let store = Store::open(data_dir)?;
    let existing = store.get(&spec.session_id)?.context("Unknown session")?;
    ensure!(
        matches!(
            existing.status,
            SessionStatus::Starting | SessionStatus::Stopping
        ),
        "Session is not awaiting launch"
    );
    store.set_worker(
        &spec.session_id,
        std::process::id(),
        &uuid::Uuid::new_v4().to_string(),
    )?;
    let mut clock: Option<Instant> = None;
    let result = supervise_inner(data_dir, &spec, &store, &mut clock);
    if let Err(error) = &result {
        let elapsed = clock.map_or(0., |start| start.elapsed().as_secs_f64());
        // All owned children have been killed/reaped before reaching this path.
        store.finish(
            &spec.session_id,
            elapsed,
            SessionStatus::Failed,
            None,
            &format!("Supervisor error: {error:#}"),
        )?;
    }
    store.refresh_exports();
    result
}

fn supervise_inner(
    data_dir: &Path,
    spec: &RunSpec,
    store: &Store,
    clock: &mut Option<Instant>,
) -> Result<()> {
    if store
        .get(&spec.session_id)?
        .context("Missing session")?
        .stop_requested
    {
        store.finish(
            &spec.session_id,
            0.,
            SessionStatus::Interrupted,
            None,
            "Stopped before allocation",
        )?;
        return Ok(());
    }
    // Listing is itself isolated with a timeout: a driver query cannot hang this
    // supervisor indefinitely while leaving the UI waiting for startup.
    let devices = if spec.simulate {
        if spec.devices.is_empty() {
            vec![0]
        } else {
            spec.devices.clone()
        }
    } else if !spec.devices.is_empty() {
        spec.devices.clone()
    } else {
        probe_devices(Duration::from_secs(20))?
            .into_iter()
            .map(|d| d.index)
            .collect()
    };
    ensure!(!devices.is_empty(), "No NVIDIA CUDA devices were found");
    if store
        .get(&spec.session_id)?
        .context("Missing session")?
        .stop_requested
    {
        store.finish(
            &spec.session_id,
            0.,
            SessionStatus::Interrupted,
            None,
            "Stopped during device discovery",
        )?;
        return Ok(());
    }
    let group = WorkerGroup::new()?;
    let (tx, rx) = mpsc::channel::<(u32, Value)>();
    let mut workers = Vec::new();
    let mut pending_fault: Option<String> = None;
    let launched = Instant::now();
    for device in devices {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg("__worker")
            .arg("--data-dir")
            .arg(data_dir)
            .arg("--spec")
            .arg(
                data_dir
                    .join("runs")
                    .join(format!("{}.json", spec.session_id)),
            )
            .arg("--device")
            .arg(device.to_string())
            .arg("--parent")
            .arg(std::process::id().to_string());
        let stderr = File::create(
            data_dir
                .join("logs")
                .join(format!("{}.gpu-{device}.log", spec.session_id)),
        )?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr);
        process::detach(&mut command);
        let mut child = ManagedChild(command.spawn().context("Starting isolated GPU process")?);
        group.attach(&mut child.0)?;
        let stdout = child.0.stdout.take().context("Worker stdout missing")?;
        let sender = tx.clone();
        let event_log = data_dir
            .join("logs")
            .join(format!("{}.gpu-{device}.jsonl", spec.session_id));
        thread::spawn(move || {
            let mut log = File::create(event_log).ok();
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(log) = &mut log {
                    let _ = writeln!(log, "{line}");
                }
                match serde_json::from_str::<Value>(&line) {
                    Ok(event) => {
                        if sender.send((device, event)).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = sender.send((
                            device,
                            json!({"type":"error","message":"Invalid worker protocol"}),
                        ));
                        break;
                    }
                }
            }
        });
        let mut stdin = child.0.stdin.take().context("Worker gate missing")?;
        stdin.write_all(b"GO\n")?;
        drop(stdin);
        workers.push(Worker {
            child,
            device,
            last_progress: Instant::now(),
            ready: false,
            report: None,
            exit: None,
        });
    }
    drop(tx);
    let mut last_checkpoint = Instant::now();
    let mut stop_at: Option<Instant> = None;
    let mut user_stopped = false;
    let mut forced = false;
    let stop_file = data_dir
        .join("runs")
        .join(format!("{}.stop", spec.session_id));
    let mut last_snapshot = existing_elapsed(store, &spec.session_id)?;
    loop {
        for (device, event) in rx.try_iter() {
            let Some(w) = workers.iter_mut().find(|w| w.device == device) else {
                continue;
            };
            handle_worker_event(
                w,
                &event,
                EventPhase::Live,
                store,
                &spec.session_id,
                clock,
                &mut pending_fault,
            )?;
        }
        let current = store
            .get(&spec.session_id)?
            .context("Missing active session")?;
        if current.stop_requested && stop_at.is_none() {
            user_stopped = true;
            stop_at = Some(Instant::now());
        }
        for w in &mut workers {
            if w.exit.is_none() {
                w.exit = w.child.0.try_wait()?;
            }
            if let Some(exit) = w.exit {
                if !exit.success() && !user_stopped && !forced {
                    pending_fault
                        .get_or_insert_with(|| format!("Device {} exited with {exit}", w.device));
                }
            } else {
                let timed_out = if w.ready {
                    w.last_progress.elapsed() > Duration::from_secs(spec.engine.timeout_secs + 10)
                } else {
                    launched.elapsed() > Duration::from_secs(spec.startup_timeout_secs)
                };
                if timed_out && !user_stopped {
                    pending_fault.get_or_insert_with(|| {
                        format!(
                            "Device {} made no progress within the watchdog limit",
                            w.device
                        )
                    });
                }
            }
        }
        if pending_fault.is_some() && stop_at.is_none() {
            stop_at = Some(Instant::now());
        }
        if stop_at.is_some() && !stop_file.exists() {
            fs::write(&stop_file, b"stop")?;
        }
        if last_checkpoint.elapsed() >= Duration::from_secs(1) {
            last_snapshot = clock.map_or(0., |start| start.elapsed().as_secs_f64());
            store.checkpoint(&spec.session_id, last_snapshot)?;
            store.refresh_exports();
            last_checkpoint = Instant::now();
        }
        if workers.iter().all(|w| w.exit.is_some()) {
            break;
        }
        if stop_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(spec.stop_grace_secs)) {
            for w in &mut workers {
                if w.exit.is_none() {
                    let _ = w.child.0.kill();
                }
            }
            forced = true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    // Drain terminal reports after wait. Pipe-reader threads may lag process exit.
    for (device, event) in rx.iter().take(10000) {
        if let Some(w) = workers.iter_mut().find(|w| w.device == device) {
            handle_worker_event(
                w,
                &event,
                EventPhase::AfterExit { user_stopped },
                store,
                &spec.session_id,
                clock,
                &mut pending_fault,
            )?;
        }
    }
    if clock.is_none() && workers.iter().any(|worker| worker.ready) {
        let elapsed = bounded_report_elapsed(
            workers.iter().filter_map(|worker| worker.report.as_ref()),
            launched.elapsed(),
        );
        let monotonic_start = Instant::now()
            .checked_sub(elapsed)
            .context("Worker elapsed time exceeds monotonic clock range")?;
        let started_at = Utc::now() - chrono::Duration::from_std(elapsed)?;
        // Stop may have won before Ready was observed. In that case preserve the
        // zero-time startup cancellation rather than reviving the stopped row.
        if store.mark_running(&spec.session_id, started_at)? {
            *clock = Some(monotonic_start);
        }
    }
    let elapsed = clock.map_or(last_snapshot, |start| start.elapsed().as_secs_f64());
    let errors: u64 = workers
        .iter()
        .filter_map(|w| w.report.as_ref())
        .filter_map(|r| r["errors"].as_u64())
        .sum();
    if errors > 0 {
        pending_fault = Some(format!(
            "Detected {errors} inconsistent/non-finite matrix results"
        ));
    }
    let complete = workers
        .iter()
        .all(|w| w.ready && w.report.is_some() && w.exit.is_some_and(|s| s.success()));
    let (status, detail) = if let Some(detail) = pending_fault {
        (SessionStatus::Failed, detail)
    } else if user_stopped {
        (
            SessionStatus::Interrupted,
            if forced {
                "Stopped by request; worker termination was required"
            } else {
                "Stopped by request"
            }
            .into(),
        )
    } else if complete {
        (
            SessionStatus::Completed,
            "All selected workers completed; no comparison errors reported".into(),
        )
    } else {
        (
            SessionStatus::Failed,
            "Worker exited without a valid completion report".into(),
        )
    };
    let code = if matches!(status, SessionStatus::Completed) {
        Some(0)
    } else {
        None
    };
    store.finish(&spec.session_id, elapsed, status, code, &detail)?;
    drop(workers);
    drop(group);
    Ok(())
}
fn existing_elapsed(store: &Store, id: &str) -> Result<f64> {
    Ok(store.get(id)?.context("Missing session")?.elapsed)
}

fn authorize_child(parent: u32) -> Result<()> {
    process::arm_parent_death(parent)?;
    let mut gate = String::new();
    std::io::stdin().lock().read_line(&mut gate)?;
    ensure!(gate == "GO\n", "Child launch handshake was not authorized");
    Ok(())
}

pub fn worker(data_dir: &Path, spec_path: &Path, device: u32, parent: u32) -> Result<()> {
    authorize_child(parent)?;
    let _guard = FileLock::shared(&data_dir.join("workers.lock"))?;
    let mut spec: RunSpec = serde_json::from_slice(&fs::read(spec_path)?)?;
    spec.engine.device = device;
    let stop_file = data_dir
        .join("runs")
        .join(format!("{}.stop", spec.session_id));
    let emit = |value: &Value| {
        println!("{value}");
        let _ = std::io::stdout().flush();
    };
    if spec.simulate {
        if spec.simulation_fault.as_deref() == Some("startup-error") {
            emit(&json!({"type":"error","message":"Injected initialization error"}));
            bail!("Injected initialization error");
        }
        emit(&json!({"type":"ready","device":device,"simulated":true}));
        let start = Instant::now();
        let mut last = Instant::now();
        while start.elapsed() < Duration::from_secs(spec.seconds) && !stop_file.exists() {
            if spec.simulation_fault.as_deref() == Some("hang") {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            if last.elapsed() > Duration::from_millis(250) {
                emit(
                    &json!({"type":"progress","device":device,"simulated":true,"elapsed_seconds":start.elapsed().as_secs_f64()}),
                );
                last = Instant::now();
            }
            thread::sleep(Duration::from_millis(30));
        }
        let errors = if spec.simulation_fault.as_deref() == Some("corruption") {
            1
        } else {
            0
        };
        emit(
            &json!({"type":"finished","report":{"errors":errors,"elapsed_seconds":start.elapsed().as_secs_f64(),"simulated":true}}),
        );
        return Ok(());
    }
    match engine::run(
        &spec.engine,
        Duration::from_secs(spec.seconds),
        || stop_file.exists(),
        |event| {
            if let Ok(value) = serde_json::to_value(event) {
                emit(&value);
            }
        },
    ) {
        Ok(report) => {
            if report.errors > 0 {
                bail!("GPU result comparison found {} errors", report.errors);
            }
            Ok(())
        }
        Err(error) => {
            emit(&json!({"type":"error","message":format!("{error:#}")}));
            Err(error)
        }
    }
}

pub fn probe_devices(timeout: Duration) -> Result<Vec<engine::DeviceInfo>> {
    let group = WorkerGroup::new()?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("__probe")
        .arg("--parent")
        .arg(std::process::id().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    process::detach(&mut command);
    let mut child = ManagedChild(command.spawn()?);
    group.attach(&mut child.0)?;
    let mut stdin = child.0.stdin.take().context("Probe gate missing")?;
    stdin.write_all(b"GO\n")?;
    drop(stdin);
    let began = Instant::now();
    while child.0.try_wait()?.is_none() {
        if began.elapsed() > timeout {
            child.0.kill()?;
            bail!("CUDA device discovery timed out");
        }
        thread::sleep(Duration::from_millis(30));
    }
    let mut data = String::new();
    child
        .0
        .stdout
        .take()
        .context("Probe output missing")?
        .read_to_string(&mut data)?;
    let parsed: Value =
        serde_json::from_str(&data).context("Driver probe did not return a valid response")?;
    if let Some(error) = parsed.get("error").and_then(Value::as_str) {
        bail!("{error}");
    }
    serde_json::from_value(parsed["devices"].clone()).context("Invalid device discovery response")
}

pub fn probe(parent: u32) -> Result<()> {
    authorize_child(parent)?;
    match engine::list_devices() {
        Ok(devices) => println!("{}", json!({"devices":devices})),
        Err(error) => println!("{}", json!({"error":format!("{error:#}")})),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_ready_and_finished_events_are_preserved() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let session = store.create(10, "simulation").unwrap();
        // The Rust test harness exits without CUDA when asked to list tests.
        let mut child = ManagedChild(
            Command::new(std::env::current_exe().unwrap())
                .arg("--list")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let exit = child.0.wait().unwrap();
        let mut worker = Worker {
            child,
            device: 0,
            last_progress: Instant::now(),
            ready: false,
            report: None,
            exit: Some(exit),
        };
        let mut clock = None;
        let mut fault = None;
        for event in [
            json!({"type":"ready"}),
            json!({"type":"finished","report":{"elapsed_seconds":1.25,"errors":0}}),
        ] {
            handle_worker_event(
                &mut worker,
                &event,
                EventPhase::AfterExit {
                    user_stopped: false,
                },
                &store,
                &session.id,
                &mut clock,
                &mut fault,
            )
            .unwrap();
        }
        assert!(worker.ready);
        assert_eq!(worker.report.as_ref().unwrap()["elapsed_seconds"], 1.25);
        assert!(
            clock.is_none(),
            "Final drain must defer to report backdating"
        );
        assert!(fault.is_none());

        // The shared handler also preserves a Stop that precedes a live Ready.
        store.request_stop(&session.id).unwrap();
        handle_worker_event(
            &mut worker,
            &json!({"type":"ready"}),
            EventPhase::Live,
            &store,
            &session.id,
            &mut clock,
            &mut fault,
        )
        .unwrap();
        assert!(clock.is_none());
        assert!(
            store
                .get(&session.id)
                .unwrap()
                .unwrap()
                .started_at
                .is_none()
        );
    }

    #[test]
    fn report_runtime_is_nonnegative_and_capped_to_launch_window() {
        let reports = [
            json!({"elapsed_seconds":-4}),
            json!({"elapsed_seconds":null}),
            json!({"elapsed_seconds":"bad"}),
            json!({"elapsed_seconds":1.25}),
            json!({"elapsed_seconds":2.75}),
        ];
        assert_eq!(
            bounded_report_elapsed(reports.iter(), Duration::from_secs(10)),
            Duration::from_millis(2750)
        );
        assert_eq!(
            bounded_report_elapsed(reports.iter(), Duration::from_secs(2)),
            Duration::from_secs(2)
        );
        assert_eq!(
            bounded_report_elapsed(
                [json!({"elapsed_seconds":1e300})].iter(),
                Duration::from_secs(2)
            ),
            Duration::from_secs(2)
        );
        assert_eq!(
            bounded_report_elapsed(reports[..3].iter(), Duration::from_secs(10)),
            Duration::ZERO
        );
    }
}
