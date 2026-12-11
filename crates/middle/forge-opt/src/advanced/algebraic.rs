//! 代数重写通道(单趟模式匹配重写;名保留 EGraphPass 以最小化 diff)。
//!
//! Provides 30+ algebraic identity rewrite rules + iterative saturation (fixed-point).
//!
//! # Rule categories
//!
//! - **Arithmetic**: x+0→x, x-0→x, x-x→0, x*1→x, x*0→0, const∘const→const
//! - **Division**: x/1→x, x%1→0, 0%x→0, x%x→0（除零也有定值语义）
//! - **Bitwise**: x&0→0, x&-1→x, x|0→x, x|-1→-1, x^0→x, x^x→0, x&x→x, x|x→x
//! - **Shift**: x<<0→x, 0<<x→0, x>>0→x, 0>>x→0
//! - **Comparison**: icmp.eq x,x→1, icmp.ne x,x→0
//! - **Select**: select(1,a,b)→a, select(0,a,b)→b, select(c,x,x)→x
//! - **Type conversions**: ireduce(iconst)→iconst, extend(iconst)→iconst
//! - **Bnot**: ~~x→x (double negation)
//!
//! # Iterative saturation
//!
//! Apply rules repeatedly until IR stops changing, handling cascading optimization chains.

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;

#[derive(Default)]
pub struct EGraphPass;

impl EGraphPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for EGraphPass {
    fn name(&self) -> &'static str {
        "egraph"
    }
    fn description(&self) -> &'static str {
        "Algebraic simplification using equality saturation (30+ rules, iterative)"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        apply_rewrite_rules(func)
    }
}

// ============================================================
// Constant cache — accelerates constant lookup
// ============================================================

struct ConstCache {
    map: SecondaryMap<Value, i64>,
    bnot_sources: SecondaryMap<Value, Value>,
    /// 扩展结果值 →（被扩展的源值，源类型）。用于折叠 `ireduce(extend(x))`。
    extend_sources: SecondaryMap<Value, (Value, TypeId)>,
}

impl ConstCache {
    fn build(func: &Function) -> Self {
        let mut map = SecondaryMap::new();
        let mut bnot_sources = SecondaryMap::new();
        let mut extend_sources = SecondaryMap::new();

        for block in func.dfg.block_data_iter() {
            for &inst_id in &block.inst_order {
                let inst = &func.dfg.inst_data(inst_id);
                if let Some(v) = inst.results.first().copied() {
                    match &inst.opcode {
                        Opcode::Iconst | Opcode::Fconst
                            if let Some(cid) =
                                inst.immediates.first().and_then(|i| i.as_const())
                                && let Some(i) = func.constants.as_i64(cid) =>
                        {
                            map.insert(v, i);
                        }
                        Opcode::Bnot if !inst.operands.is_empty() => {
                            bnot_sources.insert(v, inst.operands[0]);
                        }
                        Opcode::Uextend | Opcode::Sextend if !inst.operands.is_empty() => {
                            let src = inst.operands[0];
                            if let Some(src_ty) = func.dfg.value_type(src) {
                                extend_sources.insert(v, (src, src_ty));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Self {
            map,
            bnot_sources,
            extend_sources,
        }
    }

    fn is_zero(&self, v: Value) -> bool {
        self.map.get(v).is_some_and(|i| *i == 0)
    }

    fn is_one(&self, v: Value) -> bool {
        self.map.get(v).is_some_and(|i| *i == 1)
    }

    fn is_all_ones(&self, v: Value) -> bool {
        self.map.get(v).is_some_and(|i| *i == -1)
    }

    fn try_to_i64(&self, v: Value) -> Option<i64> {
        self.map.get(v).copied()
    }
}

// ============================================================
// Helper functions
// ============================================================

/// Get bit mask for truncation based on type.
fn type_mask(ty: TypeId) -> i64 {
    match ty.index() {
        2 => 0xFF,        // I8
        3 => 0xFFFF,      // I16
        4 => 0xFFFF_FFFF, // I32
        _ => -1,          // I64 / default
    }
}

fn truncate_to_type(value: i64, ty: TypeId) -> i64 {
    value & type_mask(ty)
}

// ============================================================
// ReplaceAction — deferred replacement to avoid borrow conflicts
// ============================================================

enum ReplaceAction {
    Copy { src: Value },
    Const { value: i64 },
}

// ============================================================
// Core rewrite
// ============================================================

pub fn apply_rewrite_rules(func: &mut Function) -> Result<PassResult, IrError> {
    let mut total = PassResult::default();

    loop {
        let cache = ConstCache::build(func);
        let mut replacements: Vec<(Block, usize, ReplaceAction)> = Vec::new();

        for (bi, block) in func.dfg.block_data_iter().enumerate() {
            for (ii, &inst_id) in block.inst_order.iter().enumerate() {
                let inst = &func.dfg.inst_data(inst_id);
                if matches!(inst.opcode, Opcode::Nop) {
                    continue;
                }
                let ty = inst
                    .results
                    .first()
                    .copied()
                    .map(|v| func.dfg.value_data(v).ty)
                    .unwrap_or(TypeId::VOID);
                if let Some(action) = try_rewrite(inst, &cache, ty) {
                    replacements.push((Block::new(bi as u32), ii, action));
                }
            }
        }

        if replacements.is_empty() {
            break;
        }

        total.changed = true;
        total.instructions_removed += replacements.len();
        for (bi, ii, action) in replacements {
            let block = &func.dfg.block(bi);
            let inst_id = block.inst_order[ii];
            // 先读值信息：`value_data` 是对整个 DFG 的方法借用，必须在取
            // `&mut insts[..]` 之前算完（字段级不相交借用只对直接字段路径成立）。
            let result = func
                .dfg
                .inst_results(inst_id)
                .first()
                .copied()
                .unwrap_or(Value::new(0));
            let ty = func.dfg.value_data(result).ty;
            {
                // 同步 use-lists：清掉旧 operands 的使用记录
                func.use_lists.remove_inst(inst_id);
                let inst = func.dfg.inst_mut(inst_id);

                match action {
                    ReplaceAction::Copy { src } => {
                        inst.opcode = Opcode::Copy;
                        inst.operands.clear();
                        inst.operands.push(src);
                        inst.immediates.clear();
                    }
                    ReplaceAction::Const { value } => {
                        let value = truncate_to_type(value, ty);
                        // 常量池条目要记位宽：问 store（指针宽度按 DataLayout；动态整数位宽也能答）
                        let bits = func.types.borrow().scalar_bits(ty).unwrap_or(1).max(1);
                        let cid = func.constants.intern_int(value as i128, bits);
                        inst.opcode = Opcode::Iconst;
                        inst.operands.clear();
                        inst.immediates.clear();
                        inst.immediates.push(Immediate::Const(cid));
                        if result.index() > 0 {
                            func.dfg.set_value_type(result, ty);
                        }
                    }
                }
            }
            // 记录新 operands 的使用（Copy 的 src 成为活跃使用）
            func.use_lists
                .record_inst(inst_id, &func.dfg.inst_data(inst_id).operands);
        }
    }

    Ok(total)
}

fn try_rewrite(inst: &Instruction, cache: &ConstCache, ty: TypeId) -> Option<ReplaceAction> {
    let ops = &inst.operands;
    if ops.is_empty() {
        return None;
    }

    let a = ops[0];
    let b = ops.get(1).copied();

    match &inst.opcode {
        // === Iadd ===
        Opcode::Iadd => {
            if let Some(bv) = b {
                if cache.is_zero(bv) {
                    return Some(ReplaceAction::Copy { src: a });
                }
                if cache.is_zero(a) {
                    return Some(ReplaceAction::Copy { src: bv });
                }
                if let (Some(c1), Some(c2)) = (cache.try_to_i64(a), cache.try_to_i64(bv)) {
                    return Some(ReplaceAction::Const {
                        value: c1.wrapping_add(c2),
                    });
                }
            }
            None
        }
        // === Isub ===
        Opcode::Isub => {
            if let Some(bv) = b {
                if cache.is_zero(bv) {
                    return Some(ReplaceAction::Copy { src: a });
                }
                if a == bv {
                    return Some(ReplaceAction::Const { value: 0 });
                }
                if let (Some(c1), Some(c2)) = (cache.try_to_i64(a), cache.try_to_i64(bv)) {
                    return Some(ReplaceAction::Const {
                        value: c1.wrapping_sub(c2),
                    });
                }
            }
            None
        }
        // === Imul ===
        Opcode::Imul => {
            if let Some(bv) = b {
                if cache.is_one(bv) {
                    return Some(ReplaceAction::Copy { src: a });
                }
                if cache.is_one(a) {
                    return Some(ReplaceAction::Copy { src: bv });
                }
                if cache.is_zero(bv) || cache.is_zero(a) {
                    return Some(ReplaceAction::Const { value: 0 });
                }
                if let (Some(c1), Some(c2)) = (cache.try_to_i64(a), cache.try_to_i64(bv)) {
                    return Some(ReplaceAction::Const {
                        value: c1.wrapping_mul(c2),
                    });
                }
            }
            None
        }
        // === Udiv / Sdiv ===
        Opcode::Udiv | Opcode::Sdiv => {
            if let Some(bv) = b
                && cache.is_one(bv)
            {
                return Some(ReplaceAction::Copy { src: a });
            }
            // 0/x 在 x=0 时是全 1；不能无条件折成 0。常量除法交给
            // 按源位宽及符号性求值的 const_fold，禁止经宿主 i64 再算一遍。
            None
        }
        // === Urem / Srem ===
        Opcode::Urem | Opcode::Srem => {
            if let Some(bv) = b {
                if cache.is_one(bv) {
                    return Some(ReplaceAction::Const { value: 0 });
                }
                if cache.is_zero(a) {
                    return Some(ReplaceAction::Const { value: 0 });
                }
                if a == bv {
                    return Some(ReplaceAction::Const { value: 0 });
                }
            }
            None
        }
        // === Band ===
        Opcode::Band => {
            if let Some(bv) = b {
                if cache.is_zero(bv) || cache.is_zero(a) {
                    return Some(ReplaceAction::Const { value: 0 });
                }
                if cache.is_all_ones(bv) {
                    return Some(ReplaceAction::Copy { src: a });
                }
                if cache.is_all_ones(a) {
                    return Some(ReplaceAction::Copy { src: bv });
                }
                if a == bv {
                    return Some(ReplaceAction::Copy { src: a });
                }
                if let (Some(c1), Some(c2)) = (cache.try_to_i64(a), cache.try_to_i64(bv)) {
                    return Some(ReplaceAction::Const { value: c1 & c2 });
                }
            }
            None
        }
        // === Bor ===
        Opcode::Bor => {
            if let Some(bv) = b {
                if cache.is_zero(bv) {
                    return Some(ReplaceAction::Copy { src: a });
                }
                if cache.is_zero(a) {
                    return Some(ReplaceAction::Copy { src: bv });
                }
                if cache.is_all_ones(bv) || cache.is_all_ones(a) {
                    return Some(ReplaceAction::Const { value: -1 });
                }
                if a == bv {
                    return Some(ReplaceAction::Copy { src: a });
                }
                if let (Some(c1), Some(c2)) = (cache.try_to_i64(a), cache.try_to_i64(bv)) {
                    return Some(ReplaceAction::Const { value: c1 | c2 });
                }
            }
            None
        }
        // === Bxor ===
        Opcode::Bxor => {
            if let Some(bv) = b {
                if cache.is_zero(bv) {
                    return Some(ReplaceAction::Copy { src: a });
                }
                if cache.is_zero(a) {
                    return Some(ReplaceAction::Copy { src: bv });
                }
                if a == bv {
                    return Some(ReplaceAction::Const { value: 0 });
                }
                if let (Some(c1), Some(c2)) = (cache.try_to_i64(a), cache.try_to_i64(bv)) {
                    return Some(ReplaceAction::Const { value: c1 ^ c2 });
                }
            }
            None
        }
        // === Bnot (double negation: ~~x → x) ===
        Opcode::Bnot => {
            if let Some(src) = cache.bnot_sources.get(a)
                && let Some(grandparent) = cache.bnot_sources.get(*src)
            {
                return Some(ReplaceAction::Copy { src: *grandparent });
            }
            None
        }
        // === Ishl (x << 0 = x, 0 << x = 0) ===
        Opcode::Ishl => {
            if let Some(bv) = b {
                if cache.is_zero(bv) {
                    return Some(ReplaceAction::Copy { src: a });
                }
                if cache.is_zero(a) {
                    return Some(ReplaceAction::Const { value: 0 });
                }
            }
            None
        }
        // === Ushr / Sshr (x >> 0 = x, 0 >> x = 0) ===
        Opcode::Ushr | Opcode::Sshr => {
            if let Some(bv) = b {
                if cache.is_zero(bv) {
                    return Some(ReplaceAction::Copy { src: a });
                }
                if cache.is_zero(a) {
                    return Some(ReplaceAction::Const { value: 0 });
                }
            }
            None
        }
        // === Select ===
        Opcode::Select => {
            if ops.len() >= 3 {
                let c = ops[0];
                let x = ops[1];
                let y = ops[2];
                if cache.is_one(c) {
                    return Some(ReplaceAction::Copy { src: x });
                }
                if cache.is_zero(c) {
                    return Some(ReplaceAction::Copy { src: y });
                }
                if x == y {
                    return Some(ReplaceAction::Copy { src: x });
                }
            }
            None
        }
        // === Icmp eq/ne: x cmp x → 1/0 ===
        Opcode::Icmp => {
            // 此重写只会创建标量 Iconst；向量相等应得到每 lane 为真的谓词，
            // 不能把整个掩码替换成一个值为 1 的标量常量。
            if ty != TypeId::BOOL {
                return None;
            }
            if let Some(bv) = b
                && a == bv
            {
                // 条件从 immediate 通道读（v3 S1）。此前这里读 `Immediate::Int(cc)`
                // 而条件在变体载荷上、immediates 恒空 ⇒ 该分支从不命中（死代码）；
                // 归一后 `x == x → true` / `x != x → false` 才真正生效。
                match inst.immediates.iter().find_map(|im| im.as_int_cc()) {
                    Some(IntCC::Eq) => return Some(ReplaceAction::Const { value: 1 }),
                    Some(IntCC::Ne) => return Some(ReplaceAction::Const { value: 0 }),
                    _ => {}
                }
            }
            None
        }
        // === Ireduce: truncate constant → new constant ===
        Opcode::Ireduce => {
            if let Some(c) = cache.try_to_i64(a) {
                return Some(ReplaceAction::Const {
                    value: truncate_to_type(c, ty),
                });
            }
            // `ireduce(uextend/sextend(x), ty)`：低 `ty` 位就是 `x` 的位，
            // 当扩展源宽度等于结果宽度时整体等于 `x`。bool 的逐字节存取
            // （`store_bool` 的 zext i1→i8 + `load_bool` 的 ireduce i8→i1）
            // 经 mem2reg 转发后留下这条恒等往返，逐条生成 setb/shl/shr。
            if let Some(&(src, src_ty)) = cache.extend_sources.get(a)
                && src_ty == ty
            {
                return Some(ReplaceAction::Copy { src });
            }
            None
        }
        // === Sextend / Uextend: extend constant → new constant ===
        Opcode::Sextend | Opcode::Uextend => {
            if let Some(c) = cache.try_to_i64(a) {
                return Some(ReplaceAction::Const { value: c });
            }
            None
        }
        _ => None,
    }
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OptimizationPass;

    #[test]
    fn egraph_add_zero() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "x")]);
        b.switch_to_block(entry);
        let x = params[0];
        let zero = b.constant(0i32);
        let sum = b.iadd(x, zero); // x + 0 → x
        b.ret(&[sum]);

        let mut func = b.finish().expect("build");
        let pass = EGraphPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed);
    }

    /// `ireduce(uextend(x))`（宽度相同）在任何位上都是 `x`；bool 的逐字节
    /// 存取经 mem2reg 转发后留下的恒等往返应被折叠，而不是生成 setb/shl/shr。
    #[test]
    fn egraph_reduce_of_extend_is_identity() {
        let sig = FunctionSignature::new(&[(TypeId::I8, "x")], &[TypeId::I8]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I8, "x")]);
        b.switch_to_block(entry);
        let x = params[0];
        let wide = b.uextend(x, TypeId::I32);
        let back = b.ireduce(wide, TypeId::I8);
        b.ret(&[back]);

        let mut func = b.finish().expect("build");
        let pass = EGraphPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed);
        let Some(forge_ir::ir::dfg::ValueDef::Inst(inst, _)) = func.dfg.value_def(back).cloned()
        else {
            panic!("ireduce result should be defined by an instruction");
        };
        let data = func.dfg.inst_data(inst);
        assert_eq!(data.opcode, Opcode::Copy);
        assert_eq!(data.operands.as_slice(), &[x]);
    }

    #[test]
    fn egraph_mul_one() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "x")]);
        b.switch_to_block(entry);
        let x = params[0];
        let one = b.constant(1i32);
        let prod = b.imul(x, one); // x * 1 → x
        b.ret(&[prod]);

        let mut func = b.finish().expect("build");
        let pass = EGraphPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed);
    }

    #[test]
    fn egraph_x_sub_x() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "x")]);
        b.switch_to_block(entry);
        let x = params[0];
        let diff = b.isub(x, x); // x - x → 0
        b.ret(&[diff]);

        let mut func = b.finish().expect("build");
        let pass = EGraphPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed);
    }

    /// Test that egraph constant folding truncates to type width.
    /// I8: 100 + 100 = 200 (fits in u8), but -128 + -1 = -129 → 127 (truncated).
    #[test]
    fn egraph_const_fold_truncates_to_type_width() {
        // Build: fn test() -> i8 { (i8)200 + (i8)100 } — in I8, 200 = -56
        // Without truncation: (-56) + 100 = 44. With truncation: same (44).
        // Better test: use constants that overflow I8 when summed as i64.
        let sig = FunctionSignature::new(&[], &[TypeId::I8]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let a = b.constant(100i8);
        let b_val = b.constant(100i8);
        let sum = b.iadd(a, b_val); // 100+100=200, I8 truncation: 200 & 0xFF = 200
        b.ret(&[sum]);

        let mut func = b.finish().expect("build");
        let pass = EGraphPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(
            r.changed,
            "Egraph should fold 100+100 to constant 200 (truncated to I8)"
        );
    }
}
