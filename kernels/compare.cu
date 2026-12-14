/*
 * Comparison algorithm derived from gpu-burn compare.cu.
 * Copyright (c) 2016, Ville Timonen. All rights reserved.
 * Copyright (c) 2026, gpu-burn-rs contributors.
 * SPDX-License-Identifier: BSD-2-Clause
 * See LICENSE and THIRD_PARTY_NOTICES.md for the full terms.
 *
 * Matches the upstream absolute FP32 / FP64 thresholds. Changes: explicit
 * nonfinite rejection, bounds checking, 64-bit counts and per-block reduction.
 * A result slot is compared with slot zero; this is a consistency test, not
 * an independent mathematical proof of GEMM correctness.
 */

template<typename T> __device__ bool bad_value(T a,T b,T epsilon,T maximum) {
    T delta=a-b;
    if(delta<0) delta=-delta;
    return a!=a || b!=b || a>maximum || a< -maximum ||
           b>maximum || b< -maximum || delta>epsilon;
}

template<typename T> __device__ void compare_impl(
    const T* values, unsigned long long* errors,
    unsigned long long iterations, unsigned long long elements,
    T epsilon,T maximum) {
    const unsigned long long index=(unsigned long long)blockIdx.x*blockDim.x+threadIdx.x;
    unsigned long long faults=0;
    if(index<elements) {
        const T reference=values[index];
        for(unsigned long long i=1;i<iterations;++i)
            if(bad_value(reference,values[index+i*elements],epsilon,maximum)) ++faults;
    }
    __shared__ unsigned long long partial[256];
    partial[threadIdx.x]=faults;
    __syncthreads();
    for(unsigned int stride=blockDim.x/2;stride>0;stride/=2) {
        if(threadIdx.x<stride) partial[threadIdx.x]+=partial[threadIdx.x+stride];
        __syncthreads();
    }
    if(threadIdx.x==0 && partial[0]) atomicAdd(errors,partial[0]);
}
extern "C" __global__ void compare_f32(const float* c,unsigned long long* e,unsigned long long iters,unsigned long long n) {
    compare_impl(c,e,iters,n,0.001f,3.402823466e+38f);
}
extern "C" __global__ void compare_f64(const double* c,unsigned long long* e,unsigned long long iters,unsigned long long n) {
    compare_impl(c,e,iters,n,0.0000001,1.7976931348623157e+308);
}
