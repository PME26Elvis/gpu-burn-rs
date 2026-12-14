use crate::{
    engine::{self, BurnMode, EngineConfig, MemorySpec, Precision},
    history::SessionStatus,
    process::FileLock,
    session::{self, Manager},
};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use std::{
    ffi::OsString,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

#[derive(Parser)]
#[command(
    name = "gpu-burn-rs",
    version,
    about = "Native CUDA stress testing and local Sessions dashboard"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}
#[derive(Subcommand)]
enum Commands {
    /// Burn selected/all CUDA devices. Legacy flags and positional seconds work without 'run'.
    Run(RunArgs),
    /// Serve the local Sessions dashboard. Closing the browser does not stop sessions.
    Dashboard(DashboardArgs),
    /// Request graceful termination of the current session.
    Stop(DataArgs),
    /// Print the latest durable state as JSON.
    Status(StatusArgs),
    /// Print all-time/range totals or a history CSV.
    History(HistoryArgs),
    /// Non-destructively import a compatible session-history SQLite database.
    ImportHistory(ImportArgs),
    /// List CUDA devices.
    List,
    /// Driver/runtime diagnostic; can also compile the comparison kernel without a GPU.
    Doctor(DoctorArgs),
    #[command(name = "__supervise", hide = true)]
    Supervise(InternalArgs),
    #[command(name = "__worker", hide = true)]
    Worker(WorkerArgs),
    #[command(name = "__probe", hide = true)]
    Probe(ProbeArgs),
}
#[derive(Args, Clone, Default)]
pub struct DataArgs {
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
}
#[derive(Args, Clone)]
struct EngineArgs {
    /// MiB or integer percentage of currently available VRAM.
    #[arg(short = 'm', long)]
    memory: Option<MemorySpec>,
    #[arg(short = 'd', long)]
    doubles: bool,
    /// Legacy spelling: -tc.
    #[arg(long)]
    tensor: bool,
    #[arg(short = 'i', long, conflicts_with = "gpus")]
    device: Option<u32>,
    #[arg(long, value_delimiter = ',')]
    gpus: Vec<u32>,
    #[arg(short = 'c', long)]
    compare_kernel: Option<PathBuf>,
    #[arg(long,value_parser=["max","maximum","friendly"])]
    mode: Option<String>,
    #[arg(long, default_value_t = 0.9)]
    duty_cycle: f64,
    #[arg(long, default_value_t = 1)]
    queue_depth: u32,
    #[arg(long, default_value_t = 30)]
    timeout: u64,
    #[arg(long, default_value_t = 8192)]
    matrix_size: u32,
    /// Legacy spelling: -stts. Seconds before terminating a stopped worker.
    #[arg(long,default_value_t=8,value_parser=clap::value_parser!(u64).range(1..=120))]
    stop_grace: u64,
    /// Explicit CPU simulation for software tests; records use a separate directory.
    #[arg(long)]
    simulate: bool,
    #[arg(long,hide=true,requires="simulate",value_parser=["startup-error","hang","corruption"])]
    simulation_fault: Option<String>,
}
impl EngineArgs {
    fn engine(&self, dashboard: bool) -> Result<EngineConfig> {
        let mode = match self.mode.as_deref() {
            Some("friendly") => BurnMode::Friendly,
            Some(_) => BurnMode::Maximum,
            None if dashboard => BurnMode::Friendly,
            None => BurnMode::Maximum,
        };
        let cfg = EngineConfig {
            device: self.device.unwrap_or(0),
            memory: self
                .memory
                .unwrap_or(MemorySpec::Percent(if dashboard { 60 } else { 90 })),
            precision: if self.doubles {
                Precision::F64
            } else {
                Precision::F32
            },
            tensor_cores: self.tensor,
            mode,
            matrix_size: self.matrix_size,
            duty_cycle: self.duty_cycle,
            queue_depth: self.queue_depth,
            timeout_secs: self.timeout,
            compare_kernel: self.compare_kernel.clone(),
            ..EngineConfig::default()
        };
        cfg.validate()?;
        Ok(cfg)
    }
    fn manager(&self, data: &DataArgs, dashboard: bool) -> Result<Manager> {
        let mut devices = self.gpus.clone();
        if let Some(device) = self.device {
            devices.push(device);
        }
        let mut unique = devices.clone();
        unique.sort_unstable();
        unique.dedup();
        ensure!(
            unique.len() == devices.len(),
            "A device may only be selected once"
        );
        let mut manager = Manager::new(
            &directory(data, self.simulate)?,
            self.engine(dashboard)?,
            devices,
            self.simulate,
        )?;
        manager.defaults.stop_grace_secs = self.stop_grace;
        manager.defaults.simulation_fault = self.simulation_fault.clone();
        Ok(manager)
    }
}
#[derive(Args)]
struct RunArgs {
    #[arg(value_name = "SECONDS", conflicts_with = "hours")]
    seconds: Option<u64>,
    #[arg(long)]
    hours: Option<f64>,
    #[arg(short = 'l', long)]
    list: bool,
    #[command(flatten)]
    data: DataArgs,
    #[command(flatten)]
    engine: EngineArgs,
}
#[derive(Args)]
struct DashboardArgs {
    #[command(flatten)]
    data: DataArgs,
    #[command(flatten)]
    engine: EngineArgs,
    #[arg(long, default_value_t = 8765)]
    port: u16,
    #[arg(long)]
    no_open: bool,
    /// Explicit synonym for the default browser launch.
    #[arg(long, conflicts_with = "no_open")]
    open: bool,
}
#[derive(Args)]
struct StatusArgs {
    #[command(flatten)]
    data: DataArgs,
    #[arg(long)]
    since: Option<String>,
}
#[derive(Args)]
struct HistoryArgs {
    #[command(flatten)]
    data: DataArgs,
    #[arg(long)]
    since: Option<String>,
    #[arg(long)]
    csv: bool,
}
#[derive(Args)]
struct ImportArgs {
    source: PathBuf,
    #[command(flatten)]
    data: DataArgs,
}
#[derive(Args)]
struct DoctorArgs {
    #[arg(long)]
    compile_kernel: bool,
    #[arg(long, default_value_t = 86)]
    compute: u32,
}
#[derive(Args)]
struct InternalArgs {
    #[arg(long)]
    data_dir: PathBuf,
    #[arg(long)]
    spec: PathBuf,
}
#[derive(Args)]
struct WorkerArgs {
    #[command(flatten)]
    base: InternalArgs,
    #[arg(long)]
    device: u32,
    #[arg(long)]
    parent: u32,
}

#[derive(Args)]
struct ProbeArgs {
    #[arg(long)]
    parent: u32,
}

pub fn normalize_args(arguments: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut args: Vec<OsString> = arguments
        .into_iter()
        .map(|a| match a.to_str() {
            Some("-tc") => "--tensor".into(),
            Some("-stts") => "--stop-grace".into(),
            _ => a,
        })
        .collect();
    let known = [
        "run",
        "dashboard",
        "stop",
        "status",
        "history",
        "import-history",
        "list",
        "doctor",
        "__supervise",
        "__worker",
        "__probe",
        "help",
        "--version",
        "-V",
    ];
    if args.len() == 1
        || !args
            .get(1)
            .and_then(|v| v.to_str())
            .is_some_and(|s| known.contains(&s))
    {
        args.insert(1, "run".into());
    }
    args
}
fn directory(data: &DataArgs, simulate: bool) -> Result<PathBuf> {
    if let Some(p) = &data.data_dir {
        return Ok(p.clone());
    }
    if let Some(p) = std::env::var_os("SESSIONS_DATA_DIR") {
        return Ok(p.into());
    }
    let root = dirs::data_local_dir()
        .context("Could not locate local application data; use --data-dir")?;
    Ok(root.join(if simulate {
        "gpu-burn-rs-simulation"
    } else {
        "gpu-burn-rs"
    }))
}
fn manager_for(data: &DataArgs) -> Result<Manager> {
    Manager::new(
        &directory(data, false)?,
        EngineConfig::default(),
        vec![],
        false,
    )
}
fn list() -> Result<()> {
    for device in engine::list_devices()? {
        println!("{}", serde_json::to_string(&device)?);
    }
    Ok(())
}

pub fn entry() -> Result<()> {
    let cli = Cli::parse_from(normalize_args(std::env::args_os()));
    match cli.command {
        Commands::Run(args) => {
            if args.list {
                return list();
            }
            let seconds = if let Some(hours) = args.hours {
                ensure!(
                    hours.is_finite() && hours > 0. && hours <= 720.,
                    "Hours must be positive, finite and at most 720"
                );
                (hours * 3600.).round() as u64
            } else {
                args.seconds.unwrap_or(10)
            };
            let manager = args.engine.manager(&args.data, false)?;
            let session = manager.start(seconds, None)?;
            println!(
                "Session {} · {} seconds · {}\nRecords: {}",
                session.id,
                seconds,
                session.mode,
                manager.data_dir.display()
            );
            let interrupted = Arc::new(AtomicBool::new(false));
            let flag = interrupted.clone();
            ctrlc::set_handler(move || {
                flag.store(true, Ordering::SeqCst);
            })?;
            let mut last = 0u64;
            loop {
                if interrupted.swap(false, Ordering::SeqCst) {
                    manager.stop(&session.id)?;
                    println!("Stop requested…");
                }
                manager.recover()?;
                let current = manager.store.get(&session.id)?.context("Missing session")?;
                if current.elapsed as u64 > last {
                    last = current.elapsed as u64;
                    println!(
                        "{} · {:.1}s / {}s",
                        current.status, current.elapsed, current.target
                    );
                }
                if !current.status.is_active() {
                    println!(
                        "{} · {}\nActual: {:.4} hours",
                        current.status,
                        current.detail,
                        current.elapsed / 3600.
                    );
                    match current.status {
                        SessionStatus::Completed => return Ok(()),
                        SessionStatus::Interrupted => std::process::exit(130),
                        _ => bail!("{}", current.detail),
                    }
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
        Commands::Dashboard(args) => {
            let manager = args.engine.manager(&args.data, true)?;
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?
                .block_on(crate::server::serve(manager, args.port, !args.no_open))
        }
        Commands::Stop(data) => {
            let manager = manager_for(&data)?;
            manager.recover()?;
            if let Some(session) = manager.store.active()? {
                if manager.stop(&session.id)? {
                    println!("Stop requested for {}", session.id);
                }
            } else {
                println!("No active session");
            }
            Ok(())
        }
        Commands::Status(args) => {
            let manager = manager_for(&args.data)?;
            manager.recover()?;
            println!(
                "{}",
                serde_json::to_string_pretty(&manager.store.snapshot(args.since.as_deref())?)?
            );
            Ok(())
        }
        Commands::History(args) => {
            let manager = manager_for(&args.data)?;
            manager.recover()?;
            if args.csv {
                use std::io::Write;
                std::io::stdout().write_all(&manager.store.csv()?)?;
            } else {
                print!("{}", manager.store.total_text(args.since.as_deref())?);
            }
            Ok(())
        }
        Commands::ImportHistory(args) => {
            let manager = manager_for(&args.data)?;
            let _lock = FileLock::exclusive(&manager.data_dir.join("control.lock"))?;
            let result = manager.store.import_legacy(&args.source)?;
            manager.store.refresh_exports();
            println!("{}", serde_json::to_string_pretty(&result)?);
            Ok(())
        }
        Commands::List => list(),
        Commands::Doctor(args) => {
            if args.compile_kernel {
                let ptx = engine::compile_embedded_kernel(
                    (args.compute / 10) as i32,
                    (args.compute % 10) as i32,
                )?;
                println!(
                    "Embedded comparison kernel compiled: {} bytes PTX",
                    ptx.len()
                );
                Ok(())
            } else {
                list()
            }
        }
        Commands::Supervise(args) => session::supervise(&args.data_dir, &args.spec),
        Commands::Worker(args) => session::worker(
            &args.base.data_dir,
            &args.base.spec,
            args.device,
            args.parent,
        ),
        Commands::Probe(args) => session::probe(args.parent),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_compound_flags() {
        let args = normalize_args(
            ["tool", "-tc", "-stts", "10", "-m50%", "-i0", "3600"].map(OsString::from),
        );
        let cli = Cli::try_parse_from(args).unwrap();
        match cli.command {
            Commands::Run(run) => {
                assert!(run.engine.tensor);
                assert_eq!(run.seconds, Some(3600));
                assert_eq!(run.engine.memory, Some(MemorySpec::Percent(50)));
            }
            _ => panic!(),
        }
    }
    #[test]
    fn custom_duration_and_invalid_inputs() {
        assert!(
            Cli::try_parse_from(normalize_args(
                ["tool", "dashboard", "--mode", "friendly"].map(OsString::from)
            ))
            .is_ok()
        );
        assert!(
            Cli::try_parse_from(normalize_args(["tool", "-m", "1000%"].map(OsString::from)))
                .is_err()
        );
    }
}
