//! 宽常量、统计值与物理文件独立；不把协议对象缩成宿主整数。
use super::*;

struct WideTarget {
    pointer: u32,
    class: RegClass,
}
impl AbiTarget for WideTarget {
    fn isa_name(&self) -> &str {
        "wide_protocol"
    }
    fn pointer_layout(&self) -> TyView {
        TyView::ptr(self.pointer)
    }
    fn reg_count(&self) -> u32 {
        1
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        (i == 0).then(|| "protocol".into())
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        (name == "protocol").then_some(0)
    }
    fn reg_class(&self, _: u32) -> RegClass {
        self.class
    }
    fn reg_slot(&self, _: u32) -> u32 {
        37
    }
    fn pinned(&self, _: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        vec![0]
    }
    fn register_topology(&self) -> RegTopology {
        let range = RegRegion::new(7, 0, u32::from(self.class.bits()));
        RegTopology::new([(PReg::new(37, self.class), RegStorage::new(range, range))]).unwrap()
    }
}

fn registry(carrier: Carrier, bytes: Vec<u8>) -> AbiRegistry {
    let mut registry = AbiRegistry::new();
    let mut rules = AbiRules::from_toml("name='wide'\nstack_align=1\nstack={slot_bytes=1}\nfallback={stack={}}\nhidden={va_list='win64_stack'}").unwrap();
    rules.hidden.variadic.push(rules::VariadicRule {
        pool: "protocol".into(),
        slot: 0,
        carrier,
        value: rules::VariadicSource::Constant { bytes },
    });
    registry.insert_rules(rules).unwrap();
    registry
        .insert_binding_toml("isa='wide_protocol'\nconv='wide'\n[pools]\nprotocol=[0]")
        .unwrap();
    registry
}

#[test]
fn complete_bit_patterns_survive_all_files_and_narrow_pointers() {
    for bits in [8u16, 16, 24, 32, 64, 128, 256, 4096, 65528] {
        for pointer in [1, 2, 4, 8] {
            for class in [
                RegClass::GPR(bits),
                RegClass::FPR(bits),
                RegClass::VEC(bits),
                RegClass::KReg(bits),
            ] {
                let target = WideTarget { pointer, class };
                for carrier in [
                    Carrier::Integer { bits: bits.into() },
                    Carrier::Float {
                        format: forge_ir::ir::types::FloatFmt::new(3, bits - 4),
                    },
                    Carrier::Vector { bits: bits.into() },
                ] {
                    let bytes: Vec<u8> = (0..bits / 8)
                        .map(|i| (i as u8).wrapping_mul(7).wrapping_add(0x81))
                        .collect();
                    let registry = registry(carrier, bytes.clone());
                    let plan = registry
                        .plan(&target, "wide", &Signature::new(vec![], None).variadic(0))
                        .unwrap();
                    assert_eq!(plan.hidden.variadic[0].bytes, bytes);
                    assert_eq!(plan.hidden.variadic[0].carrier, carrier);
                }
            }
        }
    }
}

#[test]
fn constants_and_counts_zero_extend_to_the_declared_object() {
    let target = WideTarget {
        pointer: 2,
        class: RegClass::VEC(256),
    };
    let mut registry = registry(Carrier::Vector { bits: 256 }, vec![0x80]);
    let sig = Signature::new(vec![("first".into(), TyView::int(1, 1))], None).variadic(0);
    let mut expected = vec![0; 32];
    expected[0] = 0x80;
    assert_eq!(
        registry
            .plan(&target, "wide", &sig)
            .unwrap()
            .hidden
            .variadic[0]
            .bytes,
        expected
    );
    let mut rules = registry.rules("wide").unwrap().clone();
    rules.hidden.variadic[0].value = rules::VariadicSource::ArgumentCount { unnamed: true };
    registry.insert_rules(rules).unwrap();
    expected[0] = 1;
    assert_eq!(
        registry
            .plan(&target, "wide", &sig)
            .unwrap()
            .hidden
            .variadic[0]
            .bytes,
        expected
    );
}

#[test]
fn bad_patterns_and_old_numeric_schema_are_rejected() {
    for field in [
        "bits=128,value={kind='constant',value=7}",
        "carrier={vector={bits=128}},value={kind='constant',value=7}",
        "carrier={vector={bits=128}},value={kind='constant',bytes=[]}",
        "carrier={vector={bits=8}},value={kind='constant',bytes=[1,0]}",
        "carrier={integer={bits=8}},value={kind='constant',bytes=[256]}",
        "carrier={integer={bits=8}},value={kind='constant',bytes=[-1]}",
        "carrier={integer={bits=7}},value={kind='constant',bytes=[1]}",
        "carrier={float={bits=64}},value={kind='constant',bytes=[1]}",
        "carrier={float={format={exp_bits=0,mant_bits=7}}},value={kind='constant',bytes=[1]}",
        "carrier={float={format={exp_bits=255,mant_bits=65535}}},value={kind='constant',bytes=[1]}",
    ] {
        let mut registry = AbiRegistry::new();
        assert!(registry.insert_rules_toml(&format!("name='bad'\nstack_align=1\nstack={{slot_bytes=1}}\nhidden={{variadic=[{{pool='protocol',{field}}}]}}" )).is_err(),"{field}");
    }
    let target = WideTarget {
        pointer: 2,
        class: RegClass::FPR(64),
    };
    let registry = registry(Carrier::Vector { bits: 128 }, vec![0x80; 16]);
    assert!(
        registry
            .plan(&target, "wide", &Signature::new(vec![], None).variadic(0))
            .is_err()
    );
}

#[test]
fn float_protocol_schema_roundtrips_exact_format() {
    for format in [
        forge_ir::ir::types::FloatFmt::F16,
        forge_ir::ir::types::FloatFmt::BF16,
        forge_ir::ir::types::FloatFmt::new(7, 16),
    ] {
        let carrier = Carrier::Float { format };
        let text = toml::to_string(&carrier).unwrap();
        assert_eq!(toml::from_str::<Carrier>(&text).unwrap(), carrier);
        let registry = registry(carrier, vec![0xa5]);
        let target = WideTarget {
            pointer: 2,
            class: RegClass::FPR(32),
        };
        assert_eq!(
            registry
                .plan(&target, "wide", &Signature::new(vec![], None).variadic(0))
                .unwrap()
                .hidden
                .variadic[0]
                .carrier,
            carrier
        );
    }
}

struct ChangeCarrier;
impl AbiHooks for ChangeCarrier {
    fn adjust_plan(&self, plan: &mut AbiPlan) {
        plan.hidden.variadic[0].carrier = Carrier::Integer { bits: 128 };
    }
}

#[test]
fn hook_cannot_replace_a_carrier_even_when_its_width_is_unchanged() {
    let target = WideTarget {
        pointer: 4,
        class: RegClass::KReg(128),
    };
    let mut registry = registry(Carrier::Vector { bits: 128 }, vec![0x80; 16]);
    registry.insert_hooks("wide", Arc::new(ChangeCarrier));
    assert!(
        registry
            .plan(&target, "wide", &Signature::new(vec![], None).variadic(0))
            .is_err()
    );
}
