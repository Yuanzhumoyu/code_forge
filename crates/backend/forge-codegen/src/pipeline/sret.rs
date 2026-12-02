//! 保存结果缓冲地址：显式 sret 复用形参值，隐式向量 sret 在入口捕获隐藏寄存器。
//! 两者最终都是普通 XReg；返回处的 Use 让分配器负责跨调用保存和溢出恢复。

use crate::pipeline::compiler::CompileState;
use forge_ir::{Function, IrError, TypeId};
use forge_isa_runtime::machine::{inst::OperandRole, lowering::OperandBind};

impl<I: crate::machine::inst::MachineInst + 'static> CompileState<I> {
    pub(crate) fn prepare_sret_value(&mut self, func: &Function) {
        if self.abi_plan.hidden.sret.is_none() {
            return;
        }
        if let Some(source) = self.entry_sret_value {
            // 栈指针已是普通 SSA load 的结果；预分配同一身份，正常 load 定义它。
            let value = self.get_or_alloc_xreg(source, self.ctx.addr_class);
            self.ctx.set_value_desc(
                value,
                func.dfg.value_type(source).expect("sret pointer type"),
            );
            self.ctx.sret_value = Some(value);
        } else if let Some(index) = func.param_attrs.iter().position(|a| a.sret.is_some()) {
            self.ctx.sret_value = self.param_xregs.get(index).copied();
        } else {
            // 向量返回尚未物化成显式参数；该值的定义由入口捕获指令提供，不能加入
            // param_xregs，否则序言会把它误当成用户参数再收一次。
            let value = self.ctx.alloc_xreg_with_width(self.ctx.addr_class);
            self.ctx.set_value_desc(value, TypeId::PTR);
            self.ctx.sret_value = Some(value);
        }
    }

    pub(crate) fn capture_implicit_sret(&mut self) -> Result<(), IrError> {
        // 只捕获仍在 IR 返回列表中的间接结果，显式 sret 已由收参初始化。
        // 判据来自计划，不重复维护字节阈值或“首个参数槽”状态。
        if !matches!(self.abi_plan.ret, forge_abi::RetLoc::Indirect { .. }) {
            return Ok(());
        }
        let source = self
            .abi_plan
            .hidden
            .sret
            .as_ref()
            .and_then(forge_abi::PointerLoc::as_reg)
            .ok_or_else(|| IrError::Internal("间接向量栈地址必须先在入口物化".into()))?;
        let value = self
            .ctx
            .sret_value
            .ok_or_else(|| IrError::Internal("间接向量返回缺少保存的 sret 值".into()))?;
        let inst = I::make_reg_move(
            crate::machine::inst::MoveOperand::Virtual(value.class()),
            crate::machine::inst::MoveOperand::Physical(source.preg()),
            self.ctx.addr_class.bits(),
            &self.ctx.target_features,
        )?;
        // 字段序由指令角色取得；x86 与定宽 ISA 的 src/dst 顺序并不相同。
        let field = inst
            .operands()
            .iter()
            .find(|o| o.role == OperandRole::Def)
            .ok_or_else(|| IrError::Internal("sret 搬移缺少目标字段".into()))?
            .field;
        self.vcode.push_inst(inst);
        self.inst_ops.push(smallvec::smallvec![OperandBind {
            vreg: value,
            field,
            role: OperandRole::Def,
            class: Some(source.class),
        }]);
        self.inst_clobbers.push(Vec::new());
        Ok(())
    }
}
