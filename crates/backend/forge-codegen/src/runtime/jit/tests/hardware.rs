//! 硬件条件只决定能否执行；每个用例交付完整结果，缺测不能变成门禁成功。
use super::*;
use forge_test_model::{Outcome, report_test};

fn run(name: &str, available: bool, reason: &str, execute: impl FnOnce()) {
    report_test(name, || {
        if available {
            execute();
            Outcome::Executed
        } else {
            Outcome::Unsupported {
                reason: reason.into(),
            }
        }
    });
}

/// W3（2026-09-12）：**V256（32B）向量经栈槽 store/load 全宽往返**——
/// `rd_vec/rs1_vec = 32` → VEX.256 `vmovups`（gpr 基址形式
/// VMOVUPS_256_R_MEM/MEM_R）。旧实现把 >16B 的 IR Load/Store 一律
/// fail-closed 拒绝（"ISA 缺 YMM 槽类"）；若曾落到默认 8 字节规则，
/// lane7 必丢。VEX.256 需 AVX，缺少时记录 unsupported，不执行用例。
#[cfg(target_arch = "x86_64")]
#[test]
fn test_jit_v256_slot_roundtrip() {
    use forge_ir::{FunctionSignature, TypeId};

    run(
        "test_jit_v256_slot_roundtrip",
        crate::avx_available(),
        "host hardware does not provide AVX",
        || {
            ensure_registered();
            let mut jit = JitLoader::new(x86::TargetMachine::new());
            let vt256 = {
                let store = TypeContext::new();
                store.vector_ty(TypeId::F32, 8)
            };
            // main: () -> i32 = store V256 → 槽 -48; load 回; lane7 → fptosi
            let sig = FunctionSignature::new(&[], &[TypeId::I32]);
            jit.add_function("v256_slot", &sig, |b| {
                let entry = b.create_block();
                b.switch_to_block(entry);
                let addr = b.stack_addr(-48);
                let v = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 16.5]);
                b.store(v, addr);
                let vl = b.load(addr, vt256);
                let idx = b.constant(7i32);
                let lane = b.vextract(vl, idx);
                let wide = b.fpext(lane, TypeId::F64);
                let int = b.fptosi(wide, TypeId::I32);
                b.ret(&[int]);
            })
            .expect("compile v256_slot");
            let f: JitFn<'_, extern "C" fn() -> i32> = jit.bind("v256_slot").expect("get_fn");
            assert_eq!(
                unsafe { f.call() },
                16,
                "V256 store/load 栈槽全宽 lane7=16.5 → 16（8 字节截断会得垃圾/0）"
            );
        },
    );
}

/// **必须驱逐活跃值**的正例（v23 M5 第五步：Belady + 槽权威语义）。
///
/// 构造：N=17 个 V256 值逐个消费（`vneg → vextract → fptosi → iadd`），
/// 17 > 16 个架构寄存器 ⇒ **必然**要驱逐一个**活跃**值（死值不够用）。
///
/// 改动前这里是**已知限制记录**：分配器只驱逐死值，无死值就报
/// `instruction needs 3 scratch regs …`（WA-46 附带发现）。现在必须编得过且算得对：
/// 返回值 = Σ -(1+i)（i = 0..17）= **-153**。
///
/// 这条用例同时是"**槽是权威副本**"的守卫：被驱逐的活跃值不靠"把寄存器内容写回槽"
/// 来保命（那条路会用**陈旧寄存器内容覆盖槽**，实测把本用例算成 -163），而是靠
/// 发射侧"最终有槽 ⇒ 每次 def 走 scratch 并写回槽、每次 use 从槽读"。
#[cfg(target_arch = "x86_64")]
#[test]
fn test_jit_v256_high_pressure_spill_evicts_live_values() {
    use forge_ir::{FunctionSignature, TypeId};

    run(
        "test_jit_v256_high_pressure_spill_evicts_live_values",
        crate::avx_available(),
        "host hardware does not provide AVX",
        || {
            ensure_registered();
            const N: usize = 17;
            let sig = FunctionSignature::new(&[], &[TypeId::I32]);
            let mut b = FunctionBuilder::new("v256_spill", TypeContext::new(), sig);
            let (blk, _p) = b.create_block_with_params(&[]);
            b.switch_to_block(blk);
            let vals: Vec<_> = (0..N)
                .map(|i| b.const_vector(vec![1.0f32 + i as f32; 8]))
                .collect();
            let mut acc = b.constant(0i32);
            for v in &vals {
                let neg = b.vneg(*v);
                let idx = b.constant(7i32);
                let lane = b.vextract(neg, idx);
                let wide = b.fpext(lane, TypeId::F64);
                let int = b.fptosi(wide, TypeId::I32);
                acc = b.iadd(acc, int);
            }
            b.ret(&[acc]);
            let func = b.finish().expect("build v256 spill");

            let mut module = Module::new();
            module.add_function(func);
            let mut jit = JitLoader::new(x86::TargetMachine::new());
            jit.compile_module(&module)
                .unwrap_or_else(|e| panic!("N={N} 个 32B 值应当靠驱逐活跃值编过（Belady）：{e}"));
            let f: JitFn<'_, extern "C" fn() -> i32> = jit.bind("v256_spill").expect("get_fn");
            assert_eq!(
                unsafe { f.call() },
                -153,
                "被驱逐的活跃 V256 值必须走槽权威路径，否则 lane7 语义读回垃圾"
            );
        },
    );
}

/// S4 / WA-37 D5：V512（64 字节）by-ref 传参——EVEX 需要真实 AVX-512F 支持。
///
/// **断言 lane15（不是 lane0）**：D5 的缺陷正是"被调方只 load 32B"（lane8..15
/// 丢失），lane0 断言对它是盲区。类型建在**同一个** TypeContext 上（跨上下文
/// TypeId 会越界 panic：`forge-ir/src/ir/types.rs` 的 `get()`；旧写法用另一个 store
/// 建 `vt`，旧用例在本机无 AVX-512 时直接 return 因而从未跑到）。
#[cfg(target_arch = "x86_64")]
#[test]
fn test_jit_v512_byref_param() {
    use forge_ir::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};

    // 生成期开关不授权执行 EVEX，必须确认硬件及 OS 状态。
    run(
        "test_jit_v512_byref_param",
        crate::avx512_hardware_available(),
        "host hardware does not provide AVX-512F",
        || {
            ensure_registered();
            let mut jit = JitLoader::new(x86::TargetMachine::new());
            // callee: (v512) -> i32（提取 lane15 = 16.0）
            let tc = TypeContext::new();
            let vt = tc.vector_ty(TypeId::F32, 16);
            let sig_c = FunctionSignature::new(&[(vt, "v")], &[TypeId::I32]);
            let mut bc = FunctionBuilder::new("callee", tc, sig_c);
            let (blk, p) = bc.create_block_with_params(&[(vt, "v")]);
            bc.switch_to_block(blk);
            let idx = bc.constant(15i32);
            let lane = bc.vextract(p[0], idx);
            let wide = bc.fpext(lane, TypeId::F64);
            let int = bc.fptosi(wide, TypeId::I32);
            bc.ret(&[int]);
            let mut module = Module::new();
            let callee_ref = module.add_function(bc.finish().expect("callee"));
            // main: call callee(vconst([1.5, ...16])) → lane15 = 16
            let sig_m = FunctionSignature::new(&[], &[TypeId::I32]);
            let mut bm = FunctionBuilder::new("main", TypeContext::new(), sig_m);
            bm.create_block_here();
            let v = bm.const_vector(vec![
                1.5f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0,
                16.0,
            ]);
            let r = bm.call(callee_ref, &[v], &[TypeId::I32]);
            bm.ret(&r);
            module.add_function(bm.finish().expect("main"));
            jit.compile_module(&module).expect("编译 main+callee");
            let f: JitFn<'_, extern "C" fn() -> i32> = jit.bind("main").expect("get_fn main");
            // 该缺陷**偶发**（CI 观察：同一提交多数 run 绿、少数红，~3/10；高半区/中间
            // lane 读到的是**残留**内容）。单次调用可能恰好正确 ⇒ **连测 8 次**并报告
            // 全部取值：既提高检出率，也让失败信息直接给出"是否每次不同"（区分
            // "残留内容"与"确定性错码"）。
            let got: Vec<i32> = (0..8).map(|_| unsafe { f.call() }).collect();
            assert!(
                got.iter().all(|&v| v == 16),
                "V512 by-ref 全宽拷贝：lane15 = 16.0 → 16（旧实现按类宽只 load 32B → 该 lane 丢失）。\
             连测 8 次实测 = {got:?}"
            );
        },
    );
}
