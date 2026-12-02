//! 保留真实stdarch的CPUID汇编与XGETBV内建；LLVM调用者核对完整结果。
#![no_std]
use core::arch::x86_64::{__cpuid, __cpuid_count, _xgetbv};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn forge_cpuid(leaf: u32, subleaf: u32, output: *mut [u32; 4]) {
    let result = __cpuid_count(leaf, subleaf);
    unsafe { *output = [result.eax, result.ebx, result.ecx, result.edx] };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn forge_cpuid_leaf(leaf: u32, output: *mut [u32; 4]) {
    let result = __cpuid(leaf);
    unsafe { *output = [result.eax, result.ebx, result.ecx, result.edx] };
}

#[unsafe(no_mangle)]
#[target_feature(enable = "xsave")]
pub unsafe extern "C" fn forge_xgetbv(index: u32) -> u64 {
    unsafe { _xgetbv(index) }
}
