//! 固定向量按 lane 拆为标量 SSA；是否拆分来自目标寄存器档位，不维护 ISA 名单。
//!
//! 参照 LLVM Scalarizer 的 scatter/gather 与两阶段 PHI：先建立 lane 身份，再改写
//! 入边。ABI 先物化对象与载体，本层保留合法的原生调用边界，不用算术 lane 冒充 ABI。
use super::emit::Emit;
use super::{ChangeSet, IrSize};
use crate::{IrError, TargetMachine};
use forge_ir::entity::map::SecondaryMap;
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::*;
use std::collections::HashMap;

mod lanes;
mod memory;
#[cfg(test)]
mod tests;

type Parts = SecondaryMap<Value, Vec<Value>>;

fn unsupported(detail: impl Into<String>) -> IrError {
    IrError::capability("VECTOR_SCALARIZE", detail.into())
}

/// 动态 TypeId 也从目标类型库读取真实宽度；寄存器类的兜底不能证明向量容量。
pub(crate) fn required<M: TargetMachine>(machine: &M, types: &TypeStore, ty: TypeId) -> bool {
    types.is_vector(ty)
        && !machine
            .reg_info()
            .vector_tiers()
            .iter()
            .any(|&tier| u32::from(tier) >= types.size_bytes(ty))
}

pub(crate) fn needed<M: TargetMachine>(machine: &M, f: &Function) -> bool {
    // 混洗统一使用本层的 lane 选择；原生 ABI 值在边界重组，不再保留第二套字节搬移算法。
    if f.dfg
        .insts()
        .any(|(_, d)| d.opcode == Opcode::ShuffleVector)
    {
        return true;
    }
    // 逐值判据复用一份类型快照，不让取锁次数随函数操作数数增长。
    let types = f.types.borrow();
    f.dfg
        .blocks()
        .flat_map(|(_, b)| b.param_values.iter().copied())
        .chain(
            f.dfg
                .insts()
                .flat_map(|(_, d)| d.operands.iter().chain(&d.results).copied()),
        )
        .any(|v| {
            f.dfg
                .value_type(v)
                .is_some_and(|ty| required(machine, &types, ty))
        })
}

fn shape(f: &Function, ty: TypeId) -> Result<(TypeId, usize, u32), IrError> {
    let t = f.types.borrow();
    let element = t
        .element_type(ty)
        .ok_or_else(|| unsupported("需要固定向量元素类型"))?;
    let count = t
        .vector_len(ty)
        .ok_or_else(|| unsupported("不支持可伸缩向量"))? as usize;
    let bits = t
        .scalar_bits(element)
        .ok_or_else(|| unsupported("向量元素需要标量位表示"))?;
    if count == 0
        || bits == 0
        || !bits.is_multiple_of(8)
        || !(t.is_int(element) || t.is_float(element))
    {
        return Err(unsupported("固定向量需要非空、整字节的整数或浮点元素"));
    }
    drop(t);
    f.types.layout(ty)?;
    Ok((element, count, bits / 8))
}

pub(super) fn expand<M: TargetMachine>(
    f: &mut Function,
    machine: &M,
) -> Result<ChangeSet, IrError> {
    if !needed(machine, f) {
        return Ok(ChangeSet::default());
    }
    let before = IrSize::of(f);
    // 只保存输入向量的分类事实；改写会驻留新标量/地址类型，读快照不能跨越这些写入。
    // 释放快照后仍可按稳定 TypeId 查询分类，避免触发整个类型表的 COW 克隆。
    let vector_types: HashMap<TypeId, bool> = {
        let types = f.types.borrow();
        f.dfg
            .values()
            .filter_map(|(value, _)| f.dfg.value_type(value))
            .filter(|ty| types.is_vector(*ty))
            .map(|ty| (ty, required(machine, &types, ty)))
            .collect()
    };
    let vector = |f: &Function, v: Value| {
        f.dfg
            .value_type(v)
            .is_some_and(|ty| vector_types.contains_key(&ty))
    };
    let jobs: Vec<_> = f
        .dfg
        .insts()
        .filter(|(_, d)| {
            !forge_ir::ir::terminator::is_terminator_opcode(&d.opcode)
                && d.operands.iter().chain(&d.results).any(|&v| vector(f, v))
        })
        .map(|(id, _)| id)
        .collect();
    // 先检查形态和内存效果，拒绝不能保持单次 volatile/atomic 访问的展开。
    for &at in &jobs {
        lanes::validate(f, f.dfg.inst_data(at))?;
        let d = f.dfg.inst_data(at);
        if matches!(d.opcode, Opcode::Call | Opcode::CallIndirect)
            && d.operands.iter().chain(&d.results).any(|v| {
                f.dfg
                    .value_type(*v)
                    .is_some_and(|ty| vector_types.get(&ty).copied().unwrap_or(false))
            })
        {
            return Err(unsupported("调用向量尚未按目标 ABI 载体物化"));
        }
    }
    let mut parts = Parts::new();
    let blocks: Vec<_> = f.dfg.blocks().map(|(b, _)| b).collect();
    let mut retired = Vec::new();
    for &block in &blocks {
        let params = f.dfg.block(block).param_values.clone();
        for (index, value) in params.iter().copied().enumerate().rev() {
            if !vector(f, value) {
                continue;
            }
            let ty = f.dfg.value_type(value).unwrap();
            let (element, count, _) = shape(f, ty)?;
            if block == f.entry() {
                if vector_types[&ty] {
                    return Err(unsupported("入口向量尚未按目标 ABI 载体物化"));
                }
                let at = f
                    .dfg
                    .block(block)
                    .inst_order
                    .first()
                    .copied()
                    .or_else(|| f.dfg.block_terminator(block))
                    .ok_or_else(|| unsupported("入口缺少指令"))?;
                let mut e = Emit::before(f, at);
                let slot = memory::slot(&mut e, ty);
                e.store(value, slot);
                parts.insert(value, memory::load(&mut e, slot, ty)?);
            } else {
                // 只改参数表；入边仍保留原值，全部 lane 定义就绪后整体改写终结符。
                parts.insert(
                    value,
                    f.split_block_param_shallow(block, index, &vec![element; count]),
                );
                retired.push(value);
            }
        }
    }
    let mut pending = jobs;
    let mut kills = Vec::new();
    while !pending.is_empty() {
        let old_len = pending.len();
        let mut next = Vec::new();
        for at in pending {
            let d = f.dfg.inst_data(at).clone();
            if d.operands
                .iter()
                .any(|&v| vector(f, v) && !parts.contains_key(v))
            {
                next.push(at);
                continue;
            }
            if matches!(d.opcode, Opcode::Call | Opcode::CallIndirect) {
                let args: Vec<_> = d
                    .operands
                    .iter()
                    .map(|&v| {
                        if let Some(values) = parts.get(v) {
                            let ty = f.dfg.value_type(v).unwrap();
                            memory::gather(&mut Emit::before(f, at), ty, values)
                        } else {
                            Ok(v)
                        }
                    })
                    .collect::<Result<_, _>>()?;
                f.dfg.inst_mut(at).operands = args.into_iter().collect();
                f.refresh_inst_uses(at);
                for value in d.results {
                    if vector(f, value) {
                        let ty = f.dfg.value_type(value).unwrap();
                        let mut e = Emit::after(f, at);
                        let slot = memory::slot(&mut e, ty);
                        e.store(value, slot);
                        parts.insert(value, memory::load(&mut e, slot, ty)?);
                    }
                }
                continue;
            }
            let result = lanes::rewrite(&mut Emit::before(f, at), &d, &parts)?;
            if let Some(&value) = d.results.first() {
                if vector(f, value) {
                    parts.insert(value, result);
                } else {
                    f.replace_all_uses(value, result[0]);
                }
            }
            kills.push(at);
        }
        if next.len() == old_len {
            return Err(unsupported("向量定义存在未解析的 SSA 来源"));
        }
        pending = next;
    }
    // 按每条真实入边分别展开；同一分支两个目标相同、实参不同也不能混淆。
    for block in blocks {
        let Some(at) = f.dfg.block_terminator(block) else {
            continue;
        };
        let original = f.dfg.inst_data(at).clone();
        f.try_map_edge_args(block, |_, _, args| -> Result<_, IrError> {
            Ok(args
                .iter()
                .flat_map(|v| parts.get(*v).cloned().unwrap_or_else(|| vec![*v]))
                .collect())
        })?;
        if f.dfg.term_kind(block) == Some(TermKind::Return) {
            let args: Vec<_> = original
                .operands
                .iter()
                .map(|&v| {
                    if let Some(values) = parts.get(v) {
                        let ty = f.dfg.value_type(v).unwrap();
                        if vector_types[&ty] {
                            return Err(unsupported("返回向量尚未按 ABI 物化"));
                        }
                        memory::gather(&mut Emit::before(f, at), ty, values)
                    } else {
                        Ok(v)
                    }
                })
                .collect::<Result<_, _>>()?;
            f.set_return_values(block, args);
        }
        let now = f.dfg.block_terminator(block).unwrap();
        if f.dfg
            .inst_data(now)
            .operands
            .iter()
            .any(|v| parts.contains_key(*v))
        {
            return Err(unsupported("该终结符仍有未物化的向量使用"));
        }
        let data = f.dfg.inst_mut(now);
        data.loc = original.loc.clone();
        data.flags = original.flags;
        if data.metadata().is_empty() {
            for metadata in original.metadata() {
                data.attach_metadata(metadata.clone());
            }
        }
    }
    for at in kills {
        f.tombstone_inst(at);
    }
    for value in retired {
        f.dfg.set_value_type(value, TypeId::VOID);
    }
    Ok(IrSize::of(f).delta_to(before, false))
}
