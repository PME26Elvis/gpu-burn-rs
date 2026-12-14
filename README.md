# gpu-burn-rs

Native Windows CUDA stress testing, with a Rust CLI and a local **Sessions** dashboard.
The compute contract follows [wilicc/gpu-burn at a fixed revision](https://github.com/wilicc/gpu-burn/tree/0d19c94dcb2e9b6858b7586a4c327674cd67113b), with explicit changes for process isolation, cancellation, error handling and durable history.

The host application is Rust. NVIDIA cuBLAS performs the matrix multiplications; a small embedded CUDA C++ comparison kernel is compiled by NVRTC at runtime. This is an independent native engine, not a wrapper around a WSL executable.

## Windows quick start

1. Download **`gpu-burn-rs-windows-x64.zip`** from [Releases](https://github.com/PME26Elvis/gpu-burn-rs/releases/latest).
2. Extract the entire archive to a permanent folder. Keep `runtime`, the executable and `Sessions.cmd` together.
3. Double-click **`Sessions.cmd`**. It opens `http://127.0.0.1:8765/`.
4. Choose **5 hours**, **12 hours**, or open **Command** and enter `start 24`.
5. Use **Stop** or enter `stop` to end the current session and retain its elapsed time.

The full package needs a compatible NVIDIA GPU and an installed Windows driver supporting the bundled CUDA 12.8 runtime. It does not need WSL, Docker, Python, Node.js, a Rust compiler or a separately installed CUDA Toolkit. The smaller `-minimal.zip` omits NVIDIA DLLs and needs a compatible local CUDA runtime. See [runtime deployment](docs/CUDA_RUNTIME.md).

**Launching the bare executable without arguments starts a 10-second CLI workload**, matching the upstream default. Use `Sessions.cmd` to open the interface without starting a workload.

### Windows PowerShell

From the extracted folder:

```powershell
.\gpu-burn-rs.exe dashboard

# A short first hardware run with a smaller VRAM budget:
.\gpu-burn-rs.exe run 60 -m 50% --mode friendly

# Five hours / custom duration / original-style arguments:
.\gpu-burn-rs.exe run --hours 5 --mode friendly -m 60%
.\gpu-burn-rs.exe -m 90% -tc 3600
.\gpu-burn-rs.exe -d -i 0 60

# Another terminal can stop or inspect the same session:
.\gpu-burn-rs.exe stop
.\gpu-burn-rs.exe status
.\gpu-burn-rs.exe history
.\gpu-burn-rs.exe history --since "2026-08-12T00:00:00+08:00"
```

The dashboard starts with **Friendly** mode and a **60%** available-VRAM budget. CLI runs default to **Maximum** and **90%**, as close as practical to the upstream workload. Change dashboard startup settings explicitly if desired:

```powershell
.\gpu-burn-rs.exe dashboard -m 50% --mode friendly --duty-cycle 0.8 --port 8765
```

Mode selection affects the next session. There is one active session per data directory; every selected GPU participates in that session. Avoid launching unrelated stress tools against the same GPU at the same time.

## Sessions interface

- Neutral session terminology, progress, elapsed time and **total hours**; no GPU temperature/utilization panel.
- **5-hour / 12-hour** presets plus `start n` for a decimal number of hours, from one minute through 720 hours. The CLI/API permit shorter runs for diagnostics.
- **All time** by default, or choose a local calendar date. A session spanning that date contributes only the overlapping interval.
- Seven full visual themes, stored locally in the browser.
- Optional **Command** pane with `start n`, `stop`, `status`, `help`, `clear` and command history.
- Optional **Neural Flow** animation. Both panes can be dragged, resized, reset, closed with Escape and operated with a keyboard.
- Strict Content Security Policy, external local CSS/JS, no CDN, telemetry, remote chat service or network model.

Neural Flow is explicitly decorative. Its Canvas 2D animation has a low frame-rate budget and pauses when hidden or closed. JavaScript computation runs on the CPU, but a browser may still use the GPU for Canvas rendering or compositing; the application cannot guarantee exclusively CPU rendering from page JavaScript. Keep the pane closed if minimum display overhead is the priority.

## How the workload works

Each selected device gets a separate worker process and CUDA context. A worker allocates A/B matrices and repeated output matrices, repeatedly executes `cublasSgemm` or `cublasDgemm`, and compares outputs against the first result. The default matrix size is 8192 × 8192. FP32/FP64 mismatch thresholds match upstream. The embedded comparison additionally detects nonfinite results and uses a 64-bit error count.

| Mode | Behavior | Intended use |
| --- | --- | --- |
| Maximum | No deliberate duty-cycle sleeps; bounded submission chunks fill and verify the configured result allocation | Sustained high load and upstream-style testing |
| Friendly | Smaller submission queue, startup ramp and duty-cycle pacing | Sharing a display GPU with the desktop |

Friendly mode reduces avoidable queue pressure; it does not reserve GPU time in Windows or preempt a long-running kernel. Rust improves ownership and host-side error handling, but NVIDIA's driver, CUDA libraries, GPU execution and Windows scheduling remain outside Rust's memory-safety guarantees. Neither mode promises to eliminate desktop freezes, driver faults or unstable hardware. Do not interpret a successful build or a simulated test as an RTX 3090 stability test.

The test detects inconsistent repeated results; it is not an independent CPU reference proof for every output and cannot guarantee detection of every hardware fault. See [upstream parity and differences](docs/UPSTREAM_PARITY.md).

## Durable time and history

Default Windows records are in:

```text
%LOCALAPPDATA%\gpu-burn-rs\
    sessions.sqlite3
    total.txt
    history.csv
    logs\
    runs\
```

Use `--data-dir PATH` on the relevant command or set `SESSIONS_DATA_DIR` to choose another directory. Keep that directory when updating the application. The SQLite database is authoritative; text and CSV are readable exports. Editing `total.txt` does not alter the counter.

The counter measures elapsed **session wall time**, starting when the first worker is ready. Four recorded hours followed by five recorded hours adds **9 hours**, even if both sessions originally requested five. Multiple GPUs in the same session count the interval once. Friendly-mode pacing gaps and shutdown time are included; initialization and downtime after a crash are excluded.

Checkpoints are saved approximately once per second. A normal stop saves the final elapsed interval. Recovery after a terminated supervisor retains only the last durable checkpoint; it never invents the hours until the next launch. A completely frozen system cannot keep writing checkpoints. Interrupted and failed sessions retain their recorded durations and outcome.

Closing the browser or stopping/restarting the dashboard server **does not stop the independently supervised session**. Reopen the dashboard or use `stop`. Windows Job Objects tie GPU workers to their supervisor: if the supervisor exits, its workers are terminated. Stop is cooperative first, then escalates after a bounded grace period. A kernel driver deadlock may still prevent normal OS process teardown; the application retains locking instead of starting overlapping work.

[History details](docs/HISTORY.md) explain date boundaries, imports, checkpoint precision and export behavior.

### Bring over the existing WSL dashboard history

Stop the old session and old Python dashboard first. The original files are read only during import and remain in place. Do not overwrite the new database with the old database.

In **WSL**, obtain the Windows-accessible path of the old database:

```bash
session_state="${SESSION_DASHBOARD_STATE_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/session-dashboard}"
wslpath -w "$session_state/sessions.sqlite3"
```

In **Windows PowerShell**, from this application's folder, paste that returned path between quotes:

```powershell
.\gpu-burn-rs.exe import-history "\\wsl.localhost\Ubuntu\home\YOUR_USER\.local\state\session-dashboard\sessions.sqlite3"
.\gpu-burn-rs.exe history
.\gpu-burn-rs.exe dashboard
```

Use the actual distribution/user/path printed by `wslpath`. Reimporting the same completed source snapshot does not double-count it. Imported records keep their elapsed time; unfinished old records become interrupted. Native and old records coexist. A changed duplicate fails the import rather than silently rewriting existing history. The importer reads a private snapshot and does not let SQLite modify the original WSL file or its sidecars.

## CLI reference

| Command/option | Meaning |
| --- | --- |
| `run [SECONDS]`, or legacy `[flags] SECONDS` | Run and follow a supervised session; default 10 seconds |
| `run --hours N` | Duration in hours; maximum 720 |
| `-m N%` / `-m N` | Percentage of currently available VRAM / MiB budget |
| `-d`, `--doubles` | FP64 instead of FP32 |
| `-tc`, `--tensor` | Request cuBLAS tensor-operation math mode |
| `-i N` / `--gpus 0,1` | One device / explicit device set; default all devices |
| `-l`, `list` | List CUDA devices |
| `-c FILE` | Trusted upstream-compatible comparison PTX/cubin module |
| `--mode max` / `--mode friendly` | Scheduling policy |
| `--duty-cycle N` | Friendly-mode duty fraction, from 0.01 through 1 |
| `--queue-depth N` | Submitted GEMMs per friendly chunk; maximum mode uses at least 4 |
| `--timeout N` | CUDA fence progress deadline in seconds |
| `-stts N`, `--stop-grace N` | Graceful-stop budget before worker termination |
| `--matrix-size N` | Explicit diagnostic override; default 8192 |
| `dashboard [--port 8765] [--no-open]` | Local HTML dashboard |
| `stop`, `status`, `history [--since RFC3339] [--csv]` | Durable control, status and exports |
| `import-history FILE` | Import old dashboard SQLite history without changing its source |
| `doctor` | Driver and device enumeration |
| `doctor --compile-kernel --compute 86` | Compile embedded comparison PTX without executing it |

CLI exit codes: **0** completed, **1** failed, **130** interrupted. See command `--help` for the full option set. Errors and per-worker progress are retained under the data directory's `logs` folder. The dashboard does not display these technical details as monitoring widgets.

## Build and test

The checked-in toolchain pins Rust **1.100.1**. Windows builds use `x86_64-pc-windows-msvc` and the MSVC linker/Windows SDK installed with Visual Studio Build Tools. The executable and all normal software tests build without CUDA installed. Linux builds and tests are also supported; the primary packaged target is native Windows x64.

```bash
cargo build --release --locked
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --locked
python tests/api_integration.py --exe target/debug/gpu-burn-rs

# Browser tests require Node 20+ (CI uses Node 24):
npm ci
npx playwright install --with-deps chromium
npm run test:ui
npm run test:ui:integration
```

Use `.exe` for the Python test binary path on Windows. `--simulate` explicitly selects a CPU-only session fixture, visibly labeled in the UI. Its default directory is `gpu-burn-rs-simulation`, separate from real history. If specifying `--data-dir` or `SESSIONS_DATA_DIR`, choose a separate test directory yourself. Simulation never silently replaces an unavailable CUDA backend.

```powershell
.\gpu-burn-rs.exe dashboard --simulate --data-dir "$env:TEMP\sessions-demo"
```

GitHub Actions runs Linux/Windows Rust checks, real-process and localhost HTTP integration tests, Chromium tests under the actual CSP, and Windows release packaging. The Windows packaging job compiles the actual CUDA comparison kernel for compute 7.5, 8.6 and 9.0 with the pinned NVRTC DLLs, without a GPU. Linux tests additionally exercise the production CUDA FFI path against explicit test-only ABI fixtures, including injected errors.

The optional manual hardware workflow requires a trusted Windows self-hosted runner labeled `nvidia-gpu` with a compatible CUDA runtime. It never runs automatically on public pull requests. Long-duration RTX 3090 correctness, throughput, thermals, actual cancellation latency and desktop responsiveness require physical-hardware testing. [Validation](docs/VALIDATION.md) separates those acceptance checks from software CI.

## Project structure

| Path | Responsibility |
| --- | --- |
| `src/engine/`, `kernels/compare.cu` | CUDA ABI, allocation, cuBLAS, comparison and bounded scheduling |
| `src/session.rs`, `src/process.rs` | Supervisor/worker lifecycle, cancellation, OS locks and Job Objects |
| `src/history.rs` | SQLite, elapsed accounting, date scopes, exports and legacy import |
| `src/server.rs`, `web/` | Local HTTP API and embedded Sessions interface |
| `tests/` | Numeric/configuration, history, real-process, HTTP, ABI and browser tests |
| `scripts/`, `.github/workflows/` | Pinned CUDA redistribution, Windows packages and CI |

## 繁體中文操作重點

下載完整版 ZIP，解壓後點 **Sessions.cmd**，就能在 Windows 原生啟動。介面保留 **5 / 12 小時**按鈕；Command 視窗輸入 `start 24` 是 24 小時，`start 0.5` 是半小時，`stop` 會中止並保存已累積時間。數字顯示為 **hours**，可選日期計算該日起的部分時段；預設是全時間。

舊 WSL history 不會自動改寫。使用上面的 `import-history` 指令一次匯入即可，原始檔保留、重複匯入不會重複加總。更新程式時也不用清除 `%LOCALAPPDATA%\gpu-burn-rs`。

Friendly 預設會降低排隊深度並稍作節流，目的是改善共用顯示卡時的可操作性；實際是否減少你的 RTX 3090 桌面卡住，需要在你的電腦驗證。一般 GitHub Actions 可以驗證 Windows 編譯、介面、計時與 CUDA 核心編譯，無法替代實體顯示卡長時間實測。

## License

BSD-2-Clause. Upstream attribution and bundled dependency notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). NVIDIA libraries retain their separate redistribution licenses.
