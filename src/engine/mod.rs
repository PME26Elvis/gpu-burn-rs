//! CUDA/cuBLAS worker. Run it in an independently supervised process: a broken
//! driver may block inside FFI or teardown, outside Rust's ability to interrupt.
mod dynamic;

use anyhow::{Context, Result, bail, ensure};
use dynamic::{Blas, DevicePtr, Driver, Handle, Nvrtc};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{CStr, CString, c_void},
    fmt,
    path::PathBuf,
    ptr,
    str::FromStr,
    thread,
    time::{Duration, Instant},
};

pub const UPSTREAM_SHA: &str = "0d19c94dcb2e9b6858b7586a4c327674cd67113b";
pub const DEFAULT_MATRIX_SIZE: u32 = 8192;
const CUDA_ERROR_NOT_READY: i32 = 600;
const KERNEL_SOURCE: &str = include_str!("../../kernels/compare.cu");

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Precision {
    F32,
    F64,
}
impl Precision {
    pub fn bytes(self) -> u64 {
        if self == Self::F32 { 4 } else { 8 }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum BurnMode {
    #[serde(rename = "max", alias = "maximum")]
    Maximum,
    #[serde(rename = "friendly")]
    Friendly,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum MemorySpec {
    Percent(u32),
    Mebibytes(u64),
}
impl MemorySpec {
    pub fn parse(text: &str) -> Result<Self> {
        text.parse()
    }
    pub fn budget(self, free: u64) -> Result<u64> {
        match self {
            Self::Percent(n) => {
                ensure!((1..=100).contains(&n), "Memory percentage must be 1..100");
                Ok(((u128::from(free) * u128::from(n)) / 100) as u64)
            }
            Self::Mebibytes(n) => n
                .checked_mul(1024 * 1024)
                .filter(|v| *v > 0)
                .context("Memory MiB value must be positive and fit u64"),
        }
    }
}
impl fmt::Display for MemorySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Percent(n) => write!(f, "{n}%"),
            Self::Mebibytes(n) => write!(f, "{n}"),
        }
    }
}
impl FromStr for MemorySpec {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        if let Some(n) = s.strip_suffix('%') {
            let n = n.parse::<u32>().context("Expected an integer percentage")?;
            ensure!((1..=100).contains(&n), "Memory percentage must be 1..100");
            Ok(Self::Percent(n))
        } else {
            let n = s
                .parse::<u64>()
                .context("Expected a positive integer in MiB or N%")?;
            let value = Self::Mebibytes(n);
            value.budget(u64::MAX)?;
            Ok(value)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EngineConfig {
    pub device: u32,
    pub memory: MemorySpec,
    pub precision: Precision,
    pub tensor_cores: bool,
    pub mode: BurnMode,
    pub matrix_size: u32,
    /// A busy fraction, not a promised utilization percentage.
    pub duty_cycle: f64,
    pub queue_depth: u32,
    pub timeout_secs: u64,
    pub seed: u64,
    /// Legacy compare/compareD three-argument CUDA module, if explicitly supplied.
    pub compare_kernel: Option<PathBuf>,
}
impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            device: 0,
            memory: MemorySpec::Percent(90),
            precision: Precision::F32,
            tensor_cores: false,
            mode: BurnMode::Maximum,
            matrix_size: DEFAULT_MATRIX_SIZE,
            duty_cycle: 0.9,
            queue_depth: 1,
            timeout_secs: 30,
            seed: 10,
            compare_kernel: None,
        }
    }
}
impl EngineConfig {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (16..=16384).contains(&self.matrix_size) && self.matrix_size.is_multiple_of(16),
            "Matrix size must be a multiple of 16 in 16..16384"
        );
        ensure!(
            self.duty_cycle.is_finite() && (0.01..=1.0).contains(&self.duty_cycle),
            "Duty cycle must be in 0.01..1.0"
        );
        ensure!(
            (1..=1024).contains(&self.queue_depth),
            "Queue depth must be in 1..1024"
        );
        ensure!(
            (1..=3600).contains(&self.timeout_secs),
            "GPU event timeout must be 1..3600 seconds"
        );
        ensure!(
            self.device <= i32::MAX as u32,
            "Device index exceeds CUDA range"
        );
        ensure!(
            self.seed <= u32::MAX as u64,
            "Seed must fit a 32-bit unsigned integer"
        );
        self.memory.budget(1024 * 1024 * 1024)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub index: u32,
    pub name: String,
    pub total_memory: u64,
    pub compute_major: i32,
    pub compute_minor: i32,
    pub driver_version: i32,
}
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EngineReport {
    pub device: u32,
    pub elapsed_seconds: f64,
    pub completed_gemms: u64,
    pub errors: u64,
    pub stopped: bool,
    pub verified_sweeps: u64,
    pub allocated_bytes: u64,
    pub result_matrices: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineEvent {
    Ready {
        device: u32,
        allocated_bytes: u64,
        result_matrices: u64,
    },
    Progress {
        device: u32,
        elapsed_seconds: f64,
        completed_gemms: u64,
        errors: u64,
        gflops: f64,
    },
    Finished {
        report: EngineReport,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllocationPlan {
    pub matrix_bytes: u64,
    pub result_matrices: u64,
    pub result_bytes: u64,
    pub allocated_bytes: u64,
}
impl AllocationPlan {
    pub fn calculate(size: u32, precision: Precision, budget: u64) -> Result<Self> {
        let matrix_bytes = u64::from(size)
            .checked_mul(u64::from(size))
            .and_then(|n| n.checked_mul(precision.bytes()))
            .context("Matrix byte size overflow")?;
        ensure!(matrix_bytes > 0, "Matrix size is zero");
        let matrices = budget / matrix_bytes;
        // One result has no independent repeated output to compare with. Upstream
        // accepted it and silently performed zero comparisons; reject that case.
        ensure!(
            matrices >= 4,
            "Memory budget too small: need A, B and at least two results ({} MiB)",
            u128::from(matrix_bytes) * 4 / (1024 * 1024)
        );
        let result_matrices = matrices - 2;
        let result_bytes = result_matrices
            .checked_mul(matrix_bytes)
            .context("Result allocation overflow")?;
        let allocated_bytes = matrices
            .checked_mul(matrix_bytes)
            .and_then(|n| n.checked_add(8))
            .context("Allocation size overflow")?;
        Ok(Self {
            matrix_bytes,
            result_matrices,
            result_bytes,
            allocated_bytes,
        })
    }
}

pub fn list_devices() -> Result<Vec<DeviceInfo>> {
    let driver = Driver::load()?;
    let mut count = 0;
    let mut version = 0;
    driver.check(
        unsafe { (driver.device_count)(&mut count) },
        "cuDeviceGetCount",
    )?;
    driver.check(
        unsafe { (driver.version)(&mut version) },
        "cuDriverGetVersion",
    )?;
    let mut result = Vec::new();
    for index in 0..count {
        let mut dev = 0;
        let mut name = [0_i8; 256];
        let mut mem = 0;
        let mut major = 0;
        let mut minor = 0;
        driver.check(
            unsafe { (driver.device_get)(&mut dev, index) },
            "cuDeviceGet",
        )?;
        driver.check(
            unsafe { (driver.device_name)(name.as_mut_ptr(), name.len() as i32, dev) },
            "cuDeviceGetName",
        )?;
        driver.check(
            unsafe { (driver.device_mem)(&mut mem, dev) },
            "cuDeviceTotalMem",
        )?;
        driver.check(
            unsafe { (driver.device_attribute)(&mut major, 75, dev) },
            "compute capability major",
        )?;
        driver.check(
            unsafe { (driver.device_attribute)(&mut minor, 76, dev) },
            "compute capability minor",
        )?;
        result.push(DeviceInfo {
            index: index as u32,
            name: unsafe { CStr::from_ptr(name.as_ptr()) }
                .to_string_lossy()
                .into_owned(),
            total_memory: mem as u64,
            compute_major: major,
            compute_minor: minor,
            driver_version: version,
        });
    }
    Ok(result)
}

/// CPU-only NVRTC validation is possible even on a machine without a GPU.
pub fn compile_embedded_kernel(major: i32, minor: i32) -> Result<Vec<u8>> {
    ensure!(
        major >= 5 && (0..=9).contains(&minor),
        "Unsupported compute capability"
    );
    let nvrtc = Nvrtc::load()?;
    let source = CString::new(KERNEL_SOURCE)?;
    let name = CString::new("compare.cu")?;
    let mut program = ptr::null_mut();
    let status = unsafe {
        (nvrtc.create)(
            &mut program,
            source.as_ptr(),
            name.as_ptr(),
            0,
            ptr::null(),
            ptr::null(),
        )
    };
    ensure!(
        status == 0,
        "nvrtcCreateProgram failed with status {status}"
    );
    struct Program<'a>(&'a Nvrtc, Handle);
    impl Drop for Program<'_> {
        fn drop(&mut self) {
            unsafe {
                (self.0.destroy)(&mut self.1);
            }
        }
    }
    let program = Program(&nvrtc, program);
    let options = [
        CString::new(format!("--gpu-architecture=compute_{major}{minor}"))?,
        CString::new("--std=c++14")?,
        CString::new("--fmad=false")?,
    ];
    let pointers: Vec<_> = options.iter().map(|v| v.as_ptr()).collect();
    let status = unsafe { (nvrtc.compile)(program.1, pointers.len() as i32, pointers.as_ptr()) };
    if status != 0 {
        let mut length = 0;
        unsafe {
            (nvrtc.log_size)(program.1, &mut length);
        }
        let mut log = vec![0; length.max(1)];
        unsafe {
            (nvrtc.log)(program.1, log.as_mut_ptr().cast());
        }
        bail!(
            "NVRTC compilation failed ({status}): {}",
            String::from_utf8_lossy(&log)
        );
    }
    let mut length = 0;
    let status = unsafe { (nvrtc.ptx_size)(program.1, &mut length) };
    ensure!(
        status == 0 && length > 0,
        "nvrtcGetPTXSize failed ({status})"
    );
    let mut ptx = vec![0; length];
    let status = unsafe { (nvrtc.ptx)(program.1, ptx.as_mut_ptr().cast()) };
    ensure!(status == 0, "nvrtcGetPTX failed ({status})");
    Ok(ptx)
}

/// Three-way event classification is deliberately separate from polling: never
/// interpret CUDA launch failures as an event that merely hasn't finished yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventState {
    Complete,
    Pending,
    Failed(i32),
}
pub fn classify_event(code: i32) -> EventState {
    match code {
        0 => EventState::Complete,
        CUDA_ERROR_NOT_READY => EventState::Pending,
        other => EventState::Failed(other),
    }
}

/// Platform-independent reproduction of MSVC's srand/rand, matching the original
/// upstream Windows executable's matrix data (Linux libc rand uses other values).
struct MsvcRand(u32);
impl MsvcRand {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(214013).wrapping_add(2531011);
        (self.0 >> 16) & 0x7fff
    }
}

struct Resources<'a> {
    driver: &'a Driver,
    blas: &'a Blas,
    ctx: Handle,
    stream: Handle,
    event: Handle,
    module: Handle,
    handle: Handle,
    a: DevicePtr,
    b: DevicePtr,
    c: DevicePtr,
    faults: DevicePtr,
    /// Once a driver times out, defer all ownership reclamation to process exit.
    poisoned: bool,
}
impl<'a> Resources<'a> {
    fn new(driver: &'a Driver, blas: &'a Blas) -> Self {
        Self {
            driver,
            blas,
            ctx: ptr::null_mut(),
            stream: ptr::null_mut(),
            event: ptr::null_mut(),
            module: ptr::null_mut(),
            handle: ptr::null_mut(),
            a: 0,
            b: 0,
            c: 0,
            faults: 0,
            poisoned: false,
        }
    }
    fn wait(&self, timeout: Duration) -> Result<()> {
        let started = Instant::now();
        loop {
            let status = unsafe { (self.driver.event_query)(self.event) };
            match classify_event(status) {
                EventState::Complete => return Ok(()),
                EventState::Failed(code) => return self.driver.check(code, "cuEventQuery"),
                EventState::Pending => {}
            }
            ensure!(
                started.elapsed() < timeout,
                "GPU work did not complete within {:.1}s; worker must exit",
                timeout.as_secs_f64()
            );
            thread::sleep(Duration::from_millis(1));
        }
    }
    fn fence(&self, timeout: Duration) -> Result<()> {
        self.driver.check(
            unsafe { (self.driver.event_record)(self.event, self.stream) },
            "cuEventRecord",
        )?;
        self.wait(timeout)
    }
}
impl Drop for Resources<'_> {
    fn drop(&mut self) {
        if self.poisoned {
            return;
        }
        // SAFETY: only this worker thread accesses the context. Every issued job
        // has been fenced on a normal exit. Destructor errors cannot unwind.
        unsafe {
            if !self.ctx.is_null() {
                (self.driver.context_set)(self.ctx);
            }
            if !self.handle.is_null() {
                (self.blas.destroy)(self.handle);
            }
            for p in [self.faults, self.c, self.b, self.a] {
                if p != 0 {
                    (self.driver.mem_free)(p);
                }
            }
            if !self.module.is_null() {
                (self.driver.module_unload)(self.module);
            }
            if !self.event.is_null() {
                (self.driver.event_destroy)(self.event);
            }
            if !self.stream.is_null() {
                (self.driver.stream_destroy)(self.stream);
            }
            if !self.ctx.is_null() {
                (self.driver.context_destroy)(self.ctx);
            }
        }
    }
}

pub fn run(
    config: &EngineConfig,
    duration: Duration,
    should_stop: impl Fn() -> bool,
    mut on_event: impl FnMut(EngineEvent),
) -> Result<EngineReport> {
    config.validate()?;
    ensure!(!duration.is_zero(), "Duration must be positive");
    if should_stop() {
        return Ok(EngineReport {
            device: config.device,
            stopped: true,
            ..Default::default()
        });
    }
    let driver = Driver::load()?;
    let blas = Blas::load()?;
    let mut resources = Resources::new(&driver, &blas);
    let result = run_inner(
        &mut resources,
        config,
        duration,
        &should_stop,
        &mut on_event,
    );
    let poisoned = resources.poisoned;
    drop(resources);
    if poisoned {
        // A CUDA operation may still be executing. Keep DLLs mapped until this
        // isolated worker exits rather than unload code referenced by the driver.
        std::mem::forget(driver);
        std::mem::forget(blas);
    }
    result
}

fn run_inner(
    r: &mut Resources<'_>,
    cfg: &EngineConfig,
    duration: Duration,
    stop: &impl Fn() -> bool,
    emit: &mut impl FnMut(EngineEvent),
) -> Result<EngineReport> {
    let d = r.driver;
    let mut device = 0;
    let mut major = 0;
    let mut minor = 0;
    d.check(
        unsafe { (d.device_get)(&mut device, cfg.device as i32) },
        "cuDeviceGet",
    )?;
    // CU_CTX_SCHED_BLOCKING_SYNC = 4 reduces CPU load while waiting in CUDA.
    d.check(
        unsafe { (d.context_create)(&mut r.ctx, 4, device) },
        "cuCtxCreate_v2",
    )?;
    d.check(
        unsafe { (d.stream_create)(&mut r.stream, 1) },
        "cuStreamCreate",
    )?;
    d.check(
        unsafe { (d.event_create)(&mut r.event, 2) },
        "cuEventCreate",
    )?;
    Blas::check(unsafe { (r.blas.create)(&mut r.handle) }, "cublasCreate")?;
    Blas::check(
        unsafe { (r.blas.set_stream)(r.handle, r.stream) },
        "cublasSetStream",
    )?;
    if cfg.tensor_cores {
        Blas::check(
            unsafe { (r.blas.set_math_mode)(r.handle, 1) },
            "cublasSetMathMode(TENSOR_OP_MATH)",
        )?;
    }
    let mut free = 0;
    let mut total = 0;
    d.check(
        unsafe { (d.mem_info)(&mut free, &mut total) },
        "cuMemGetInfo",
    )?;
    let budget = cfg.memory.budget(free as u64)?;
    let plan = AllocationPlan::calculate(cfg.matrix_size, cfg.precision, budget)?;
    ensure!(
        plan.allocated_bytes <= free as u64,
        "Memory request {} exceeds currently free {} bytes",
        plan.allocated_bytes,
        free
    );
    d.check(
        unsafe { (d.mem_alloc)(&mut r.c, usize::try_from(plan.result_bytes)?) },
        "result allocation",
    )?;
    d.check(
        unsafe { (d.mem_alloc)(&mut r.a, usize::try_from(plan.matrix_bytes)?) },
        "input A allocation",
    )?;
    d.check(
        unsafe { (d.mem_alloc)(&mut r.b, usize::try_from(plan.matrix_bytes)?) },
        "input B allocation",
    )?;
    d.check(
        unsafe { (d.mem_alloc)(&mut r.faults, 8) },
        "error counter allocation",
    )?;
    let elements = u64::from(cfg.matrix_size) * u64::from(cfg.matrix_size);
    let n = usize::try_from(elements)?;
    // CPU staging holds one input at a time; advance alternating RNG draws to
    // reproduce upstream's interleaved A[i], B[i] sequence exactly on Windows.
    for (destination, which) in [(r.a, 0), (r.b, 1)] {
        if stop() {
            return Ok(EngineReport {
                device: cfg.device,
                stopped: true,
                ..Default::default()
            });
        }
        let mut rng = MsvcRand(cfg.seed as u32);
        match cfg.precision {
            Precision::F32 => {
                let mut data = Vec::<f32>::new();
                data.try_reserve_exact(n)
                    .context("Host matrix allocation failed")?;
                for _ in 0..n {
                    let a = rng.next();
                    let b = rng.next();
                    data.push((f64::from(if which == 0 { a } else { b }) / 100000.0) as f32);
                }
                d.check(
                    unsafe {
                        (d.htod)(
                            destination,
                            data.as_ptr().cast(),
                            usize::try_from(plan.matrix_bytes)?,
                        )
                    },
                    "input upload",
                )?;
            }
            Precision::F64 => {
                let mut data = Vec::<f64>::new();
                data.try_reserve_exact(n)
                    .context("Host matrix allocation failed")?;
                for _ in 0..n {
                    let a = rng.next();
                    let b = rng.next();
                    data.push(f64::from(if which == 0 { a } else { b }) / 100000.0);
                }
                d.check(
                    unsafe {
                        (d.htod)(
                            destination,
                            data.as_ptr().cast(),
                            usize::try_from(plan.matrix_bytes)?,
                        )
                    },
                    "input upload",
                )?;
            }
        }
    }
    let legacy = cfg.compare_kernel.is_some();
    if let Some(file) = &cfg.compare_kernel {
        let path = CString::new(
            file.to_str()
                .context("Custom CUDA module path must be valid UTF-8")?,
        )?;
        d.check(
            unsafe { (d.module_load_file)(&mut r.module, path.as_ptr()) },
            "cuModuleLoad(custom compare)",
        )?;
    } else {
        d.check(
            unsafe { (d.device_attribute)(&mut major, 75, device) },
            "compute capability",
        )?;
        d.check(
            unsafe { (d.device_attribute)(&mut minor, 76, device) },
            "compute capability",
        )?;
        let ptx = compile_embedded_kernel(major, minor)?;
        d.check(
            unsafe { (d.module_load_data)(&mut r.module, ptx.as_ptr().cast()) },
            "cuModuleLoadData; check NVIDIA driver compatibility with bundled NVRTC",
        )?;
    }
    let function_name = match (legacy, cfg.precision) {
        (true, Precision::F32) => "compare",
        (true, Precision::F64) => "compareD",
        (false, Precision::F32) => "compare_f32",
        (false, Precision::F64) => "compare_f64",
    };
    let name = CString::new(function_name)?;
    let mut function = ptr::null_mut();
    d.check(
        unsafe { (d.function)(&mut function, r.module, name.as_ptr()) },
        "cuModuleGetFunction",
    )?;
    d.check(
        unsafe { (d.cache_config)(function, 2) },
        "cuFuncSetCacheConfig",
    )?;
    emit(EngineEvent::Ready {
        device: cfg.device,
        allocated_bytes: plan.allocated_bytes,
        result_matrices: plan.result_matrices,
    });
    let start = Instant::now();
    let timeout = Duration::from_secs(cfg.timeout_secs);
    let mut report = EngineReport {
        device: cfg.device,
        allocated_bytes: plan.allocated_bytes,
        result_matrices: plan.result_matrices,
        ..Default::default()
    };
    let mut last_emit = Instant::now();
    let mut measured_gemms = 0;
    let mut progress = |report: &EngineReport| {
        if last_emit.elapsed() >= Duration::from_millis(500) {
            let interval = last_emit.elapsed().as_secs_f64();
            let ops = 2.0 * f64::from(cfg.matrix_size).powi(3);
            emit(EngineEvent::Progress {
                device: cfg.device,
                elapsed_seconds: start.elapsed().as_secs_f64(),
                completed_gemms: report.completed_gemms,
                errors: report.errors,
                gflops: (report.completed_gemms - measured_gemms) as f64 * ops / interval / 1e9,
            });
            measured_gemms = report.completed_gemms;
            last_emit = Instant::now();
        }
    };
    let dimension = cfg.matrix_size as i32;
    // Mark resources unsafe to tear down until the queue has drained. Error exits
    // retain mappings for worker process termination (supervisor watchdog owns it).
    r.poisoned = true;
    while start.elapsed() < duration && !stop() {
        let chunk = if cfg.mode == BurnMode::Maximum {
            cfg.queue_depth.max(4)
        } else {
            cfg.queue_depth
        };
        let mut filled = 0;
        for batch_start in (0..plan.result_matrices).step_by(chunk as usize) {
            if stop() || start.elapsed() >= duration {
                break;
            }
            let batch = u64::from(chunk).min(plan.result_matrices - batch_start);
            let work_start = Instant::now();
            for slot in batch_start..batch_start + batch {
                let output = r.c + slot * plan.matrix_bytes;
                let status = unsafe {
                    match cfg.precision {
                        Precision::F32 => (r.blas.sgemm)(
                            r.handle,
                            0,
                            0,
                            dimension,
                            dimension,
                            dimension,
                            &1.0,
                            r.a as usize as *const f32,
                            dimension,
                            r.b as usize as *const f32,
                            dimension,
                            &0.0,
                            output as usize as *mut f32,
                            dimension,
                        ),
                        Precision::F64 => (r.blas.dgemm)(
                            r.handle,
                            0,
                            0,
                            dimension,
                            dimension,
                            dimension,
                            &1.0,
                            r.a as usize as *const f64,
                            dimension,
                            r.b as usize as *const f64,
                            dimension,
                            &0.0,
                            output as usize as *mut f64,
                            dimension,
                        ),
                    }
                };
                Blas::check(status, "cuBLAS GEMM")?;
            }
            r.fence(timeout)?;
            report.completed_gemms = report
                .completed_gemms
                .checked_add(batch)
                .context("GEMM count overflow")?;
            filled += batch;
            progress(&report);
            if cfg.mode == BurnMode::Friendly {
                // Ramp a new workload over its first two seconds; report mode and
                // target explicitly, never present the duty fraction as utilization.
                let ramp = (start.elapsed().as_secs_f64() / 2.0).clamp(0.2, 1.0);
                let duty = (cfg.duty_cycle * ramp).clamp(0.01, 1.0);
                let sleep = work_start.elapsed().as_secs_f64() * (1.0 / duty - 1.0);
                let until = Instant::now() + Duration::from_secs_f64(sleep.min(60.0));
                while Instant::now() < until && !stop() && start.elapsed() < duration {
                    // A deliberately low duty fraction is not a stalled CUDA
                    // event. Keep the supervisor informed while yielding CPU.
                    progress(&report);
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
        if filled < 2 {
            break;
        }
        d.check(
            unsafe { (d.memset_d8)(r.faults, 0, 8, r.stream) },
            "clear error count",
        )?;
        let mut c = r.c;
        let mut faults = r.faults;
        let mut iters = filled;
        let mut elems = elements;
        let mut args = [
            (&mut c as *mut u64).cast::<c_void>(),
            (&mut faults as *mut u64).cast(),
            (&mut iters as *mut u64).cast(),
            (&mut elems as *mut u64).cast(),
        ];
        let (gx, gy, bx, by) = if legacy {
            (cfg.matrix_size / 16, cfg.matrix_size / 16, 16, 16)
        } else {
            (u32::try_from(elements.div_ceil(256))?, 1, 256, 1)
        };
        d.check(
            unsafe {
                (d.launch)(
                    function,
                    gx,
                    gy,
                    1,
                    bx,
                    by,
                    1,
                    0,
                    r.stream,
                    args.as_mut_ptr(),
                    ptr::null_mut(),
                )
            },
            "compare kernel",
        )?;
        r.fence(timeout)?;
        let mut errors = 0u64;
        d.check(
            unsafe {
                (d.dtoh)(
                    (&mut errors as *mut u64).cast(),
                    r.faults,
                    if legacy { 4 } else { 8 },
                )
            },
            "read error count",
        )?;
        report.errors = report
            .errors
            .checked_add(errors)
            .context("Error counter overflow")?;
        report.verified_sweeps += 1;
        progress(&report);
    }
    // All batches use a completion fence before stop checks. No live device work.
    r.poisoned = false;
    report.elapsed_seconds = start.elapsed().as_secs_f64();
    report.stopped = stop();
    ensure!(
        report.stopped || report.verified_sweeps > 0,
        "Session ended before two results could be compared; increase duration"
    );
    emit(EngineEvent::Finished {
        report: report.clone(),
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn memory_parser_and_overflow() {
        assert_eq!(
            "90%".parse::<MemorySpec>().unwrap(),
            MemorySpec::Percent(90)
        );
        assert_eq!(
            "1024".parse::<MemorySpec>().unwrap().budget(0).unwrap(),
            1 << 30
        );
        for bad in [
            "",
            "0",
            "-1",
            "101%",
            "0%",
            "50.5%",
            "100x",
            "18446744073709551615",
        ] {
            assert!(bad.parse::<MemorySpec>().is_err(), "{bad}");
        }
    }
    #[test]
    fn allocation_matches_upstream_formula() {
        let p = AllocationPlan::calculate(8192, Precision::F32, 24 * 1024 * 1024 * 1024 * 9 / 10)
            .unwrap();
        assert_eq!(p.matrix_bytes, 256 * 1024 * 1024);
        assert_eq!(p.result_matrices, 84);
        assert_eq!(p.result_bytes, 84 * 256 * 1024 * 1024);
        assert!(p.allocated_bytes <= 24 * 1024 * 1024 * 1024 * 9 / 10);
    }
    #[test]
    fn no_single_result_false_pass() {
        assert!(AllocationPlan::calculate(8192, Precision::F32, 3 * 256 * 1024 * 1024).is_err());
        assert_eq!(
            AllocationPlan::calculate(8192, Precision::F32, 4 * 256 * 1024 * 1024)
                .unwrap()
                .result_matrices,
            2
        );
    }
    #[test]
    fn doubles_use_twice_the_storage() {
        let a = AllocationPlan::calculate(8192, Precision::F32, 4 * 1024 * 1024 * 1024).unwrap();
        let b = AllocationPlan::calculate(8192, Precision::F64, 4 * 1024 * 1024 * 1024).unwrap();
        assert_eq!(b.matrix_bytes, a.matrix_bytes * 2);
        assert_eq!(a.result_matrices, 14);
        assert_eq!(b.result_matrices, 6);
        // Public arithmetic helper must return an error even for dimensions
        // that exceed EngineConfig's limit, never panic while formatting it.
        assert!(AllocationPlan::calculate(2_000_000_000, Precision::F32, 1).is_err());
    }
    #[test]
    fn event_failure_never_treated_as_pending() {
        assert_eq!(classify_event(0), EventState::Complete);
        assert_eq!(classify_event(600), EventState::Pending);
        for c in [1, 2, 700, 702, 709, 719, 999] {
            assert_eq!(classify_event(c), EventState::Failed(c));
        }
    }
    #[test]
    fn validation_rejects_unsafe_configs() {
        let mut c = EngineConfig {
            duty_cycle: f64::NAN,
            ..Default::default()
        };
        assert!(c.validate().is_err());
        c.duty_cycle = 0.9;
        c.queue_depth = 0;
        assert!(c.validate().is_err());
        c.queue_depth = 1;
        c.matrix_size = 8193;
        assert!(c.validate().is_err());
    }
    #[test]
    fn windows_rand_sequence() {
        let mut r = MsvcRand(1);
        assert_eq!((r.next(), r.next(), r.next()), (41, 18467, 6334));
    }
    #[test]
    fn cancelled_before_driver_load() {
        let r = run(
            &EngineConfig::default(),
            Duration::from_secs(1),
            || true,
            |_| {},
        )
        .unwrap();
        assert!(r.stopped);
        assert_eq!(r.completed_gemms, 0);
    }
}
