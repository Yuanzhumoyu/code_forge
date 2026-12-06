//! 在分配前检查后端资源契约。缺失视图和非法破坏范围是编译错误，
//! 不能等到分配器查询拓扑时才 panic；手写后端与生成后端使用同一入口。
use crate::machine::inst::{MachineInst, OperandConstraint};
use crate::pipeline::alloc_config::RegAllocConfig;
use forge_ir::{IrError, PReg, RegClobber};

pub(super) fn validate<I: MachineInst>(
    vcode: &crate::VCode<I>,
    config: &RegAllocConfig,
    clobbers: &[Vec<RegClobber>],
) -> Result<(), IrError> {
    let require = |reg: PReg| {
        config.topology.get(reg).ok_or_else(|| {
            IrError::RegAlloc(format!(
                "target does not declare physical storage for {reg:?}"
            ))
        })
    };
    for (&class, info) in config.classes.iter() {
        if let Some(layout) = info.spill {
            layout.validate(class.bytes())?;
        }
        for &slot in &info.allocatable {
            require(PReg::new(slot, class))?;
        }
    }
    for reg in config
        .sp_reg
        .into_iter()
        .chain(config.fp_reg)
        .chain(config.scratch_regs.iter().copied())
        .chain(config.entry_arg_srcs.iter().copied())
        .chain(config.callee_saved.iter().map(|(c, n)| PReg::new(*n, *c)))
        .chain(config.protected_regs.values().flatten().copied())
    {
        require(reg)?;
    }
    for &clobber in clobbers.iter().flatten() {
        let storage = require(clobber.reg())?;
        if let RegClobber::Bits { start, end, .. } = clobber
            && (start >= end || u32::from(end) > storage.value.end - storage.value.start)
        {
            return Err(IrError::RegAlloc(format!(
                "invalid target clobber range {clobber:?}"
            )));
        }
    }
    for inst in vcode.blocks().flat_map(|block| block.instructions.iter()) {
        for operand in inst.operands() {
            if let OperandConstraint::Fixed(reg) | OperandConstraint::Clobber(reg) =
                operand.constraint
            {
                require(reg)?;
            }
        }
    }
    Ok(())
}
