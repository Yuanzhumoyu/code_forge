//! DWARF 编号在谱中声明；公共发射器只报告实际完成的帧动作。
use super::*;

pub(super) fn event(body: TokenStream) -> TokenStream {
    quote! { __sink.cfi_event(crate::machine::cfi::CfiEvent::#body)?; }
}

pub(super) fn named(model: &IsaModel, name: &str) -> Result<TokenStream, String> {
    let (class, num) = crate::dsl::register_alloc::named(model, name)?;
    Ok(quote! { forge_ir::PReg { num: #num, class: #class } })
}

pub(super) fn start(model: &IsaModel) -> Result<TokenStream, String> {
    let Some(frame) = model.machine_frame() else {
        return Ok(quote! {});
    };
    let Some(unwind) = &frame.unwind else {
        return Ok(quote! {});
    };
    if unwind.return_bytes == 0 {
        return Err("CFI return width must be positive".into());
    }
    let mut mappings = Vec::new();
    let mut names = std::collections::BTreeMap::new();
    let mut columns = std::collections::BTreeMap::new();
    let topology = crate::dsl::register_alloc::topology(model)?;
    let storage: std::collections::BTreeMap<_, _> =
        topology.iter().map(|s| ((s.class, s.slot), s)).collect();
    for (class, group) in &unwind.registers {
        let class: RegClass = class.parse().map_err(|_| "CFI invalid register class")?;
        if group.register_bytes < class.bytes() {
            return Err("CFI register width mismatch".into());
        }
        let mut mapped = std::collections::BTreeSet::new();
        for (name, &column) in &group.columns {
            let (named_class, num) = crate::dsl::register_alloc::named(model, name)?;
            if named_class != class || !mapped.insert(num) {
                return Err("CFI register class mismatch or repeated identity".into());
            }
            let bytes = group.register_bytes;
            if let Some(&(other_class, other_num, other_bytes)) = columns.get(&column) {
                let value = storage[&(class, num)];
                let other = storage[&(other_class, other_num)];
                if value.resource != other.resource
                    || value.start != other.start
                    || bytes != other_bytes
                {
                    return Err("CFI column maps unrelated physical registers".into());
                }
            } else {
                columns.insert(column, (class, num, bytes));
            }
            names.insert((class, num), column);
            mappings.push(quote! { crate::machine::cfi::CfiRegister {
                physical: forge_ir::PReg { num: #num, class: #class }, column: #column, bytes: #bytes
            } });
        }
    }
    let sp = names
        .get(&crate::dsl::register_alloc::named(model, &frame.sp)?)
        .ok_or("CFI stack register mapping missing")?;
    let fp = match &frame.fp {
        Some(name) => {
            let n = names
                .get(&crate::dsl::register_alloc::named(model, name)?)
                .ok_or("CFI frame register mapping missing")?;
            quote! { Some(#n) }
        }
        None => quote! { None },
    };
    let ra = unwind.return_register;
    let bytes = unwind.return_bytes;
    let offset = unwind.cfa_offset;
    let ra_offset = match unwind.return_offset {
        Some(n) => quote! { Some(#n) },
        None => quote! { None },
    };
    Ok(quote! {
        // CFI 描述（含完整寄存器拓扑）只构造一次；此前每个函数的序言都重建
        // `register_topology()` 与整张寄存器清单，emit 阶段被这份静态数据淹没。
        static __FORGE_CFI_DESCRIPTION: std::sync::OnceLock<
            std::sync::Arc<crate::machine::cfi::CfiDescription>,
        > = std::sync::OnceLock::new();
        let __forge_cfi = __FORGE_CFI_DESCRIPTION.get_or_init(|| {
            std::sync::Arc::new(crate::machine::cfi::CfiDescription {
                topology: <RegInfo as crate::machine::reg_info::TargetRegInfo>::register_topology(&RegInfo),
                entry: crate::machine::cfi::CfiEntry {
                    stack_register: #sp, frame_register: #fp, return_register: #ra,
                    cfa_offset: #offset, return_offset: #ra_offset, return_bytes: #bytes,
                },
                registers: vec![#(#mappings),*],
            })
        });
        __sink.start_cfi(std::sync::Arc::clone(__forge_cfi))?;
    })
}
