use super::*;
use crate::plan::VaAggregateArgRule;

#[test]
fn homogeneous_saved_slots_and_cursor_contract_are_independent() {
    let int = crate::VaArgRule {
        slot_placement: Default::default(),
        overflow_placement: Default::default(),
        cursor: 0,
        base: Some(3),
        overflow: Some(2),
        limit: 0,
        signed_limit: true,
        step: 4,
        overflow_step: 4,
        cursor_origin: 0,
        cursor_counts_down: true,
        passing: Default::default(),
        align: Default::default(),
    };
    let area = crate::VaArea {
        shape: Some("external-homogeneous".into()),
        size: 32,
        align: 8,
        stack_only: false,
        save_contiguous: false,
        start: crate::VaStart {
            int_slots: 0,
            float_slots: 0,
            stack_bytes: 0,
        },
        fields: [(0, 4), (4, 4), (8, 8), (16, 8), (24, 8)]
            .into_iter()
            .enumerate()
            .map(|(i, (offset, size))| crate::VaField {
                name: format!("field-{i}"),
                offset,
                size,
            })
            .collect(),
        save: Some(crate::VaSaveArea {
            size: 96,
            align: 8,
            frame_offset: None,
            slots: vec![],
        }),
        stack_operands: vec![],
        arg_rules: crate::VaArgRules {
            int,
            float: crate::VaArgRule {
                cursor: 1,
                base: Some(4),
                step: 8,
                ..int
            },
            aggregate: Some(VaAggregateArgRule::Homogeneous {
                vector_bytes: vec![],
                placement: crate::plan::SlotPlacement::Start,
                max_members: 7,
                indirect_above: 37,
            }),
        },
    };
    // 同质策略不继承 SysV eightbyte 的 8/16 保存槽要求。
    validate_va("external", &area, i32::MAX as u32).unwrap();
    let mut positive = area.clone();
    for rule in [&mut positive.arg_rules.int, &mut positive.arg_rules.float] {
        rule.signed_limit = false;
        rule.cursor_counts_down = false;
        rule.limit = 96;
    }
    validate_va("external", &positive, i32::MAX as u32).unwrap();
    for invalid in 0..4 {
        let mut bad = area.clone();
        match invalid {
            0 => bad.arg_rules.int.signed_limit = false,
            1 => bad.arg_rules.float.signed_limit = false,
            2 => {
                bad.arg_rules.aggregate = Some(VaAggregateArgRule::Homogeneous {
                    vector_bytes: vec![],
                    placement: crate::plan::SlotPlacement::Start,
                    max_members: 0,
                    indirect_above: 37,
                })
            }
            _ => {
                bad.arg_rules.aggregate = Some(VaAggregateArgRule::Homogeneous {
                    vector_bytes: vec![],
                    placement: crate::plan::SlotPlacement::Start,
                    max_members: 7,
                    indirect_above: 0,
                })
            }
        }
        assert!(
            validate_va("external", &bad, i32::MAX as u32).is_err(),
            "invalid={invalid}"
        );
    }
}
