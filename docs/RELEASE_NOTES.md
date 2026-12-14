# v0.3.0 — Streamlined dashboard

This release streamlines the dashboard by removing the decorative visualization and its animation code. The interface focuses on session control, duration profiles, and recorded history.

## Included

- Custom duration profiles, with 5-hour and 12-hour defaults.
- Command pane, seven themes, Maximum and Friendly modes.
- Unchanged GPU engine, session accounting, history storage, exports, and CLI.

## Installation

Download `gpu-burn-rs-windows-x64.zip` for the full package with CUDA runtime libraries. Extract the archive and launch `Sessions.cmd`. A compatible NVIDIA Windows driver is required. The minimal archive requires a compatible local CUDA runtime.

Stop active sessions and close the dashboard before updating. Preserve the existing data directory and use the same browser and dashboard origin to retain saved profiles. No history migration is required. The application is unsigned.

## Validation

The release workflow requires Windows and Linux software checks, HTTP/process integration tests, Chromium tests, and NVRTC kernel compilation. Physical GPU execution and long-duration stability require hardware validation.
