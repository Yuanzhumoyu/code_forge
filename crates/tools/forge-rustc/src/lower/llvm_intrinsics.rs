//! LLVM 内建直接按源语义展开；不查询 FnAbi，也不引入 LLVM 运行时符号。
//! 名字映射留在这个边界，访存、布局与机器指令仍使用共享 IR 和目标契约。
use super::*;

mod clmul;
mod crc32;
mod sha256;

/// 两种查表都以 16 字节为一组，但“索引无效”的位规则不同。
#[derive(Clone, Copy)]
enum ByteLookup {
    X86Shuffle { bytes: u64 },
    NeonTable1 { result_bytes: u64 },
}

impl<'tcx> LowerCtxt<'tcx, '_> {
    pub(super) fn lower_llvm_intrinsic(
        &mut self,
        name: &str,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
    ) -> Result<(), ForgeError> {
        if let Some(op) = crc32::Crc32::from_llvm_name(name) {
            return self.lower_aarch64_crc32(op, operands, destination);
        }
        match name {
            // 后缀和调用方的向量布局均须匹配 NEON 的定宽签名。
            "llvm.aarch64.neon.sqdmulh.v4i16" => {
                self.neon_sqdmulh(operands, destination, 4, 16, "sqdmulh.4h {2}, {0}, {1}")
            }
            "llvm.aarch64.neon.sqdmulh.v8i16" => {
                self.neon_sqdmulh(operands, destination, 8, 16, "sqdmulh.8h {2}, {0}, {1}")
            }
            "llvm.aarch64.neon.sqdmulh.v2i32" => {
                self.neon_sqdmulh(operands, destination, 2, 32, "sqdmulh.2s {2}, {0}, {1}")
            }
            "llvm.aarch64.neon.sqdmulh.v4i32" => {
                self.neon_sqdmulh(operands, destination, 4, 32, "sqdmulh.4s {2}, {0}, {1}")
            }
            "llvm.aarch64.neon.umaxp.v8i8" => self.neon_umaxp(operands, destination, 8, 8),
            "llvm.aarch64.neon.umaxp.v16i8" => self.neon_umaxp(operands, destination, 16, 8),
            "llvm.aarch64.neon.umaxp.v4i16" => self.neon_umaxp(operands, destination, 4, 16),
            "llvm.aarch64.neon.umaxp.v8i16" => self.neon_umaxp(operands, destination, 8, 16),
            "llvm.aarch64.neon.umaxp.v2i32" => self.neon_umaxp(operands, destination, 2, 32),
            "llvm.aarch64.neon.umaxp.v4i32" => self.neon_umaxp(operands, destination, 4, 32),
            "llvm.aarch64.neon.tbl1.v8i8" => self.lower_byte_lookup(
                operands,
                destination,
                ByteLookup::NeonTable1 { result_bytes: 8 },
            ),
            "llvm.aarch64.neon.tbl1.v16i8" => self.lower_byte_lookup(
                operands,
                destination,
                ByteLookup::NeonTable1 { result_bytes: 16 },
            ),
            "llvm.aarch64.isb" => {
                use rustc_target::spec::Arch;
                let [Operand::Constant(domain)] = operands else {
                    return Err(ForgeError::Message(
                        "ISB requires a constant i32 domain".into(),
                    ));
                };
                if !matches!(self.tcx.sess.target.arch, Arch::AArch64 | Arch::Arm64EC)
                    || domain.const_.ty() != self.tcx.types.i32
                    || destination.ty(&self.body.local_decls, self.tcx).ty != self.tcx.types.unit
                {
                    return Err(ForgeError::Message(
                        "ISB requires AArch64 and (i32) -> ()".into(),
                    ));
                }
                let option = domain.const_.try_to_scalar_int().or_else(|| {
                    domain
                        .const_
                        .try_eval_scalar_int(self.tcx, ty::TypingEnv::fully_monomorphized())
                });
                // A64 的 ISB 只定义 SY；不要把保留编码或运行时值默认为全系统屏障。
                // 指令同步不是内存 Fence，也不是可删除的性能提示。无输出的汇编仍带 SIDE_EFFECT。
                if option.map(|v| v.to_u32()) != Some(15) {
                    return Err(ForgeError::Message(
                        "ISB requires the SY domain (15)".into(),
                    ));
                }
                self.builder.inline_asm("isb sy");
                Ok(())
            }
            "llvm.x86.sse2.pause" => {
                if !operands.is_empty()
                    || destination.ty(&self.body.local_decls, self.tcx).ty != self.tcx.types.unit
                {
                    return Err(ForgeError::Message(
                        "pause requires no operands and a unit result".into(),
                    ));
                }
                // Cranelift llvm_x86 同样省略这个处理器性能提示。PAUSE 不访问内存、
                // 不让出 OS 线程，也不建立同步边；周围原子操作仍按原有 IR 契约降级。
                // 不伪造 Fence 或宿主函数，提示未生成不能改变程序的值与内存序。
                Ok(())
            }
            "llvm.x86.ssse3.pshuf.b.128" => {
                self.lower_byte_lookup(operands, destination, ByteLookup::X86Shuffle { bytes: 16 })
            }
            "llvm.x86.avx2.pshuf.b" => {
                self.lower_byte_lookup(operands, destination, ByteLookup::X86Shuffle { bytes: 32 })
            }
            "llvm.x86.avx512.pshuf.b.512" => {
                self.lower_byte_lookup(operands, destination, ByteLookup::X86Shuffle { bytes: 64 })
            }
            "llvm.x86.sse2.pmulhu.w" => self.lower_simd_mul_high(operands, destination, 8, false),
            "llvm.x86.sse2.pmulh.w" => self.lower_simd_mul_high(operands, destination, 8, true),
            "llvm.x86.xgetbv" => self.lower_xgetbv(operands, destination),
            "llvm.x86.addcarry.32" => self.lower_carry(operands, destination, 32, false),
            "llvm.x86.addcarry.64" => self.lower_carry(operands, destination, 64, false),
            "llvm.x86.subborrow.32" => self.lower_carry(operands, destination, 32, true),
            "llvm.x86.subborrow.64" => self.lower_carry(operands, destination, 64, true),
            "llvm.x86.sha256msg1" => {
                self.lower_sha256(sha256::Operation::Message1, operands, destination)
            }
            "llvm.x86.sha256msg2" => {
                self.lower_sha256(sha256::Operation::Message2, operands, destination)
            }
            "llvm.x86.sha256rnds2" => {
                self.lower_sha256(sha256::Operation::Rounds2, operands, destination)
            }
            "llvm.x86.pclmulqdq" => self.lower_clmul(operands, destination, 2),
            "llvm.x86.pclmulqdq.256" => self.lower_clmul(operands, destination, 4),
            "llvm.x86.pclmulqdq.512" => self.lower_clmul(operands, destination, 8),
            _ => Err(ForgeError::Message(format!(
                "{}: unsupported LLVM intrinsic {name}",
                self.fn_name
            ))),
        }
    }

    /// 进位输入按 LLVM 的非零语义归一化，再做两次无符号溢出运算。
    /// 两次标志取或：第二步可能回绕，不能只交付第一步的标志或数值。
    /// 整数宽度来自内建签名，元组字段投影来自 rustc 布局，与宿主指针无关。
    fn lower_carry(
        &mut self,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
        bits: u32,
        subtract: bool,
    ) -> Result<(), ForgeError> {
        let [carry, lhs, rhs] = operands else {
            return Err(ForgeError::Message(
                "carry operation requires three operands".into(),
            ));
        };
        let integer = match bits {
            32 => self.tcx.types.u32,
            64 => self.tcx.types.u64,
            _ => unreachable!("LLVM carry signatures are 32 or 64 bit"),
        };
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        let ty::TyKind::Tuple(fields) = result_ty.kind() else {
            return Err(ForgeError::Message("carry result requires a tuple".into()));
        };
        if carry.ty(&self.body.local_decls, self.tcx) != self.tcx.types.u8
            || lhs.ty(&self.body.local_decls, self.tcx) != integer
            || rhs.ty(&self.body.local_decls, self.tcx) != integer
            || fields.len() != 2
            || fields[0] != self.tcx.types.u8
            || fields[1] != integer
        {
            return Err(ForgeError::Message(format!(
                "carry operation requires (u8, u{bits}, u{bits}) -> (u8, u{bits})"
            )));
        }
        let carry = self.lower_operand(carry)?;
        let lhs = self.lower_operand(lhs)?;
        let rhs = self.lower_operand(rhs)?;
        let zero = self.builder.const_int(0, TypeId::I8);
        let carry = self.builder.icmp(IntCC::Ne, carry, zero);
        let integer = self.builder.int_type(bits);
        let carry = self.builder.uextend(carry, integer);
        let (partial, first) = if subtract {
            self.builder.usub_overflow(lhs, rhs)
        } else {
            self.builder.uadd_overflow(lhs, rhs)
        };
        let (value, second) = if subtract {
            self.builder.usub_overflow(partial, carry)
        } else {
            self.builder.uadd_overflow(partial, carry)
        };
        let carry = self.builder.bor(first, second);
        let carry = self.builder.uextend(carry, TypeId::I8);
        for (index, value) in [carry, value].into_iter().enumerate() {
            let field = destination.project_deeper(
                &[mir::ProjectionElem::Field(
                    FieldIdx::from_usize(index),
                    fields[index],
                )],
                self.tcx,
            );
            self.store_place(&field, value);
        }
        Ok(())
    }

    /// LLVM的固定签名是(i32)->i64；XCR位图宽度来自指令契约，与宿主指针无关。
    /// 使用已有汇编载体及全部输出捕获，避免绕开寄存器存储与写回模型。
    fn lower_xgetbv(
        &mut self,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
    ) -> Result<(), ForgeError> {
        let [index] = operands else {
            return Err(ForgeError::Message("xgetbv requires one i32 index".into()));
        };
        let input_ty = index.ty(&self.body.local_decls, self.tcx);
        let output_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        if (input_ty != self.tcx.types.u32 && input_ty != self.tcx.types.i32)
            || (output_ty != self.tcx.types.i64 && output_ty != self.tcx.types.u64)
        {
            return Err(ForgeError::Message(
                "xgetbv requires an i32 index and i64 result".into(),
            ));
        }
        let index = self.lower_operand(index)?;
        let halves = self.builder.inline_asm_with(
            "i,cx;o,ax;o,dx",
            "xgetbv",
            &[index],
            &[TypeId::I32, TypeId::I32],
        );
        let low = self.builder.uextend(halves[0], TypeId::I64);
        let high = self.builder.uextend(halves[1], TypeId::I64);
        let count = self.builder.const_int(32, TypeId::I64);
        let high = self.builder.ishl(high, count);
        let bits = self.builder.bor(low, high);
        self.store_place(destination, bits);
        Ok(())
    }

    /// PSHUFB 的高位清零；TBL1 则对整个无符号索引做范围判断，16..=255 均清零。
    /// TBL1 的表始终有 16 字节，即便只有 8 个索引；宽 PSHUFB 每 16 字节重新起一张表。
    fn lower_byte_lookup(
        &mut self,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
        kind: ByteLookup,
    ) -> Result<(), ForgeError> {
        let (table_bytes, bytes, invalid_mask) = match kind {
            ByteLookup::X86Shuffle { bytes } => (bytes, bytes, 0x80),
            ByteLookup::NeonTable1 { result_bytes } => (16, result_bytes, 0xf0),
        };
        let [data, indices] = operands else {
            return Err(ForgeError::Message(
                "byte lookup requires a table and index vector".into(),
            ));
        };
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        for (ty, required) in [
            (data.ty(&self.body.local_decls, self.tcx), table_bytes),
            (indices.ty(&self.body.local_decls, self.tcx), bytes),
            (result_ty, bytes),
        ] {
            let valid = ty.is_simd() && {
                let (count, lane) = ty.simd_size_and_type(self.tcx);
                count == required && (lane == self.tcx.types.u8 || lane == self.tcx.types.i8)
            };
            if !valid || self.type_layout(ty)?.size.bytes() != required {
                return Err(ForgeError::Message(format!(
                    "byte lookup requires {required} byte lanes, got {ty}"
                )));
            }
        }
        let data = self.operand_argument(data)?.address;
        let indices = self.operand_argument(indices)?.address;
        let output = self.operand_temp(result_ty)?;
        let invalid_bits = self.builder.const_int(invalid_mask, TypeId::I8);
        let low_bits = self.builder.const_int(0x0f, TypeId::I8);
        let zero = self.builder.const_int(0, TypeId::I8);
        let size_ty = self.usize_ty();
        for lane in 0..bytes {
            let at = self.byte_offset(indices, lane);
            let index = self.load_ty(at, TypeId::I8);
            let masked = self.builder.band(index, low_bits);
            let offset = self.builder.uextend(masked, size_ty);
            let group = self.byte_offset(data, lane / 16 * 16);
            // 屏蔽后的地址总在当前组内；即使最终清零，也不会越过输入边界读取。
            let selected = self.builder.gep(group, &[offset], TypeId::I8);
            let value = self.load_ty(selected, TypeId::I8);
            let high = self.builder.band(index, invalid_bits);
            let clear = self.builder.icmp(IntCC::Ne, high, zero);
            let value = self.builder.select(clear, zero, value);
            let at = self.byte_offset(output, lane);
            self.store_ty(value, at, TypeId::I8);
        }
        // MIR 目的地可与输入重叠；完整计算后再发布，不能逐 lane 自覆盖。
        let address = self.project_place(destination)?.0;
        self.copy_bytes(address, output, bytes)?;
        Ok(())
    }
}
