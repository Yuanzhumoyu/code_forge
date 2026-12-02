//! 分类对象可以横跨两个保存区。先判定整个对象能否取出，再选择每片源地址；
//! 禁止先读两个候选地址再 select 值，否则耗尽保存区或未使用的栈区会越界。
use super::*;
use forge_abi::plan::VaArgRule;
use forge_abi::{Carrier, RegisterPart, TyView};

struct Cursor {
    value: Value,
    ty: TypeId,
    address: Value,
    fits: Value,
    rule: VaArgRule,
    offset: u32,
    size: u32,
    advance: u32,
}

fn field(va: &VaInfo, index: usize) -> Result<(u32, u32), IrError> {
    va.fields
        .get(index)
        .map(|f| (f.offset, f.size))
        .ok_or_else(|| IrError::Semantic("va_arg: missing classified-object field".into()))
}

fn load_field(
    f: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    ap: Value,
    offset: u32,
    ty: TypeId,
) -> Value {
    let offset = mk_iconst(f, b, out, i64::from(offset));
    let address = mk_binop(f, b, out, Opcode::Iadd, ap, offset, TypeId::PTR);
    mk_load(f, b, out, address, ty)
}

fn cursor(
    f: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    ap: Value,
    va: &VaInfo,
    rule: VaArgRule,
    count: u32,
) -> Result<Cursor, IrError> {
    let (offset, size) = field(va, rule.cursor)?;
    let pointer_bytes = f.types.borrow().data_layout.pointer_size(0);
    let ty = int_ty(size.max(pointer_bytes))?;
    let raw = load_field(f, b, out, ap, offset, int_ty(size)?);
    let value = if size < pointer_bytes {
        mk_unop(
            f,
            b,
            out,
            if rule.signed_limit {
                Opcode::Sextend
            } else {
                Opcode::Uextend
            },
            raw,
            ty,
        )
    } else {
        raw
    };
    let advance = rule
        .step
        .checked_mul(count)
        .ok_or_else(|| IrError::Semantic("va_arg: classified-object stride overflow".into()))?;
    crate::pipeline::frame_bounds::FrameBounds::new(pointer_bytes)?.value(u64::from(advance))?;
    let threshold = saved_threshold(rule.limit, advance, size * 8, rule.signed_limit)?;
    let limit = threshold
        .map(|limit| mk_const(f, b, out, limit, ty))
        .unwrap_or(value);
    let cc = if threshold.is_none() {
        IntCC::Ult
    } else if rule.signed_limit {
        IntCC::Sle
    } else {
        IntCC::Ule
    };
    let inst = f.make_inst(
        Opcode::Icmp,
        b,
        smallvec::smallvec![value, limit],
        smallvec::smallvec![Immediate::IntCC(cc)],
        &[TypeId::BOOL],
        InstFlags::NONE,
    );
    out.push(inst);
    let fits = f.dfg.inst_data(inst).results[0];
    let base = rule.base.ok_or_else(|| {
        IrError::Semantic("va_arg: classified object requires saved-area base".into())
    })?;
    let (base_offset, base_size) = field(va, base)?;
    pointer_field(f, base_size)?;
    let base = load_field(f, b, out, ap, base_offset, TypeId::PTR);
    let address = mk_binop(f, b, out, Opcode::Iadd, base, value, TypeId::PTR);
    Ok(Cursor {
        value,
        ty,
        address,
        fits,
        rule,
        offset,
        size,
        advance,
    })
}

pub(super) fn expand(
    f: &mut Function,
    b: Block,
    ii: Inst,
    va: &VaInfo,
    places: &mut Places,
) -> Result<(), IrError> {
    let site = va_arg_site(f, ii)?;
    let view = TyView::from_ir_type(&f.types.borrow(), site.ty);
    // 入口已用原始类型选择；这里仅重建确实跨保存槽的对象，不再复制阈值判断。
    let placement = match &va.arg_rules.aggregate {
        Some(forge_abi::plan::VaAggregateArgRule::Homogeneous { placement, .. }) => {
            Some(*placement)
        }
        Some(forge_abi::plan::VaAggregateArgRule::Eightbyte) => None,
        _ => return Err(IrError::Semantic("非分类聚合进入了保存槽重建".into())),
    };
    let homogeneous = placement.is_some();
    let parts = if homogeneous {
        Some(
            RegisterPart::from_fields(&view)
                .ok_or_else(|| IrError::Semantic("同质对象缺少有效字段载体".into()))?,
        )
    } else {
        forge_abi::eightbyte::classify("va_arg", &view)
            .map_err(|e| IrError::Semantic(e.to_string()))?
    };
    let int = va.arg_rules.int;
    let float = va.arg_rules.float;
    // 保存槽步长、游标宽度和指针宽度是三个独立量。该策略不猜字段名和布局。
    let overflow = int
        .overflow
        .filter(|i| Some(*i) == float.overflow)
        .ok_or_else(|| {
            IrError::Semantic(
                "va_arg: classified regions require one shared overflow pointer".into(),
            )
        })?;
    if int.cursor == float.cursor
        || int.step == 0
        || float.step == 0
        || int.overflow_step == 0
        || int.overflow_step != float.overflow_step
    {
        return Err(IrError::Semantic(
            "va_arg: inconsistent classified-region rules".into(),
        ));
    }
    let (ov_offset, ov_size) = field(va, overflow)?;
    pointer_field(f, ov_size)?;
    let pointer_bytes = f.types.borrow().data_layout.pointer_size(0);
    let bounds = crate::pipeline::frame_bounds::FrameBounds::new(pointer_bytes)?;
    bounds.value(u64::from(view.size))?;
    bounds.value(u64::from(view.align))?;
    if !view.align.is_power_of_two() {
        return Err(IrError::Semantic("va_arg: invalid object alignment".into()));
    }
    let pos = f
        .dfg
        .block(b)
        .inst_order
        .iter()
        .position(|i| *i == ii)
        .unwrap();
    let mut out = Vec::new();
    let mut counts = [0u32; 2];
    if let Some(parts) = &parts {
        for part in parts {
            let class = usize::from(!matches!(part.carrier, Carrier::Integer { .. }));
            if part.size > [int.step, float.step][class] {
                return Err(IrError::Semantic(
                    "va_arg: object part exceeds saved register slot".into(),
                ));
            }
            counts[class] += 1;
        }
    }
    let mut cursors = Vec::new();
    let mut region = [None; 2];
    let mut fits = mk_const(f, b, &mut out, i64::from(parts.is_some()), TypeId::BOOL);
    for (class, rule) in [int, float].into_iter().enumerate() {
        if counts[class] == 0 {
            continue;
        }
        let cursor = cursor(f, b, &mut out, site.ap, va, rule, counts[class])?;
        fits = mk_binop(
            f,
            b,
            &mut out,
            Opcode::Band,
            fits,
            cursor.fits,
            TypeId::BOOL,
        );
        region[class] = Some(cursors.len());
        cursors.push(cursor);
    }
    let ov = load_field(f, b, &mut out, site.ap, ov_offset, TypeId::PTR);
    let aligned = align_cursor(f, b, &mut out, ov, view.align);
    let (alloca, slot) =
        crate::pipeline::legalize::common::place_addr_of_slot(f, b, view.size as usize, view.align);
    out.push(alloca);
    // MEMORY 复制整个对象；寄存器类只重建有载体的片段，纯填充字节无语义。
    let ranges: Vec<_> = match &parts {
        Some(parts) => parts
            .iter()
            .map(|part| {
                (
                    part.offset,
                    part.size,
                    Some(usize::from(!matches!(
                        part.carrier,
                        Carrier::Integer { .. }
                    ))),
                )
            })
            .collect(),
        None => vec![(0, view.size, None)],
    };
    let mut used = [0u32; 2];
    for (offset, size, class) in ranges {
        let begin = f.dfg.block(b).inst_order.len();
        let stack_src = object_memory::offset(f, b, aligned, offset as usize);
        let destination = object_memory::offset(f, b, slot, offset as usize);
        out.extend_from_slice(&f.dfg.block(b).inst_order[begin..]);
        let source = if let Some(class) = class {
            let cursor = &cursors[region[class].unwrap()];
            let begin = f.dfg.block(b).inst_order.len();
            // 对齐只适用于保存槽；栈回退仍读密排对象。不能将负游标或 BE 本身当作约定。
            let policy = placement.unwrap_or(forge_abi::plan::SlotPlacement::Start);
            let big = f.types.borrow().data_layout.endianness == Endianness::Big;
            let displacement = policy
                .payload_offset(big, cursor.rule.step, size)
                .and_then(|delta| used[class].checked_add(delta))
                .ok_or_else(|| IrError::Semantic("va_arg: saved payload outside slot".into()))?;
            let saved = object_memory::offset(f, b, cursor.address, displacement as usize);
            out.extend_from_slice(&f.dfg.block(b).inst_order[begin..]);
            used[class] += cursor.rule.step;
            mk_select(f, b, &mut out, fits, saved, stack_src, TypeId::PTR)
        } else {
            stack_src
        };
        let begin = f.dfg.block(b).inst_order.len();
        object_memory::copy(f, b, source, destination, size as usize, None, None);
        out.extend_from_slice(&f.dfg.block(b).inst_order[begin..]);
    }
    for cursor in cursors {
        let step = mk_const(f, b, &mut out, i64::from(cursor.advance), cursor.ty);
        let next = mk_binop(f, b, &mut out, Opcode::Iadd, cursor.value, step, cursor.ty);
        let advance = if homogeneous && cursor.rule.cursor_counts_down {
            let zero = mk_const(f, b, &mut out, 0, cursor.ty);
            let compare = f.make_inst(
                Opcode::Icmp,
                b,
                smallvec::smallvec![cursor.value, zero],
                smallvec::smallvec![Immediate::IntCC(IntCC::Slt)],
                &[TypeId::BOOL],
                InstFlags::NONE,
            );
            out.push(compare);
            f.dfg.inst_data(compare).results[0]
        } else {
            fits
        };
        let next = mk_select(f, b, &mut out, advance, next, cursor.value, cursor.ty);
        store_cursor(f, b, &mut out, next, cursor.size, cursor.offset, site.ap)?;
    }
    let step = object_step(u64::from(view.size), int.overflow_step, pointer_bytes)?;
    let step = mk_iconst(f, b, &mut out, i64::from(step));
    let next = mk_binop(f, b, &mut out, Opcode::Iadd, aligned, step, TypeId::PTR);
    let next = mk_select(f, b, &mut out, fits, ov, next, TypeId::PTR);
    store_at(f, b, &mut out, next, ov_offset, site.ap);
    let result = f.dfg.inst_data(ii).results[0];
    f.tombstone_inst(ii);
    places.set(result, Place::Mem(slot));
    move_new_before(f, b, pos, &out)
}
