//! 配置必须以请求为单位生效；使用子进程设置对抗环境，避免修改测试进程的全局环境。
use forge_ir::{
    Function, FunctionBuilder, FunctionSignature, InstFlags, IrError, Opcode, TypeContext, TypeId,
};
use forge_opt::{
    OptimizationLevel, OptimizationPass, OptimizerOptions, PassManager, PassResult, PassRunMode,
    PassVerify,
};

fn sum() -> Function {
    let mut b = FunctionBuilder::new(
        "sum",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    b.create_block_here();
    let a = b.const_int(20i64, TypeId::I64);
    let c = b.const_int(22i64, TypeId::I64);
    let value = b.iadd(a, c);
    b.ret(&[value]);
    b.finish().unwrap()
}

fn additions(function: &Function) -> usize {
    function
        .dfg
        .blocks()
        .flat_map(|(_, block)| block.inst_order.iter())
        .filter(|&&inst| function.dfg.inst_data(inst).opcode == Opcode::Iadd)
        .count()
}

fn folding_pipeline() -> PassManager {
    let mut pm = PassManager::new();
    pm.add_pass(
        Box::new(forge_opt::scalar::const_fold::ConstFoldPass::new()),
        PassRunMode::UntilFixedPoint,
    );
    pm
}

#[test]
fn disabled_pass_is_local_and_can_be_reenabled() {
    let options = OptimizerOptions::new().with_disabled_passes(["const-fold".into()]);
    let pm = folding_pipeline().with_options(options).unwrap();
    let mut unoptimized = sum();
    pm.run_on_function(&mut unoptimized).unwrap();
    assert_eq!(additions(&unoptimized), 1);
    let mut optimized = sum();
    folding_pipeline().run_on_function(&mut optimized).unwrap();
    assert_eq!(additions(&optimized), 0);
    let enabled = pm.with_options(OptimizerOptions::new()).unwrap();
    enabled.run_on_function(&mut unoptimized).unwrap();
    assert_eq!(additions(&unoptimized), 0);
}

#[test]
fn invalid_pass_names_and_wrong_level_are_rejected() {
    for name in ["typo", "", "licm"] {
        let result = PassManager::for_level(OptimizationLevel::O1)
            .with_options(OptimizerOptions::new().with_disabled_passes([name.into()]));
        assert!(result.is_err(), "{name:?} 不属于 O1 管线");
    }
}

struct Noop;
impl OptimizationPass for Noop {
    fn name(&self) -> &'static str {
        "noop"
    }
    fn run_on_function(&self, _: &mut Function) -> Result<PassResult, IrError> {
        Ok(PassResult::default())
    }
}

fn bad_ir() -> Function {
    let mut b = FunctionBuilder::new(
        "bad",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    b.create_block_here();
    let integer = b.const_int(1i64, TypeId::I64);
    let float = b.const_float(1.0f64.to_bits(), TypeId::F64);
    let bad = b.emit1(
        Opcode::Iadd,
        vec![integer, float],
        vec![],
        TypeId::I64,
        InstFlags::NONE,
    );
    b.ret(&[bad]);
    b.finish().unwrap()
}

#[test]
fn explicit_verification_is_enforced_even_without_debug_assertions() {
    for policy in [PassVerify::Off, PassVerify::Warn, PassVerify::Error] {
        let mut pm = PassManager::new();
        pm.add_pass(Box::new(Noop), PassRunMode::Once);
        let pm = pm
            .with_options(OptimizerOptions::new().with_verify(policy))
            .unwrap();
        let result = pm.run_on_function(&mut bad_ir());
        assert_eq!(result.is_err(), policy == PassVerify::Error);
    }
}

/// 第一轮制造坏 IR；若等到固定点或整组迭代结束才校验，会多执行一轮。
struct Corrupt {
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    module: bool,
    fail: bool,
}
impl OptimizationPass for Corrupt {
    fn name(&self) -> &'static str {
        "corrupt"
    }
    fn is_function_pass(&self) -> bool {
        !self.module
    }
    fn run_on_function(&self, function: &mut Function) -> Result<PassResult, IrError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *function = bad_ir();
        if self.fail {
            return Err(IrError::Internal("pass failed".into()));
        }
        Ok(PassResult {
            changed: true,
            ..PassResult::default()
        })
    }
    fn run_on_module(&self, module: &mut forge_ir::Module) -> Result<PassResult, IrError> {
        self.run_on_function(module.iter_functions_mut().next().unwrap())
    }
}

#[test]
fn every_iteration_checks_function_and_module_passes() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    for module_pass in [false, true] {
        for mode in [PassRunMode::Iterate(3), PassRunMode::UntilFixedPoint] {
            let calls = Arc::new(AtomicUsize::new(0));
            let mut pm = PassManager::new();
            pm.add_pass(
                Box::new(Corrupt {
                    calls: calls.clone(),
                    module: module_pass,
                    fail: false,
                }),
                mode,
            );
            pm.set_verify_after_pass(PassVerify::Error);
            let mut module = forge_ir::Module::new();
            let function = module.add_function(sum());
            let result = if module_pass {
                pm.run_on_module(&mut module)
            } else {
                pm.run_on_function(module.get_function_mut(function))
            };
            assert!(result.unwrap_err().to_string().contains("corrupt"));
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        }
    }
}

#[test]
fn pass_errors_invalidate_analysis_in_both_entry_points() {
    for module_pass in [false, true] {
        let mut pm = PassManager::new();
        pm.add_pass(
            Box::new(Corrupt {
                calls: Default::default(),
                module: module_pass,
                fail: true,
            }),
            PassRunMode::Once,
        );
        let mut module = forge_ir::Module::new();
        let function = module.add_function(sum());
        let result = if module_pass {
            pm.run_on_module(&mut module)
        } else {
            pm.run_on_function(module.get_function_mut(function))
        };
        assert!(result.unwrap_err().to_string().contains("pass failed"));
        // FunctionBuilder::finish 本身也会失效；这里只计 pass 管理器额外的一次。
        assert_eq!(
            module.get_function(function).analysis().invalidations(),
            bad_ir().analysis().invalidations() + 1
        );
    }
}

struct Countdown(std::cell::Cell<usize>);
impl OptimizationPass for Countdown {
    fn name(&self) -> &'static str {
        "countdown"
    }
    fn is_function_pass(&self) -> bool {
        false
    }
    fn run_on_module(&self, _: &mut forge_ir::Module) -> Result<PassResult, IrError> {
        let remaining = self.0.get();
        self.0.set(remaining.saturating_sub(1));
        Ok(PassResult {
            changed: remaining > 0,
            instructions_removed: usize::from(remaining > 0),
            ..PassResult::default()
        })
    }
}

#[test]
fn module_passes_honor_iteration_counts_convergence_and_limits() {
    for (mode, remaining, removed) in [
        (PassRunMode::Once, 3, Some(1)),
        (PassRunMode::Iterate(0), 3, Some(0)),
        (PassRunMode::Iterate(2), 3, Some(2)),
        (PassRunMode::UntilFixedPoint, 3, Some(3)),
        (PassRunMode::UntilFixedPoint, usize::MAX, None),
    ] {
        let mut pm = PassManager::new();
        pm.add_pass(Box::new(Countdown(remaining.into())), mode);
        let result = pm.run_on_module(&mut forge_ir::Module::new());
        if let Some(removed) = removed {
            assert_eq!(result.unwrap().instructions_removed, removed);
        } else {
            assert!(result.unwrap_err().to_string().contains("未达不动点"));
        }
    }
}

#[test]
fn ambient_optimizer_environment_is_ignored() {
    if std::env::var_os("FORGE_OPT_ISOLATION_CHILD").is_some() {
        let mut function = sum();
        folding_pipeline().run_on_function(&mut function).unwrap();
        assert_eq!(additions(&function), 0);
        return;
    }
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "ambient_optimizer_environment_is_ignored",
            "--exact",
            "--nocapture",
        ])
        .env("FORGE_OPT_ISOLATION_CHILD", "1")
        .env("FORGE_OPT_SKIP", "const-fold")
        .env("FORGE_DISABLE_LICM", "1")
        .env("FORGE_LICM_ONLY", "invalid")
        .env("FORGE_OPT_DUMP_EACH", "1")
        .env("FORGE_OPT_DUMP_IR", "1")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!String::from_utf8_lossy(&result.stderr).contains("IR after pass"));
}
