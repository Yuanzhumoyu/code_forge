//! 资源条件不能依赖寄存器文件、指针宽度或“第一个可用槽”的猜测。
use super::*;

#[test]
fn failed_pair_probe_preserves_other_pool_across_independent_layouts() {
    for pointer_bytes in [1, 2, 4, 8] {
        for width in [1u16, 2, 4, 8] {
            for float in [false, true] {
                for reverse in [false, true] {
                    let target = Target {
                        widths: [width; 4],
                        float,
                        pointer_bytes,
                    };
                    let (lo, hi) = if reverse {
                        ("used", "free")
                    } else {
                        ("free", "used")
                    };
                    let rules = AbiRules::from_toml(&format!(r#"
name = 'width_probe'
stack_align = 1
stack = {{ slot_bytes = 1 }}
classify = [
  {{ when = {{ kind = 'int' }}, do = {{ direct = {{ pool = 'used' }} }} }},
  {{ when = {{ fields = [{{ kind = 'int' }}] }}, do = {{ direct = {{ pool = 'free', mapping = 'fields' }} }} }},
  {{ when = {{ fields = [{{ kind = 'int' }}, {{ kind = 'int' }}] }}, requires_registers = true, do = {{ pair = {{ lo = '{lo}', hi = '{hi}', mapping = 'fields' }} }} }},
  {{ when = {{ kind = 'aggregate' }}, do = {{ direct = {{ pool = 'backup', slots = 'register' }} }} }},
]
"#)).unwrap();
                    let binding = AbiBinding::from_toml("isa='width_probe'\nconv='width_probe'\npools={used=[1],free=[0],backup=[2,3]}").unwrap();
                    let ty = TyView::int(u32::from(width), u32::from(width));
                    let sig = Signature::new(
                        vec![
                            ("prefix".into(), ty.clone()),
                            (
                                "pair".into(),
                                TyView::agg(u32::from(width), vec![ty.clone(); 2]),
                            ),
                            ("tail".into(), TyView::agg(u32::from(width), vec![ty])),
                        ],
                        None,
                    );
                    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                    assert_eq!(
                        plan.args[1]
                            .place
                            .reg_refs()
                            .map(|r| r.index)
                            .collect::<Vec<_>>(),
                        [2, 3]
                    );
                    assert_eq!(plan.args[2].place.reg_refs().next().unwrap().index, 0);
                    assert_eq!(
                        plan.args[1]
                            .parts
                            .iter()
                            .map(|part| (part.offset, part.size))
                            .collect::<Vec<_>>(),
                        [(0, u32::from(width)), (u32::from(width), u32::from(width))]
                    );
                }
            }
        }
    }
}

#[test]
fn resource_probe_obeys_shared_position_and_alignment_without_consuming_it() {
    let target = Target {
        widths: [4; 4],
        float: false,
        pointer_bytes: 2,
    };
    let rules = AbiRules::from_toml(r#"
name = 'width_probe'
position = 'by_position'
stack_align = 1
stack = { slot_bytes = 1 }
classify = [
  { when = { kind = 'aggregate' }, requires_registers = true, do = { direct = { pool = 'short', slots = 2, start_align = { slots = 2 } } } },
  { when = { kind = 'aggregate' }, do = { direct = { pool = 'long', slots = 2 } } },
  { when = { kind = 'int' }, do = { direct = { pool = 'long' } } },
]
"#).unwrap();
    let binding = AbiBinding::from_toml(
        "isa='width_probe'\nconv='width_probe'\npools={short=[0,1,2],long=[0,1,2,3]}",
    )
    .unwrap();
    let sig = Signature::new(
        vec![
            ("prefix".into(), TyView::int(4, 4)),
            ("pair".into(), TyView::agg(4, vec![TyView::int(4, 4); 2])),
            ("tail".into(), TyView::int(4, 4)),
        ],
        None,
    );
    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
    assert_eq!(
        plan.args[1]
            .place
            .reg_refs()
            .map(|r| r.index)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(plan.args[2].place.reg_refs().next().unwrap().index, 3);
}

#[test]
fn invalid_resource_conditions_and_field_patterns_fail_at_rule_boundary() {
    for source in [
        "classify=[{when={kind='int'},requires_registers=true,do='ignore'}]",
        "classify=[{when={fields=[]},do='ignore'}]",
        "classify=[{when={fields=[{kind='typo'}]},do='ignore'}]",
        "classify=[{when={fields=[{fields=[{kind='int'}]}]},do='ignore'}]",
    ] {
        let rules = AbiRules::from_toml(&format!("name='invalid'\n{source}")).unwrap();
        assert!(rules.validate().is_err(), "{source}");
    }
    // 声明有位置却无法容纳字段是绑定错误，不能伪装成耗尽而走 fallback。
    let rules = AbiRules::from_toml("name='width_probe'\nclassify=[{when={kind='aggregate'},requires_registers=true,do={direct={pool='short',mapping='fields'}}}]\nfallback='ignore'").unwrap();
    let target = Target {
        widths: [1; 4],
        float: false,
        pointer_bytes: 4,
    };
    let binding =
        AbiBinding::from_toml("isa='width_probe'\nconv='width_probe'\npools={short=[0]}").unwrap();
    let sig = Signature::new(
        vec![("wide".into(), TyView::agg(2, vec![TyView::int(2, 2)]))],
        None,
    );
    assert!(forge_abi::plan_fn(&target, &rules, &binding, &sig, None).is_err());
}
