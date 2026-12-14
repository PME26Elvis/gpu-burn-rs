//! Exercises the production CUDA FFI flow using CPU C-ABI libraries, never a GPU.
//! GPU correctness/performance still require the opt-in hardware workflow.
#![cfg(target_os = "linux")]
use std::{fs, path::PathBuf, process::Command, sync::OnceLock};
use tempfile::TempDir;

fn fixture() -> &'static TempDir {
    static FIXTURE: OnceLock<TempDir> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let directory = TempDir::new().unwrap();
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cuda_mock.c");
        let out = directory.path().join("libcuda.so.1");
        let result = Command::new("cc")
            .args(["-std=c11", "-shared", "-fPIC", "-O2"])
            .arg(source)
            .arg("-o")
            .arg(&out)
            .output()
            .expect("C compiler required for CPU CUDA ABI tests");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        for name in [
            "libcublas.so.12",
            "libcublasLt.so.12",
            "libnvrtc.so.12",
            "libnvrtc-builtins.so.12.8",
        ] {
            fs::copy(&out, directory.path().join(name)).unwrap();
        }
        directory
    })
}
fn command(data: &TempDir, fault: &str) -> Command {
    let bin = assert_cmd::cargo::cargo_bin!("gpu-burn-rs");
    let mut command = Command::new(bin);
    command
        .env("LD_LIBRARY_PATH", fixture().path())
        .env("GPU_BURN_CUDA_DIR", fixture().path())
        .env("MOCK_CUDA_FAULT", fault)
        .env("MOCK_CUDA_TRACE", data.path().join("trace"));
    command
        .args([
            "run",
            "1",
            "--matrix-size",
            "16",
            "-m",
            "1",
            "--timeout",
            "1",
            "--data-dir",
        ])
        .arg(data.path().join("state"));
    command
}
#[test]
fn actual_ffi_path_runs_both_precisions_and_tensor_request() {
    for double in [false, true] {
        let temp = TempDir::new().unwrap();
        let mut c = command(&temp, "");
        c.arg("-tc");
        if double {
            c.arg("-d");
        }
        let out = c.output().unwrap();
        assert!(
            out.status.success(),
            "stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let trace = fs::read_to_string(temp.path().join("trace")).unwrap();
        assert!(
            trace.contains("context_create")
                && trace.contains("tensor_mode")
                && trace.contains("compare")
                && trace.contains("context_destroy"),
            "{trace}"
        );
        let db = rusqlite::Connection::open(temp.path().join("state/sessions.sqlite3")).unwrap();
        let status: String = db
            .query_row("SELECT status FROM sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(status, "completed");
    }
}
#[test]
fn actual_ffi_path_propagates_injected_errors() {
    for fault in ["alloc_error", "event_error", "never_ready", "corrupt"] {
        let temp = TempDir::new().unwrap();
        let out = command(&temp, fault).output().unwrap();
        assert!(
            !out.status.success(),
            "{fault} falsely succeeded: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let db = rusqlite::Connection::open(temp.path().join("state/sessions.sqlite3")).unwrap();
        let status: String = db
            .query_row("SELECT status FROM sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(status, "failed", "{fault}");
        let trace = fs::read_to_string(temp.path().join("trace")).unwrap();
        let poisoned = fault == "event_error" || fault == "never_ready";
        assert_eq!(
            trace.contains("context_destroy"),
            !poisoned,
            "{fault}: {trace}"
        );
    }
}

#[test]
fn legacy_compare_module_preserves_three_argument_abi() {
    for double in [false, true] {
        let temp = TempDir::new().unwrap();
        let module = temp.path().join("compare.ptx");
        fs::write(&module, "test-only module handled by the ABI fixture").unwrap();
        let mut c = command(&temp, "");
        c.arg("-c").arg(module);
        if double {
            c.arg("-d");
        }
        let out = c.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let trace = fs::read_to_string(temp.path().join("trace")).unwrap();
        assert!(trace.contains("legacy_compare") && trace.contains("context_destroy"));
    }
}
