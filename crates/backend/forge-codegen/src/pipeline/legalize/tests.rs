use super::*;

/// pass 清单就是执行序，且**各族一个不少**（Va 由调用点按 va 上下文跑，不在这里）。
#[test]
fn driver_has_the_documented_pass_order() {
    let d = LegalizeDriver::<crate::arch::x86::TargetMachine>::with_aggregates();
    assert_eq!(
        d.pass_names(),
        vec![
            "plan",
            "va",
            "agg-param",
            "agg-store",
            "agg-call",
            "agg-leftover",
            "materialize",
            "gep"
        ],
        "定序是契约：plan（只读计划）→ va → param（槽先立起来）→ store → call → \
         leftover（load 值传播）→ materialize（单遍物化）→ gep"
    );
    // 分批形态：聚合族（不含 va）与 va 单独一份——入口按"聚合族 → 排 ABI 槽 → va"用，
    // 两边的名字必须与合并清单一致（不然分批就会漏 pass 或次序漂移）。
    let agg_only = LegalizeDriver::<crate::arch::x86::TargetMachine>::with_aggregates_except_va();
    assert_eq!(
        agg_only.pass_names(),
        vec!["plan", "agg-param", "agg-store", "agg-call", "agg-leftover"],
        "聚合族（不含 va）的次序是契约：计划相亲居其首"
    );
    let va_only = LegalizeDriver::<crate::arch::x86::TargetMachine>::va_only();
    assert_eq!(va_only.pass_names(), vec!["va"], "va 单独一批");
    let fin = LegalizeDriver::<crate::arch::x86::TargetMachine>::finalize();
    assert_eq!(
        fin.pass_names(),
        vec!["materialize"],
        "收尾批：物化相等 va 登记完位置"
    );
    // 拼起来（入口的真实分批次序：聚合族 → va → 收尾）必须与合并清单同名同量。
    let mut merged = agg_only.pass_names();
    merged.extend_from_slice(&va_only.pass_names());
    merged.extend_from_slice(&fin.pass_names());
    merged.extend_from_slice(
        &LegalizeDriver::<crate::arch::x86::TargetMachine>::addresses().pass_names(),
    );
    let mut expect = d.pass_names();
    expect.sort_unstable();
    merged.sort_unstable();
    assert_eq!(merged, expect, "分批两份拼起来 = 合并清单");
}

/// **合法化幂等**（M6 验收项）：把驱动在同一个函数上跑**第二遍**，合法化过的 IR 不应再
/// 产生任何改动 ⇒ `ChangeSet::total() == 0`。
///
/// 为什么这条值钱：每个 pass 都是"就地改写 IR"的，改写若不收敛（例如把已展开的值又展开一次、
/// 或 store 展开后又被当成未展开），症状是**指令数/bootstrap 膨胀**而不是报错——跑第二遍才知道。
#[test]
fn legalization_is_idempotent() {
    use forge_ir::ir::builder::FunctionBuilder;
    use forge_ir::ir::types::{FunctionSignature, TypeContext};
    use forge_ir::{Opcode, TypeId};

    // 16 字节聚合形参（win64: >8B ⇒ by-ref）⇒ `AggParam` 必定动手。
    let ctx = TypeContext::new();
    let agg = ctx
        .borrow_mut()
        .struct_anon(vec![TypeId::I64, TypeId::I64], false);
    let sig = FunctionSignature::new(&[(agg, "a")], &[TypeId::I64]);
    let mut b = FunctionBuilder::new("agg_idem", ctx, sig);
    let (e, params) = b.create_block_with_params(&[(agg, "a")]);
    b.switch_to_block(e);
    let f0 = b.extract_value(params[0], 0);
    let f1 = b.extract_value(params[0], 1);
    let sum = b.iadd(f0, f1);
    b.ret(&[sum]);
    let mut func = b.finish().expect("build agg_idem");

    let machine = crate::arch::x86::TargetMachine::new();
    let registry = forge_abi::builtin::registry().unwrap();
    let mut ctx = LegalizeCtx::new(&machine, &registry, "win64".to_string(), Default::default());
    let driver = LegalizeDriver::with_aggregates();

    let first = driver
        .run(&mut func, &mut ctx)
        .expect("第一遍合法化必须成功");
    assert!(
        first.total() > 0,
        "16 字节聚合形参必须让某个 pass 动手（否则这条幂等判据是空转）：{first:?}"
    );

    let before: Vec<Opcode> = func.dfg.insts().map(|(_, d)| d.opcode).collect();
    let second = driver
        .run(&mut func, &mut ctx)
        .expect("第二遍合法化必须成功（幂等意味着它什么都改不了）");
    let after: Vec<Opcode> = func.dfg.insts().map(|(_, d)| d.opcode).collect();
    assert_eq!(second.total(), 0, "第二遍不应再有改动（幂等）：{second:?}");
    assert_eq!(before, after, "第二遍不应改变指令序列");
}
