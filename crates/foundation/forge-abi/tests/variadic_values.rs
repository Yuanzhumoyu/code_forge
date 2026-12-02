//! 变参协议值由池顺序和真实落点计算，与指针宽度、文件种类及编码编号分离。
use forge_abi::*;
use forge_ir::{PReg, RegClass, RegRegion, RegStorage, RegTopology};
use std::sync::Arc;

struct Target {
    pointer: u32,
    pinned: Option<u32>,
}

#[path = "variadic_values/wide.rs"]
mod wide;
impl AbiTarget for Target {
    fn isa_name(&self) -> &str {
        "protocol"
    }
    fn pointer_layout(&self) -> TyView {
        let mut ty = TyView::ptr(self.pointer);
        ty.align = self.pointer.next_power_of_two();
        ty
    }
    fn reg_count(&self) -> u32 {
        9
    }
    fn reg_name(&self, index: u32) -> Option<String> {
        (index < 9).then(|| format!("p{index}"))
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        name.strip_prefix('p')?
            .parse::<u32>()
            .ok()
            .filter(|i| *i < 9)
    }
    fn reg_class(&self, index: u32) -> RegClass {
        match index {
            0 | 1 => RegClass::GPR(16),
            2 => RegClass::FPR(16),
            3 => RegClass::VEC(16),
            4 => RegClass::KReg(8),
            5 => RegClass::VEC(24),
            6 => RegClass::FPR(32),
            7 => RegClass::GPR(8),
            8 => RegClass::KReg(16),
            _ => unreachable!(),
        }
    }
    fn reg_slot(&self, index: u32) -> u32 {
        [17, 3, 51, 99, 5, 27, 51, 41, 11][index as usize]
    }
    fn pinned(&self, index: u32) -> bool {
        self.pinned == Some(index)
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..9).filter(|i| !self.pinned(*i)).collect()
    }
    fn register_topology(&self) -> RegTopology {
        RegTopology::new((0..9).map(|i| {
            let class = self.reg_class(i);
            let region = RegRegion::new(if i == 6 { 2 } else { i }, 0, u32::from(class.bits()));
            (
                PReg::new(self.reg_slot(i), class),
                RegStorage::new(region, region),
            )
        }))
        .unwrap()
    }
}

fn registry() -> AbiRegistry {
    let mut registry = AbiRegistry::new();
    registry
        .insert_rules_toml(
            r#"
name = 'protocol'
position = 'by_class'
int_pool = 'int'
stack_align = 4
stack = { slot_bytes = 2, first_offset_slots = 0 }
classify = [
  { when = { kind = 'int' }, do = { direct = { pool = 'int', slots = 'register' } } },
  { when = { kind = 'float' }, do = { direct = { pool = 'fp' } } },
  { when = { kind = 'vector' }, do = { direct = { pool = 'vec' } } },
]
fallback = { stack = {} }
hidden = { va_list = 'win64_stack', variadic = [
  { pool = 'meta', slot = 0, carrier = { integer = { bits = 8 } }, value = { kind = 'register_count', pool = 'observed' } },
  { pool = 'meta', slot = 1, carrier = { integer = { bits = 24 } }, value = { kind = 'register_span', pool = 'observed' } },
  { pool = 'meta', slot = 2, carrier = { integer = { bits = 8 } }, value = { kind = 'argument_count', unnamed = true } },
  { pool = 'meta', slot = 3, carrier = { integer = { bits = 16 } }, value = { kind = 'constant', bytes = [1, 128] } },
] }
"#,
        )
        .unwrap();
    registry
        .insert_binding_toml(
            r#"
isa = 'protocol'
conv = 'protocol'
[pools]
int = ['p0', 'p1']
fp = ['p2']
vec = ['p3']
observed = ['p3', 'p1', 'p0', 'p6']
meta = ['p4', 'p5', 'p7', 'p8']
"#,
        )
        .unwrap();
    registry
}

fn signature() -> Signature {
    Signature::new(
        vec![
            ("pair".into(), TyView::int(4, 2)),
            (
                "f".into(),
                TyView::float(forge_ir::ir::types::FloatFmt::F16, 2, 2),
            ),
        ],
        None,
    )
    .variadic(1)
}

#[test]
fn counts_pairs_alias_views_and_sparse_slots_without_using_pointer_width() {
    for pointer in [1, 2, 3, 4, 8] {
        let target = Target {
            pointer,
            pinned: None,
        };
        let plan = registry().plan(&target, "protocol", &signature()).unwrap();
        assert!(matches!(plan.args[0].place, Placement::RegPair { .. }));
        let values = &plan.hidden.variadic;
        assert_eq!(
            values.iter().map(|m| m.bytes.clone()).collect::<Vec<_>>(),
            [vec![3], vec![4, 0, 0], vec![1], vec![1, 128]]
        );
        assert_eq!(
            values.iter().map(|m| m.carrier.bits()).collect::<Vec<_>>(),
            [8, 24, 8, 16]
        );
        assert_eq!(values[0].reg.preg(), PReg::new(5, RegClass::KReg(8)));
        assert_eq!(values[1].reg.preg(), PReg::new(27, RegClass::VEC(24)));
    }
}

#[test]
fn unused_pools_are_zero_and_nonvariadic_calls_have_no_protocol_values() {
    let target = Target {
        pointer: 2,
        pinned: None,
    };
    let registry = registry();
    let mut sig = Signature::new(vec![], None);
    assert!(
        registry
            .plan(&target, "protocol", &sig)
            .unwrap()
            .hidden
            .variadic
            .is_empty()
    );
    sig = sig.variadic(0);
    let p = registry.plan(&target, "protocol", &sig).unwrap();
    assert_eq!(
        p.hidden
            .variadic
            .iter()
            .map(|m| m.bytes.clone())
            .collect::<Vec<_>>(),
        [vec![0], vec![0, 0, 0], vec![0], vec![1, 128]]
    );
}

struct Reorder;
impl AbiHooks for Reorder {
    fn adjust_plan(&self, plan: &mut AbiPlan) {
        // 浮点落点换到观测池的第一个位置；其余两肢保持在后两个位置。
        plan.args[1].place = Placement::Reg {
            reg: RegRef::new(3, 99, RegClass::VEC(16), "p3"),
            ext: Extension::None,
            purpose: Purpose::Normal,
        };
    }
}

#[test]
fn final_hook_locations_determine_the_protocol_values() {
    let target = Target {
        pointer: 4,
        pinned: None,
    };
    let mut registry = registry();
    registry.insert_hooks("protocol", Arc::new(Reorder));
    let plan = registry.plan(&target, "protocol", &signature()).unwrap();
    assert_eq!(
        plan.hidden
            .variadic
            .iter()
            .map(|m| m.bytes.clone())
            .collect::<Vec<_>>(),
        [vec![3], vec![3, 0, 0], vec![1], vec![1, 128]]
    );
}

#[test]
fn invalid_destinations_counts_and_overlapping_observation_slots_are_rejected() {
    use forge_abi::rules::VariadicSource;
    let target = Target {
        pointer: 2,
        pinned: None,
    };
    for mutation in 0..6 {
        let mut registry = registry();
        let mut rule = registry.rules("protocol").unwrap().clone();
        match mutation {
            0 => rule.hidden.variadic[0].carrier = Carrier::Integer { bits: 16 },
            1 => rule.hidden.variadic[0].value = VariadicSource::Constant { bytes: vec![0, 1] },
            2 => rule.hidden.variadic[0].slot = 99,
            3 => rule.hidden.variadic[1].slot = 0,
            4 => {
                rule.hidden.variadic[0].value = VariadicSource::RegisterCount {
                    pool: "missing".into(),
                }
            }
            5 => {
                let mut binding = registry.binding("protocol", "protocol").unwrap().clone();
                binding
                    .pools
                    .get_mut("observed")
                    .unwrap()
                    .push(forge_abi::RegSelector::Name("p2".into()));
                registry.insert_binding(binding).unwrap();
            }
            _ => unreachable!(),
        }
        if mutation == 1 {
            assert!(
                registry.insert_rules(rule).is_err(),
                "常量容量在规则入口校验"
            );
            continue;
        }
        registry.insert_rules(rule).unwrap();
        assert!(
            registry.plan(&target, "protocol", &signature()).is_err(),
            "mutation {mutation}"
        );
    }
    let target = Target {
        pinned: Some(4),
        ..target
    };
    assert!(registry().plan(&target, "protocol", &signature()).is_err());
}

#[test]
fn obsolete_pool_only_declarations_are_rejected() {
    for old in ["va_meta_pool", "va_len_pool"] {
        let source = format!(
            "name='old'\nint_pool='int'\nstack_align=4\nstack={{slot_bytes=4}}\nhidden={{{old}='meta'}}"
        );
        assert!(AbiRules::from_toml(&source).is_err());
    }
}

struct Corrupt(u8);
impl AbiHooks for Corrupt {
    fn adjust_plan(&self, plan: &mut AbiPlan) {
        match self.0 {
            0 => plan.hidden.variadic.clear(),
            1 => plan.hidden.variadic[0].carrier = Carrier::Integer { bits: 16 },
            2 => plan.hidden.variadic[0].reg.slot += 1,
            3 => {
                plan.args[1].place = Placement::Reg {
                    reg: RegRef::new(4, 5, RegClass::KReg(8), "p4"),
                    ext: Extension::None,
                    purpose: Purpose::Normal,
                }
            }
            4 => plan.hidden.variadic[0].bytes = vec![255],
            _ => unreachable!(),
        }
    }
}

#[test]
fn hooks_cannot_remove_protocol_obligations_or_create_input_conflicts() {
    let target = Target {
        pointer: 2,
        pinned: None,
    };
    for mutation in 0..5 {
        let mut registry = registry();
        registry.insert_hooks("protocol", Arc::new(Corrupt(mutation)));
        let plan = registry.plan(&target, "protocol", &signature());
        if mutation == 4 {
            assert_eq!(
                plan.unwrap().hidden.variadic[0].bytes,
                vec![3],
                "值必须按最终物理输入重算"
            );
        } else {
            assert!(plan.is_err(), "mutation {mutation}");
        }
    }
}
