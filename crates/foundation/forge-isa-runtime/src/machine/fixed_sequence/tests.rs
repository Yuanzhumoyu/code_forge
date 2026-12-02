//! 边界依赖、目标视图、辅助调用契约与失败时的包完整性。
#![cfg(test)]
use super::super::lowering::InstPacket;
use super::*;
use forge_ir::{Block, RegClass, XReg};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TestInst {
    uses: Vec<PReg>,
    defs: Vec<PReg>,
    call: bool,
    branch: bool,
    ret: bool,
    targets: usize,
    clobbers: Vec<RegClobber>,
}
impl MachineInst for TestInst {
    fn operands(&self) -> SmallVec<[InstOperand; 4]> {
        self.uses
            .iter()
            .map(|r| (r, OperandRole::Use))
            .chain(self.defs.iter().map(|r| (r, OperandRole::Def)))
            .enumerate()
            .map(|(field, (&reg, role))| InstOperand {
                field: field as u8,
                slot: Some(reg.num),
                class: Some(reg.class),
                constraint: OperandConstraint::Any,
                role,
                settable: true,
            })
            .collect()
    }
    fn is_call(&self) -> bool {
        self.call
    }
    fn is_branch(&self) -> bool {
        self.branch
    }
    fn branch_targets(&self) -> SmallVec<[Block; 2]> {
        (0..self.targets).map(|_| Block::new(0)).collect()
    }
    fn is_ret(&self) -> bool {
        self.ret
    }
    fn clobbers(&self) -> &[RegClobber] {
        &self.clobbers
    }
}
fn instruction(uses: &[PReg], defs: &[PReg]) -> TestInst {
    TestInst {
        uses: uses.into(),
        defs: defs.into(),
        call: false,
        branch: false,
        ret: false,
        targets: 0,
        clobbers: vec![],
    }
}

#[test]
fn boundary_keeps_complete_target_views_and_internal_dependencies() {
    let a = PReg::new(71, RegClass::GPR(16));
    let b = PReg::new(93, RegClass::GPR(16));
    let alias = PReg::new(93, RegClass::GPR(8));
    let f = PReg::new(93, RegClass::FPR(100));
    let sequence = FixedSequence::new(
        vec![instruction(&[a], &[b]), instruction(&[b, alias, f], &[a])],
        None,
        vec![],
    )
    .unwrap();
    let operands = sequence.operands();
    assert_eq!(
        operands
            .iter()
            .filter(|o| o.role == OperandRole::Use)
            .map(|o| o.constraint)
            .collect::<Vec<_>>(),
        [
            OperandConstraint::Fixed(a),
            OperandConstraint::Fixed(alias),
            OperandConstraint::Fixed(f)
        ]
    );
    assert_eq!(
        sequence.clobbers(),
        [RegClobber::All(b), RegClobber::All(a)]
    );
    assert!(operands.iter().all(|o| !o.settable));
    assert!(
        operands
            .windows(2)
            .all(|p| p[0].role != OperandRole::Def || p[1].role != OperandRole::Use)
    );
}

#[test]
fn calls_require_explicit_contract_including_empty_preservation_set() {
    let mut call = instruction(&[], &[]);
    call.call = true;
    assert!(FixedSequence::new(vec![call.clone()], None, vec![]).is_err());
    let preserved = FixedSequence::new(vec![call.clone()], Some(vec![]), vec![]).unwrap();
    assert_eq!(preserved.call_clobbers(), Some([].as_slice()));
    assert!(preserved.is_call() && preserved.has_side_effects());
    let bits = RegClobber::Bits {
        reg: PReg::new(80, RegClass::VEC(100)),
        start: 16,
        end: 100,
    };
    let sequence = FixedSequence::new(vec![call], Some(vec![bits]), vec![]).unwrap();
    assert_eq!(sequence.call_clobbers(), Some([bits].as_slice()));
    assert!(FixedSequence::new(vec![instruction(&[], &[])], Some(vec![]), vec![]).is_err());
}

#[test]
fn bundle_rejects_virtual_bindings_and_invalid_ranges_without_mutation() {
    let mut packet = InstPacket::new();
    packet.push_inst(instruction(&[], &[PReg::new(5, RegClass::GPR(16))]));
    packet.map_reg_field(XReg::new(40, RegClass::GPR(16)), 0, 0, true);
    let before = packet.insts.clone();
    let bindings = packet.inst_ops.clone();
    assert!(
        packet
            .bundle_fixed(0..1, None, vec![], |_| panic!("不能调用封装器"))
            .is_err()
    );
    assert_eq!(packet.insts, before);
    assert_eq!(packet.inst_ops, bindings);
    assert!(
        packet
            .bundle_fixed(0..2, None, vec![], |_| panic!("范围越界"))
            .is_err()
    );
    assert!(
        packet
            .bundle_fixed(0..0, None, vec![], |_| panic!("空范围"))
            .is_err()
    );
}

#[test]
fn rejects_control_flow_and_empty_sequence() {
    let mut branch = instruction(&[], &[]);
    branch.branch = true;
    assert!(FixedSequence::new(vec![branch], None, vec![]).is_err());
    assert!(FixedSequence::<TestInst>::new(vec![], None, vec![]).is_err());
}

#[test]
fn local_control_flow_preserves_reads_on_paths_that_skip_a_definition() {
    let value = PReg::new(93, RegClass::GPR(16));
    let mut branch = instruction(&[], &[]);
    branch.branch = true;
    branch.targets = 1;
    // 第一条分支可跳过定义，因此末条读取仍是片段边界依赖。
    let sequence = FixedSequence::new(
        vec![
            branch,
            instruction(&[], &[value]),
            instruction(&[value], &[]),
        ],
        None,
        vec![[0, 2]],
    )
    .unwrap();
    assert!(
        sequence
            .operands()
            .iter()
            .any(|o| o.role == OperandRole::Use && o.constraint == OperandConstraint::Fixed(value))
    );
    assert_eq!(sequence.clobbers(), [RegClobber::All(value)]);
}

#[test]
fn local_branches_reject_invalid_boundaries_and_keep_packet_on_error() {
    let mut branch = instruction(&[], &[]);
    branch.branch = true;
    branch.targets = 1;
    for branches in [vec![[1, 0]], vec![[0, 2]], vec![[0, 0], [0, 1]]] {
        assert!(FixedSequence::new(vec![branch.clone()], None, branches).is_err());
    }
    for to in [0, 1] {
        assert!(FixedSequence::new(vec![branch.clone()], None, vec![[0, to]]).is_ok());
    }
    assert!(FixedSequence::new(vec![instruction(&[], &[])], None, vec![[0, 1]]).is_err());
    branch.targets = 2;
    assert!(FixedSequence::new(vec![branch.clone()], None, vec![[0, 1]]).is_err());
    branch.targets = 1;
    let mut packet = InstPacket::new();
    packet.push_inst(branch);
    let before = packet.insts.clone();
    assert!(
        packet
            .bundle_fixed(0..1, None, vec![[0, 2]], |_| panic!("无效目标不能封装"))
            .is_err()
    );
    assert_eq!(packet.insts, before);
    let mut ret = instruction(&[], &[]);
    ret.ret = true;
    assert!(FixedSequence::new(vec![ret], None, vec![]).is_err());
}
