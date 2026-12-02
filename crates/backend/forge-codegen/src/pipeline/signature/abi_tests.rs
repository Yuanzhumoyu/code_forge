//! 请求类型和 IR 类型独立构造，验证绑定复用目标布局和真实 ABI 规则。
use super::{JitSigShape, JitType, abi};
use crate::pipeline::abi_target::plan_for_shapes;
use forge_abi::{AbiBinding, AbiRules, AbiTarget, Signature, TyView};
use forge_ir::{DataLayout, Endianness, RegClass};
use forge_isa_runtime::machine::call_plan::CallRequest;

struct Narrow {
    register: u8,
    pointer: u32,
}
impl AbiTarget for Narrow {
    fn register_topology(&self) -> forge_ir::RegTopology {
        // 此测试机器的每个目录项是独立资源；编号相同不表示跨文件别名。
        forge_ir::RegTopology::new((0..self.reg_count()).map(|i| {
            let class = self.reg_class(i);
            let region = forge_ir::RegRegion::new(i, 0, u32::from(class.bits()));
            (
                forge_ir::PReg::new(self.reg_slot(i), class),
                forge_ir::RegStorage::new(region, region),
            )
        }))
        .unwrap()
    }
    fn pointer_layout(&self) -> TyView {
        TyView::ptr(self.pointer)
    }
    fn isa_name(&self) -> &str {
        "narrow"
    }
    fn reg_count(&self) -> u32 {
        8
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        Some(format!("r{i}"))
    }
    fn reg_class(&self, _: u32) -> RegClass {
        RegClass::GPR(u16::from(self.register) * 8)
    }
    fn reg_slot(&self, i: u32) -> u32 {
        i
    }
    fn reg_index(&self, _: &str) -> Option<u32> {
        None
    }
    fn pinned(&self, _: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..8).collect()
    }
}

#[test]
fn narrow_jit_carriers_follow_register_capacity_not_pointer_or_host_width() {
    let rules = AbiRules::from_toml(
        r#"
name = "narrow"
stack_align = 1
stack = { slot_bytes = 1, first_offset_slots = 0 }
classify = [{ when = { kind = "int" }, do = { direct = { pool = "int", slots = "register" } } }]
ret_classify = [{ when = { kind = "int" }, do = { direct = { pool = "int", slots = "register" } } }]
"#,
    )
    .unwrap();
    let binding = AbiBinding::from_toml(
        r#"
isa = "narrow"
conv = "narrow"
[pools]
int = [3, 1, 6, 0, 4, 2, 5, 7]
"#,
    )
    .unwrap();
    for register in [1, 2, 4, 8] {
        for pointer in [1, 2, 4, 8] {
            for endianness in [Endianness::Little, Endianness::Big] {
                let target = Narrow { register, pointer };
                let bits = u32::from(register) * 24 - 8;
                let source = JitSigShape {
                    params: vec![JitType::Int { bits }],
                    returns: vec![JitType::Int { bits }],
                    variadic: false,
                };
                let mut layout = DataLayout {
                    endianness,
                    ..Default::default()
                };
                layout.pointer_layout.insert(0, (pointer, pointer));
                let ty = abi::view(&source.params[0], &layout).unwrap();
                let plan = forge_abi::plan_fn(
                    &target,
                    &rules,
                    &binding,
                    &Signature::new(vec![("value".into(), ty.clone())], Some(ty)),
                    None,
                )
                .unwrap();
                let shape = abi::shape(&source, &plan).unwrap();
                let count = bits.div_ceil(u32::from(register) * 8) as usize;
                assert_eq!(
                    shape.params,
                    vec![
                        JitType::Int {
                            bits: u32::from(register) * 8
                        };
                        count
                    ]
                );
                assert_eq!(shape.returns, shape.params);
                let mut changed = plan.clone();
                changed.args[0].parts[0].offset += 1;
                assert!(
                    !plan.same_call_contract(&changed),
                    "相同类型也不能掩盖字节落点错误"
                );
            }
        }
    }
}

#[test]
fn jit_wide_integer_shape_uses_the_requested_convention() {
    let registry = forge_abi::builtin::registry().unwrap();
    let machine = crate::arch::x86::TargetMachine::new();
    for pointer in [1, 2, 4, 8] {
        let mut layout = DataLayout::default();
        layout.pointer_layout.insert(0, (pointer, pointer));
        let source = JitSigShape {
            params: vec![JitType::Int { bits: 128 }],
            returns: vec![JitType::Int { bits: 128 }],
            variadic: false,
        };
        let wide = abi::view(&source.params[0], &layout).unwrap();
        for conv in ["win64", "sysv64"] {
            let plan = plan_for_shapes(
                &machine,
                &registry,
                &CallRequest::new(conv, TyView::ptr(pointer))
                    .args([wide.clone()])
                    .rets([wide.clone()]),
            )
            .unwrap();
            let shape = abi::shape(&source, &plan).unwrap();
            if conv == "win64" {
                assert_eq!(shape.params, vec![JitType::Ptr { addr_space: 0 }]);
                assert_eq!(
                    shape.returns,
                    vec![JitType::Vector {
                        elem: Box::new(JitType::Int { bits: 8 }),
                        lanes: 16
                    }]
                );
            } else {
                assert_eq!(shape.params, vec![JitType::Int { bits: 64 }; 2]);
                assert_eq!(shape.returns, shape.params);
            }
        }
    }
}

#[test]
fn jit_layout_preserves_narrow_pointer_and_integer_alignment() {
    let mut layout = DataLayout::default();
    layout.pointer_layout.insert(0, (4, 2));
    layout.integer_alignments.insert(64, 4);
    let object = JitType::Struct {
        size: 12,
        align: 4,
        packed: false,
        fields: vec![JitType::Ptr { addr_space: 0 }, JitType::Int { bits: 64 }],
    };
    let view = abi::view(&object, &layout).unwrap();
    let fields = view.scalar_fields().unwrap();
    assert_eq!(fields[0].ty, TyView::new(4, 2, forge_abi::TyKind::Ptr));
    assert_eq!(fields[1].offset, 4);
    assert_eq!(fields[1].ty, TyView::int(8, 4));
    assert!(abi::view(&object, &DataLayout::default()).is_err());
    assert!(
        abi::view(
            &JitType::Array {
                elem: Box::new(object),
                len: u64::MAX
            },
            &layout
        )
        .is_err()
    );
}
