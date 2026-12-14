# Validation and hardware acceptance

## Automated coverage

The same committed source is tested in GitHub Actions. Check the exact commit's workflow result before treating a package as verified.

| Layer | Check | What it does not establish |
| --- | --- | --- |
| Rust | Formatting, strict Clippy, Windows/Linux compilation | Driver or hardware stability |
| Engine logic | Precision sizing, checked memory math, MSVC random sequence, status/error handling, validation | Actual NVIDIA execution |
| Production FFI on Linux | Explicit mock shared-library ABI fixture drives actual CLI/worker through FP32, FP64, tensor request and injected failures | NVIDIA library ABI behavior on hardware or real floating-point results |
| NVRTC on Windows | Real bundled compiler builds embedded kernels for compute 7.5, 8.6, 9.0 | Kernel launch or correctness on a GPU |
| History | 4 h + 5 h = 9 h, cutoff overlap/timezone, stale stop, concurrent starts, crash recovery, idempotent imports, unchanged source WAL | Durability during every physical storage/power failure |
| Processes | Actual native processes with explicit CPU simulation; Stop, supervisor failure, watchdog, isolation/recovery | Recovery from an unresponsive kernel driver |
| HTTP | Actual localhost TCP API, token/Host/Origin/CSP, exports, server restart during active session | Protection against malicious local processes running as the same user |
| Browser | Chromium under strict CSP, themes, commands, panels, date scope and real Rust API integration | Rendering on every browser/driver combination |
| Package | Build on Windows, pinned NVIDIA archive hashes, DLL loading for NVRTC, included licenses | SmartScreen reputation or signed binary trust |

Simulation and ABI fixtures are explicit test inputs and use temporary data directories. A missing CUDA installation produces an error in a normal run; the program never substitutes a fake workload.

## Suggested physical hardware acceptance

Use the full native package and current compatible NVIDIA driver. These checks are deliberately separate from the software CI result:

1. `doctor` enumerates the intended GPU. Use `doctor --compile-kernel --compute N` with the device's compute capability (for example, `86` for compute capability 8.6) to validate local compiler loading.
2. A 60-second Friendly FP32 run with `-m 50%` completes with at least one verified sweep and zero mismatch count. Inspect the session's worker JSONL log.
3. Start a longer session, then Stop. Confirm processes exit and VRAM is reclaimed. Repeatedly start/stop to exercise allocation and cleanup.
4. Close/reopen the browser; restart just the dashboard server. The same session and elapsed counter must remain visible.
5. Exercise FP64 and tensor-request modes separately. Tensor mode is a request to cuBLAS; hardware usage must be measured, not inferred from a flag.
6. Compare Friendly and Maximum with the display attached to the tested card. Observe input latency and Windows driver events with system monitoring tools.
7. Only after short runs behave as expected, perform longer monitored sessions appropriate to the hardware. Compare history checkpoints/exports and Windows event logs afterwards.

This checklist is not evidence that those hardware checks have already run. A successful stress session does not prove every component or every workload is stable.

## Reproducing original behavior

Use the pinned upstream revision named in the README, the same GPU and driver, the same CUDA/cuBLAS versions, matrix dimension, precision, math mode and memory budget. Compare error detection, allocated memory, verified work, throughput and cleanup separately. Maximum mode preserves the workload structure but intentionally bounds the host submission queue; exact scheduling and performance equivalence are not claimed.

## Release policy

A release is published only after all ordinary CI jobs succeed. The archive includes the executable, embedded dashboard, launch script, documentation and license notices. The full archive also contains the pinned runtime DLLs. Personal databases, logs, test records and credentials are excluded. `SHA256SUMS.txt` identifies the exact published archives.
