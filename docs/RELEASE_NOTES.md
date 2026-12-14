# v0.1.0 — Native Sessions

Initial release of gpu-burn-rs, a native Windows CUDA stress-testing tool with a Rust CLI and an embedded local web dashboard.

## Features

- Repeated FP32/FP64 matrix multiplication with result comparison, optional tensor math mode, GPU selection and configurable VRAM budgets.
- Maximum and Friendly scheduling modes, bounded work queues, supervised worker processes, and cooperative cancellation with escalation.
- Local Sessions dashboard with duration presets, custom commands, progress, and seven visual themes.
- Persistent session history, cumulative hours, date-range filtering, crash recovery, and text/CSV exports.
- Optional draggable and resizable Command and Neural Flow panels. Neural Flow is a decorative visualization.

## Installation

Download `gpu-burn-rs-windows-x64.zip` for the full package with CUDA runtime libraries. Extract the archive and launch `Sessions.cmd` to open the dashboard. A compatible installed NVIDIA Windows driver is required. The minimal archive requires a compatible local CUDA runtime.

The application is unsigned. The dashboard defaults to Friendly mode and 60% of available VRAM. Running the executable without arguments starts a 10-second CLI workload; `Sessions.cmd` opens the dashboard without starting work.

## Validation

This release passed automated Windows and Linux software checks, process and HTTP integration tests, Chromium interface tests under strict CSP, and NVRTC compilation targeting compute capabilities 7.5, 8.6, and 9.0.

Physical GPU execution, long-duration stability, thermal behavior, and desktop responsiveness require separate hardware validation. Friendly mode and process isolation do not guarantee recovery from driver or device faults. See the included validation and upstream parity documentation.
