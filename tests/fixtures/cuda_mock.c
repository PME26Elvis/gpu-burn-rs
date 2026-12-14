/* CPU-only CUDA ABI fixture for exercising the actual Rust FFI path.
 * This library is never shipped in a release or used as an automatic fallback. */
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <math.h>
typedef void* Handle;
static const char* fault(void){const char* p=getenv("MOCK_CUDA_FAULT");return p?p:"";}
static void trace(const char* msg){const char* p=getenv("MOCK_CUDA_TRACE");if(p){FILE* f=fopen(p,"a");if(f){fprintf(f,"%s\n",msg);fclose(f);}}}
int cuInit(unsigned int f){(void)f;return 0;}
int cuDriverGetVersion(int* v){*v=12080;return 0;}
int cuDeviceGetCount(int* n){*n=1;return 0;}
int cuDeviceGet(int* d,int n){if(n)return 101;*d=0;return 0;}
int cuDeviceGetName(char* p,int n,int d){(void)d;strncpy(p,"CPU ABI fixture (not a GPU)",n);return 0;}
int cuDeviceTotalMem_v2(size_t* n,int d){(void)d;*n=16*1024*1024;return 0;}
int cuDeviceGetAttribute(int* n,int attr,int d){(void)d;*n=attr==75?8:6;return 0;}
int cuCtxCreate_v2(Handle* h,unsigned int f,int d){(void)f;(void)d;*h=malloc(1);trace("context_create");return 0;}
int cuCtxDestroy_v2(Handle h){free(h);trace("context_destroy");return 0;}
int cuCtxSetCurrent(Handle h){(void)h;return 0;}
int cuStreamCreate(Handle* h,unsigned int f){(void)f;*h=malloc(1);return 0;}
int cuStreamDestroy_v2(Handle h){free(h);return 0;}
int cuEventCreate(Handle* h,unsigned int f){(void)f;*h=malloc(1);return 0;}
int cuEventDestroy_v2(Handle h){free(h);return 0;}
int cuEventRecord(Handle h,Handle s){(void)h;(void)s;return 0;}
int cuEventQuery(Handle h){(void)h;if(!strcmp(fault(),"event_error"))return 719;if(!strcmp(fault(),"never_ready"))return 600;return 0;}
int cuMemGetInfo_v2(size_t* f,size_t* t){*f=*t=16*1024*1024;return 0;}
int cuMemAlloc_v2(uint64_t* p,size_t n){if(!strcmp(fault(),"alloc_error"))return 2;*p=(uint64_t)(uintptr_t)malloc(n);return *p?0:2;}
int cuMemFree_v2(uint64_t p){free((void*)(uintptr_t)p);return 0;}
int cuMemcpyHtoD_v2(uint64_t p,const void* src,size_t n){memcpy((void*)(uintptr_t)p,src,n);return 0;}
int cuMemcpyDtoH_v2(void* dst,uint64_t p,size_t n){memcpy(dst,(void*)(uintptr_t)p,n);return 0;}
int cuMemsetD8Async(uint64_t p,unsigned char value,size_t n,Handle s){(void)s;memset((void*)(uintptr_t)p,value,n);return 0;}
int cuModuleLoadData(Handle* h,const void* p){(void)p;*h=malloc(1);return 0;}
int cuModuleLoad(Handle* h,const char* p){(void)p;*h=malloc(1);return 0;}
int cuModuleUnload(Handle h){free(h);return 0;}
int cuModuleGetFunction(Handle* f,Handle m,const char* name){(void)m;*f=(void*)(uintptr_t)(!strcmp(name,"compareD")?4:!strcmp(name,"compare")?3:strstr(name,"f64")?2:1);return 0;}
int cuFuncSetCacheConfig(Handle f,int mode){(void)f;(void)mode;return 0;}
int cuLaunchKernel(Handle f,unsigned int gx,unsigned int gy,unsigned int gz,unsigned int bx,unsigned int by,unsigned int bz,unsigned int shared,Handle stream,void** a,void** extra){
 (void)gx;(void)gy;(void)gz;(void)bx;(void)by;(void)bz;(void)shared;(void)stream;(void)extra;
 uint64_t data=*(uint64_t*)a[0], errors=*(uint64_t*)a[1], iters=*(uint64_t*)a[2];
 uint64_t n=(uintptr_t)f>=3?(uint64_t)gx*gy*bx*by:*(uint64_t*)a[3];
 uint64_t count=0;
 if((uintptr_t)f==2 || (uintptr_t)f==4){double* c=(double*)(uintptr_t)data;for(uint64_t i=1;i<iters;i++)for(uint64_t j=0;j<n;j++)if(!isfinite(c[j])||!isfinite(c[i*n+j])||fabs(c[j]-c[i*n+j])>1e-7)count++;}
 else {float* c=(float*)(uintptr_t)data;for(uint64_t i=1;i<iters;i++)for(uint64_t j=0;j<n;j++)if(!isfinite(c[j])||!isfinite(c[i*n+j])||fabsf(c[j]-c[i*n+j])>0.001f)count++;}
 if(!strcmp(fault(),"corrupt"))count++;
 if((uintptr_t)f>=3){*(uint32_t*)(uintptr_t)errors=(uint32_t)count;trace("legacy_compare");}
 else *(uint64_t*)(uintptr_t)errors=count;trace("compare");return 0;
}
int cuGetErrorName(int code,const char** s){(void)code;*s="MOCK_ERROR";return 0;}
int cuGetErrorString(int code,const char** s){(void)code;*s="injected CUDA ABI failure";return 0;}
int cublasCreate_v2(Handle* h){*h=malloc(1);return 0;}
int cublasDestroy_v2(Handle h){free(h);return 0;}
int cublasSetStream_v2(Handle h,Handle s){(void)h;(void)s;return 0;}
int cublasSetMathMode(Handle h,int m){(void)h;if(m!=1)return 7;trace("tensor_mode");return 0;}
#define GEMM(NAME,T) int NAME(Handle h,int ta,int tb,int m,int n,int k,const T* alpha,const T* a,int lda,const T* b,int ldb,const T* beta,T* c,int ldc){ \
 (void)h;if(ta||tb||lda!=m||ldb!=k||ldc!=m||*alpha!=1||*beta!=0)return 7; \
 if(a[0]!=(T)(71.0/100000.0)||b[0]!=(T)(16899.0/100000.0)||a[1]!=(T)(3272.0/100000.0)||b[1]!=(T)(13694.0/100000.0))return 7; \
 for(int col=0;col<n;col++)for(int row=0;row<m;row++){T value=0;for(int i=0;i<k;i++)value+=a[i*lda+row]*b[col*ldb+i];c[col*ldc+row]=value;}return 0;}
GEMM(cublasSgemm_v2,float)
GEMM(cublasDgemm_v2,double)
int nvrtcVersion(int* major,int* minor){*major=12;*minor=8;return 0;}
int nvrtcCreateProgram(Handle* p,const char* source,const char* name,int n,const char** headers,const char** includeNames){(void)source;(void)name;(void)n;(void)headers;(void)includeNames;*p=malloc(1);return 0;}
int nvrtcDestroyProgram(Handle* p){free(*p);*p=NULL;return 0;}
int nvrtcCompileProgram(Handle p,int n,const char** options){(void)p;(void)n;(void)options;return 0;}
int nvrtcGetProgramLogSize(Handle p,size_t* n){(void)p;*n=1;return 0;}
int nvrtcGetProgramLog(Handle p,char* data){(void)p;*data=0;return 0;}
int nvrtcGetPTXSize(Handle p,size_t* n){(void)p;*n=2;return 0;}
int nvrtcGetPTX(Handle p,char* data){(void)p;data[0]='X';data[1]=0;return 0;}
