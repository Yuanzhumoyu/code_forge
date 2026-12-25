//! S3 后端级对比 harness：用 Cranelift 构建与 `perf/kernels/*.rs`、`*.c` 逐位等价
//! 的内核，JIT 编译后在进程内调用计时。
//!
//! 口径见 `docs/performance/comparison-methodology.md` §1 第 2 行（Forge vs
//! Cranelift）：后端级比较，不经过 rustc 前端；编译时间 = JIT 的声明、定义与定稿
//! （不含一次性 ISA 探测），运行时间只计核心调用循环。
//!
//! 协议（`perf/families.py` 的 cranelift 家族依赖它，与 Rust/C 内核一致）：
//! * stdout：`checksum=<u64>`，必须与 Rust/C 内核逐位相同；
//! * stderr：`compile_ns=<u64>` 与 `time_ns=<u64>`；
//! * 用法：`perf-harness <simple_add|many_ops|loop> <O0|O2> [x]`，`x` 默认 42。
//!
//! `O0` → Cranelift `opt_level=none`，`O2` → `opt_level=speed`。

use std::io::Write;
use std::time::Instant;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{types, AbiParam, BlockArg, InstBuilder, Value};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, Linkage, Module};

type Core = fn(u64, u64) -> u64;

/// 与内核源文件里的 `ITERS` / `OUTER` / `INNER` 保持一致。
const ITERS: u64 = 1_000_000;
const OUTER: u64 = 5_000;
const INNER: u64 = 1_024;

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let kernel = arguments.get(1).map(String::as_str).unwrap_or_default();
    if !matches!(kernel, "simple_add" | "many_ops" | "loop") {
        usage();
    }
    let speed = match arguments.get(2).map(String::as_str) {
        Some("O0") => false,
        Some("O2") => true,
        _ => usage(),
    };
    // 输入经 argv 读取，对 Cranelift 的常量折叠不透明（与 Rust/C 内核同一做法）。
    let x: u64 = arguments
        .get(3)
        .and_then(|value| value.parse().ok())
        .unwrap_or(42);

    let (_module, core, compile_ns) = jit_compile(kernel, speed);
    let rounds = if kernel == "loop" { OUTER } else { ITERS };
    let mut acc: u64 = 0;
    let started = Instant::now();
    for _ in 0..rounds {
        acc = core(acc, x);
    }
    let time_ns = started.elapsed().as_nanos();

    println!("checksum={acc}");
    let mut stderr = std::io::stderr().lock();
    writeln!(stderr, "compile_ns={compile_ns}").expect("写 stderr 失败");
    writeln!(stderr, "time_ns={time_ns}").expect("写 stderr 失败");
}

fn usage() -> ! {
    eprintln!("用法：perf-harness <simple_add|many_ops|loop> <O0|O2> [x]");
    std::process::exit(2);
}

/// 构建 `core(acc, x) -> u64` 并 JIT 编译，返回 (模块, 函数指针, 编译纳秒)。
///
/// JIT 代码页归模块所有：模块必须与函数指针同寿（由调用方持有）。
fn jit_compile(kernel: &str, speed: bool) -> (JITModule, Core, u128) {
    let mut flags = settings::builder();
    // 直接调用、非 PIC：Windows 上 PIC 不受支持，其余平台与 cranelift-jit 惯例一致。
    flags
        .set("use_colocated_libcalls", "false")
        .expect("set use_colocated_libcalls");
    flags.set("is_pic", "false").expect("set is_pic");
    flags
        .set("opt_level", if speed { "speed" } else { "none" })
        .expect("set opt_level");
    let isa = cranelift_native::builder()
        .expect("宿主 ISA 不受 Cranelift 支持")
        .finish(settings::Flags::new(flags))
        .expect("无法为目标创建 ISA");
    let mut module = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));

    let mut signature = module.make_signature();
    signature.params.push(AbiParam::new(types::I64));
    signature.params.push(AbiParam::new(types::I64));
    signature.returns.push(AbiParam::new(types::I64));

    let started = Instant::now();
    let function = module
        .declare_function("core", Linkage::Export, &signature)
        .expect("declare core");
    let mut context = module.make_context();
    context.func.signature = signature;
    let mut builder_context = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let entry = builder.create_block();
        builder.switch_to_block(entry);
        builder.seal_block(entry);
        builder.append_block_params_for_function_params(entry);
        let acc = builder.block_params(entry)[0];
        let x = builder.block_params(entry)[1];
        let result = match kernel {
            "simple_add" => builder.ins().iadd(acc, x),
            "many_ops" => many_ops(&mut builder, acc, x),
            "loop" => loop_kernel(&mut builder, acc, x),
            // main 已校验内核名；此处只是穷举匹配的兜底。
            _ => unreachable!(),
        };
        builder.ins().return_(&[result]);
        builder.seal_all_blocks();
        // 0.138 的 finalize 需要 ISA 的前端配置(指针宽度等),从模块取同一份 ISA。
        builder.finalize(module.isa().frontend_config());
    }
    module
        .define_function(function, &mut context)
        .expect("define core");
    module.clear_context(&mut context);
    module.finalize_definitions().expect("finalize");
    let compile_ns = started.elapsed().as_nanos();

    let code = module.get_finalized_function(function);
    // SAFETY: 签名与上面构造的一致（两个 i64 参数、一个 i64 返回），模块由调用方
    // 持有到进程结束，代码页保持可执行。
    let core = unsafe { std::mem::transmute::<*const u8, Core>(code) };
    (module, core, compile_ns)
}

/// `many_ops`：长算术链（无符号环绕、逻辑移位、显式 rotl），与 `many_ops.rs` 逐位一致。
fn many_ops(builder: &mut FunctionBuilder, acc: Value, x: Value) -> Value {
    let t = types::I64;
    let a = builder.ins().bxor(acc, x);
    let multiplier = builder.ins().iconst(t, 6364136223846793005u64 as i64);
    let increment = builder.ins().iconst(t, 1442695040888963407u64 as i64);
    let mixed = builder.ins().imul(a, multiplier);
    let mixed = builder.ins().iadd(mixed, increment);
    let shift = builder.ins().iconst(t, 13);
    let folded = builder.ins().ushr(mixed, shift);
    let folded = builder.ins().bxor(mixed, folded);
    let multiplier = builder.ins().iconst(t, 0x2545_F491_4F6C_DD1Du64 as i64);
    let mixed = builder.ins().imul(folded, multiplier);
    let shift = builder.ins().iconst(t, 7);
    let folded = builder.ins().ushr(mixed, shift);
    let folded = builder.ins().bxor(mixed, folded);
    let left = builder.ins().iconst(t, 9);
    let right = builder.ins().iconst(t, 55);
    let rotated = builder.ins().ishl(a, left);
    let rotated_low = builder.ins().ushr(a, right);
    let rotated = builder.ins().bor(rotated, rotated_low);
    let mixed = builder.ins().iadd(folded, rotated);
    let shift = builder.ins().iconst(t, 17);
    let folded = builder.ins().ushr(mixed, shift);
    let folded = builder.ins().bxor(mixed, folded);
    let one = builder.ins().iconst(t, 1);
    let masked_x = builder.ins().bor(x, one);
    let mixed = builder.ins().isub(folded, masked_x);
    let three = builder.ins().iconst(t, 3);
    let mixed = builder.ins().imul(mixed, three);
    let shift = builder.ins().iconst(t, 5);
    let folded = builder.ins().ishl(mixed, shift);
    let folded = builder.ins().bxor(mixed, folded);
    let shift = builder.ins().iconst(t, 31);
    let tail = builder.ins().ushr(acc, shift);
    builder.ins().bxor(folded, tail)
}

/// `loop`：内层 while 循环（phi 经块参数承载），与 `loop.rs` 逐位一致。
fn loop_kernel(builder: &mut FunctionBuilder, acc: Value, x: Value) -> Value {
    let t = types::I64;
    let header = builder.create_block();
    let acc_phi = builder.append_block_param(header, t);
    let index_phi = builder.append_block_param(header, t);
    let body = builder.create_block();
    let exit = builder.create_block();

    let zero = builder.ins().iconst(t, 0);
    // 0.138 起跳转参数是 BlockArg(从 Value 转换)，不再是裸 Value。
    let entry_args = [BlockArg::from(acc), BlockArg::from(zero)];
    builder.ins().jump(header, &entry_args);

    builder.switch_to_block(header);
    let limit = builder.ins().iconst(t, INNER as i64);
    let more = builder
        .ins()
        .icmp(IntCC::UnsignedLessThan, index_phi, limit);
    builder.ins().brif(more, body, &[], exit, &[]);

    builder.switch_to_block(body);
    let xored = builder.ins().bxor(index_phi, x);
    let next = builder.ins().iadd(acc_phi, xored);
    let three = builder.ins().iconst(t, 3);
    let next = builder.ins().imul(next, three);
    let one = builder.ins().iconst(t, 1);
    let next = builder.ins().bor(next, one);
    let index_next = builder.ins().iadd(index_phi, one);
    let back_args = [BlockArg::from(next), BlockArg::from(index_next)];
    builder.ins().jump(header, &back_args);

    builder.switch_to_block(exit);
    acc_phi
}
