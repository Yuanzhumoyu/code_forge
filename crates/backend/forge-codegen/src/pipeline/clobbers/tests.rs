//! 调用破坏只携带物理视图与位范围；同号不同类和部分保存均不能被合并丢失。
use super::*;
use forge_abi::{Clobber, Signature, TyView};
use forge_ir::{Block, PReg, RegClass};
use smallvec::SmallVec;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Call(bool);

impl MachineInst for Call {
    fn operands(&self) -> SmallVec<[crate::machine::inst::InstOperand; 4]> {
        SmallVec::new()
    }
    fn is_branch(&self) -> bool {
        false
    }
    fn branch_targets(&self) -> SmallVec<[Block; 2]> {
        SmallVec::new()
    }
    fn is_call(&self) -> bool {
        self.0
    }
    fn is_ret(&self) -> bool {
        false
    }
}

#[test]
fn call_plan_uses_physical_slots_and_does_not_inherit_caller_clobbers() {
    let machine = crate::arch::x86::TargetMachine::new();
    let mut plan = crate::pipeline::abi_target::plan_for_signature(
        &machine,
        &forge_abi::builtin::registry().unwrap(),
        "win64",
        &Signature::new(vec![], None),
        TyView::ptr(8),
    )
    .unwrap();
    plan.clobbers = vec![
        Clobber::whole(PReg::new(3, RegClass::GPR(16))),
        Clobber {
            reg: PReg::new(3, RegClass::FPR(128)),
            start: 64,
            end: 128,
        },
        Clobber::whole(PReg::new(7, RegClass::KReg(8))),
    ];
    let expected: Vec<_> = plan.clobbers.iter().map(Clobber::physical).collect();
    let id = forge_ir::Inst::new(5);
    let mut conv = CallConvCtx {
        current_inst: Some(id),
        clobbers: vec![RegClobber::all(2, RegClass::GPR(32))],
        ..Default::default()
    };
    conv.materialized_calls.insert(id, plan);
    let mut pack = vec![expected[0]];
    merge_call_clobbers(&conv, &[Call(false)], &mut pack, &Default::default());
    assert_eq!(pack, [expected[0]]);
    merge_call_clobbers(&conv, &[Call(true)], &mut pack, &Default::default());
    assert_eq!(pack, expected);
    // 内部辅助调用缺独立计划时，消费已转换好的当前约定集合。
    conv.current_inst = None;
    pack.clear();
    merge_call_clobbers(&conv, &[Call(true)], &mut pack, &Default::default());
    assert_eq!(pack, conv.clobbers);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ResolverCall(Vec<RegClobber>);
impl MachineInst for ResolverCall {
    fn operands(&self) -> SmallVec<[crate::machine::inst::InstOperand; 4]> {
        SmallVec::new()
    }
    fn is_branch(&self) -> bool {
        false
    }
    fn branch_targets(&self) -> SmallVec<[Block; 2]> {
        SmallVec::new()
    }
    fn is_call(&self) -> bool {
        true
    }
    fn is_ret(&self) -> bool {
        false
    }
    fn call_clobbers(&self) -> Option<&[RegClobber]> {
        Some(&self.0)
    }
}

#[test]
fn resolver_contract_overrides_outer_abi_even_when_it_preserves_every_register() {
    let conv = CallConvCtx {
        clobbers: vec![RegClobber::all(41, RegClass::GPR(16))],
        ..Default::default()
    };
    let bits = RegClobber::Bits {
        reg: PReg::new(41, RegClass::FPR(100)),
        start: 16,
        end: 100,
    };
    let mut pack = Vec::new();
    merge_call_clobbers(
        &conv,
        &[ResolverCall(vec![])],
        &mut pack,
        &Default::default(),
    );
    assert!(pack.is_empty());
    merge_call_clobbers(
        &conv,
        &[ResolverCall(vec![bits])],
        &mut pack,
        &Default::default(),
    );
    assert_eq!(pack, [bits]);
}
