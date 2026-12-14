# Third-party notices

## gpu-burn

This project derives its workload and comparison algorithm from [wilicc/gpu-burn](https://github.com/wilicc/gpu-burn), fixed at commit `0d19c94dcb2e9b6858b7586a4c327674cd67113b`.

Host implementation: Copyright (c) 2020, Ville Timonen. All rights reserved.
Comparison kernel: Copyright (c) 2016, Ville Timonen. All rights reserved.

BSD 2-Clause License

Copyright (c) 2020, Ville Timonen
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

* Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

The comparison source additionally states: The views and conclusions contained in the software and documentation are those of the authors and should not be interpreted as representing official policies, either expressed or implied, of the FreeBSD Project.

## NVIDIA runtime components

CUDA, cuBLAS and NVRTC libraries are NVIDIA software and remain under their own licenses. Their exact versions, source hashes and license files accompany the full Windows bundle under `runtime/cuda/`. They are not relicensed by this project's BSD license. The NVIDIA display driver is not redistributed. See `docs/CUDA_RUNTIME.md`.

## Rust and development dependencies

Dependency versions and sources are fixed in Cargo.lock and package-lock.json. Cargo's registry packages retain their original license metadata. The release build includes dependency license texts in `THIRD_PARTY_LICENSES/` generated from the exact cargo metadata package graph. Playwright is a development/test dependency and is not bundled into the application.
