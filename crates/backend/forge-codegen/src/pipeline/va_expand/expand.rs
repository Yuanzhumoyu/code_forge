//! 按目标指针、游标字段和 ABI 槽位各自的宽度展开变参；三者不能互相替代。

use super::AbiSlots;
use super::slots::int_ty;
use crate::pipeline::agg_expand::{Place, Places};
use crate::pipeline::legalize::object_memory;
use forge_abi::plan::VariadicAccess;
use forge_ir::*;
use forge_isa_runtime::machine::call_layout::{VaInfo, VaInit, VaInitVal};

mod aggregate;
mod emit;
mod site;
use emit::*;
use site::va_arg_site;

/// 把函数里所有 `VaStart`/`VaArg` 展开成显式 IR。
///
/// 需要两样数据齐备：`va.init`（对象每个字段的初值，宿主按 plan 算）与 `va.arg_rules`
/// （取参规则，引擎从形状数据解析）——缺任何一样都**明确报错**（不猜、也不套别的形状的偏移）。
/// `slots` 是管线扫描局部对象后预留的 ABI 槽（保存区 + 对象）。
/// 编译流水线已在整数合法化前调用 `expand_arguments`；此处处理初始化及仍未展开的读取，
/// 便于单独消费这套展开器。返回本次 `(物化对象数, 剩余读取数)`。
pub(crate) fn expand_va(
    func: &mut Function,
    va: &VaInfo,
    slots: &AbiSlots,
    agg_slots: &mut Places,
) -> Result<(usize, usize), IrError> {
    let Some(init) = va.init.clone() else {
        return Err(crate::IrError::capability(
            "VA_INIT_MISSING",
            format!(
                "变参：宿主没给 `LowerCtx::conv.va.init`（对象字段初值），无法物化 `va_list`——\
             形状 = {}（保存区 {} / 字段 {} 个）",
                va.shape.as_deref().unwrap_or("<explicit>"),
                if va.save.is_some() { "有" } else { "无" },
                va.fields.len()
            ),
        ));
    };
    // ① 收集（不能边遍历边改）
    let mut starts: Vec<(Block, Inst)> = Vec::new();
    for (bid, bd) in func.dfg.blocks() {
        for &ii in &bd.inst_order {
            if func.dfg.inst_data(ii).opcode == Opcode::VaStart {
                starts.push((bid, ii));
            }
        }
    }
    let n_start = starts.len();
    // ② 逐条展开：每条都"现查自己当前下标再插"，顺序无关。
    for (b, ii) in starts.into_iter().rev() {
        expand_start(func, b, ii, &init, va, slots)?;
    }
    let n_arg = expand_arguments(func, va, agg_slots)?;
    Ok((n_start, n_arg))
}

/// 取参只依赖显式 va_list 指针及 ABI 读取规则，不依赖保存区的帧内位置。
/// 在宽值合法化之前展开，使任意宽标量变为普通 Load/Store 后共用拆肢逻辑；
/// 聚合读取新建的快照槽也因此能进入随后统一的 ABI 帧槽扫描。
pub(crate) fn expand_arguments(
    func: &mut Function,
    va: &VaInfo,
    agg_slots: &mut Places,
) -> Result<usize, IrError> {
    let args: Vec<_> = func
        .dfg
        .blocks()
        .flat_map(|(block, data)| {
            data.inst_order
                .iter()
                .copied()
                .filter_map(|inst| {
                    (func.dfg.inst_data(inst).opcode == Opcode::VaArg).then_some((block, inst))
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let count = args.len();
    for (block, inst) in args.into_iter().rev() {
        expand_arg(func, block, inst, va, agg_slots)?;
    }
    Ok(count)
}

// ── 生成小工具（**自由函数**、显式传输出向量：闭包会同时可变借用输出）────────────

fn pointer_field(func: &Function, size: u32) -> Result<(), IrError> {
    if size != func.types.borrow().data_layout.pointer_size(0) {
        return Err(IrError::Semantic(
            "va_list: pointer field width differs from target".into(),
        ));
    }
    Ok(())
}

/// 步长是 ABI 槽单位，按实际传递大小取整；间接档传指针，f32 默认提升后传 f64。
fn object_step(size: u64, slot: u32, pointer_bytes: u32) -> Result<u32, IrError> {
    if slot == 0 {
        return Err(IrError::Semantic("va_arg: zero slot width".into()));
    }
    let bytes = size
        .max(1)
        .div_ceil(u64::from(slot))
        .checked_mul(u64::from(slot))
        .ok_or_else(|| IrError::Semantic("va_arg: object stride overflow".into()))?;
    crate::pipeline::frame_bounds::FrameBounds::new(pointer_bytes)?.value(bytes)
}

/// 返回最后一个能容纳完整实参的游标；None 表示保存区没有可用的完整位置。
/// 在宿主 i128 中计算阈值，再检查目标范围，避免窄位宽减法把负阈值变成大正数。
fn saved_threshold(limit: u64, step: u32, bits: u32, signed: bool) -> Result<Option<i64>, IrError> {
    let (limit, min, max) = if signed {
        (
            i128::from(limit as i64),
            -(1i128 << (bits - 1)),
            (1i128 << (bits - 1)) - 1,
        )
    } else {
        (i128::from(limit), 0, (1i128 << bits) - 1)
    };
    if limit < min || limit > max {
        return Err(IrError::Semantic(
            "va_arg: limit exceeds cursor arithmetic width".into(),
        ));
    }
    let last = limit - i128::from(step);
    Ok((last >= min).then_some(last as i64))
}

/// 按规则对齐线性地址游标；保存区的槽索引没有隐含的动态对齐语义。
fn align_cursor(
    func: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    cur: Value,
    align: u32,
) -> Value {
    if align <= 1 {
        return cur;
    }
    let original_ty = func.dfg.value_type(cur).expect("cursor type");
    let bits = func
        .types
        .borrow()
        .scalar_bits(original_ty)
        .expect("cursor width");
    let ty = func.types.int_ty(bits);
    let cur = if original_ty == TypeId::PTR {
        mk_unop(func, b, out, Opcode::Ptrtoint, cur, ty)
    } else {
        cur
    };
    let bias = mk_const(func, b, out, i64::from(align - 1), ty);
    let mask = mk_const(func, b, out, -i64::from(align), ty);
    let rounded = mk_binop(func, b, out, Opcode::Iadd, cur, bias, ty);
    let aligned = mk_binop(func, b, out, Opcode::Band, rounded, mask, ty);
    if original_ty == TypeId::PTR {
        mk_unop(func, b, out, Opcode::Inttoptr, aligned, original_ty)
    } else {
        aligned
    }
}

/// **物化 `va_list` 对象**（`VaStart`）：`ap = StackAddr(obj_off)`，随后按 `va.fields` 的
/// 顺序、用**每个字段自己的宽度**把宿主给的初值写进去。
///
/// 值有三种来源（[`VaInitVal`]）：常量 / 帧内地址（`StackAddr`）/ 保存区基址（`StackAddr`）。
/// 最后把原 `VaStart` 改成 `Copy ap`——结果值即对象地址。
fn expand_start(
    func: &mut Function,
    b: Block,
    ii: Inst,
    init: &VaInit,
    va: &VaInfo,
    slots: &AbiSlots,
) -> Result<(), IrError> {
    {
        let inst = func.dfg.inst_data(ii);
        if inst.results.is_empty() {
            return Err(IrError::Internal("va_start：缺结果值（对象地址）".into()));
        }
    }
    if init.fields.len() != va.fields.len() {
        return Err(IrError::Internal(format!(
            "va_start（保存区形态）：`va.init` 给了 {} 个字段初值，但布局有 {} 个字段",
            init.fields.len(),
            va.fields.len()
        )));
    }
    let pos = func
        .dfg
        .block(b)
        .inst_order
        .iter()
        .position(|&x| x == ii)
        .ok_or_else(|| IrError::Internal("va_start：指令不在块序里".into()))?;
    let mut out: Vec<Inst> = Vec::new();
    // ap = StackAddr(-obj_depth)：对象槽（深度由 `plan_abi_slots` 排在前端局部槽之下）
    let ap = {
        let i = func.make_inst(
            Opcode::StackAddr,
            b,
            smallvec::smallvec![],
            smallvec::smallvec![Immediate::Int(-(slots.obj_depth as i64))],
            &[TypeId::PTR],
            InstFlags::NONE,
        );
        let v = func.dfg.inst_data(i).results[0];
        out.push(i);
        v
    };
    // 逐字段写（宽度 = 字段自己的宽度；地址类字段写指针）
    for (f, val) in va.fields.iter().zip(init.fields.iter()) {
        let field_ty = int_ty(f.size)?;
        let value = match val {
            // 初值已经是该字段的位模式；直接构造字段宽度常量，不经宿主字长。
            VaInitVal::Imm(v) => mk_const(func, b, &mut out, *v as i64, field_ty),
            VaInitVal::FrameOff(off) => {
                pointer_field(func, f.size)?;
                let offset = off
                    .checked_add(slots.shift)
                    .ok_or_else(|| IrError::Semantic("va_start: frame offset overflow".into()))?;
                // 帧基址相对偏移 X ⇒ `StackAddr(X + shift)`（`StackAddr(v)` 的地址 =
                // `fp + v - shift`）；正偏移（调用方的栈实参区）也走这一条。
                let i = func.make_inst(
                    Opcode::StackAddr,
                    b,
                    smallvec::smallvec![],
                    smallvec::smallvec![Immediate::Int(offset)],
                    &[TypeId::PTR],
                    InstFlags::NONE,
                );
                let v = func.dfg.inst_data(i).results[0];
                out.push(i);
                v
            }
            VaInitVal::SaveOff(off) => {
                pointer_field(func, f.size)?;
                let offset = slots
                    .save_base_v
                    .checked_add(i64::from(*off))
                    .ok_or_else(|| IrError::Semantic("va_start: save offset overflow".into()))?;
                // 保存区基址（管线分配的那段；"要求连续"时在**帧顶**，否则在前端局部槽之下）
                // + 形状给的静态偏移：AAPCS64 的 `__gr_top`/`__vr_top` 就是"本类区域的顶端"。
                // 基址的 `StackAddr` 立即数由 `plan_abi_slots` 统一给出（`save_base_v`）——
                // 它把"与 shift 有关/无关"这件事收在一处，这里不重算。
                let i = func.make_inst(
                    Opcode::StackAddr,
                    b,
                    smallvec::smallvec![],
                    smallvec::smallvec![Immediate::Int(offset)],
                    &[TypeId::PTR],
                    InstFlags::NONE,
                );
                let v = func.dfg.inst_data(i).results[0];
                out.push(i);
                v
            }
        };
        // 地址 = ap + 字段偏移（0 偏移直接用 ap，省一条 add）
        let addr = if f.offset == 0 {
            ap
        } else {
            let off_v = mk_iconst(func, b, &mut out, i64::from(f.offset));
            mk_binop(func, b, &mut out, Opcode::Iadd, ap, off_v, TypeId::PTR)
        };
        mk_store(func, b, &mut out, value, addr);
    }
    {
        let inst = func.dfg.inst_mut(ii);
        inst.opcode = Opcode::Copy;
        inst.operands = smallvec::smallvec![ap];
        inst.immediates = smallvec::smallvec![];
    }
    func.refresh_inst_uses(ii);
    move_new_before(func, b, pos, &out)?;
    Ok(())
}

/// 把新指令按 `new_insts` 的顺序插到块序的 `pos` 之前。
///
/// **不依赖任何位置假设**：不猜"`make_inst` 落在块尾"、也不用"弹 N 次 / 摘 N 条"的写法
/// （本轮实测这两种都被顺序细节坑过）。直接**重建块序**：遍历原序，在 `pos` 处插入
/// `new_insts`，并跳过原序里属于 `new_insts` 的项（它们已被 `make_inst` 放进去了，只保留一次）。
fn move_new_before(
    func: &mut Function,
    b: Block,
    pos: usize,
    new_insts: &[Inst],
) -> Result<(), IrError> {
    if new_insts.is_empty() {
        return Ok(());
    }
    let order = &mut func.dfg.block_mut(b).inst_order;
    let old: Vec<Inst> = order.clone();
    // 字节复制会生成多条指令，集合查找避免重排退化为对象大小的平方。
    let added: std::collections::HashSet<_> = new_insts.iter().copied().collect();
    let mut rebuilt: Vec<Inst> = Vec::with_capacity(old.len() + new_insts.len());
    for (k, &x) in old.iter().enumerate() {
        if k == pos {
            rebuilt.extend_from_slice(new_insts);
        }
        if !added.contains(&x) {
            rebuilt.push(x);
        }
    }
    if pos >= old.len() {
        rebuilt.extend_from_slice(new_insts);
    }
    *order = rebuilt;
    Ok(())
}

/// **`va_arg` 的展开**（v20 V6，**唯一实现**）：按 plan 的取参规则跑同一套算法，
/// 对"这是哪份约定"一无所知。
///
/// ```text
/// cur    = load <游标字段宽> [ap + 游标偏移]         ; 宽度 = 字段自己的宽度；往下数式按有符号扩展
/// addr   = base ? load [ap + 基址偏移] + cur : cur   ; 没有基址 ⇒ 游标本身就是要取的地址
/// 有溢出支时：
///   in_reg = icmp <sle|ule> cur, limit - stride      ; 完整对象都能放入保存区
///   ov     = load [ap + 溢出字段偏移]
///   p      = select in_reg, addr, ov
///   advance = counts_down ? cur < 0 : in_reg
///   cur'   = select advance, cur + stride, cur       ; 实际传递大小向上取整到槽
///   ov'    = select in_reg, ov, aligned_ov + 溢出步长
/// 没有溢出支时：
///   p = addr ; cur' = cur + stride
/// val    = load/fload <结果类型> [p]                 ; f32 先取 f64 再窄回（默认提升）
/// 写回游标（按字段宽度截断）与（有溢出支时的）溢出指针
/// ```
///
/// 四份内置约定落在这套数据上（见 `forge_abi::rules::preset_va_shape`）：SysV 是"无符号偏移
/// 游标 + 溢出区"、Win64 是"地址式单游标"、AAPCS64 是"有符号计数 + 溢出区（基准 = 区域顶端）"、
/// RISC-V LP64D 是"地址式游标 + 保存区"。**任何一份约定都不在这里出现名字**。
pub(super) fn expand_arg(
    func: &mut Function,
    b: Block,
    ii: Inst,
    va: &VaInfo,
    agg_slots: &mut Places,
) -> Result<(), IrError> {
    let site = va_arg_site(func, ii)?;
    let (ap, ty, is_fp, is_f32, is_agg) = (site.ap, site.ty, site.is_fp, site.is_f32, site.is_agg);
    let view = forge_abi::TyView::from_ir_type(&func.types.borrow(), ty);
    let access = va
        .arg_rules
        .access(&view)
        .map_err(|msg| IrError::Semantic(msg.into()))?;
    let rule = match access {
        VariadicAccess::Linear(rule) => rule,
        VariadicAccess::Classified(_) => return aggregate::expand(func, b, ii, va, agg_slots),
        // 向量已在提取现场时独立拒绝；这里要指明缺的是哪条形状声明。
        VariadicAccess::NoRead => {
            return Err(IrError::capability(
                "VA_ARG_AGG_RULE",
                "va_arg：本约定没有声明聚合取参规则（`va_list` 形状的 `aggregate_arg`）",
            ));
        }
    };
    let field = |i: usize| -> Result<(u32, u32), IrError> {
        va.fields.get(i).map(|f| (f.offset, f.size)).ok_or_else(|| {
            // 宿主给的 plan 里缺了取参规则引用的字段 ⇒ **输入/数据不一致**，不是能力缺口
            //（v25 M2 修正：这里以前借用了向量缺口的 ID，让台账里那条的语义被稀释）。
            IrError::Internal(format!(
                "va_arg：plan 的 `va.fields` 缺第 {} 个字段（取参规则引用了它）",
                i + 1
            ))
        })
    };
    let (cur_off, cur_size) = field(rule.cursor)?;
    let pointer_bytes = func.types.borrow().data_layout.pointer_size(0);
    let cur_ty = int_ty(cur_size.max(pointer_bytes))?;
    int_ty(cur_size)?;
    if rule.base.is_none() {
        pointer_field(func, cur_size)?;
    }
    for index in [rule.base, rule.overflow].into_iter().flatten() {
        pointer_field(func, field(index)?.1)?;
    }
    let size = u64::from(func.types.borrow().size_bytes(ty));
    // 默认提升属于值的表示；间接传递只替换槽中的载体，不改变副本里的对象类型。
    let promoted_ty = if is_f32 { TypeId::F64 } else { ty };
    let object_size = u64::from(func.types.borrow().size_bytes(promoted_ty));
    let indirect = rule.passing.is_indirect(object_size);
    if !rule.align.is_valid() {
        return Err(IrError::Semantic("va_arg: invalid alignment limit".into()));
    }
    let carrier_ty = if indirect { TypeId::PTR } else { promoted_ty };
    // 指针大小、指针对齐与槽宽均来自各自的声明；被指对象再宽、再过对齐，
    // 也不能使参数指针跳过后面的槽。直接构造的 plan 同样要校验对齐。
    let align = rule
        .align
        .resolve(func.types.borrow().alignment(carrier_ty));
    let passed_size = if indirect {
        u64::from(pointer_bytes)
    } else {
        object_size
    };
    if !align.is_power_of_two() {
        return Err(IrError::Semantic(
            "va_arg: unsupported object alignment in saved slots".into(),
        ));
    }
    crate::pipeline::frame_bounds::FrameBounds::new(pointer_bytes)?.value(u64::from(align))?;
    let step = object_step(passed_size, rule.step, pointer_bytes)?;
    let overflow_step = object_step(passed_size, rule.overflow_step, pointer_bytes)?;
    let pos = func
        .dfg
        .block(b)
        .inst_order
        .iter()
        .position(|&x| x == ii)
        .ok_or_else(|| IrError::Internal("va_arg：指令不在块序里".into()))?;

    let mut out: Vec<Inst> = Vec::new();
    // ① 游标（宽度 = 字段自己的宽度；往下数式是负值 ⇒ 按**有符号**扩展）
    let cur_off_v = mk_iconst(func, b, &mut out, i64::from(cur_off));
    let cur_addr = mk_binop(func, b, &mut out, Opcode::Iadd, ap, cur_off_v, TypeId::PTR);
    let cur_raw = mk_load(func, b, &mut out, cur_addr, int_ty(cur_size)?);
    let cur = if cur_size >= pointer_bytes {
        cur_raw
    } else {
        let op = if rule.cursor_counts_down {
            Opcode::Sextend
        } else {
            Opcode::Uextend
        };
        mk_unop(func, b, &mut out, op, cur_raw, cur_ty)
    };
    let cur = if rule.base.is_none() || rule.cursor_counts_down {
        align_cursor(func, b, &mut out, cur, align)
    } else {
        cur
    };
    // ② 保存区里的地址：有基址 ⇒ 基址值 + 游标；否则游标本身就是地址
    let addr = match rule.base {
        Some(bi) => {
            let (base_off, _) = field(bi)?;
            let off_v = mk_iconst(func, b, &mut out, i64::from(base_off));
            let base_addr = mk_binop(func, b, &mut out, Opcode::Iadd, ap, off_v, TypeId::PTR);
            let base = mk_load(func, b, &mut out, base_addr, TypeId::PTR);
            mk_binop(func, b, &mut out, Opcode::Iadd, base, cur, TypeId::PTR)
        }
        None => {
            // 没有"保存区基址"字段时，游标字段本身就是**指针值**（win64 的
            // overflow_arg_area）：按整数取出（字段宽度不定），再显式 inttoptr
            // 作为地址用——直接把 i64 当 Load 地址会被 Verifier 拒（`LoadAddrNotPointer`）。
            mk_unop(func, b, &mut out, Opcode::Inttoptr, cur, TypeId::PTR)
        }
    };
    // 针对“小于一个槽”的标量（含默认提升后或间接传递的载体）分别计算两区读地址。
    // 复合对象的内存序列及多槽对象从对齐后的首地址开始。游标推进永远基于槽首。
    let big = func.types.borrow().data_layout.endianness == Endianness::Big;
    let payload = |func: &mut Function,
                   out: &mut Vec<Inst>,
                   base: Value,
                   width: u32,
                   policy: forge_abi::plan::SlotPlacement|
     -> Value {
        if (is_agg && !indirect) || passed_size == 0 || passed_size >= u64::from(width) {
            return base;
        }
        let delta = policy
            .payload_offset(big, width, passed_size as u32)
            .expect("载体已证实小于槽宽");
        if delta == 0 {
            return base;
        }
        let offset = mk_iconst(func, b, out, i64::from(delta));
        mk_binop(func, b, out, Opcode::Iadd, base, offset, TypeId::PTR)
    };
    let addr = payload(func, &mut out, addr, rule.step, rule.slot_placement);
    // ③ 取哪个地址（保存区里 / 溢出区）、两条游标各自怎么推进
    let p = match rule.overflow {
        Some(oi) => {
            let (ov_off, _) = field(oi)?;
            let limit = saved_threshold(rule.limit, step, cur_size * 8, rule.signed_limit)?;
            let lim_v = match limit {
                Some(limit) => mk_const(func, b, &mut out, limit, cur_ty),
                None => cur,
            };
            let cc = if limit.is_none() {
                IntCC::Ult // cur < cur 恒假，不读取候选保存区地址。
            } else if rule.signed_limit {
                IntCC::Sle
            } else {
                IntCC::Ule
            };
            let in_reg = {
                let i = func.make_inst(
                    Opcode::Icmp,
                    b,
                    smallvec::smallvec![cur, lim_v],
                    smallvec::smallvec![Immediate::IntCC(cc)],
                    &[TypeId::BOOL],
                    InstFlags::NONE,
                );
                let r = func.dfg.inst_data(i).results[0];
                out.push(i);
                r
            };
            let off_v = mk_iconst(func, b, &mut out, i64::from(ov_off));
            let ov_addr = mk_binop(func, b, &mut out, Opcode::Iadd, ap, off_v, TypeId::PTR);
            let ov = mk_load(func, b, &mut out, ov_addr, TypeId::PTR);
            let aligned_ov = align_cursor(func, b, &mut out, ov, align);
            let ov_payload = payload(
                func,
                &mut out,
                aligned_ov,
                rule.overflow_step,
                rule.overflow_placement,
            );
            let p = mk_select(func, b, &mut out, in_reg, addr, ov_payload, TypeId::PTR);
            // 推进：在保存区里就推游标，否则推溢出指针（各自**只推一边**）
            let step_v = mk_const(func, b, &mut out, i64::from(step), cur_ty);
            let cur_next = mk_binop(func, b, &mut out, Opcode::Iadd, cur, step_v, cur_ty);
            // 顶端负游标在完整对象放不下时也必须耗尽；后续参数不能
            // 再使用被跳过的尾槽。非负时保持原值，不继续无限增加。
            let advance = if rule.cursor_counts_down {
                let zero = mk_const(func, b, &mut out, 0, cur_ty);
                let compare = func.make_inst(
                    Opcode::Icmp,
                    b,
                    smallvec::smallvec![cur, zero],
                    smallvec::smallvec![Immediate::IntCC(IntCC::Slt)],
                    &[TypeId::BOOL],
                    InstFlags::NONE,
                );
                out.push(compare);
                func.dfg.inst_data(compare).results[0]
            } else {
                in_reg
            };
            let cur_out = mk_select(func, b, &mut out, advance, cur_next, cur, cur_ty);
            let ov_step_v = mk_iconst(func, b, &mut out, i64::from(overflow_step));
            let ov_next = mk_binop(
                func,
                b,
                &mut out,
                Opcode::Iadd,
                aligned_ov,
                ov_step_v,
                TypeId::PTR,
            );
            let ov_out = mk_select(func, b, &mut out, in_reg, ov, ov_next, TypeId::PTR);
            store_cursor(func, b, &mut out, cur_out, cur_size, cur_off, ap)?;
            store_at(func, b, &mut out, ov_out, ov_off, ap);
            p
        }
        None => {
            let step_v = mk_const(func, b, &mut out, i64::from(step), cur_ty);
            let cur_next = mk_binop(func, b, &mut out, Opcode::Iadd, cur, step_v, cur_ty);
            store_cursor(func, b, &mut out, cur_next, cur_size, cur_off, ap)?;
            addr
        }
    };
    // ④ 所有间接类型共用一次指针加载；宽整数随后由整数合法化继续拆分。
    let p = if indirect {
        mk_load(func, b, &mut out, p, TypeId::PTR)
    } else {
        p
    };
    // 聚合 → 拷贝进自己的帧槽并登记（`agg_slots`）；f32 先取 f64 再窄回；
    //    f64 走 Fload；整数/指针走 Load。
    if is_agg {
        let size = usize::try_from(size)
            .map_err(|_| IrError::Semantic("va_arg: object exceeds host indexing range".into()))?;
        // ABI 槽内填充不是对象字节。复制严格止于 size，且无源对齐证明时只用字节访问；
        // 目标无需支持 I64，也不受大小端影响。快照必须在本次取参位置完成。
        let object_align = func.types.borrow().alignment(ty);
        let (alloca, slot) =
            crate::pipeline::legalize::common::place_addr_of_slot(func, b, size, object_align);
        out.push(alloca);
        let begin = func.dfg.block(b).inst_order.len();
        object_memory::copy(func, b, p, slot, size, None, None);
        out.extend_from_slice(&func.dfg.block(b).inst_order[begin..]);
        // 结果值登记成"住在该槽"，原指令墓碑化，再递归重写它的后续使用
        // （后续 `extractvalue` 因此走地址语义——与聚合展开族同一套机制）。
        let res = func.dfg.inst_data(ii).results[0];
        func.tombstone_inst(ii);
        agg_slots.set(res, Place::Mem(slot));
        move_new_before(func, b, pos, &out)?;
        // 聚合档已经用"值住在槽里"替换了原指令（原 `va_arg` 墓碑化）⇒ **必须提前返回**。
        // 旧实现继续往下走"原指令改 Copy"，会把已墓碑化的 `ii` 重新写成带操作数的
        // Copy（`TombstoneNotCanonical`），并额外生成一条"聚合类型的 load"。
        return Ok(());
    }
    let val = if is_f32 {
        let d = mk_fload(func, b, &mut out, p, TypeId::F64);
        mk_unop(func, b, &mut out, Opcode::Fptrunc, d, ty)
    } else if is_fp {
        mk_fload(func, b, &mut out, p, ty)
    } else {
        mk_load(func, b, &mut out, p, ty)
    };
    // 原指令改 Copy（结果值 = 新取到的值）
    {
        let inst = func.dfg.inst_mut(ii);
        inst.opcode = Opcode::Copy;
        inst.operands = smallvec::smallvec![val];
        inst.immediates = smallvec::smallvec![];
    }
    func.refresh_inst_uses(ii);
    move_new_before(func, b, pos, &out)?;
    Ok(())
}

/// 运算宽度与字段宽度可能不同（例如 64 位地址配 32 位偏移），只在确需时截断。
fn store_cursor(
    func: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    cur: Value,
    cur_size: u32,
    off: u32,
    ap: Value,
) -> Result<(), IrError> {
    let stored = if func.dfg.value_type(cur) == Some(int_ty(cur_size)?) {
        cur
    } else {
        mk_unop(func, b, out, Opcode::Ireduce, cur, int_ty(cur_size)?)
    };
    store_at(func, b, out, stored, off, ap);
    Ok(())
}
