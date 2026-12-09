//! ABI 目录坐标不得泄漏为跨实例调用限制；模型矩阵与本机执行分别验证。
use forge_abi::{AbiBinding, AbiRules, AbiTarget, Signature, TyView};
use forge_ir::{PReg, RegClass, RegRegion, RegStorage, RegTopology};

struct Target {
    bits: u16,
    pointer: u32,
    reverse: bool,
}
impl Target {
    fn physical(&self, index: u32) -> u32 {
        let slot = if self.reverse { 7 - index } else { index };
        // 稀疏物理号不等于目录下标，24 位等非二次幂宽度同样有效。
        101 + slot * 7
    }
}
impl AbiTarget for Target {
    fn register_topology(&self) -> RegTopology {
        RegTopology::new((0..8).map(|i| {
            let reg = PReg::new(self.physical(i), RegClass::GPR(self.bits));
            let region = RegRegion::new(reg.num, 0, u32::from(self.bits));
            (reg, RegStorage::new(region, region))
        }))
        .unwrap()
    }
    fn pointer_layout(&self) -> TyView {
        TyView::new(
            self.pointer,
            self.pointer.next_power_of_two(),
            forge_abi::TyKind::Ptr,
        )
    }
    fn isa_name(&self) -> &str {
        "directory-model"
    }
    fn reg_count(&self) -> u32 {
        8
    }
    fn reg_name(&self, index: u32) -> Option<String> {
        Some(format!("r{}", self.physical(index)))
    }
    fn reg_class(&self, _: u32) -> RegClass {
        RegClass::GPR(self.bits)
    }
    fn reg_slot(&self, index: u32) -> u32 {
        self.physical(index)
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        (0..8).find(|&i| self.reg_name(i).as_deref() == Some(name))
    }
    fn pinned(&self, _: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..8).collect()
    }
}

#[test]
fn directory_independence_preserves_widths_and_physical_order() {
    let rules = AbiRules::from_toml(
        r#"
name = "directory-c"
stack_align = 32
ret_classify = [{ when = { kind = "int" }, do = { direct = { pool = "ret_int", slots = "register" } } }]
[[classify]]
when = { kind = "int" }
do = { direct = { pool = "int", slots = "register" } }
"#,
    )
    .unwrap();
    let binding = AbiBinding::from_toml(
        r#"
isa = "directory-model"
conv = "directory-c"
[pools]
int = ["r101", "r108", "r115", "r122"]
ret_int = ["r129", "r136"]
"#,
    )
    .unwrap();
    for bits in [8, 16, 24, 32, 64, 128, 256] {
        for pointer in [1, 2, 3, 4, 8, 16, 32] {
            let first = Target {
                bits,
                pointer,
                reverse: false,
            };
            let second = Target {
                bits,
                pointer,
                reverse: true,
            };
            let ty = TyView::int(
                u32::from(bits) / 8,
                (u32::from(bits) / 8).next_power_of_two(),
            );
            let signature = Signature::new(
                vec![("left".into(), ty.clone()), ("right".into(), ty.clone())],
                Some(ty),
            );
            let a = forge_abi::plan_fn(&first, &rules, &binding, &signature, None).unwrap();
            let b = forge_abi::plan_fn(&second, &rules, &binding, &signature, None).unwrap();
            assert_ne!(a, b, "原始计划必须保留各自的目录坐标");
            assert!(a.same_call_contract(&b));
            assert!(b.same_call_contract(&a));
            let mut changed = binding.clone();
            changed.pools.get_mut("int").unwrap().swap(0, 1);
            let wrong = forge_abi::plan_fn(&second, &rules, &changed, &signature, None).unwrap();
            assert!(!a.same_call_contract(&wrong), "参数次序仍是调用契约");
            let mut wrong = b.clone();
            if let forge_abi::RetLoc::Reg { reg } = &mut wrong.ret {
                reg.class = RegClass::FPR(bits);
            } else {
                panic!("expected scalar return");
            }
            assert!(!a.same_call_contract(&wrong), "同号不同文件不能等价");
            let mut wrong = b.clone();
            wrong.stack.align *= 2;
            assert!(!a.same_call_contract(&wrong));
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[path = "common/host_machine.rs"]
mod host_machine;

/// 在真实机器适配器之上重新编号，所有目录查询都反向映射，物理资源契约不变。
struct Reversed<'a>(&'a dyn AbiTarget);
impl AbiTarget for Reversed<'_> {
    fn register_topology(&self) -> RegTopology {
        self.0.register_topology()
    }
    fn pointer_layout(&self) -> TyView {
        self.0.pointer_layout()
    }
    fn isa_name(&self) -> &str {
        self.0.isa_name()
    }
    fn reg_count(&self) -> u32 {
        self.0.reg_count()
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        self.0
            .reg_name(self.reg_count() - 1 - i)
            .map(|name| format!("display:{name}"))
    }
    fn reg_class(&self, i: u32) -> RegClass {
        self.0.reg_class(self.reg_count() - 1 - i)
    }
    fn reg_slot(&self, i: u32) -> u32 {
        self.0.reg_slot(self.reg_count() - 1 - i)
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        self.0.reg_index(name).map(|i| self.reg_count() - 1 - i)
    }
    fn pinned(&self, i: u32) -> bool {
        self.0.pinned(self.reg_count() - 1 - i)
    }
    fn allocatable(&self) -> Vec<u32> {
        self.0
            .allocatable()
            .into_iter()
            .map(|i| self.reg_count() - 1 - i)
            .collect()
    }
    fn allocatable_views(&self) -> Vec<PReg> {
        self.0.allocatable_views()
    }
    fn spill_scratch(&self) -> Vec<u32> {
        self.0
            .spill_scratch()
            .into_iter()
            .map(|i| self.reg_count() - 1 - i)
            .collect()
    }
    fn link_reg(&self) -> Option<u32> {
        self.0.link_reg().map(|i| self.reg_count() - 1 - i)
    }
}

fn check_real_plans(
    machine: impl forge_codegen::TargetMachine,
    conventions: &[&str],
    int_bytes: u32,
) {
    let target =
        forge_codegen::pipeline::abi_target::MachineAbiTarget::new(&machine, TyView::ptr(8));
    let reversed = Reversed(&target);
    let registry = forge_abi::builtin::registry().unwrap();
    let float = TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8);
    let hfa = TyView::agg(8, vec![float.clone(); 3]);
    let large = TyView::agg(8, vec![TyView::int(8, 8); 5]);
    let signatures = [
        Signature::new(
            vec![("integer".into(), TyView::int(int_bytes, int_bytes))],
            Some(TyView::int(int_bytes, int_bytes)),
        ),
        Signature::new(vec![("hfa".into(), hfa.clone())], Some(hfa)),
        Signature::new(vec![("object".into(), large.clone())], Some(large)),
        Signature::new(
            vec![("fixed".into(), TyView::int(8, 8)), ("float".into(), float)],
            None,
        )
        .variadic(1),
    ];
    for &conv in conventions {
        for signature in &signatures {
            let original = registry.plan(&target, conv, signature).unwrap();
            let reordered = registry.plan(&reversed, conv, signature).unwrap();
            assert_ne!(original, reordered);
            assert!(
                original.same_call_contract(&reordered),
                "{conv}: {signature:?}"
            );
            let mut changed = reordered.clone();
            changed.conv.push_str("-different-contract");
            assert!(!original.same_call_contract(&changed));
            if let Some(area) = &mut changed.va_area {
                changed.conv = original.conv.clone();
                area.shape = Some("local-display-name".into());
                for field in &mut area.fields {
                    field.name.push_str("-display");
                }
                assert!(original.same_call_contract(&changed));
                changed.va_area.as_mut().unwrap().arg_rules.int.step += 1;
                assert!(
                    !original.same_call_contract(&changed),
                    "变参取值步长不能被显示名掩盖"
                );
            }
            if let Some(echo) = &mut changed.hidden.sret_echo {
                changed.conv = original.conv.clone();
                echo.slot += 1;
                assert!(
                    !original.same_call_contract(&changed),
                    "间接结果回送仍是物理输出义务"
                );
            }
        }
    }
}

#[test]
fn real_planners_preserve_indirect_aggregate_and_variadic_contracts() {
    // 这里仅规划，不执行外部架构机器码；原生执行另由 native 模块覆盖。
    check_real_plans(
        forge_codegen::x86::TargetMachine::new(),
        &["win64", "sysv64"],
        16,
    );
    check_real_plans(forge_codegen::arm64::TargetMachine::new(), &["aapcs64"], 16);
    check_real_plans(forge_codegen::riscv64::TargetMachine::new(), &["lp64d"], 16);
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
mod native {
    use super::host_machine::{CONVENTION, ExternalMachine, abi_registry};
    use forge_codegen::{CompileContext, CompileOptions, CompileSession, jit::JitLoader};
    use forge_ir::CallConvId;
    use std::sync::Arc;

    fn context(reversed: bool) -> Arc<CompileContext<ExternalMachine>> {
        let machine = if reversed {
            ExternalMachine::new().with_reordered_views()
        } else {
            ExternalMachine::new()
        };
        Arc::new(
            CompileContext::new(Arc::new(machine), CompileOptions::off())
                .with_abi_registry(Arc::new(abi_registry())),
        )
    }

    #[test]
    fn independent_host_reference_accepts_reordered_backend_directory() {
        let mut jit = JitLoader::from_context(context(true));
        let signature = forge_ir::FunctionSignature::new(
            &[
                (forge_ir::TypeId::I64, "left"),
                (forge_ir::TypeId::I64, "right"),
            ],
            &[forge_ir::TypeId::I64],
        )
        .with_calling_convention(CallConvId::named(CONVENTION));
        jit.add_function("difference", &signature, |b| {
            let (_, args) = b.create_entry_block();
            let value = b.isub(args[0], args[1]);
            b.ret(&[value]);
        })
        .unwrap();
        let function = jit
            .bind::<extern "C" fn(i64, i64) -> i64>("difference")
            .unwrap();
        assert!(function.is_host_compatible());
        // SAFETY: 外部后端仍使用本机编码器，独立宿主参照核对了实际调用契约。
        assert_eq!(unsafe { function.call(73, 28) }, 45);
    }

    #[test]
    fn modules_from_different_directories_link_and_execute() {
        let compile = |source: &str, reversed| {
            let mut module = forge_ir_llvm_parser::parse_module(source).unwrap();
            for function in module.iter_functions_mut() {
                function.calling_convention = CallConvId::named(CONVENTION);
            }
            CompileSession::from_context(context(reversed))
                .compile_module(&module)
                .unwrap()
        };
        let caller = compile(
            r#"
declare i64 @difference(i64, i64)
define i64 @entry() {
entry:
    %v = call i64 @difference(i64 73, i64 28)
    ret i64 %v
}
"#,
            false,
        );
        let callee = compile(
            "define i64 @difference(i64 %left, i64 %right) { entry: %v = sub i64 %left, %right ret i64 %v }",
            true,
        );
        let mut jit = JitLoader::from_context(context(false));
        let mut link = jit.link_session();
        link.add(caller).unwrap();
        link.add(callee).unwrap();
        link.finish().unwrap();
        let function = jit.bind::<extern "C" fn() -> i64>("entry").unwrap();
        assert!(function.is_host_compatible());
        // SAFETY: 两个模块均为本机纯整数函数，链接和宿主契约已校验，loader 保活。
        assert_eq!(unsafe { function.call() }, 45);
        let callee = jit
            .bind::<extern "C" fn(i64, i64) -> i64>("difference")
            .unwrap();
        assert!(
            callee.is_host_compatible(),
            "loader 也须独立重算另一目录产生的计划"
        );
    }
}
