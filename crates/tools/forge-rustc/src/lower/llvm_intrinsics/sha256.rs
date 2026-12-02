//! SHA256 内建的位运算语义。消息字固定为32位；向量对象地址与布局来自目标。
//! 以共享IR展开，既不要求宿主SHA指令，也不注册架构专用运行时函数。
use super::*;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    Message1,
    Message2,
    Rounds2,
}

impl<'tcx> LowerCtxt<'tcx, '_> {
    pub(super) fn lower_sha256(
        &mut self,
        operation: Operation,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
    ) -> Result<(), ForgeError> {
        let count = if matches!(operation, Operation::Rounds2) {
            3
        } else {
            2
        };
        if operands.len() != count {
            return Err(ForgeError::Message(format!(
                "SHA256 operation requires {count} vectors"
            )));
        }
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        for ty in operands
            .iter()
            .map(|operand| operand.ty(&self.body.local_decls, self.tcx))
            .chain(std::iter::once(result_ty))
        {
            let valid = ty.is_simd() && {
                let (count, lane) = ty.simd_size_and_type(self.tcx);
                count == 4 && (lane == self.tcx.types.i32 || lane == self.tcx.types.u32)
            };
            if !valid || self.type_layout(ty)?.size.bytes() != 16 {
                return Err(ForgeError::Message(format!(
                    "SHA256 operation requires four 32-bit lanes, got {ty}"
                )));
            }
        }
        let mut vectors = Vec::with_capacity(count);
        let lane_bytes = self.type_layout(self.tcx.types.u32)?.size.bytes();
        for operand in operands {
            let address = self.operand_argument(operand)?.address;
            let mut lanes = Vec::with_capacity(4);
            for lane in 0..4 {
                let at = self.byte_offset(address, lane * lane_bytes);
                lanes.push(self.load_ty(at, TypeId::I32));
            }
            vectors.push(lanes);
        }
        // 先捕获所有输入。MSG2后两字依赖本轮前两字，不能当作四路独立SIMD算术。
        let a = &vectors[0];
        let b = &vectors[1];
        let output = match operation {
            Operation::Message1 => {
                let mut output = Vec::with_capacity(4);
                for lane in 0..4 {
                    let next = if lane == 3 { b[0] } else { a[lane + 1] };
                    let sigma = self.sha256_sigma(next, [7, 18, 3], true);
                    output.push(self.builder.iadd(a[lane], sigma));
                }
                output
            }
            Operation::Message2 => {
                let mut output = Vec::with_capacity(4);
                for lane in 0..4 {
                    let previous = if lane < 2 {
                        b[lane + 2]
                    } else {
                        output[lane - 2]
                    };
                    let sigma = self.sha256_sigma(previous, [17, 19, 10], true);
                    output.push(self.builder.iadd(a[lane], sigma));
                }
                output
            }
            Operation::Rounds2 => {
                // Intel伪代码从高位写(A,B,E,F)/(C,D,G,H)，IR数组按低lane在前。
                // 第三向量仅低两字参与两轮，不能误用高两字或倒置状态分组。
                let (mut aa, mut bb, mut cc, mut dd) = (b[3], b[2], a[3], a[2]);
                let (mut ee, mut ff, mut gg, mut hh) = (b[1], b[0], a[1], a[0]);
                for &word in &vectors[2][..2] {
                    let sigma = self.sha256_sigma(ee, [6, 11, 25], false);
                    let ef = self.builder.band(ee, ff);
                    let not_e = self.builder.bnot(ee);
                    let neg = self.builder.band(not_e, gg);
                    let choose = self.builder.bxor(ef, neg);
                    let t1 = self.builder.iadd(hh, sigma);
                    let t1 = self.builder.iadd(t1, choose);
                    let t1 = self.builder.iadd(t1, word);
                    let sigma = self.sha256_sigma(aa, [2, 13, 22], false);
                    let ab = self.builder.band(aa, bb);
                    let ac = self.builder.band(aa, cc);
                    let bc = self.builder.band(bb, cc);
                    let majority = self.builder.bxor(ab, ac);
                    let majority = self.builder.bxor(majority, bc);
                    let t2 = self.builder.iadd(sigma, majority);
                    let next_a = self.builder.iadd(t1, t2);
                    let next_e = self.builder.iadd(dd, t1);
                    (aa, bb, cc, dd, ee, ff, gg, hh) = (next_a, aa, bb, cc, next_e, ee, ff, gg);
                }
                vec![ff, ee, bb, aa]
            }
        };
        // 目的地可以与任一输入别名；全部结果产生后一次发布完整向量对象。
        let temporary = self.operand_temp(result_ty)?;
        for (lane, value) in output.into_iter().enumerate() {
            let at = self.byte_offset(temporary, lane as u64 * lane_bytes);
            self.store_ty(value, at, TypeId::I32);
        }
        let address = self.project_place(destination)?.0;
        self.copy_bytes(address, temporary, 16)?;
        Ok(())
    }

    /// 小sigma的最后一项是逻辑右移，大Sigma三项均是32位循环右移。
    fn sha256_sigma(&mut self, value: Value, counts: [i64; 3], shift_last: bool) -> Value {
        let parts = counts.into_iter().enumerate().map(|(index, count)| {
            let amount = self.builder.const_int(count, TypeId::I32);
            if shift_last && index == 2 {
                self.builder.ushr(value, amount)
            } else {
                self.builder.rotr(value, amount)
            }
        });
        let parts: Vec<_> = parts.collect();
        let first = self.builder.bxor(parts[0], parts[1]);
        self.builder.bxor(first, parts[2])
    }
}
