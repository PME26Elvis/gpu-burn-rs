# v0.2.0 — Custom duration profiles

This release adds configurable session duration shortcuts to the native Sessions dashboard.

## What's new

- Create, rename, edit, remove and reorder up to 12 duration profiles.
- Set each duration from one minute to 720 hours using hours and minutes, with optional custom names.
- The default profiles remain 5 hours and 12 hours. Restore defaults or cancel edits at any time.
- Profiles persist in browser-local preferences; saving or resetting them never starts a workload or modifies a running session.
- Existing CLI commands, scheduling modes, session history and data-directory layout are unchanged.

## Installation

Download `gpu-burn-rs-windows-x64.zip` for the full package with CUDA runtime libraries. Extract the archive and launch `Sessions.cmd`. A compatible installed NVIDIA Windows driver is required. The minimal archive requires a compatible local CUDA runtime.

Stop any active sessions and close the dashboard before updating the application. Preserve the existing data directory; session history is separate from the program files. The application is unsigned.

## Validation

The release workflow requires Windows and Linux software checks, process and HTTP integration tests, Chromium tests (including custom profiles), and NVRTC kernel compilation. Physical GPU execution, long-duration stability, thermals and desktop responsiveness require separate hardware validation.
