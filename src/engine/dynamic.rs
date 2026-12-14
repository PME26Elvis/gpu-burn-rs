//! Minimal audited C ABI surface. No link-time CUDA dependency.
//!
//! Windows releases target x86_64. NVIDIA's Driver/cuBLAS APIs declare
//! __stdcall; Microsoft x64 uses the same ABI for __stdcall and extern C.
//! NVRTC's public API is extern C. No 32-bit Windows FFI is supported.
#[cfg(all(windows, not(target_arch = "x86_64")))]
compile_error!("Native CUDA releases require x86_64 Windows");
use anyhow::{Context, Result, bail};
use libloading::Library;
use std::{
    ffi::{CStr, c_char, c_void},
    path::PathBuf,
};

pub type Handle = *mut c_void;
pub type DevicePtr = u64;

fn directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(p) = std::env::var_os("GPU_BURN_CUDA_DIR") {
        dirs.push(p.into());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.to_path_buf());
            dirs.push(p.join("runtime").join("cuda"));
        }
    }
    if let Some(p) = std::env::var_os("CUDA_PATH") {
        dirs.push(PathBuf::from(&p).join("bin"));
        dirs.push(PathBuf::from(p).join("lib64"));
    }
    #[cfg(windows)]
    if let Some(p) = std::env::var_os("ProgramFiles") {
        let root = PathBuf::from(p)
            .join("NVIDIA GPU Computing Toolkit")
            .join("CUDA");
        if let Ok(entries) = std::fs::read_dir(root) {
            let mut versions: Vec<_> = entries.flatten().map(|e| e.path().join("bin")).collect();
            versions.sort();
            versions.reverse();
            dirs.extend(versions);
        }
    }
    dirs
}

/// Search only declared runtime locations and OS loader paths. Windows dependent
/// DLLs resolve beside the selected library, never through the working directory.
pub fn load_runtime(names: &[&str]) -> Result<Library> {
    let mut errors = Vec::new();
    for dir in directories() {
        for name in names {
            let p = dir.join(name);
            if !p.is_file() {
                continue;
            }
            // SAFETY: load trusted NVIDIA runtime binaries selected by the operator.
            let lib = unsafe {
                #[cfg(windows)]
                {
                    libloading::os::windows::Library::load_with_flags(
                        &p,
                        libloading::os::windows::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
                            | libloading::os::windows::LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                    )
                    .map(Into::into)
                }
                #[cfg(not(windows))]
                {
                    Library::new(&p)
                }
            };
            match lib {
                Ok(l) => return Ok(l),
                Err(e) => errors.push(format!("{}: {e}", p.display())),
            }
        }
    }
    #[cfg(not(windows))]
    for name in names {
        // SAFETY: standard platform dynamic-loader library lookup.
        match unsafe { Library::new(name) } {
            Ok(lib) => return Ok(lib),
            Err(e) => errors.push(e.to_string()),
        }
    }
    bail!(
        "Unable to load {}. Install the packaged CUDA runtime or set GPU_BURN_CUDA_DIR to its DLL directory. {}",
        names.join(" / "),
        errors.join("; ")
    )
}

macro_rules! api {
    ($name:ident { $( $field:ident : $symbol:literal ($($arg:ty),*) );* $(;)? }) => {
        pub struct $name {
            _library: Library,
            _dependencies: Vec<Library>,
            $(pub $field: unsafe extern "C" fn($($arg),*) -> i32,)*
        }
        impl $name {
            fn from_library(library: Library) -> Result<Self> {
                $(
                    // SAFETY: signatures follow NVIDIA's public C headers. The
                    // Library stays owned by this struct until all calls cease.
                    let $field = *unsafe { library.get::<unsafe extern "C" fn($($arg),*) -> i32>(concat!($symbol,"\0").as_bytes()) }
                        .with_context(||format!("CUDA library missing {}", $symbol))?;
                )*
                Ok(Self {_library:library, _dependencies: Vec::new(), $($field,)*})
            }
        }
    }
}

api!(Driver {
    init: "cuInit" (u32);
    version: "cuDriverGetVersion" (*mut i32);
    device_count: "cuDeviceGetCount" (*mut i32);
    device_get: "cuDeviceGet" (*mut i32,i32);
    device_name: "cuDeviceGetName" (*mut c_char,i32,i32);
    device_mem: "cuDeviceTotalMem_v2" (*mut usize,i32);
    device_attribute: "cuDeviceGetAttribute" (*mut i32,i32,i32);
    context_create: "cuCtxCreate_v2" (*mut Handle,u32,i32);
    context_destroy: "cuCtxDestroy_v2" (Handle);
    context_set: "cuCtxSetCurrent" (Handle);
    stream_create: "cuStreamCreate" (*mut Handle,u32);
    stream_destroy: "cuStreamDestroy_v2" (Handle);
    event_create: "cuEventCreate" (*mut Handle,u32);
    event_destroy: "cuEventDestroy_v2" (Handle);
    event_record: "cuEventRecord" (Handle,Handle);
    event_query: "cuEventQuery" (Handle);
    mem_info: "cuMemGetInfo_v2" (*mut usize,*mut usize);
    mem_alloc: "cuMemAlloc_v2" (*mut DevicePtr,usize);
    mem_free: "cuMemFree_v2" (DevicePtr);
    htod: "cuMemcpyHtoD_v2" (DevicePtr,*const c_void,usize);
    dtoh: "cuMemcpyDtoH_v2" (*mut c_void,DevicePtr,usize);
    memset_d8: "cuMemsetD8Async" (DevicePtr,u8,usize,Handle);
    module_load_data: "cuModuleLoadData" (*mut Handle,*const c_void);
    module_load_file: "cuModuleLoad" (*mut Handle,*const c_char);
    module_unload: "cuModuleUnload" (Handle);
    function: "cuModuleGetFunction" (*mut Handle,Handle,*const c_char);
    cache_config: "cuFuncSetCacheConfig" (Handle,i32);
    launch: "cuLaunchKernel" (Handle,u32,u32,u32,u32,u32,u32,u32,Handle,*mut *mut c_void,*mut *mut c_void);
    error_name: "cuGetErrorName" (i32,*mut *const c_char);
    error_string: "cuGetErrorString" (i32,*mut *const c_char)
});

impl Driver {
    pub fn load() -> Result<Self> {
        #[cfg(windows)]
        let lib = {
            let system = std::env::var_os("SystemRoot").context("SystemRoot is unavailable")?;
            let path = PathBuf::from(system).join("System32").join("nvcuda.dll");
            // SAFETY: driver library is loaded only from Windows system directory.
            unsafe { Library::new(path) }.context("NVIDIA driver nvcuda.dll was not found; install a compatible NVIDIA Windows driver")?
        };
        #[cfg(not(windows))]
        let lib = unsafe { Library::new("libcuda.so.1") }
            .context("NVIDIA driver libcuda.so.1 was not found")?;
        let this = Self::from_library(lib)?;
        this.check(unsafe { (this.init)(0) }, "cuInit")?;
        Ok(this)
    }
    pub fn check(&self, code: i32, operation: &str) -> Result<()> {
        if code == 0 {
            return Ok(());
        }
        let mut name = std::ptr::null();
        let mut description = std::ptr::null();
        // SAFETY: output pointers are writable; returned strings belong to driver.
        unsafe {
            (self.error_name)(code, &mut name);
            (self.error_string)(code, &mut description);
        }
        let text = |p: *const c_char| {
            if p.is_null() {
                "unknown".into()
            } else {
                unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        };
        bail!(
            "{operation}: CUDA {code} {} ({})",
            text(name),
            text(description)
        )
    }
}

api!(Blas {
    create: "cublasCreate_v2" (*mut Handle);
    destroy: "cublasDestroy_v2" (Handle);
    set_stream: "cublasSetStream_v2" (Handle,Handle);
    set_math_mode: "cublasSetMathMode" (Handle,i32);
    sgemm: "cublasSgemm_v2" (Handle,i32,i32,i32,i32,i32,*const f32,*const f32,i32,*const f32,i32,*const f32,*mut f32,i32);
    dgemm: "cublasDgemm_v2" (Handle,i32,i32,i32,i32,i32,*const f64,*const f64,i32,*const f64,i32,*const f64,*mut f64,i32)
});
impl Blas {
    pub fn load() -> Result<Self> {
        #[cfg(windows)]
        let families = [
            ("cublas64_12.dll", "cublasLt64_12.dll"),
            ("cublas64_13.dll", "cublasLt64_13.dll"),
        ];
        #[cfg(not(windows))]
        let families = [
            ("libcublas.so.12", "libcublasLt.so.12"),
            ("libcublas.so.13", "libcublasLt.so.13"),
        ];
        let mut errors = Vec::new();
        for (name, lt_name) in families {
            let attempt = (|| -> Result<Self> {
                let lt = load_runtime(&[lt_name])?;
                let mut api = Self::from_library(load_runtime(&[name])?)?;
                api._dependencies.push(lt);
                Ok(api)
            })();
            match attempt {
                Ok(api) => return Ok(api),
                Err(e) => errors.push(e.to_string()),
            }
        }
        bail!("Unable to load cuBLAS runtime: {}", errors.join("; "))
    }
    pub fn check(code: i32, operation: &str) -> Result<()> {
        if code == 0 {
            Ok(())
        } else {
            bail!(
                "{operation}: cuBLAS status {code} ({})",
                match code {
                    1 => "NOT_INITIALIZED",
                    3 => "ALLOC_FAILED",
                    7 => "INVALID_VALUE",
                    8 => "ARCH_MISMATCH",
                    11 => "MAPPING_ERROR",
                    13 => "EXECUTION_FAILED",
                    14 => "INTERNAL_ERROR",
                    15 => "NOT_SUPPORTED",
                    16 => "LICENSE_ERROR",
                    _ => "UNKNOWN",
                }
            )
        }
    }
}

api!(Nvrtc {
    version: "nvrtcVersion" (*mut i32,*mut i32);
    create: "nvrtcCreateProgram" (*mut Handle,*const c_char,*const c_char,i32,*const *const c_char,*const *const c_char);
    destroy: "nvrtcDestroyProgram" (*mut Handle);
    compile: "nvrtcCompileProgram" (Handle,i32,*const *const c_char);
    log_size: "nvrtcGetProgramLogSize" (Handle,*mut usize);
    log: "nvrtcGetProgramLog" (Handle,*mut c_char);
    ptx_size: "nvrtcGetPTXSize" (Handle,*mut usize);
    ptx: "nvrtcGetPTX" (Handle,*mut c_char)
});
impl Nvrtc {
    pub fn load() -> Result<Self> {
        #[cfg(windows)]
        let names = ["nvrtc64_120_0.dll", "nvrtc64_130_0.dll"];
        #[cfg(not(windows))]
        let names = ["libnvrtc.so.12", "libnvrtc.so.13"];
        let mut api = Self::from_library(load_runtime(&names)?)?;
        let mut major = 0;
        let mut minor = 0;
        let status = unsafe { (api.version)(&mut major, &mut minor) };
        anyhow::ensure!(status == 0, "nvrtcVersion failed ({status})");
        #[cfg(windows)]
        let builtin = format!("nvrtc-builtins64_{major}{minor}.dll");
        #[cfg(not(windows))]
        let builtin = format!("libnvrtc-builtins.so.{major}.{minor}");
        api._dependencies.push(
            load_runtime(&[&builtin]).context("NVRTC's matching builtins library is required")?,
        );
        Ok(api)
    }
}
