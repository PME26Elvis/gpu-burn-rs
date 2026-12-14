# v0.1.0 — Native Sessions

First complete native Windows implementation: Rust supervisor/CLI/history/server, real CUDA Driver/cuBLAS backend, and an embedded local Sessions dashboard.

## Included

- FP32/FP64 repeated GEMM and output comparison, tensor math request, all/selected devices and MiB/percentage memory budgets.
- Maximum and Friendly scheduling, bounded queues, cooperative Stop with process escalation, isolated workers and Windows Job Objects.
- 5/12 hour profiles, custom `start n`/`stop` command pane, total hours and local-date scopes.
- Seven themes and optional draggable/resizable Neural Flow and Command panes.
- Durable checkpoints, crash recovery, readable text/CSV exports and non-destructive idempotent import of the old WSL dashboard SQLite history.
- Windows/Linux software CI, actual-process/HTTP tests, browser tests under strict CSP and actual NVRTC kernel compilation for compute 7.5/8.6/9.0.

## Download

**Choose `gpu-burn-rs-windows-x64.zip`** for the full package, including CUDA runtime DLLs. Extract it and double-click `Sessions.cmd`. A compatible installed NVIDIA driver is required. The minimal archive needs an existing compatible CUDA runtime.

The application is unsigned. The dashboard defaults to Friendly mode and 60% of available VRAM. Launching the executable without arguments starts a 10-second CLI workload; `Sessions.cmd` opens the dashboard without starting work.

## Validation boundary

These assets are published after software CI passes. GPU execution, RTX 3090 long-duration results, WDDM responsiveness and thermal behavior have not been validated by an ordinary hosted runner. Friendly mode and Rust process isolation do not guarantee elimination of driver/device freezes. Read the included validation and parity documentation before interpreting a run as a hardware pass.

Existing WSL history is preserved. Use `import-history` explicitly to bring its recorded time into the native application; the source database is not modified.
