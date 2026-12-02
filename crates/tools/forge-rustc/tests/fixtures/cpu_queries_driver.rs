//! 由LLVM生成独立调用者；CPUID数据来自运行中的CPU，不预置架构能力常量。
use std::arch::x86_64::{__cpuid, __cpuid_count, _xgetbv};

unsafe extern "C" {
    fn forge_cpuid(leaf: u32, subleaf: u32, output: *mut [u32; 4]);
    fn forge_cpuid_leaf(leaf: u32, output: *mut [u32; 4]);
    fn forge_xgetbv(index: u32) -> u64;
}

fn main() {
    let mut checks = 0;
    for _ in 0..128 {
        for (leaf, subleaf) in [(0, 0), (7, 0), (7, 1), (0x8000_0000, 0), (0x8000_0001, 0)] {
            let expected = __cpuid_count(leaf, subleaf);
            let mut actual = [u32::MAX; 4];
            unsafe { forge_cpuid(leaf, subleaf, &mut actual) };
            assert_eq!(
                actual,
                [expected.eax, expected.ebx, expected.ecx, expected.edx]
            );
            checks += 4;
            if subleaf == 0 {
                let expected = __cpuid(leaf);
                unsafe { forge_cpuid_leaf(leaf, &mut actual) };
                assert_eq!(
                    actual,
                    [expected.eax, expected.ebx, expected.ecx, expected.edx]
                );
                checks += 4;
            }
        }
    }
    // XGETBV需要OSXSAVE；不在不支持的CPU上执行，也不将跳过写成通过。
    assert!(
        __cpuid(1).ecx & (1 << 27) != 0,
        "CPU query execution requires OSXSAVE"
    );
    for _ in 0..128 {
        assert_eq!(unsafe { forge_xgetbv(0) }, unsafe { _xgetbv(0) });
        checks += 1;
    }
    println!("cpu_query_checks={checks} all_cpu_queries_ok=true");
}
