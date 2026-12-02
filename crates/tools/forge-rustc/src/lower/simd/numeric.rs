//! 数值转换和 NEON 成对运算使用逻辑 lane；不同宽度的输入输出不可共用步长。
use super::*;

impl<'tcx> LowerCtxt<'tcx, '_> {
    pub(super) fn simd_numeric_cast(
        &mut self,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
        saturating: bool,
    ) -> Result<(), ForgeError> {
        let [input] = operands else {
            return Err(ForgeError::Message("SIMD cast requires one vector".into()));
        };
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        let src = self.simd_shape(input.ty(&self.body.local_decls, self.tcx))?;
        let dst = self.simd_shape(result_ty)?;
        let numeric =
            |lane: Ty<'tcx>| matches!(lane.kind(), ty::Int(_) | ty::Uint(_) | ty::Float(_));
        if src.count != dst.count || !numeric(src.lane) || !numeric(dst.lane) {
            return Err(ForgeError::Message(
                "SIMD cast requires equal lane counts and numeric elements".into(),
            ));
        }
        let input = self.operand_argument(input)?.address;
        let out = self.operand_temp(result_ty)?;
        let to = map_type(dst.lane, self.tcx, self.builder.type_ctx())?;
        for i in 0..src.count {
            let v = self.simd_load(input, src, i)?;
            // 浮点转整数：simd_cast 要求截断值可表示；只有 simd_as 要求 NaN 为零、越界饱和。
            let v = match (src.lane.is_floating_point(), dst.lane.is_floating_point()) {
                (false, false) => integer::cast(&mut self.builder, v, to, src.lane.is_signed())?,
                (false, true) if src.lane.is_signed() => self.builder.sitofp(v, to),
                (false, true) => self.builder.uitofp(v, to),
                (true, false) => match (saturating, dst.lane.is_signed()) {
                    (true, true) => self.builder.fptosi_sat(v, to),
                    (true, false) => self.builder.fptoui_sat(v, to),
                    (false, true) => self.builder.fptosi(v, to),
                    (false, false) => self.builder.fptoui(v, to),
                },
                (true, true) if src.stride < dst.stride => self.builder.fpext(v, to),
                (true, true) if src.stride > dst.stride => self.builder.fptrunc(v, to),
                (true, true) => v,
            };
            let at = self.simd_lane(out, dst, i);
            self.store_ty(v, at, to);
        }
        let address = self.project_place(destination)?.0;
        self.copy_bytes(address, out, dst.count * dst.stride)?;
        Ok(())
    }

    /// 两组输入均已读入向量寄存器，随后才写回，允许输入输出重叠。
    /// MIN × MIN 必须饱和到 MAX；用原生指令保留累积 QC，而非仅计算数值。
    pub(in crate::lower) fn neon_sqdmulh(
        &mut self,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
        lanes: u64,
        bits: u64,
        template: &str,
    ) -> Result<(), ForgeError> {
        use rustc_target::spec::Arch;
        let [a, b] = operands else {
            return Err(ForgeError::Message(
                "NEON sqdmulh requires two vectors".into(),
            ));
        };
        if !matches!(self.tcx.sess.target.arch, Arch::AArch64 | Arch::Arm64EC) {
            return Err(ForgeError::Message("NEON sqdmulh requires AArch64".into()));
        }
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        for ty in [
            a.ty(&self.body.local_decls, self.tcx),
            b.ty(&self.body.local_decls, self.tcx),
            result_ty,
        ] {
            let s = self.simd_shape(ty)?;
            if !s.lane.is_integral()
                || !s.lane.is_signed()
                || s.count != lanes
                || s.stride * 8 != bits
                || self.type_layout(ty)?.size.bytes() != lanes * s.stride
            {
                return Err(ForgeError::Message(format!(
                    "NEON sqdmulh requires v{lanes}i{bits}"
                )));
            }
        }
        let a = self.lower_operand(a)?;
        let b = self.lower_operand(b)?;
        let ty = map_type(result_ty, self.tcx, self.builder.type_ctx())?;
        let values =
            self.builder
                .inline_asm_with("i,@vreg;i,@vreg;o,@vreg", template, &[a, b], &[ty]);
        self.store_place(destination, values[0]);
        Ok(())
    }

    pub(in crate::lower) fn neon_umaxp(
        &mut self,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
        lanes: u64,
        bits: u64,
    ) -> Result<(), ForgeError> {
        use rustc_target::spec::Arch;
        let [a, b] = operands else {
            return Err(ForgeError::Message(
                "NEON umaxp requires two vectors".into(),
            ));
        };
        if !matches!(self.tcx.sess.target.arch, Arch::AArch64 | Arch::Arm64EC) {
            return Err(ForgeError::Message(
                "NEON umaxp requires an AArch64 target".into(),
            ));
        }
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        let dst = self.simd_shape(result_ty)?;
        for ty in [
            a.ty(&self.body.local_decls, self.tcx),
            b.ty(&self.body.local_decls, self.tcx),
            result_ty,
        ] {
            let s = self.simd_shape(ty)?;
            if !s.lane.is_integral()
                || s.count != lanes
                || s.stride * 8 != bits
                || self.type_layout(ty)?.size.bytes() != lanes * s.stride
            {
                return Err(ForgeError::Message(format!(
                    "NEON umaxp requires v{lanes}i{bits} operands and result"
                )));
            }
        }
        let a = self.operand_argument(a)?.address;
        let b = self.operand_argument(b)?.address;
        let out = self.operand_temp(result_ty)?;
        let lane = map_type(dst.lane, self.tcx, self.builder.type_ctx())?;
        // 左右各自在相邻元素间取无符号最大值，而非两向量逐元素比较。
        // 源与结果可别名；只有两组均读完，才复制到最终位置。
        for (address, start) in [(a, 0), (b, lanes / 2)] {
            for i in 0..lanes / 2 {
                let x = self.simd_load(address, dst, 2 * i)?;
                let y = self.simd_load(address, dst, 2 * i + 1)?;
                let max = self.builder.umax(x, y);
                let at = self.simd_lane(out, dst, start + i);
                self.store_ty(max, at, lane);
            }
        }
        let address = self.project_place(destination)?.0;
        self.copy_bytes(address, out, lanes * dst.stride)?;
        Ok(())
    }
}
