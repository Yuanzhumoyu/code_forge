//! S3 内核:many_ops —— 单函数长算术链(混合移位/乘加/位运算),主项是
//! 指令选择与寄存器分配的结构性成本。
//!
//! 协议同 simple_add.rs(stdout=checksum / stderr=time_ns);全部 u64 环绕
//! 运算,移位为逻辑移位,rotl 用显式 `(x << 9) | (x >> 55)` 表达,与
//! many_ops.c 逐位一致,checksum 可跨后端/跨语言对拍。`core` 经不透明函数指针
//! 调用(`black_box`):阻止跨过程分析把函数克隆/内联进循环,三家后端看到的
//! 是同一个真实调用。

const ITERS: u64 = 1_000_000;

#[inline(never)]
fn core(acc: u64, x: u64) -> u64 {
    let a = acc ^ x;
    let b = a
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let c = b ^ (b >> 13);
    let d = c.wrapping_mul(0x2545_F491_4F6C_DD1D);
    let e = d ^ (d >> 7);
    let f = e.wrapping_add((a << 9) | (a >> 55));
    let g = f ^ (f >> 17);
    let h = g.wrapping_sub(x | 1);
    let i = h.wrapping_mul(3);
    let j = i ^ (i << 5);
    j ^ (acc >> 31)
}

fn main() {
    let x: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(42);
    // 经不透明函数指针调用,与 many_ops.c 的 volatile 函数指针等价。
    let core_fn = std::hint::black_box(core as fn(u64, u64) -> u64);
    let mut acc: u64 = 0;
    let start = std::time::Instant::now();
    for _ in 0..ITERS {
        acc = core_fn(acc, x);
    }
    let elapsed = start.elapsed();
    println!("checksum={acc}");
    eprintln!("time_ns={}", elapsed.as_nanos());
}
