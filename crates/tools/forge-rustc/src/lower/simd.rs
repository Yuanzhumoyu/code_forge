//! SIMD 源语义按 rustc 的逻辑 lane 布局处理；对象位置不依赖目标寄存器类别。
//! 对照 rustc_codegen_cranelift 的逐 lane 实现，比较与右移保留符号性及浮点 NaN 语义。
use super::*;

mod numeric;

#[derive(Clone, Copy)]
struct Shape<'tcx> {
    lane: Ty<'tcx>,
    count: u64,
    stride: u64,
}

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    /// LLVM的16位高半乘法由标量扩宽实现；不要求目标具备对应SIMD指令。
    pub(super) fn lower_simd_mul_high(
        &mut self,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
        count: u64,
        signed: bool,
    ) -> Result<(), ForgeError> {
        let [left, right] = operands else {
            return Err(ForgeError::Message(
                "SIMD high multiply requires two operands".into(),
            ));
        };
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        let shape = self.simd_shape(result_ty)?;
        let lane = if signed {
            self.tcx.types.i16
        } else {
            self.tcx.types.u16
        };
        if shape.count != count
            || shape.lane != lane
            || left.ty(&self.body.local_decls, self.tcx) != result_ty
            || right.ty(&self.body.local_decls, self.tcx) != result_ty
        {
            return Err(ForgeError::Message(
                "SIMD high multiply lane layout mismatch".into(),
            ));
        }
        let a = self.operand_argument(left)?.address;
        let b = self.operand_argument(right)?.address;
        let output = self.operand_temp(result_ty)?;
        let lane_ty = map_type(lane, self.tcx, self.builder.type_ctx())?;
        let shift = self.builder.const_int(16, TypeId::I32);
        for index in 0..count {
            let a = self.simd_load(a, shape, index)?;
            let b = self.simd_load(b, shape, index)?;
            let (a, b) = if signed {
                (
                    self.builder.sextend(a, TypeId::I32),
                    self.builder.sextend(b, TypeId::I32),
                )
            } else {
                (
                    self.builder.uextend(a, TypeId::I32),
                    self.builder.uextend(b, TypeId::I32),
                )
            };
            let product = self.builder.imul(a, b);
            let high = self.builder.ushr(product, shift);
            let value = self.builder.ireduce(high, lane_ty);
            let at = self.simd_lane(output, shape, index);
            self.store_ty(value, at, lane_ty);
        }
        let address = self.project_place(destination)?.0;
        let bytes = shape.count * shape.stride;
        self.copy_bytes(address, output, bytes)?;
        Ok(())
    }

    fn simd_shape(&self, ty: Ty<'tcx>) -> Result<Shape<'tcx>, ForgeError> {
        if !ty.is_simd() {
            return Err(ForgeError::Message(format!(
                "SIMD operand requires a vector, got {ty}"
            )));
        }
        let (count, lane) = ty.simd_size_and_type(self.tcx);
        let stride = self.type_layout(lane)?.size.bytes();
        let bytes = count
            .checked_mul(stride)
            .ok_or_else(|| ForgeError::Message("SIMD lane storage size overflow".into()))?;
        if count == 0 || stride == 0 || bytes > self.type_layout(ty)?.size.bytes() {
            return Err(ForgeError::Message(
                "SIMD lanes exceed object layout".into(),
            ));
        }
        Ok(Shape {
            lane,
            count,
            stride,
        })
    }

    fn simd_lane(&mut self, address: Value, shape: Shape<'tcx>, index: u64) -> Value {
        // count×stride 已通过布局检查；这里只接收预检后的常量 lane 编号。
        debug_assert!(index < shape.count);
        self.byte_offset(address, index * shape.stride)
    }

    fn simd_load(
        &mut self,
        address: Value,
        shape: Shape<'tcx>,
        index: u64,
    ) -> Result<Value, ForgeError> {
        let ty = map_type(shape.lane, self.tcx, self.builder.type_ctx())?;
        let at = self.simd_lane(address, shape, index);
        Ok(self.load_ty(at, ty))
    }

    fn simd_compare(
        &mut self,
        name: &str,
        lane: Ty<'tcx>,
        a: Value,
        b: Value,
    ) -> Result<Value, ForgeError> {
        let value = match lane.kind() {
            ty::Int(_) | ty::Uint(_) => {
                let unsigned = matches!(lane.kind(), ty::Uint(_));
                let cc = match (name, unsigned) {
                    ("simd_eq", _) => IntCC::Eq,
                    ("simd_ne", _) => IntCC::Ne,
                    ("simd_lt", true) => IntCC::Ult,
                    ("simd_le", true) => IntCC::Ule,
                    ("simd_gt", true) => IntCC::Ugt,
                    ("simd_ge", true) => IntCC::Uge,
                    ("simd_lt", false) => IntCC::Slt,
                    ("simd_le", false) => IntCC::Sle,
                    ("simd_gt", false) => IntCC::Sgt,
                    ("simd_ge", false) => IntCC::Sge,
                    _ => unreachable!("validated SIMD comparison"),
                };
                self.builder.icmp(cc, a, b)
            }
            ty::Float(_) => {
                let cc = match name {
                    "simd_eq" => FloatCC::Oeq,
                    "simd_ne" => FloatCC::Une,
                    "simd_lt" => FloatCC::Olt,
                    "simd_le" => FloatCC::Ole,
                    "simd_gt" => FloatCC::Ogt,
                    "simd_ge" => FloatCC::Oge,
                    _ => unreachable!("validated SIMD comparison"),
                };
                self.builder.fcmp(cc, a, b)
            }
            _ => {
                return Err(ForgeError::Message(format!(
                    "SIMD comparison lane must be integer or float, got {lane}"
                )));
            }
        };
        Ok(value)
    }

    fn simd_shuffle_indices(
        &self,
        operand: &Operand<'tcx>,
        count: u64,
        limit: u64,
    ) -> Result<Vec<u32>, ForgeError> {
        use rustc_abi::Size;
        use rustc_middle::mir::interpret::{alloc_range, read_target_uint};
        let Operand::Constant(constant) = operand else {
            return Err(ForgeError::Message(
                "SIMD shuffle indices must be constant".into(),
            ));
        };
        let mir::ConstValue::Indirect { alloc_id, offset } = self.eval_constant(constant.const_)?
        else {
            return Err(ForgeError::Message(
                "SIMD shuffle indices require vector storage".into(),
            ));
        };
        let bytes = count
            .checked_mul(4)
            .ok_or_else(|| ForgeError::Message("SIMD shuffle index size overflow".into()))?;
        let allocation = self.tcx.global_alloc(alloc_id).unwrap_memory();
        let data = allocation
            .inner()
            .get_bytes_strip_provenance(&self.tcx, alloc_range(offset, Size::from_bytes(bytes)))
            .map_err(|error| ForgeError::Message(format!("SIMD shuffle index bytes: {error:?}")))?;
        data.as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| {
                let index =
                    read_target_uint(self.tcx.data_layout.endian, bytes).map_err(|error| {
                        ForgeError::Message(format!("SIMD shuffle index: {error:?}"))
                    })?;
                if index >= u128::from(limit) {
                    return Err(ForgeError::Message(format!(
                        "SIMD shuffle index {index} outside 0..{limit}"
                    )));
                }
                u32::try_from(index)
                    .map_err(|_| ForgeError::Message("SIMD shuffle index exceeds u32".into()))
            })
            .collect()
    }

    fn simd_bitmask(
        &mut self,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
    ) -> Result<(), ForgeError> {
        let [operand] = operands else {
            return Err(ForgeError::Message(
                "simd_bitmask requires one operand".into(),
            ));
        };
        let source = self.simd_shape(operand.ty(&self.body.local_decls, self.tcx))?;
        if !source.lane.is_integral() {
            return Err(ForgeError::Message(
                "SIMD bitmask requires integer lanes".into(),
            ));
        }
        let bytes = source.count.div_ceil(8);
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        let result_bytes = self.type_layout(result_ty)?.size.bytes();
        let valid = match result_ty.kind() {
            ty::Uint(_) => result_bytes * 8 == source.count.max(8).next_power_of_two(),
            ty::Array(elem, length) => {
                *elem == self.tcx.types.u8 && length.try_to_target_usize(self.tcx) == Some(bytes)
            }
            _ => false,
        };
        if !valid {
            return Err(ForgeError::Message(
                "SIMD bitmask result must be a matching unsigned integer or byte array".into(),
            ));
        }
        let input = self.operand_argument(operand)?.address;
        let output = self.operand_temp(result_ty)?;
        let lane_ty = map_type(source.lane, self.tcx, self.builder.type_ctx())?;
        let width = self
            .builder
            .type_ctx()
            .scalar_bits(lane_ty)
            .filter(|width| *width > 0)
            .ok_or_else(|| ForgeError::Message("SIMD bitmask lane has no integer width".into()))?;
        let shift = self.builder.const_int(i64::from(width - 1), lane_ty);
        let little = self.tcx.data_layout.endian == rustc_abi::Endian::Little;
        // 将所有 lane 的符号位视为一个整数位串，再按目标端序写字节；数组与标量
        // 使用相同位序，部分末字节的高位必须保持零，不能按宿主 u128 限制向量长度。
        for byte in 0..result_bytes {
            let numeric_byte = if little {
                byte
            } else {
                result_bytes - byte - 1
            };
            let mut value = self.builder.const_int(0, TypeId::I8);
            for bit in 0..8 {
                let numeric_bit = numeric_byte * 8 + bit;
                if numeric_bit >= source.count {
                    break;
                }
                let index = if little {
                    numeric_bit
                } else {
                    source.count - numeric_bit - 1
                };
                let lane = self.simd_load(input, source, index)?;
                let sign = self.builder.ushr(lane, shift);
                let sign = self.pair_integer_value(sign, TypeId::I8);
                let place = self.builder.const_int(bit, TypeId::I8);
                let sign = self.builder.ishl(sign, place);
                value = self.builder.bor(value, sign);
            }
            let at = self.byte_offset(output, byte);
            self.builder.store(value, at);
        }
        let address = self.project_place(destination)?.0;
        let bytes = result_bytes;
        self.copy_bytes(address, output, bytes)?;
        Ok(())
    }

    fn simd_reduce_mask(
        &mut self,
        name: &str,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
    ) -> Result<(), ForgeError> {
        let [operand] = operands else {
            return Err(ForgeError::Message(format!("{name} requires one operand")));
        };
        let shape = self.simd_shape(operand.ty(&self.body.local_decls, self.tcx))?;
        if !shape.lane.is_integral()
            || destination.ty(&self.body.local_decls, self.tcx).ty != self.tcx.types.bool
        {
            return Err(ForgeError::Message(
                "SIMD mask reduction requires integer lanes and a bool result".into(),
            ));
        }
        let input = self.operand_argument(operand)?.address;
        let lane_ty = map_type(shape.lane, self.tcx, self.builder.type_ctx())?;
        let zero = self.builder.const_int(0, lane_ty);
        let all = name == "simd_reduce_all";
        let mut result = self
            .builder
            .const_int(if all { 1 } else { 0 }, TypeId::BOOL);
        // 调用者保证 lane 为 0 或全一；逐 lane 归约后通过统一 bool 存储规范化。
        for index in 0..shape.count {
            let lane = self.simd_load(input, shape, index)?;
            let value = self.builder.icmp(IntCC::Ne, lane, zero);
            result = if all {
                self.builder.band(result, value)
            } else {
                self.builder.bor(result, value)
            };
        }
        let address = self.project_place(destination)?.0;
        self.store_ty(result, address, TypeId::BOOL);
        Ok(())
    }

    fn simd_element_address(
        &mut self,
        name: &str,
        base: Value,
        shape: Shape<'tcx>,
        operand: &Operand<'tcx>,
    ) -> Result<Value, ForgeError> {
        if operand.ty(&self.body.local_decls, self.tcx) != self.tcx.types.u32 {
            return Err(ForgeError::Message("SIMD lane index must be u32".into()));
        }
        if let Operand::Constant(constant) = operand {
            let index = constant
                .const_
                .try_to_scalar_int()
                .or_else(|| {
                    constant
                        .const_
                        .try_eval_scalar_int(self.tcx, ty::TypingEnv::fully_monomorphized())
                })
                .ok_or_else(|| ForgeError::Message("SIMD lane index cannot be evaluated".into()))?
                .to_u32();
            if u64::from(index) >= shape.count {
                return Err(ForgeError::Message(format!(
                    "{name} index {index} outside 0..{}",
                    shape.count
                )));
            }
            return Ok(self.simd_lane(base, shape, u64::from(index)));
        }
        if !name.ends_with("_dyn") {
            return Err(ForgeError::Message(
                "SIMD lane index must be constant".into(),
            ));
        }
        // 动态内建的调用者保证索引有效；地址计算共用目标 usize，不借用宿主位宽。
        let index = self.lower_operand(operand)?;
        let index = self.pair_integer_value(index, self.usize_ty());
        let stride = self.usize_const(shape.stride);
        let offset = self.builder.imul(index, stride);
        Ok(self.builder.gep(base, &[offset], TypeId::I8))
    }

    fn simd_element(
        &mut self,
        name: &str,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
    ) -> Result<(), ForgeError> {
        let insert = matches!(name, "simd_insert" | "simd_insert_dyn");
        let expected = if insert { 3 } else { 2 };
        if operands.len() != expected {
            return Err(ForgeError::Message(format!(
                "{name} requires {expected} operands"
            )));
        }
        let vector_ty = operands[0].ty(&self.body.local_decls, self.tcx);
        let shape = self.simd_shape(vector_ty)?;
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        if (!insert && result_ty != shape.lane)
            || (insert
                && (result_ty != vector_ty
                    || operands[2].ty(&self.body.local_decls, self.tcx) != shape.lane))
        {
            return Err(ForgeError::Message("SIMD element type mismatch".into()));
        }
        let input = self.operand_argument(&operands[0])?.address;
        let lane_ty = map_type(shape.lane, self.tcx, self.builder.type_ctx())?;
        if insert {
            let output = self.operand_temp(result_ty)?;
            let at = self.simd_element_address(name, output, shape, &operands[1])?;
            let value = self.lower_operand(&operands[2])?;
            let bytes = shape.count * shape.stride;
            // 先复制完整输入并写入目标 lane，再提交结果，允许原位插入及源标量别名。
            self.copy_bytes(output, input, bytes)?;
            self.store_ty(value, at, lane_ty);
            let address = self.project_place(destination)?.0;
            self.copy_bytes(address, output, bytes)?;
        } else {
            let at = self.simd_element_address(name, input, shape, &operands[1])?;
            let value = self.load_ty(at, lane_ty);
            let address = self.project_place(destination)?.0;
            self.store_ty(value, address, lane_ty);
        }
        Ok(())
    }

    /// 内建直接消费完整 MIR 对象，不先将向量压成一个标量再猜寄存器类。
    pub(super) fn lower_simd_call(
        &mut self,
        name: &str,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
    ) -> Result<bool, ForgeError> {
        if matches!(name, "simd_cast" | "simd_as") {
            self.simd_numeric_cast(operands, destination, name == "simd_as")?;
            return Ok(true);
        }
        if name == "simd_bitmask" {
            self.simd_bitmask(operands, destination)?;
            return Ok(true);
        }
        if matches!(name, "simd_reduce_all" | "simd_reduce_any") {
            self.simd_reduce_mask(name, operands, destination)?;
            return Ok(true);
        }
        if matches!(
            name,
            "simd_extract" | "simd_extract_dyn" | "simd_insert" | "simd_insert_dyn"
        ) {
            self.simd_element(name, operands, destination)?;
            return Ok(true);
        }
        let comparison = matches!(
            name,
            "simd_eq" | "simd_ne" | "simd_lt" | "simd_le" | "simd_gt" | "simd_ge"
        );
        if !comparison
            && !matches!(
                name,
                "simd_and"
                    | "simd_or"
                    | "simd_xor"
                    | "simd_shl"
                    | "simd_shr"
                    | "simd_splat"
                    | "simd_shuffle"
            )
        {
            return Ok(false);
        }
        let expected = match name {
            "simd_splat" => 1,
            "simd_shuffle" => 3,
            _ => 2,
        };
        if operands.len() != expected {
            return Err(ForgeError::Message(format!(
                "{name} requires {expected} operands"
            )));
        }
        let result_ty = destination.ty(&self.body.local_decls, self.tcx).ty;
        let result = self.simd_shape(result_ty)?;
        let output = self.operand_temp(result_ty)?;
        if name == "simd_splat" {
            if operands[0].ty(&self.body.local_decls, self.tcx) != result.lane {
                return Err(ForgeError::Message(
                    "SIMD splat scalar differs from result lane".into(),
                ));
            }
            let scalar = self.lower_operand(&operands[0])?;
            let lane_ty = map_type(result.lane, self.tcx, self.builder.type_ctx())?;
            for index in 0..result.count {
                let at = self.simd_lane(output, result, index);
                self.store_ty(scalar, at, lane_ty);
            }
        } else {
            let source_ty = operands[0].ty(&self.body.local_decls, self.tcx);
            if operands[1].ty(&self.body.local_decls, self.tcx) != source_ty {
                return Err(ForgeError::Message(
                    "SIMD binary operand types differ".into(),
                ));
            }
            let source = self.simd_shape(source_ty)?;
            if name == "simd_shuffle" {
                let indices = self.simd_shape(operands[2].ty(&self.body.local_decls, self.tcx))?;
                if indices.lane != self.tcx.types.u32
                    || indices.count != result.count
                    || source.lane != result.lane
                {
                    return Err(ForgeError::Message(
                        "SIMD shuffle lane or index layout mismatch".into(),
                    ));
                }
                let limit = source.count.checked_mul(2).ok_or_else(|| {
                    ForgeError::Message("SIMD shuffle lane count overflow".into())
                })?;
                // 先核对全部索引，非法常量不得交付含部分结果的函数。
                let indices = self.simd_shuffle_indices(&operands[2], result.count, limit)?;
                let a = self.operand_argument(&operands[0])?.address;
                let b = self.operand_argument(&operands[1])?.address;
                let lane_ty = map_type(result.lane, self.tcx, self.builder.type_ctx())?;
                for (out_index, index) in indices.into_iter().enumerate() {
                    let index = u64::from(index);
                    let (address, index) = if index < source.count {
                        (a, index)
                    } else {
                        (b, index - source.count)
                    };
                    let value = self.simd_load(address, source, index)?;
                    let at = self.simd_lane(output, result, out_index as u64);
                    self.store_ty(value, at, lane_ty);
                }
            } else {
                if result.count != source.count
                    || result.stride != source.stride
                    || (comparison && !result.lane.is_integral())
                    || (!comparison && result.lane != source.lane)
                {
                    return Err(ForgeError::Message(
                        "SIMD binary result lane layout mismatch".into(),
                    ));
                }
                if !comparison && !source.lane.is_integral() {
                    return Err(ForgeError::Message(
                        "SIMD bitwise and shift operands require integer lanes".into(),
                    ));
                }
                let a = self.operand_argument(&operands[0])?.address;
                let b = self.operand_argument(&operands[1])?.address;
                let result_lane = map_type(result.lane, self.tcx, self.builder.type_ctx())?;
                for index in 0..result.count {
                    let a = self.simd_load(a, source, index)?;
                    let b = self.simd_load(b, source, index)?;
                    let value = if comparison {
                        let condition = self.simd_compare(name, source.lane, a, b)?;
                        let yes = self.builder.const_int(-1, result_lane);
                        let no = self.builder.const_int(0, result_lane);
                        self.builder.select(condition, yes, no)
                    } else {
                        match name {
                            "simd_and" => self.builder.band(a, b),
                            "simd_or" => self.builder.bor(a, b),
                            "simd_xor" => self.builder.bxor(a, b),
                            // rustc 要求每个计数处于 0..lane::BITS；越界调用为 UB，
                            // 不额外赋予 wrapping 或饱和语义。右移符号性来自源 lane，
                            // 位宽由目标类型映射交付标量降级，不依赖向量指令或宿主位宽。
                            "simd_shl" => self.builder.ishl(a, b),
                            "simd_shr" if matches!(source.lane.kind(), ty::Int(_)) => {
                                self.builder.sshr(a, b)
                            }
                            "simd_shr" => self.builder.ushr(a, b),
                            _ => unreachable!("validated SIMD integer intrinsic"),
                        }
                    };
                    let at = self.simd_lane(output, result, index);
                    self.store_ty(value, at, result_lane);
                }
            }
        }
        // 结果与输入可为同一 MIR 对象；所有 lane 读取完成后再提交，shuffle 不会自覆盖。
        let address = self.project_place(destination)?.0;
        let bytes = result.count * result.stride;
        self.copy_bytes(address, output, bytes)?;
        Ok(true)
    }
}
