# Upstream parity and intentional changes

Reference: [`wilicc/gpu-burn`](https://github.com/wilicc/gpu-burn) at
`0d19c94dcb2e9b6858b7586a4c327674cd67113b`.
The audit covers `gpu_burn-drv.cpp`, `win/gpu_burn-drv.cpp`, `compare.cu`, and
`win/CMakeLists.txt`. Source inspection is not a substitute for GPU execution.

## Compute contract

| Upstream behavior | Rust worker behavior |
| --- | --- |
| Default square matrix dimension 8192 | 8192; an explicit dimension option permits small hardware smoke tests |
| `cublasSgemm` / `cublasDgemm`, no transpose, column-major inputs, alpha 1, beta 0 | Same C ABI operations and scalar values |
| FP32 or FP64 allocation | Same element widths, A + B + repeated result matrices |
| `-tc` requests `CUBLAS_TENSOR_OP_MATH` | Same request; no claim that a given device/precision actually uses Tensor Cores |
| `-m N%` measures available memory after CUDA context/cuBLAS initialization | Same point of measurement and percentage semantics |
| `-m N` means N * 1024 * 1024 bytes | Same MiB interpretation |
| `iters = floor((budget - 2*matrix_bytes)/matrix_bytes)` | Same result-slot calculation with checked arithmetic |
| `srand(10)` and alternating random A/B values, divided by 100000 | Reproduces MSVC's 32-bit `rand` algorithm and operation order explicitly, with seed 10 |
| Every result is compared with result slot 0 | Same repeated-result consistency criterion |
| Absolute mismatch threshold FP32 0.001; FP64 0.0000001 | Same thresholds |
| All GPUs or selected index | Controller launches independent workers for selected devices |
| File override `-c FILE`, kernel names `compare` / `compareD` | Preserved as an explicit legacy three-argument module ABI |

The upstream Linux C library's `rand()` sequence differs from Windows MSVC. This
port targets the **upstream native Windows input sequence**. Both generate the
same repeated GEMM workload structure, but Linux A/B matrices are not bitwise
identical. Test `windows_rand_sequence` verifies known MSVC outputs.

cuBLAS algorithm selection can change with toolkit, driver, GPU, math mode and
workspace availability. Identical API arguments do not establish bitwise output,
throughput, power or timing equivalence across environments.

## Deliberate correctness and reliability differences

* At least **two** result matrices are required. The original accepts one result,
  where its comparison loop performs no comparisons and can falsely appear valid.
* Allocation arithmetic and integer parsing are checked. Requests that exceed the
  currently free bytes, contain invalid percentages or overflow are rejected.
  As upstream does, the matrix budget excludes the tiny error counter (8 bytes
  here, versus upstream's 4). The actual allocation including that counter is
  checked against free memory before any device allocation is attempted.
* Embedded comparison counts use 64 bits with per-block reduction. A nonfinite
  result is counted as erroneous, whereas upstream `fabs(NaN) > epsilon` is false.
* The external `-c` compatibility path retains the upstream 32-bit error-counter
  ABI and its limitations. Supply only a trusted, compatible module.
* CUDA event query handles `CUDA_ERROR_NOT_READY` separately. Other errors abort;
  they are not treated as endless pending work. Event waits have a deadline.
* Normal completion drains the queue before RAII teardown. A poisoned/timed-out
  context is not reused: resources and mapped driver libraries are left for the
  isolated process to release when it exits. This avoids additional CUDA calls
  into a known broken context. The controller watchdog can terminate the process
  if an FFI operation or driver cleanup blocks.
* A run that ends before any repeated outputs can be compared does **not** report
  successful verification. A manual stop can legitimately contain zero verified
  sweeps; its status is interrupted, not a hardware pass.

## Scheduling and desktop-friendly mode

The CLI defaults to Maximum mode and 90% of free device memory. The dashboard
launch configuration defaults to Friendly mode and 60%; either can be overridden.
Maximum mode fills the same number of result slots and performs no duty-cycle
sleep. Host submissions are fenced in chunks of at least four GEMMs (the
configured queue depth can increase the bound), rather than upstream's two
large overlapping events. This changes queue depth and synchronization timing;
it is not a bit-for-bit scheduling clone. The bound makes errors and stops
observable, and avoids falsely treating a large, healthy FP64 sweep on a
consumer GPU as a 30-second hang.

Friendly mode uses the configured smaller queue depth, fences it, then sleeps
according to observed work time and the requested duty fraction. Its first two
seconds have a rising duty target. Periodic progress heartbeats continue during
intentional pacing sleeps, so the supervisor does not classify them as a stalled
CUDA event. It still cycles through the allocated result slots. A duration ending mid-sweep verifies the completed subset when at least
two outputs exist. The duty fraction is a pacing policy, **not a measured GPU
utilization or a hard WDDM scheduling reservation**.

Neither a fence nor a Rust watchdog can preempt a single running CUDA kernel,
repair a kernel driver deadlock, or guarantee that the Windows desktop stays
responsive. Maximum and Friendly modes intentionally have different performance.

## Verification evidence and limits

The software test suite covers memory parsing, checked allocation and low-memory
boundaries, precision-dependent sizing, event-result classification, configuration
validation, MSVC random generation, and cancellation before CUDA initialization.
Linux integration tests load deliberately injected C-ABI fixture libraries and
exercise the **production CLI, isolated worker, and FFI path**. They check FP32
and FP64 column-major GEMM arguments, Tensor math requests, comparisons and normal
cleanup. Injected allocation failure, asynchronous event failure, indefinitely
pending event and numerical mismatch must become failed sessions, not successes.
Those libraries are test fixtures, never a production runtime fallback.

Actual NVIDIA NVRTC **12.8.93** has compiled both embedded comparison entry points
into compute_86 PTX on a CPU-only Linux machine. The pinned Windows redistribution
script has also downloaded, SHA-256-verified and extracted all three real NVIDIA
archives successfully. These checks establish compiler/packaging compatibility;
they do not execute GPU instructions. A genuine GPU run must additionally verify
GEMM execution, output consistency, actual allocation, stop behavior and resource
reclamation.

GFLOP/s uses the conventional `2*N^3` operations per GEMM. The original embeds an
older profiler-derived estimate of 1,100,048,498,688 operations for N=8192; the
conventional value is 1,099,511,627,776. Reports are therefore intentionally not
numerically identical even at identical timing.

The frontend's synthetic neural animation is independent of these measurements
and does not display fabricated GPU utilization or model-training statistics.
