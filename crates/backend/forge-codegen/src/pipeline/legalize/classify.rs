//! 合法化的 ABI 分类入口：每个入口或调用点一次规划整份签名。
//!
//! 参数落点取决于前缀占用的寄存器、栈槽和隐藏返回参数，不能按 TypeId 缓存。
//! AbiEdges 从完整计划中摘取需要改写的边界，物化 pass 只消费结果，不自行分类。

use std::sync::Mutex;

use crate::IrError;
use forge_abi::{AbiBinding, AbiPlan, AbiRules, Signature};
use forge_isa_runtime::machine::target::TargetMachine;

/// 整签名 `AbiPlan` 的请求级缓存。键含**注册表作用域**（目标三元组、前端名）、
/// 约定名、解析后的规则/绑定快照、签名与指针视图。
///
/// 作用域必须进键：同一份规则在不同目标下把抽象名解析成不同的物理约定
/// （`c` 在 windows-msvc 上是 `win64`、在 linux-gnu 上是 `sysv64`），而
/// `MachineCompiler`/`CompileContext` 的缓存会跨不同目标与自定义注册表请求共享；
/// 同名约定在规则或绑定变更（如 sret 改栈传递）时亦不得命中旧计划。
pub(crate) type AbiPlanCache = Mutex<
    Vec<(
        Option<(String, String)>,
        String,
        Option<AbiRules>,
        Option<AbiBinding>,
        Signature,
        forge_abi::TyView,
        AbiPlan,
    )>,
>;

pub(crate) struct Classifier<'a, M: TargetMachine> {
    machine: &'a M,
    registry: &'a forge_abi::AbiRegistry,
    conv: &'a str,
    plans: usize,
    pointer: forge_abi::TyView,
    cache: Option<&'a AbiPlanCache>,
}

impl<'a, M: TargetMachine> Classifier<'a, M> {
    pub fn new(
        machine: &'a M,
        registry: &'a forge_abi::AbiRegistry,
        conv: &'a str,
        pointer: forge_abi::TyView,
    ) -> Self {
        Self {
            machine,
            registry,
            conv,
            plans: 0,
            pointer,
            cache: None,
        }
    }

    /// 复用请求级整签名计划缓存（机器/注册表/指针由调用方保证一致）。
    pub fn with_cache(mut self, cache: Option<&'a AbiPlanCache>) -> Self {
        self.cache = cache;
        self
    }

    /// 所有形参与返回同时进入引擎；sret 预留和寄存器耗尽只由引擎处理。
    /// 不在不同调用点之间复用按类型产生的落点，即使这些调用传了同一个 SSA 值。
    pub fn plan(&mut self, signature: &Signature) -> Result<AbiPlan, IrError> {
        self.plan_with_conv(signature, self.conv)
    }

    /// 调用点可以显式使用另一个注册约定；仍在本分类入口一次规划完整边界。
    pub fn plan_with_conv(
        &mut self,
        signature: &Signature,
        conv: &str,
    ) -> Result<AbiPlan, IrError> {
        // 作用域取自注册表快照：同一份规则在不同目标下解析出的物理约定不同。
        let scope = self
            .registry
            .target_scope()
            .map(|(target, frontend)| (target.to_owned(), frontend.to_owned()));
        let isa = self.machine.isa_info().name();
        let resolved_conv = self
            .registry
            .resolve_conv(isa, conv)
            .unwrap_or_else(|_| conv.to_string());
        let rules_snap = self.registry.rules(&resolved_conv).cloned();
        let binding_snap = self.registry.binding(isa, &resolved_conv).cloned();
        if let Some(cache) = self.cache {
            let cached = cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((_, _, _, _, _, _, plan)) =
                cached
                    .iter()
                    .find(|(s, c, rules, binding, sig, pointer, _)| {
                        *s == scope
                            && c == conv
                            && *rules == rules_snap
                            && *binding == binding_snap
                            && sig == signature
                            && *pointer == self.pointer
                    })
            {
                return Ok(plan.clone());
            }
        }
        self.plans += 1;
        let plan = crate::pipeline::abi_target::plan_for_signature(
            self.machine,
            self.registry,
            conv,
            signature,
            self.pointer.clone(),
        )
        .map_err(|e| {
            IrError::capability(
                "AGG_ABI_PLAN_UNAVAILABLE",
                format!("ABI 边界整签名规划：约定 `{conv}` 失败（{e}）"),
            )
        })?;
        if let Some(cache) = self.cache {
            cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((
                    scope,
                    conv.to_string(),
                    rules_snap,
                    binding_snap,
                    signature.clone(),
                    self.pointer.clone(),
                    plan.clone(),
                ));
        }
        Ok(plan)
    }

    pub fn plans(&self) -> usize {
        self.plans
    }
}

/// 聚合必须用 StackByVal 表达内联栈字节；标量 Stack 不能表示这种搬运。
pub(crate) fn scalar_stack_is_a_data_error(conv: &str, size: u32) -> IrError {
    IrError::Semantic(format!(
        "聚合落点查询：约定 `{conv}` 把 {size} 字节聚合判成标量栈落点（约定数据有问题）"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_abi::{RetLoc, TyView};

    #[test]
    fn identical_signature_plans_only_once() {
        let machine = crate::arch::x86::TargetMachine::new();
        let registry = forge_abi::builtin::registry().unwrap();
        let cache = AbiPlanCache::default();
        let mut classifier =
            Classifier::new(&machine, &registry, "win64", TyView::ptr(8)).with_cache(Some(&cache));
        let signature = Signature::new(
            vec![("a".into(), TyView::int(8, 32))],
            Some(TyView::int(8, 32)),
        );
        let first = classifier.plan(&signature).unwrap();
        let second = classifier.plan(&signature).unwrap();
        assert_eq!(first, second);
        assert_eq!(classifier.plans(), 1, "同一签名只应询问引擎一次");
    }

    #[test]
    fn plan_cache_is_scoped_by_registry_target() {
        // 回归：缓存只按 (约定名, 签名, 指针) 命中时，把 linux 的 sysv64 plan
        // 复用给 windows 请求（`function_target` 集成测试实测 get 到 sysv64）。
        // 同一个共享缓存、同一份抽象约定名 `c`，不同目标必须得到各自物理约定。
        let machine = crate::arch::x86::TargetMachine::new();
        let signature = Signature::new(
            vec![("a".into(), TyView::int(8, 32))],
            Some(TyView::int(8, 32)),
        );
        let windows = forge_abi::builtin::registry()
            .unwrap()
            .with_target(Some("x86_64-pc-windows-msvc".into()), "forge-ir");
        let linux = forge_abi::builtin::registry()
            .unwrap()
            .with_target(Some("x86_64-unknown-linux-gnu".into()), "forge-ir");
        let cache = AbiPlanCache::default();

        let mut win =
            Classifier::new(&machine, &windows, "c", TyView::ptr(8)).with_cache(Some(&cache));
        assert_eq!(win.plan(&signature).unwrap().conv, "win64");

        let mut penguin =
            Classifier::new(&machine, &linux, "c", TyView::ptr(8)).with_cache(Some(&cache));
        assert_eq!(penguin.plan(&signature).unwrap().conv, "sysv64");
        assert_eq!(win.plans() + penguin.plans(), 2, "两个目标各问引擎一次");

        // 反序（先 linux 后 windows）同样不能命中对方的 plan。
        let cache = AbiPlanCache::default();
        let mut penguin =
            Classifier::new(&machine, &linux, "c", TyView::ptr(8)).with_cache(Some(&cache));
        assert_eq!(penguin.plan(&signature).unwrap().conv, "sysv64");
        let mut win =
            Classifier::new(&machine, &windows, "c", TyView::ptr(8)).with_cache(Some(&cache));
        assert_eq!(win.plan(&signature).unwrap().conv, "win64");
    }

    #[test]
    fn whole_signature_reserves_hidden_return_before_arguments() {
        let machine = crate::arch::x86::TargetMachine::new();
        let registry = forge_abi::builtin::registry().unwrap();
        let mut classifier = Classifier::new(&machine, &registry, "win64", TyView::ptr(8));
        let agg = TyView::agg(8, vec![TyView::int(8, 8); 3]);
        let plan = classifier
            .plan(&Signature::new(vec![("a".into(), agg.clone())], Some(agg)))
            .unwrap();
        assert_eq!(
            plan.hidden
                .sret
                .as_ref()
                .and_then(forge_abi::PointerLoc::as_reg)
                .unwrap()
                .name,
            "RCX"
        );
        assert_eq!(plan.args[0].place.indirect_ptr().unwrap().name, "RDX");
        assert!(matches!(plan.ret, RetLoc::Indirect { size: 24, .. }));
        assert_eq!(classifier.plans(), 1);
    }

    #[test]
    fn identical_types_keep_distinct_argument_positions() {
        let machine = crate::arch::x86::TargetMachine::new();
        let registry = forge_abi::builtin::registry().unwrap();
        let mut classifier = Classifier::new(&machine, &registry, "sysv64", TyView::ptr(8));
        let agg = TyView::agg(8, vec![TyView::int(8, 8); 3]);
        let plan = classifier
            .plan(&Signature::new(
                vec![("a".into(), agg.clone()), ("b".into(), agg)],
                None,
            ))
            .unwrap();
        assert_eq!(plan.args[0].place.stack_offset(), Some(16));
        assert_eq!(plan.args[1].place.stack_offset(), Some(40));
        assert_eq!(classifier.plans(), 1);
    }
}
