//! 聚合 SSA 合流按目标整数片段传递完整对象，保留 padding、短尾和并行复制语义。
//! 私有帧槽在循环中会复用，不能用指针 phi 代替对象值；前驱先读完全部片段，
//! 目标块再恢复各自的对象槽。Select 在定义点捕获选中对象，后续只读该快照。
use super::{materialize, object_memory};
use crate::pipeline::agg_expand::{Place, Places};
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Flow {
    /// 每个目标块的原参数类型，真实边仍按原参数位置逐一解码。
    parameters: SecondaryMap<Block, Vec<TypeId>>,
    selects: Vec<Inst>,
    retired: Vec<Value>,
    word: Option<TypeId>,
}

impl Flow {
    /// ABI 实参与对象存储开始消费前，建立所有合流值的身份和对象槽。
    /// 填充 Select 与入边要等调用结果已有对象表示；两阶段之间保留原聚合类型。
    pub(super) fn prepare(
        f: &mut Function,
        widths: &[u16],
        places: &mut Places,
    ) -> Result<Self, IrError> {
        let mut flow = Self::default();
        let blocks: Vec<_> = f
            .dfg
            .blocks()
            .map(|(b, _)| b)
            .filter(|b| *b != f.entry())
            .collect();
        let types = f.types.clone();
        let store = types.borrow();
        for block in blocks {
            let params = f.dfg.block_param_values(block).to_vec();
            let param_types = f.dfg.block(block).params.to_vec();
            if !param_types.iter().any(|ty| store.is_aggregate(*ty)) {
                continue;
            }
            let bits = widths
                .iter()
                .copied()
                .filter(|bits| *bits >= 8 && *bits % 8 == 0)
                .max()
                .ok_or_else(|| object_memory::missing_representation("聚合合流需要目标整数载体"))?;
            let word = f.types.int_ty(u32::from(bits));
            flow.word = Some(word);
            let width = usize::from(bits / 8);
            let count: usize = param_types
                .iter()
                .map(|ty| {
                    if store.is_aggregate(*ty) {
                        (store.size_bytes(*ty) as usize).div_ceil(width)
                    } else {
                        1
                    }
                })
                .sum();
            if count > usize::from(u16::MAX) {
                return Err(IrError::Semantic("聚合合流片段数超出 IR 块参数限制".into()));
            }
            flow.parameters.insert(block, param_types.clone());
            let tail = f.dfg.block(block).inst_order.len();
            // 从后往前拆参数，尚未处理的原下标保持稳定。
            for (index, (&value, &ty)) in params.iter().zip(&param_types).enumerate().rev() {
                if !store.is_aggregate(ty) {
                    continue;
                }
                let size = store.size_bytes(ty) as usize;
                let chunks =
                    f.split_block_param_shallow(block, index, &vec![word; size.div_ceil(width)]);
                let (_, slot) =
                    super::common::place_addr_of_slot(f, block, size, store.alignment(ty));
                for (index, chunk) in chunks.into_iter().enumerate() {
                    let offset = index * width;
                    let address = object_memory::offset(f, block, slot, offset);
                    object_memory::store_word(
                        f,
                        block,
                        address,
                        chunk,
                        width.min(size - offset),
                        None,
                    );
                }
                places.set(value, Place::Mem(slot));
                flow.retired.push(value);
            }
            let order = &mut f.dfg.block_mut(block).inst_order;
            let generated = order.split_off(tail);
            order.splice(0..0, generated);
        }
        flow.selects = f
            .dfg
            .insts()
            .filter_map(|(id, inst)| {
                (inst.opcode == Opcode::Select
                    && inst
                        .results
                        .first()
                        .is_some_and(|v| store.is_aggregate(f.dfg.value_type(*v).unwrap())))
                .then_some(id)
            })
            .collect();
        for &id in &flow.selects {
            let data = f.dfg.inst_data(id);
            let (block, value) = (data.block, data.results[0]);
            let ty = f.dfg.value_type(value).unwrap();
            let tail = f.dfg.block(block).inst_order.len();
            let (_, slot) = super::common::place_addr_of_slot(
                f,
                block,
                store.size_bytes(ty) as usize,
                store.alignment(ty),
            );
            places.set(value, Place::Mem(slot));
            flow.retired.push(value);
            move_before(f, block, tail, id);
        }
        Ok(flow)
    }

    /// 调用结果已有表示后，完成定义点快照和每条真实边；不在前驱写目标槽。
    pub(super) fn finish(self, f: &mut Function, places: &mut Places) -> Result<(), IrError> {
        if self.parameters.is_empty() && self.selects.is_empty() {
            return Ok(());
        }
        let types = f.types.clone();
        let store = types.borrow();
        for id in self.selects {
            let original = f.dfg.inst_data(id).clone();
            let block = original.block;
            let value = original.results[0];
            let tail = f.dfg.block(block).inst_order.len();
            let left = address(f, &store, places, block, original.operands[1])?;
            let right = address(f, &store, places, block, original.operands[2])?;
            let select = f.make_inst(
                Opcode::Select,
                block,
                smallvec::smallvec![original.operands[0], left, right],
                smallvec::smallvec![],
                &[TypeId::PTR],
                InstFlags::NONE,
            );
            let source = f.dfg.inst_data(select).results[0];
            let size = store.size_bytes(f.dfg.value_type(value).unwrap()) as usize;
            // 仅从选中的对象读取，未选中的地址可能没有可读取的对象内容。
            object_memory::copy(
                f,
                block,
                source,
                places.addr(value).unwrap(),
                size,
                None,
                None,
            );
            move_before(f, block, tail, id);
            f.tombstone_inst(id);
        }
        let blocks: Vec<_> = f.dfg.blocks().map(|(b, _)| b).collect();
        for block in blocks {
            if !f
                .dfg
                .block_successors(block)
                .iter()
                .any(|b| self.parameters.contains_key(*b))
            {
                continue;
            }
            f.try_map_edge_args(block, |f, target, args| {
                let Some(params) = self.parameters.get(target) else {
                    return Ok(args.to_vec());
                };
                if params.len() != args.len() {
                    return Err(IrError::Semantic("聚合合流入边实参数量不匹配".into()));
                }
                let word = self.word.unwrap();
                let width = store.size_bytes(word) as usize;
                let mut expanded = Vec::new();
                for (&value, &ty) in args.iter().zip(params) {
                    if !store.is_aggregate(ty) {
                        expanded.push(value);
                        continue;
                    }
                    let size = store.size_bytes(ty) as usize;
                    if size == 0 {
                        continue;
                    }
                    let source = address(f, &store, places, block, value)?;
                    for offset in (0..size).step_by(width) {
                        let src = object_memory::offset(f, block, source, offset);
                        expanded.push(object_memory::load_word(
                            f,
                            block,
                            src,
                            width.min(size - offset),
                            word,
                        ));
                    }
                }
                Ok(expanded)
            })?;
        }
        materialize::materialize_memory_uses(f, places)?;
        for value in self.retired {
            if f.use_lists.has_uses(value) {
                return Err(object_memory::missing_representation(
                    "聚合块参数仍有未物化的使用",
                ));
            }
            f.dfg.set_value_type(value, TypeId::VOID);
        }
        Ok(())
    }
}

fn address(
    f: &mut Function,
    store: &TypeStore,
    places: &mut Places,
    block: Block,
    value: Value,
) -> Result<Value, IrError> {
    if let Some(address) = materialize::ensure_value_addr(f, store, places, block, value)? {
        return Ok(address);
    }
    // undef/poison 可选择任意对象表示；合法的未知来源绝不能被补零。
    if matches!(f.dfg.value_def(value), Some(ValueDef::Inst(id, _)) if matches!(f.dfg.inst_data(*id).opcode, Opcode::Undef | Opcode::Poison))
    {
        let ty = f.dfg.value_type(value).unwrap();
        let size = store.size_bytes(ty) as usize;
        let (_, slot) = super::common::place_addr_of_slot(f, block, size, store.alignment(ty));
        object_memory::write_bytes(f, block, slot, &vec![0; size], None);
        return Ok(slot);
    }
    Err(object_memory::missing_representation(
        "聚合合流来源缺少对象表示",
    ))
}

fn move_before(f: &mut Function, block: Block, tail: usize, at: Inst) {
    let order = &mut f.dfg.block_mut(block).inst_order;
    let generated = order.split_off(tail);
    let pos = order
        .iter()
        .position(|i| *i == at)
        .expect("aggregate definition in block");
    order.splice(pos..pos, generated);
}
