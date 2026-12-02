//! RMW 统一展开为强 CAS 重试 CFG；不在前端猜测机器指令或寄存器宽度。
//! CAS 自身必须保持单次原子性；目标缺该访问宽度时拒绝，绝不能拆字。
use forge_ir::*;
use smallvec::smallvec;

use super::{ChangeSet, IrSize, LegalizeCtx, LegalizePass};
use crate::{IrError, machine::target::TargetMachine};

#[cfg(test)]
#[path = "atomic_tests.rs"]
mod tests;

pub(crate) struct AtomicPass;

impl<M: TargetMachine> LegalizePass<M> for AtomicPass {
    fn name(&self) -> &'static str {
        "atomic-rmw"
    }

    fn run(&self, func: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let caps = crate::pipeline::integer_caps::IntegerCaps::for_machine(ctx.machine)?;
        let before = IrSize::of(func);
        let jobs: Vec<_> = func
            .dfg
            .insts()
            .filter(|(_, d)| d.opcode == Opcode::AtomicRmw)
            .map(|(i, _)| i)
            .collect();
        for inst in jobs {
            expand(func, inst, caps.widths())?;
        }
        Ok(IrSize::of(func).delta_to(before, false))
    }
}

fn value(
    func: &mut Function,
    block: Block,
    op: Opcode,
    args: &[Value],
    imms: &[Immediate],
    ty: TypeId,
) -> Value {
    let id = func.make_inst(
        op,
        block,
        args.iter().copied().collect(),
        imms.iter().cloned().collect(),
        &[ty],
        InstFlags::NONE,
    );
    func.dfg.inst_data(id).results[0]
}

fn expand(func: &mut Function, inst: Inst, widths: &[u16]) -> Result<(), IrError> {
    let source = func.dfg.inst_data(inst).clone();
    let info = source
        .atomic_info()
        .map_err(|e| IrError::Semantic(e.into()))?
        .ok_or_else(|| IrError::Semantic("missing atomic RMW attributes".into()))?;
    let operation = info.operation.expect("decoded RMW operation");
    let ([ptr, operand], [result]) = (source.operands.as_slice(), source.results.as_slice()) else {
        return Err(IrError::Semantic(
            "atomic RMW requires two operands and one result".into(),
        ));
    };
    let ty = func
        .dfg
        .value_type(*operand)
        .ok_or_else(|| IrError::Semantic("atomic operand has no type".into()))?;
    let types = func.types.clone();
    let (integer, pointer, bits, bytes) = {
        let store = types.borrow();
        (
            store.is_int(ty),
            store.is_ptr(ty),
            store.scalar_bits(ty),
            store.size_bytes(ty),
        )
    };
    if !(integer || pointer && operation == AtomicRmwOp::Xchg)
        || integer && bits != Some(bytes * 8)
        || !bytes.is_power_of_two()
        || info.align.is_none_or(|align| align < bytes)
        || matches!(operation, AtomicRmwOp::Fadd | AtomicRmwOp::Fsub)
    {
        return Err(IrError::Semantic(
            "atomic RMW requires an aligned byte-sized integer or pointer exchange".into(),
        ));
    }
    // 暂以通用 CAS 实现所有整数 RMW。原生指令快路径将由目标能力选择，
    // 不能由源语言前端写死 Add/Sub 或某个地址宽度。
    let original = source.block;
    let continuation = func.split_block_before(inst);
    let (retry, params) = func.insert_block_before(continuation, &[ty]);
    let old = params[0];
    let align = info.align.expect("memory access alignment");
    let load = func.make_inst_with_meta_and_loc(
        Opcode::AtomicLoad,
        original,
        smallvec![*ptr],
        smallvec![
            Immediate::Uint(Ordering::Monotonic as u64),
            Immediate::Uint(info.scope as u64),
            Immediate::Uint(u64::from(align))
        ],
        &[ty],
        InstFlags::ATOMIC | InstFlags::SIDE_EFFECT,
        source.mem_flags,
        smallvec![],
        source.loc.clone(),
    );
    let initial = func.dfg.inst_data(load).results[0];
    func.jump(original, retry, [initial]);
    let new = if operation == AtomicRmwOp::Xchg {
        *operand
    } else {
        // 计算载体取目标原生宽度；访存仍保持原类型。窄 signed min/max 必须
        // 在比较前符号扩展，不能把零扩展寄存器里的负数当成正数。
        let bits = bits.expect("integer bits");
        let wide_bits = widths
            .iter()
            .copied()
            .max()
            .map(u32::from)
            .unwrap_or(bits)
            .max(bits);
        let compute_ty = types.int_ty(wide_bits);
        let signed = matches!(operation, AtomicRmwOp::Max | AtomicRmwOp::Min);
        let mut extend = |v| {
            if wide_bits == bits {
                v
            } else {
                value(
                    func,
                    retry,
                    if signed {
                        Opcode::Sextend
                    } else {
                        Opcode::Uextend
                    },
                    &[v],
                    &[],
                    compute_ty,
                )
            }
        };
        let a = extend(old);
        let b = extend(*operand);
        use AtomicRmwOp::*;
        let computed = match operation {
            Add | Sub | And | Or | Xor | Nand => {
                let op = match operation {
                    Add => Opcode::Iadd,
                    Sub => Opcode::Isub,
                    And | Nand => Opcode::Band,
                    Or => Opcode::Bor,
                    Xor => Opcode::Bxor,
                    _ => unreachable!(),
                };
                let v = value(func, retry, op, &[a, b], &[], compute_ty);
                if operation == Nand {
                    value(func, retry, Opcode::Bnot, &[v], &[], compute_ty)
                } else {
                    v
                }
            }
            Max | Min | Umax | Umin => {
                let cc = match operation {
                    Max => IntCC::Sgt,
                    Min => IntCC::Slt,
                    Umax => IntCC::Ugt,
                    Umin => IntCC::Ult,
                    _ => unreachable!(),
                };
                let cmp = value(
                    func,
                    retry,
                    Opcode::Icmp,
                    &[a, b],
                    &[Immediate::IntCC(cc)],
                    TypeId::BOOL,
                );
                value(func, retry, Opcode::Select, &[cmp, a, b], &[], compute_ty)
            }
            _ => unreachable!("validated integer operation"),
        };
        if wide_bits == bits {
            computed
        } else {
            value(func, retry, Opcode::Ireduce, &[computed], &[], ty)
        }
    };
    // 失败只需 relaxed：最终成功 CAS 承担源 RMW 的全部 ordering。
    // 失败返回的 actual 作为下次期望值，始终没有非原子初始读取。
    let cas = func.make_inst_with_meta_and_loc(
        Opcode::Cmpxchg,
        retry,
        smallvec![*ptr, old, new],
        smallvec![
            Immediate::Uint(info.ordering as u64),
            Immediate::Uint(Ordering::Monotonic as u64),
            Immediate::Uint(0),
            Immediate::Uint(info.scope as u64),
            Immediate::Uint(u64::from(align))
        ],
        &[ty],
        InstFlags::ATOMIC | InstFlags::SIDE_EFFECT,
        source.mem_flags,
        smallvec![],
        source.loc,
    );
    let actual = func.dfg.inst_data(cas).results[0];
    let (observed, expected) = if pointer {
        let address_ty = types.int_ty(bytes * 8);
        (
            value(func, retry, Opcode::Ptrtoint, &[actual], &[], address_ty),
            value(func, retry, Opcode::Ptrtoint, &[old], &[], address_ty),
        )
    } else {
        (actual, old)
    };
    let ok = value(
        func,
        retry,
        Opcode::Icmp,
        &[observed, expected],
        &[Immediate::IntCC(IntCC::Eq)],
        TypeId::BOOL,
    );
    func.branch(retry, ok, continuation, [], retry, [actual]);
    func.replace_all_uses(*result, actual);
    func.kill_inst(inst);
    Ok(())
}
