//! **编译入口的调用约定装配**（v20）：把"这台机器 × 这份约定 × 这个函数"算成
//! [`LowerCtx::conv`](forge_isa_runtime::ctx::CallConvCtx) 上的一组数据。
//!
//! ## 为什么单独成模块
//!
//! 这里的两件事都是**约定层的规则**，原先埋在 `CompileState::new`（一个 300 行的构造过程）
//! 中间，既读不出来也单独测不了：
//!
//! 1. **函数级 plan 与 fail-closed**（`conv.layout`）：算不出调用布局就是**编译错误**
//!    （v20 A6 的裁定），错误消息带三步修法与自查命令。
//! 2. **约定级破坏集**（`conv.clobbers`）：`AbiPlan::clobbers` 是**签名无关**的事实，用空签名
//!    获取当前约定信息；每次调用的破坏集仍以该调用点计划为准。
//!
//! 抽出来后调用点只有一行（`setup_conv(...)`），规则集中在本文件，`#[cfg(test)] mod tests`
//! 能直接对装配结果断言。返回槽只存在于真实签名的计划中，不再用合成整数探针替代。

use forge_abi::{AbiPlan, Signature};
use forge_ir::ir::function::Function;
use forge_isa_runtime::ctx::LowerCtx;
use forge_isa_runtime::machine::abi_model::TyView;
use forge_isa_runtime::machine::target::TargetMachine;

/// 装配 [`LowerCtx::conv`](forge_isa_runtime::ctx::CallConvCtx)，并返回该函数的 [`AbiPlan`]
/// （调用方存进 `CompileState`，供 `FORGE_TRACE_ABI=1` 打印）。
///
/// `module_sigs` = 模块级签名表（[`forge_ir::ModuleSigs`]）；单函数编译传
/// `None`（调用点按非变参处理）。
pub(crate) fn setup_conv<M: TargetMachine>(
    ctx: &mut LowerCtx,
    machine: &M,
    reg: &forge_abi::AbiRegistry,
    func: &Function,
    module_sigs: Option<std::sync::Arc<forge_ir::ModuleSigs>>,
    diagnostics: &crate::pipeline::trace::FunctionDiagnostics,
    clobbers_cache: Option<
        &std::sync::Mutex<
            std::collections::HashMap<
                (Option<(String, String)>, String),
                Vec<forge_ir::RegClobber>,
            >,
        >,
    >,
) -> Result<AbiPlan, forge_ir::IrError> {
    // ① IR 声明的那份标识 + 解析成注册表键（未注册 ⇒ fail-closed，消息里列出已注册的名字）。
    ctx.conv.id = func.calling_convention.clone();
    ctx.conv.name = crate::pipeline::conv_registry::resolve(reg, &func.calling_convention)?;
    ctx.conv.module_sigs = module_sigs;

    let pointer = TyView::from_ir_type(&func.types.borrow(), forge_ir::TypeId::PTR);

    // ③ 函数级 plan：**fail-closed**——算不出来就是编译错误（错误消息带修法与自查命令）。
    let plan = match ctx.conv.layout.take().map(Ok).unwrap_or_else(|| {
        crate::pipeline::abi_target::plan_for_function(machine, reg, &ctx.conv.name, func)
    }) {
        Ok(p) => p,
        Err(e) => {
            if diagnostics.enabled(crate::Trace::Abi) {
                eprintln!("[abi-plan] {e}");
            }
            return Err(crate::IrError::capability(
                "ABI_PLAN_UNAVAILABLE",
                format!(
                    "DSL 编译入口：这台机器上的约定 `{}` 规划不出该函数的调用布局（{e}）——\
                 无 plan 不再继续编译（fail-closed）。\n\
                 \x20 怎么修：① 约定数据缺/写错 ⇒ 用 \
                 forge_codegen::pipeline::conv_registry::register_rules_toml / \
                 register_binding_toml 注册后新建请求，或用 CompileContext::with_abi_registry 传入完整快照；\
                 ② 静态自查缺口 ⇒ `forge-isa abi check <谱>`（`--strict` 让缺口影响\
                 退出码）、`forge-isa abi plan <谱> --conv <名> --sig \"…\"`；\
                 ③ 口径与缺口清单 ⇒ docs/reference/calling-conventions.md、\
                 docs/archive/calling-convention-redesign-plan.md 的 A6。\n\
                 \x20 提示：设 FORGE_TRACE_ABI=1 可看到该函数的 plan 或失败原因。",
                    ctx.conv.name
                ),
            ));
        }
    };
    ctx.conv.va = crate::pipeline::abi_target::va_info(&plan);
    ctx.conv.layout = Some(plan.clone());

    // ④ 约定级破坏集（签名无关）：空签名问一次；拿不到就保持空 ⇒ 生成物在调用点 fail-closed。
    // 结果按**注册表作用域 + 约定名**缓存（与函数签名无关），逐函数不再重复规划。
    // 作用域不可省：`c` 在 windows-msvc 上是 win64、在 linux-gnu 上是 sysv64，破坏集不同；
    // `MachineCompiler` 的缓存会跨不同目标的请求共享。
    let scope = reg
        .target_scope()
        .map(|(target, frontend)| (target.to_owned(), frontend.to_owned()));
    let clobbers = if let Some(cache) = clobbers_cache {
        let key = (scope.clone(), ctx.conv.name.clone());
        let mut cache = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = cache.get(&key) {
            cached.clone()
        } else {
            let computed = crate::pipeline::abi_target::plan_for_signature(
                machine,
                reg,
                &ctx.conv.name,
                &Signature::new(Vec::new(), None),
                pointer,
            )
            .map(|p| {
                // 分配器使用各文件内的物理号；ABI index 仅用于引擎池记账，不能直接
                // 传入机器层。否则后续文件的寄存器会被误编号，漏掉真实调用破坏。
                p.clobbers.iter().map(|r| r.physical()).collect::<Vec<_>>()
            })
            .unwrap_or_default();
            cache.insert(key, computed.clone());
            computed
        }
    } else if let Ok(p) = crate::pipeline::abi_target::plan_for_signature(
        machine,
        reg,
        &ctx.conv.name,
        &Signature::new(Vec::new(), None),
        pointer,
    ) {
        p.clobbers.iter().map(|r| r.physical()).collect()
    } else {
        Vec::new()
    };
    ctx.conv.clobbers = clobbers;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::ir::builder::FunctionBuilder;
    use forge_ir::ir::types::{FunctionSignature, TypeContext};
    use forge_ir::{CallConvId, ConvName, TypeId};

    fn probe(cc: CallConvId) -> Function {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[(TypeId::I64, "n")], &[TypeId::I64])
            .with_calling_convention(cc);
        let mut b = FunctionBuilder::new("probe", ctx, sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "n")]);
        b.switch_to_block(entry);
        b.ret(&[params[0]]);
        b.finish().expect("build")
    }

    fn setup(func: &Function) -> (LowerCtx, AbiPlan) {
        let tm = crate::arch::x86::TargetMachine::new();
        let mut ctx = LowerCtx::new();
        ctx.value_gpr_class =
            crate::machine::target::TargetMachine::reg_info(&tm).value_gpr_class();
        let plan = setup_conv(
            &mut ctx,
            &tm,
            &forge_abi::builtin::registry().unwrap(),
            func,
            None,
            &Default::default(),
            None,
        )
        .expect("装配成功");
        (ctx, plan)
    }

    /// 返回槽由真实函数计划给出，同时保留函数级布局与完整破坏集。
    #[test]
    fn setup_fills_layout_and_clobbers() {
        let (ctx, plan) = setup(&probe(CallConvId::builtin(ConvName::Win64)));
        assert_eq!(
            ctx.conv.name, "win64",
            "IR 的 `Builtin(Win64)` 解析成注册表键"
        );
        let result = plan.ret.as_reg().expect("函数返回槽");
        assert_eq!(
            (result.slot, result.class),
            (0, forge_ir::RegClass::GPR(64)),
            "win64 的标量整数返回在 RAX（类内号 0）"
        );
        let layout = ctx.conv.layout().expect("函数级布局");
        assert_eq!(layout.conv, "win64");
        assert!(
            matches!(
                layout.ret,
                forge_isa_runtime::machine::abi_model::RetLoc::Reg { .. }
            ),
            "布局的返回位是寄存器：{:?}",
            layout.ret
        );
        assert!(
            !ctx.conv.clobbers.is_empty(),
            "约定级破坏集不该为空（空 = 调用点 fail-closed）"
        );
        assert_eq!(plan.conv, "win64", "返回的 plan 与 ctx 同源");
        assert!(ctx.conv.clobbers.iter().any(|c| {
            crate::arch::x86::TargetMachine::new()
                .reg_info()
                .register_topology()
                .affects(*c, forge_ir::PReg::new(0, forge_ir::RegClass::FPR(128)))
        }));
        assert!(
            !ctx.conv
                .clobbers
                .iter()
                .any(|c| c.reg().class.is_fp() && c.reg().num >= 16)
        );
    }

    /// `None` = 单函数编译 ⇒ 模块签名表缺席（调用点按非变参处理）。
    #[test]
    fn setup_records_absent_module_sigs() {
        let (ctx, _) = setup(&probe(CallConvId::builtin(ConvName::Win64)));
        assert!(ctx.conv.module_sigs.is_none());
        assert_eq!(
            ctx.conv.variadic_of(forge_ir::FuncRef::new(0)),
            None,
            "没有表 ⇒ 查不到变参信息（不猜）"
        );
    }

    /// 未注册的约定在**编译入口** fail-closed，且消息带修法（不是一句"规划不出来"）。
    #[test]
    fn setup_fail_closes_on_unregistered_convention() {
        let tm = crate::arch::x86::TargetMachine::new();
        let mut ctx = LowerCtx::new();
        ctx.value_gpr_class =
            crate::machine::target::TargetMachine::reg_info(&tm).value_gpr_class();
        let err = setup_conv(
            &mut ctx,
            &tm,
            &forge_abi::builtin::registry().unwrap(),
            &probe(CallConvId::named("no_such_conv")),
            None,
            &Default::default(),
            None,
        )
        .expect_err("未注册 ⇒ 必须报错");
        let msg = err.to_string();
        assert!(
            msg.contains("no_such_conv") && msg.contains("register_rules_toml"),
            "要点名约定 + 给修法：{msg}"
        );
    }

    /// 模块签名表随装配进 `ctx.conv`，`variadic_of` 因此可查（变参 D6 的读口子）。
    #[test]
    fn setup_records_module_sigs() {
        let tm = crate::arch::x86::TargetMachine::new();
        let mut ctx = LowerCtx::new();
        ctx.value_gpr_class =
            crate::machine::target::TargetMachine::reg_info(&tm).value_gpr_class();
        let module = forge_ir_llvm_parser::parse_module(
            "declare void @variadic(i32, ...) declare void @plain()",
        )
        .unwrap();
        let sigs = std::sync::Arc::new(module.signature_table().unwrap());
        setup_conv(
            &mut ctx,
            &tm,
            &forge_abi::builtin::registry().unwrap(),
            &probe(CallConvId::builtin(ConvName::Win64)),
            Some(sigs),
            &Default::default(),
            None,
        )
        .expect("装配成功");
        assert_eq!(
            ctx.conv.variadic_of(forge_ir::FuncRef::new(0)),
            Some((true, 1))
        );
        assert_eq!(
            ctx.conv.variadic_of(forge_ir::FuncRef::new(9)),
            None,
            "越界 ⇒ None（不 panic）"
        );
    }
}
