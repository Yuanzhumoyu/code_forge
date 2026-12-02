//! ABI 寄存器边界：计划给完整物理身份，值给分配池；编码占位由机器能力选择。
use super::TokenStream;
use quote::quote;

pub(super) fn transfer(value: TokenStream, physical: TokenStream, outbound: bool) -> TokenStream {
    let (dst, src) = if outbound {
        (quote! { physical }, quote! { virtual_value })
    } else {
        (quote! { virtual_value }, quote! { physical })
    };
    quote! {{
        let value = #value;
        let physical = crate::machine::inst::MoveOperand::Physical(#physical);
        let virtual_value = crate::machine::inst::MoveOperand::Virtual(value.class());
        // 对象大小来自描述，不能以指针宽或分配池宽替代；向量同样按总字节数。
        let bits = ctx.value_bytes(&value).and_then(|n| n.checked_mul(8))
            .and_then(|n| u16::try_from(n).ok()).filter(|n| *n != 0)
            .ok_or_else(|| crate::IrError::Unsupported("ABI value width missing or out of range".into()))?;
        let inst = <Inst as crate::machine::inst::MachineInst>::make_reg_move(
            #dst, #src, bits, &ctx.target_features)?;
        let operands = <Inst as crate::machine::inst::MachineInst>::operands(&inst);
        let index = __pack.push_inst(inst);
        for op in &operands {
            // 纯搬移的 InOut 目的覆盖旧值；额外的输入字段都必须绑定同一个源。
            let is_def = op.role == crate::machine::inst::OperandRole::Def;
            if is_def != #outbound && (is_def || !operands.iter().any(|d|
                d.field == op.field && d.role == crate::machine::inst::OperandRole::Def)) {
                __pack.map_reg_field(value, index, op.field, is_def);
            }
        }
    }}
}
