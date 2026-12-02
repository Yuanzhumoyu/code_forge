//! 无进位乘法按GF(2)多项式语义展开，256/512位向量仍是独立的128位组。
//! 稀疏位整数乘法参考BearSSL的ghash_ctmul.c；地址、lane布局和端序遵循编译目标。
//!
//! Copyright (c) 2016 Thomas Pornin <pornin@bolet.org>
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in
//! all copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
//! THE SOFTWARE.
use super::*;

impl<'tcx> LowerCtxt<'tcx, '_> {
    pub(super) fn lower_clmul(
        &mut self,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
        lanes: u64,
    ) -> Result<(), ForgeError> {
        let [a, b, immediate] = operands else {
            return Err(ForgeError::Message(
                "CLMUL requires two vectors and an immediate".into(),
            ));
        };
        if immediate.ty(&self.body.local_decls, self.tcx) != self.tcx.types.u8 {
            return Err(ForgeError::Message("CLMUL immediate must be u8".into()));
        }
        // stdarch的const泛型在O0 MIR中可先写入局部再传递；消费实际值，不要求
        // Operand::Constant这种语法形状，也不根据单态化名字反推立即数。
        let immediate = self.lower_operand(immediate)?;
        let zero = self.builder.const_int(0, TypeId::I8);
        let bit0 = self.builder.const_int(1, TypeId::I8);
        let bit4 = self.builder.const_int(16, TypeId::I8);
        let choose_a = self.builder.band(immediate, bit0);
        let choose_b = self.builder.band(immediate, bit4);
        let choose_a = self.builder.icmp(IntCC::Ne, choose_a, zero);
        let choose_b = self.builder.icmp(IntCC::Ne, choose_b, zero);
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        let lane_bytes = self.type_layout(self.tcx.types.u64)?.size.bytes();
        let bytes = lanes * lane_bytes;
        for ty in [
            a.ty(&self.body.local_decls, self.tcx),
            b.ty(&self.body.local_decls, self.tcx),
            result_ty,
        ] {
            let valid = ty.is_simd() && {
                let (count, lane) = ty.simd_size_and_type(self.tcx);
                count == lanes && (lane == self.tcx.types.i64 || lane == self.tcx.types.u64)
            };
            if !valid || self.type_layout(ty)?.size.bytes() != bytes {
                return Err(ForgeError::Message(format!(
                    "CLMUL requires {lanes} 64-bit lanes, got {ty}"
                )));
            }
        }
        let a = self.operand_argument(a)?.address;
        let b = self.operand_argument(b)?.address;
        let mut inputs = Vec::with_capacity((lanes / 2) as usize);
        for group in 0..lanes / 2 {
            // 仅bit0与bit4参与选半；忽略其余立即数位，不跨越128位组。
            let mut halves = Vec::with_capacity(2);
            for input in [a, b] {
                let low = self.byte_offset(input, group * 2 * lane_bytes);
                let high = self.byte_offset(input, (group * 2 + 1) * lane_bytes);
                halves.push((
                    self.load_ty(low, TypeId::I64),
                    self.load_ty(high, TypeId::I64),
                ));
            }
            let a = self.builder.select(choose_a, halves[0].1, halves[0].0);
            let b = self.builder.select(choose_b, halves[1].1, halves[1].0);
            inputs.push((a, b));
        }
        // 全部输入先捕获，完整结果在临时对象内产生，最后发布；任一输入别名均成立。
        let output = self.operand_temp(result_ty)?;
        for (group, (a, b)) in inputs.into_iter().enumerate() {
            let [low, high] = self.clmul64(a, b);
            for (half, value) in [low, high].into_iter().enumerate() {
                let at = self.byte_offset(output, (group as u64 * 2 + half as u64) * lane_bytes);
                self.store_ty(value, at, TypeId::I64);
            }
        }
        let address = self.project_place(destination)?.0;
        self.copy_bytes(address, output, bytes)?;
        Ok(())
    }

    /// 两个32位多项式按Karatsuba组合为完整128位乘积，异或代替整数进位加法。
    /// 固定64位属于内建数据语义；共享合法化负责映射到32位或更窄的目标整数载体。
    fn clmul64(&mut self, a: Value, b: Value) -> [Value; 2] {
        let mask = self.builder.const_int(u32::MAX, TypeId::I64);
        let shift = self.builder.const_int(32, TypeId::I64);
        let al = self.builder.band(a, mask);
        let bl = self.builder.band(b, mask);
        let ah = self.builder.ushr(a, shift);
        let bh = self.builder.ushr(b, shift);
        let low = self.clmul32(al, bl);
        let high = self.clmul32(ah, bh);
        let ax = self.builder.bxor(al, ah);
        let bx = self.builder.bxor(bl, bh);
        let mixed = self.clmul32(ax, bx);
        let mixed = self.builder.bxor(mixed, low);
        let mixed = self.builder.bxor(mixed, high);
        let mixed_low = self.builder.ishl(mixed, shift);
        let mixed_high = self.builder.ushr(mixed, shift);
        [
            self.builder.bxor(low, mixed_low),
            self.builder.bxor(high, mixed_high),
        ]
    }

    /// 每第四位保留一个数据位，每个卷积系数最多8项，四位空隙足以容纳整数进位。
    /// 乘积按模4位置掩码重新合并，只保留系数奇偶；不使用数据相关分支或查表。
    fn clmul32(&mut self, a: Value, b: Value) -> Value {
        let mut aa = Vec::with_capacity(4);
        let mut bb = Vec::with_capacity(4);
        for residue in 0..4 {
            let mask = self
                .builder
                .const_int(0x11111111u64 << residue, TypeId::I64);
            aa.push(self.builder.band(a, mask));
            bb.push(self.builder.band(b, mask));
        }
        let mut result = self.builder.const_int(0, TypeId::I64);
        for residue in 0..4 {
            let mut product = self.builder.const_int(0, TypeId::I64);
            for index in 0..4 {
                let term = self.builder.imul(aa[index], bb[(residue + 4 - index) % 4]);
                product = self.builder.bxor(product, term);
            }
            let mask = self
                .builder
                .const_int(0x1111111111111111u64 << residue, TypeId::I64);
            let product = self.builder.band(product, mask);
            result = self.builder.bor(result, product);
        }
        result
    }
}
