//! KnownBits — 位级数据流分析（Phase 2，对标 LLVM KnownBits）。
//!
//! 对每个 SSA 整数值追踪确定为 0 的位掩码（`zero`）与确定为 1 的位掩码（`one`），
//! 用于消除冗余的 `uextend`/`sextend`、`band` 掩码、已知真假比较与移位边界检查。

use crate::entity::Value;
use crate::entity::map::SecondaryMap;
use crate::ir::dfg::Instruction;
use crate::ir::function::Function;
use crate::ir::opcode::Opcode;

/// 单个整数值的已知位信息（支持至 128 位标量）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownBits {
    /// 类型有效位宽（1..=128）。
    pub bit_width: u32,
    /// 确定为 0 的位掩码（仅低 `bit_width` 位有效）。
    pub zero: u128,
    /// 确定为 1 的位掩码（仅低 `bit_width` 位有效）。
    pub one: u128,
}

impl KnownBits {
    #[inline]
    pub fn mask(bit_width: u32) -> u128 {
        if bit_width == 0 {
            0
        } else if bit_width >= 128 {
            u128::MAX
        } else {
            (1u128 << bit_width) - 1
        }
    }

    /// 全未知（默认保守值）。
    pub fn unknown(bit_width: u32) -> Self {
        Self {
            bit_width,
            zero: 0,
            one: 0,
        }
    }

    /// 从常量构造精确 KnownBits。
    pub fn constant(value: u128, bit_width: u32) -> Self {
        let m = Self::mask(bit_width);
        let v = value & m;
        Self {
            bit_width,
            zero: (!v) & m,
            one: v,
        }
    }

    /// 若全部有效位均已确定，返回常量值。
    pub fn as_constant(self) -> Option<u128> {
        let m = Self::mask(self.bit_width);
        ((self.zero | self.one) == m).then_some(self.one)
    }

    /// 是否已知为非负（最高位确定为 0）。
    pub fn is_non_negative(self) -> bool {
        self.bit_width > 0 && ((self.zero >> (self.bit_width - 1)) & 1) == 1
    }

    /// 是否已知所有高 `bit_width - k` 位全为 0。
    pub fn high_bits_zero(self, low_bits: u32) -> bool {
        if low_bits >= self.bit_width {
            return true;
        }
        let hi_mask = Self::mask(self.bit_width) & !Self::mask(low_bits);
        (self.zero & hi_mask) == hi_mask
    }

    /// 两个 KnownBits 的交汇（保守合并，仅保留双方均确定的位）。
    pub fn meet(self, other: Self) -> Self {
        debug_assert_eq!(self.bit_width, other.bit_width);
        Self {
            bit_width: self.bit_width,
            zero: self.zero & other.zero,
            one: self.one & other.one,
        }
    }
}

/// 函数级 KnownBits 稀疏缓存（支配树单趟前序传播）。
#[derive(Clone, Debug, Default)]
pub struct KnownBitsMap {
    values: SecondaryMap<Value, KnownBits>,
}

impl KnownBitsMap {
    /// 沿支配树前序对 `func` 计算全部整数 SSA 值的 KnownBits。
    pub fn compute(func: &Function) -> Self {
        let mut map = Self::default();
        let Some(entry) = func.entry_block else {
            return map;
        };
        let dom = func.dominator_tree();
        let mut children: SecondaryMap<crate::entity::Block, Vec<crate::entity::Block>> =
            SecondaryMap::new();
        for (b, _) in func.dfg.blocks() {
            if b != entry
                && let Some(p) = dom.idom(b)
            {
                children.get_mut_or_default(p).push(b);
            }
        }
        let mut work = vec![entry];
        while let Some(block) = work.pop() {
            if let Some(bdata) = func.dfg.block_opt(block) {
                for &inst_id in &bdata.inst_order {
                    let inst = func.dfg.inst_data(inst_id);
                    let Some(&res) = inst.results.first() else {
                        continue;
                    };
                    let Some(ty) = func.dfg.value_type(res) else {
                        continue;
                    };
                    let Some(bw) = int_bit_width(func, ty) else {
                        continue;
                    };
                    let kb = eval_inst(func, inst, bw, &map);
                    map.values.insert(res, kb);
                }
            }
            if let Some(ch) = children.get(block) {
                for &c in ch.iter().rev() {
                    work.push(c);
                }
            }
        }
        map
    }

    /// 查询指定 SSA 值的已知位；未记录时返回全未知。
    pub fn get(&self, value: Value, bit_width: u32) -> KnownBits {
        self.values
            .get(value)
            .copied()
            .unwrap_or_else(|| KnownBits::unknown(bit_width))
    }
}

fn int_bit_width(func: &Function, ty: crate::entity::TypeId) -> Option<u32> {
    if !func.types.is_int(ty) {
        return None;
    }
    let bits = func.types.scalar_bits(ty)?;
    (bits > 0 && bits <= 128).then_some(bits)
}

fn eval_inst(func: &Function, inst: &Instruction, bw: u32, map: &KnownBitsMap) -> KnownBits {
    let m = KnownBits::mask(bw);
    match inst.opcode {
        Opcode::Iconst => {
            if let Some(cid) = inst.immediates.first().and_then(|i| i.as_const())
                && let Some(bv) = func.constants.bits(cid)
            {
                return KnownBits::constant(bv.bits, bw);
            }
            KnownBits::unknown(bw)
        }
        Opcode::Copy => inst
            .operands
            .first()
            .map(|&v| map.get(v, bw))
            .unwrap_or_else(|| KnownBits::unknown(bw)),
        Opcode::Band if inst.operands.len() == 2 => {
            let a = map.get(inst.operands[0], bw);
            let b = map.get(inst.operands[1], bw);
            KnownBits {
                bit_width: bw,
                zero: (a.zero | b.zero) & m,
                one: (a.one & b.one) & m,
            }
        }
        Opcode::Bor if inst.operands.len() == 2 => {
            let a = map.get(inst.operands[0], bw);
            let b = map.get(inst.operands[1], bw);
            KnownBits {
                bit_width: bw,
                zero: (a.zero & b.zero) & m,
                one: (a.one | b.one) & m,
            }
        }
        Opcode::Bxor if inst.operands.len() == 2 => {
            let a = map.get(inst.operands[0], bw);
            let b = map.get(inst.operands[1], bw);
            KnownBits {
                bit_width: bw,
                zero: ((a.zero & b.zero) | (a.one & b.one)) & m,
                one: ((a.zero & b.one) | (a.one & b.zero)) & m,
            }
        }
        Opcode::Bnot if inst.operands.len() == 1 => {
            let a = map.get(inst.operands[0], bw);
            KnownBits {
                bit_width: bw,
                zero: a.one & m,
                one: a.zero & m,
            }
        }
        Opcode::Uextend if inst.operands.len() == 1 => {
            let src = inst.operands[0];
            let src_bw = func
                .dfg
                .value_type(src)
                .and_then(|t| int_bit_width(func, t))
                .unwrap_or(bw)
                .min(bw);
            let a = map.get(src, src_bw);
            let hi = m & !KnownBits::mask(src_bw);
            KnownBits {
                bit_width: bw,
                zero: (a.zero | hi) & m,
                one: a.one & KnownBits::mask(src_bw),
            }
        }
        Opcode::Sextend if inst.operands.len() == 1 => {
            let src = inst.operands[0];
            let src_bw = func
                .dfg
                .value_type(src)
                .and_then(|t| int_bit_width(func, t))
                .unwrap_or(bw)
                .min(bw);
            let a = map.get(src, src_bw);
            let hi = m & !KnownBits::mask(src_bw);
            let sign_zero = src_bw > 0 && ((a.zero >> (src_bw - 1)) & 1) == 1;
            let sign_one = src_bw > 0 && ((a.one >> (src_bw - 1)) & 1) == 1;
            KnownBits {
                bit_width: bw,
                zero: (a.zero | if sign_zero { hi } else { 0 }) & m,
                one: (a.one | if sign_one { hi } else { 0 }) & m,
            }
        }
        Opcode::Ireduce if inst.operands.len() == 1 => {
            let src = inst.operands[0];
            let src_bw = func
                .dfg
                .value_type(src)
                .and_then(|t| int_bit_width(func, t))
                .unwrap_or(bw);
            let a = map.get(src, src_bw);
            KnownBits {
                bit_width: bw,
                zero: a.zero & m,
                one: a.one & m,
            }
        }
        Opcode::Ishl if inst.operands.len() == 2 => {
            let a = map.get(inst.operands[0], bw);
            let amt_bw = func
                .dfg
                .value_type(inst.operands[1])
                .and_then(|t| int_bit_width(func, t))
                .unwrap_or(bw);
            if let Some(sh) = map.get(inst.operands[1], amt_bw).as_constant()
                && sh < u128::from(bw)
            {
                let s = sh as u32;
                let low_zeros = KnownBits::mask(s);
                return KnownBits {
                    bit_width: bw,
                    zero: ((a.zero << s) | low_zeros) & m,
                    one: (a.one << s) & m,
                };
            }
            KnownBits::unknown(bw)
        }
        Opcode::Ushr if inst.operands.len() == 2 => {
            let a = map.get(inst.operands[0], bw);
            let amt_bw = func
                .dfg
                .value_type(inst.operands[1])
                .and_then(|t| int_bit_width(func, t))
                .unwrap_or(bw);
            if let Some(sh) = map.get(inst.operands[1], amt_bw).as_constant()
                && sh < u128::from(bw)
            {
                let s = sh as u32;
                let hi_zeros = m & !KnownBits::mask(bw - s);
                return KnownBits {
                    bit_width: bw,
                    zero: ((a.zero >> s) | hi_zeros) & m,
                    one: (a.one >> s) & m,
                };
            }
            KnownBits::unknown(bw)
        }
        Opcode::Select if inst.operands.len() == 3 => {
            let t = map.get(inst.operands[1], bw);
            let f = map.get(inst.operands[2], bw);
            t.meet(f)
        }
        Opcode::Icmp | Opcode::Fcmp => KnownBits {
            bit_width: bw,
            zero: m & !1u128,
            one: 0,
        },
        _ => KnownBits::unknown(bw),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TypeId;
    use crate::ir::builder::FunctionBuilder;
    use crate::ir::types::{FunctionSignature, TypeContext};

    #[test]
    fn known_bits_tracks_uextend_and_mask() {
        let sig = FunctionSignature::new(&[(TypeId::I8, "x")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("kb_uext", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let ext = fb.uextend(params[0], TypeId::I64);
        let mask = fb.const_int(0xff, TypeId::I64);
        let masked = fb.band(ext, mask);
        fb.ret(&[masked]);
        let func = fb.finish().unwrap();

        let kb = KnownBitsMap::compute(&func);
        assert!(kb.get(ext, 64).high_bits_zero(8));
        assert!(kb.get(masked, 64).is_non_negative());
    }
}
