//! A64 CRC 对寄存器值的低位先行，不是对宿主（或客体）内存中的字节求和。
use super::*;
use rustc_target::spec::Arch;

pub(super) struct Crc32 {
    bits: u32,
    polynomial: u32,
}

impl Crc32 {
    pub(super) fn from_llvm_name(name: &str) -> Option<Self> {
        // 已反射的 IEEE 和 Castagnoli 反馈多项式。命名空间或后缀未知时不猜测。
        const IEEE: u32 = 0xedb8_8320;
        const CASTAGNOLI: u32 = 0x82f6_3b78;
        let (bits, polynomial) = match name {
            "llvm.aarch64.crc32b" => (8, IEEE),
            "llvm.aarch64.crc32h" => (16, IEEE),
            "llvm.aarch64.crc32w" => (32, IEEE),
            "llvm.aarch64.crc32x" => (64, IEEE),
            "llvm.aarch64.crc32cb" => (8, CASTAGNOLI),
            "llvm.aarch64.crc32ch" => (16, CASTAGNOLI),
            "llvm.aarch64.crc32cw" => (32, CASTAGNOLI),
            "llvm.aarch64.crc32cx" => (64, CASTAGNOLI),
            _ => return None,
        };
        Some(Self { bits, polynomial })
    }
}

impl<'tcx> LowerCtxt<'tcx, '_> {
    pub(super) fn lower_aarch64_crc32(
        &mut self,
        op: Crc32,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
    ) -> Result<(), ForgeError> {
        let [acc, data] = operands else {
            return Err(ForgeError::Message(
                "A64 CRC requires two integer operands".into(),
            ));
        };
        let types = &self.tcx.types;
        let ty32 = |ty| ty == types.i32 || ty == types.u32;
        let data_ty = data.ty(&self.body.local_decls, self.tcx);
        let data_ok = if op.bits == 64 {
            data_ty == types.i64 || data_ty == types.u64
        } else {
            ty32(data_ty)
        };
        // stdarch 的 B/H 包装器接收 u8/u16，但 LLVM 实参均为 i32；只有 X 是 i64。
        if !matches!(self.tcx.sess.target.arch, Arch::AArch64 | Arch::Arm64EC)
            || !ty32(acc.ty(&self.body.local_decls, self.tcx))
            || !ty32(destination.ty(&self.body.local_decls, self.tcx).ty)
            || !data_ok
        {
            return Err(ForgeError::Message(format!(
                "invalid A64 CRC{} target or integer signature",
                op.bits
            )));
        }
        let mut state = self.lower_operand(acc)?;
        let data = self.lower_operand(data)?;
        let zero = self.builder.const_int(0, TypeId::I32);
        let one = self.builder.const_int(1, TypeId::I32);
        let polynomial = self.builder.const_int(op.polynomial, TypeId::I32);
        // 每次最多将 32 个数据位异或进累加器。B/H 忽略载体高位；X 先低字后高字。
        // 只生成整数 IR，不依赖宿主 CPU 的 CRC 扩展，也不在内建边界取反初值或结果。
        for offset in (0..op.bits).step_by(32) {
            let word = match (op.bits, offset) {
                (8 | 16, _) => {
                    let mask = self.builder.const_int((1u32 << op.bits) - 1, TypeId::I32);
                    self.builder.band(data, mask)
                }
                (64, 0) => self.builder.ireduce(data, TypeId::I32),
                (64, _) => {
                    let shift = self.builder.const_int(offset, TypeId::I64);
                    let upper = self.builder.ushr(data, shift);
                    self.builder.ireduce(upper, TypeId::I32)
                }
                _ => data,
            };
            state = self.builder.bxor(state, word);
            for _ in 0..op.bits.min(32) {
                let outgoing = self.builder.band(state, one);
                let mask = self.builder.isub(zero, outgoing);
                let feedback = self.builder.band(mask, polynomial);
                let shifted = self.builder.ushr(state, one);
                state = self.builder.bxor(shifted, feedback);
            }
        }
        self.store_place(destination, state);
        Ok(())
    }
}
