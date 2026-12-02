//! 调用契约的比较语义属于计划模型，JIT 与链接器共用同一入口。
use super::{AbiPlan, Placement, PointerLoc, RegRef, RetLoc};

impl AbiPlan {
    /// 在同一目标调用域内比较完整调用契约。
    ///
    /// 调用方须先核对 ISA、环境与数据布局；本方法不会凭计划相同授予执行能力。
    /// 寄存器目录下标只对产生计划的后端实例有意义，不能限制另一个实例的目录
    /// 顺序。跨实例比较使用物理类与类内号，保留位宽、参数次序、对象片段、
    /// 扩展、隐藏值、保存义务及栈／变参布局。
    ///
    /// 约定名与修订精确参与检查；不同修订之间不自动授予兼容关系，不能
    /// 因当前签名恰好使用相同寄存器便推断两份约定可互换。派生的 Eq 仍表示
    /// 原始计划逐字段相等，用于快照和引擎记账，不替换成这里的比较语义。
    pub fn same_call_contract(&self, other: &Self) -> bool {
        normalized(self) == normalized(other)
    }
}

fn register(reg: &mut RegRef) {
    reg.index = 0;
    reg.name.clear();
}

fn normalized(plan: &AbiPlan) -> AbiPlan {
    let mut plan = plan.clone();
    plan.note = None;
    for arg in &mut plan.args {
        arg.what.clear();
        // 穷举落点，新增带寄存器的变体时由编译器要求补齐比较投影。
        match &mut arg.place {
            Placement::Reg { reg, .. } => register(reg),
            Placement::RegPair { lo, hi } => {
                register(lo);
                register(hi);
            }
            Placement::RegGroup { regs } | Placement::RegStack { regs, .. } => {
                regs.iter_mut().for_each(register);
            }
            Placement::Indirect { pointer, .. } => match pointer {
                PointerLoc::Reg(reg) => register(reg),
                PointerLoc::Stack { .. } => {}
            },
            Placement::Stack { .. } | Placement::StackByVal { .. } | Placement::Ignore => {}
        }
        for copy in &mut arg.copies {
            register(&mut copy.reg);
        }
    }
    match &mut plan.ret {
        RetLoc::Reg { reg } => register(reg),
        RetLoc::RegPair { lo, hi } => {
            register(lo);
            register(hi);
        }
        RetLoc::RegGroup { regs } => regs.iter_mut().for_each(register),
        RetLoc::Indirect { .. } | RetLoc::Void => {}
    }
    for reg in &mut plan.callee_saved.regs {
        register(reg);
    }
    if let Some(PointerLoc::Reg(reg)) = &mut plan.hidden.sret {
        register(reg);
    }
    for reg in [&mut plan.hidden.sret_echo, &mut plan.hidden.context]
        .into_iter()
        .flatten()
    {
        register(reg);
    }
    for meta in &mut plan.hidden.variadic {
        register(&mut meta.reg);
    }
    if let Some(area) = &mut plan.va_area {
        // 字段引用已经解析成下标；形状名和字段名只用于快照与诊断。
        area.shape = None;
        for field in &mut area.fields {
            field.name.clear();
        }
        if let Some(save) = &mut area.save {
            for slot in &mut save.slots {
                register(&mut slot.reg);
            }
        }
    }
    plan
}
