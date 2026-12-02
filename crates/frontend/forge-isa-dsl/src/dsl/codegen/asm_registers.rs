//! 汇编约束投影只引用已有目录及存储关系，不按目标名称猜寄存器拼写。
use super::*;

pub(super) fn generate(
    model: &IsaModel,
    inventory: &crate::dsl::register_alloc::Inventory,
) -> Result<TokenStream, String> {
    let storage = crate::dsl::register_alloc::topology(model)?;
    let policies = model.machine.as_ref().map(|m| &m.asm);
    let mut entries = Vec::new();
    if !policies.is_some_and(|p| p.contains_key("reg")) {
        let carrier = model.value_gpr_class()?;
        let max_bits = carrier.bits();
        let slots = inventory
            .allocations
            .iter()
            .find(|a| a.class == carrier)
            .map(|a| a.slots.clone())
            .unwrap_or_default();
        entries.push(quote! {
            crate::machine::inline_asm::AsmRegisterClass {
                name: "reg", carrier: #carrier, spelling: #carrier,
                max_bits: #max_bits,
                slots: vec![#(#slots),*], modifiers: vec![],
            }
        });
    }
    if let Some(policies) = policies {
        for (name, policy) in policies {
            let carrier: RegClass = policy.carrier.parse()?;
            let spelling: RegClass = policy.spelling.parse()?;
            let max_bits = policy.max_bits.unwrap_or(carrier.bits());
            if max_bits == 0 || max_bits > carrier.bits() {
                return Err(format!("[machine.asm.{name}] max_bits exceeds its carrier"));
            }
            let allocation = inventory
                .allocations
                .iter()
                .find(|a| a.class == carrier)
                .ok_or_else(|| {
                    format!("[machine.asm.{name}] carrier has no register allocation")
                })?;
            let slots = if policy.registers.is_empty() {
                allocation.slots.clone()
            } else {
                policy
                    .registers
                    .iter()
                    .map(|register| {
                        let named =
                            crate::dsl::register_alloc::named_storage(model, &storage, register)?;
                        let view = storage
                            .iter()
                            .find(|s| {
                                s.class == carrier
                                    && s.resource == named.resource
                                    && s.start == named.start
                            })
                            .ok_or_else(|| {
                                format!(
                                    "[machine.asm.{name}] register {register:?} has no carrier view"
                                )
                            })?;
                        if !allocation.slots.contains(&view.slot) {
                            return Err(format!(
                                "[machine.asm.{name}] register {register:?} is not allocatable"
                            ));
                        }
                        Ok(view.slot)
                    })
                    .collect::<Result<Vec<_>, String>>()?
            };
            let modifiers = policy
                .modifiers
                .iter()
                .map(|(&key, group)| {
                    let class: RegClass = group.parse()?;
                    Ok((key, class))
                })
                .collect::<Result<Vec<_>, String>>()?;
            // 所有可选视图必须有相同物理资源和起点；稀疏编码号无需相等。
            for slot in &slots {
                let source = storage
                    .iter()
                    .find(|s| s.class == carrier && s.slot == *slot)
                    .ok_or_else(|| {
                        format!("[machine.asm.{name}] carrier has no physical storage")
                    })?;
                for class in std::iter::once(spelling).chain(modifiers.iter().map(|(_, c)| *c)) {
                    if !storage.iter().any(|s| {
                        s.class == class && s.resource == source.resource && s.start == source.start
                    }) || !inventory.views.iter().any(|v| {
                        v.class == class
                            && storage.iter().any(|s| {
                                s.class == class
                                    && s.slot == v.slot
                                    && s.resource == source.resource
                                    && s.start == source.start
                            })
                    }) {
                        return Err(format!(
                            "[machine.asm.{name}] {carrier:?} slot {slot} has no named {class:?} view"
                        ));
                    }
                }
            }
            let modifiers = modifiers
                .iter()
                .map(|(key, class)| quote! { (#key, #class) });
            entries.push(quote! {
                crate::machine::inline_asm::AsmRegisterClass {
                    name: #name, carrier: #carrier, spelling: #spelling,
                    max_bits: #max_bits,
                    slots: vec![#(#slots),*], modifiers: vec![#(#modifiers),*],
                }
            });
        }
    }
    Ok(quote! {
        fn asm_register_classes(&self) -> Vec<crate::machine::inline_asm::AsmRegisterClass> {
            vec![#(#entries),*]
        }
    })
}
