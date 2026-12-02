//! 不使用发行 ISA：字段号不连续、同号异类、多调用及不同物理位宽分别验证。
use super::*;
use crate::machine::inst::{InstOperand, OperandConstraint};
use crate::machine::lowering::OperandBind;
use forge_ir::{Block, RegClass, XReg};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Probe {
    call: bool,
    operands: Vec<InstOperand>,
}

impl std::hash::Hash for Probe {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.call.hash(state);
        for operand in &self.operands {
            (
                operand.field,
                operand.slot,
                operand.class,
                operand.role == OperandRole::Def,
            )
                .hash(state);
        }
    }
}

impl MachineInst for Probe {
    fn operands(&self) -> smallvec::SmallVec<[InstOperand; 4]> {
        self.operands.iter().copied().collect()
    }
    fn is_call(&self) -> bool {
        self.call
    }
    fn is_ret(&self) -> bool {
        false
    }
    fn is_branch(&self) -> bool {
        false
    }
    fn branch_targets(&self) -> smallvec::SmallVec<[Block; 2]> {
        smallvec::smallvec![]
    }
}

fn op(field: u8, role: OperandRole, reg: PReg) -> InstOperand {
    InstOperand {
        field,
        slot: Some(reg.num),
        class: Some(reg.class),
        constraint: OperandConstraint::Any,
        role,
        settable: true,
    }
}

fn instruction(packet: &mut InstPacket<Probe>, role: OperandRole, reg: PReg, bound: bool) {
    let index = packet.push_inst(Probe {
        call: false,
        operands: vec![op(13, role, reg)],
    });
    if bound {
        packet.inst_ops[index].push(OperandBind::new(XReg::new(123, reg.class), 13, role));
    }
}

#[test]
fn multiple_calls_protect_complete_physical_identities_and_existing_reservations() {
    for bits in [8, 16, 24, 32, 64, 128, 257] {
        for class in [
            RegClass::GPR(bits),
            RegClass::FPR(bits),
            RegClass::VEC(bits),
            RegClass::KReg(bits),
        ] {
            let arg = PReg::new(41, class);
            let other = PReg::new(
                41,
                if class.is_int() {
                    RegClass::FPR(bits)
                } else {
                    RegClass::GPR(bits)
                },
            );
            let mut packet = InstPacket::new();
            instruction(&mut packet, OperandRole::Def, arg, false); // 0
            instruction(&mut packet, OperandRole::Def, other, true); // 1: XReg 占位不能计入固定保护
            packet.push_inst(Probe {
                call: true,
                operands: vec![],
            }); // 2
            instruction(&mut packet, OperandRole::Use, arg, false); // 3
            instruction(&mut packet, OperandRole::Use, other, false); // 4
            instruction(&mut packet, OperandRole::Def, other, false); // 5
            packet.push_inst(Probe {
                call: true,
                operands: vec![],
            }); // 6
            instruction(&mut packet, OperandRole::Use, other, false); // 7
            let mut protected = HashMap::from([(101, vec![other])]);
            protect(&packet, 100, &mut protected).unwrap();
            assert!(protected[&101].contains(&arg) && protected[&101].contains(&other));
            assert_eq!(protected[&102], vec![arg]);
            assert!(protected[&103].contains(&other));
            assert!(!protected[&104].contains(&arg));
            assert_eq!(protected[&106], vec![other]);
            assert!(!protected[&107].contains(&arg));
        }
    }
}

#[test]
fn missing_fixed_identity_and_malformed_packet_fail_at_the_boundary() {
    let mut packet = InstPacket::new();
    instruction(
        &mut packet,
        OperandRole::Def,
        PReg::new(41, RegClass::GPR(24)),
        false,
    );
    packet.insts[0].operands[0].class = None;
    packet.push_inst(Probe {
        call: true,
        operands: vec![],
    });
    let error = protect(&packet, 0, &mut HashMap::new())
        .unwrap_err()
        .to_string();
    assert!(error.contains("字段 13") && error.contains("物理寄存器身份"));
    packet.inst_ops.pop();
    assert!(
        protect(&packet, 0, &mut HashMap::new())
            .unwrap_err()
            .to_string()
            .contains("长度不一致")
    );
}
