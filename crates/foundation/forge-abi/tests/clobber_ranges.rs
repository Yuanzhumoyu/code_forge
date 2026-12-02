//! 保存义务与实际可分配视图独立，ABI 编号不参与物理冲突判定。
use forge_abi::{AbiTarget, Signature, TyView};
use forge_ir::{PReg, RegClass};

struct Target(u16);
impl AbiTarget for Target {
    fn register_topology(&self) -> forge_ir::RegTopology {
        forge_ir::RegTopology::new(self.allocatable_views().into_iter().map(|p| {
            let file = if matches!(p.class, RegClass::KReg(_)) {
                1
            } else {
                0
            };
            let region = forge_ir::RegRegion::new(file, 0, u32::from(p.class.bits()));
            (p, forge_ir::RegStorage::new(region, region))
        }))
        .unwrap()
    }
    fn pointer_layout(&self) -> TyView {
        TyView::ptr(2)
    }
    fn isa_name(&self) -> &str {
        "range_probe"
    }
    fn reg_count(&self) -> u32 {
        900
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        (i == 807).then(|| "saved".into())
    }
    fn reg_index(&self, n: &str) -> Option<u32> {
        (n == "saved").then_some(807)
    }
    fn reg_class(&self, _: u32) -> RegClass {
        RegClass::GPR(self.0)
    }
    fn reg_slot(&self, _: u32) -> u32 {
        23
    }
    fn pinned(&self, _: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        vec![807]
    }
    fn allocatable_views(&self) -> Vec<PReg> {
        vec![
            PReg::new(23, RegClass::GPR(self.0)),
            PReg::new(23, RegClass::GPR(self.0 * 2)),
            PReg::new(23, RegClass::KReg(self.0)),
        ]
    }
}

#[test]
fn narrow_saves_only_remove_the_preserved_bits() {
    for bits in [8, 16, 32, 64] {
        let mut registry = forge_abi::AbiRegistry::new();
        registry
            .insert_rules_toml(
                r#"
name = "range_probe"
stack_align = 1
stack = { slot_bytes = 1, first_offset_slots = 0 }
fallback = "ignore"
callee_saved = { pools = ["saved"] }
"#,
            )
            .unwrap();
        registry
            .insert_binding_toml(
                r#"
isa = "range_probe"
conv = "range_probe"
pools = { saved = ["saved"] }
"#,
            )
            .unwrap();
        let plan = registry
            .plan(&Target(bits), "range_probe", &Signature::new(vec![], None))
            .unwrap();
        assert_eq!(plan.clobbers.len(), 2);
        let changed = |class| {
            plan.clobbers.iter().any(|c| {
                Target(bits)
                    .register_topology()
                    .affects(c.physical(), PReg::new(23, class))
            })
        };
        assert!(!changed(RegClass::GPR(bits)));
        assert!(changed(RegClass::GPR(bits * 2)));
        assert!(changed(RegClass::KReg(bits)));
        assert_eq!(
            (plan.clobbers[0].start, plan.clobbers[0].end),
            (bits, bits * 2)
        );
        assert!(plan.to_text().contains(&format!("[{bits}..{}]", bits * 2)));
        struct Invalid;
        impl forge_abi::AbiHooks for Invalid {
            fn adjust_plan(&self, plan: &mut forge_abi::AbiPlan) {
                plan.clobbers[0].start = 0;
            }
        }
        registry.insert_hooks("range_probe", std::sync::Arc::new(Invalid));
        assert!(
            registry
                .plan(&Target(bits), "range_probe", &Signature::new(vec![], None))
                .unwrap_err()
                .to_string()
                .contains("保存义务重叠")
        );
    }
}
