//! volatile 描述可观察的访存，不提供线程同步；仅外部对象一侧带 VOLATILE。
//! MIR 内建直接读写目的地，避免经过普通调用 ABI 后丢失聚合、宽值或 ZST。
use super::*;
use code_forge::ir::ir::mem_flags::MemFlags;

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    pub(super) fn lower_volatile(
        &mut self,
        name: &str,
        ty: Ty<'tcx>,
        args: &[mir::Operand<'tcx>],
        destination: &mir::Place<'tcx>,
    ) -> Result<(), ForgeError> {
        let store = name.ends_with("store");
        if args.len() != if store { 2 } else { 1 } {
            return Err(ForgeError::Message(format!(
                "{name}: invalid argument count"
            )));
        }
        let layout = self.type_layout(ty)?;
        let size = layout.size.bytes();
        // Rust volatile 的 ZST 操作不访问内存，也不应为占位 PTR 生成访问。
        if size == 0 {
            return Ok(());
        }
        let address = self.lower_operand(&args[0])?;
        let address = self.ptr_operand(address);
        let ir_ty = map_type(ty, self.tcx, self.builder.type_ctx())?;
        let scalar = matches!(
            ty.kind(),
            ty::TyKind::Bool
                | ty::TyKind::Char
                | ty::TyKind::Int(_)
                | ty::TyKind::Uint(_)
                | ty::TyKind::Float(_)
                | ty::TyKind::FnPtr(..)
        ) || (matches!(ty.kind(), ty::TyKind::Ref(..) | ty::TyKind::RawPtr(..))
            && super::pointer::pointer_layout(self.tcx, ty, self.builder.type_ctx())?.is_none());
        let unaligned = name.starts_with("unaligned_");
        if scalar && !unaligned {
            if store {
                let value = self.lower_operand(&args[1])?;
                store_scalar(&mut self.builder, value, address, ir_ty);
            } else {
                let value = load_scalar(&mut self.builder, address, ir_ty);
                let dst = self.place_addr(destination);
                self.store_ty(value, dst, ir_ty);
            }
        } else {
            // 聚合没有“单寄存器访问”保证。按精确对象范围复制，padding 也保留；
            // 对显式低对齐访问采用字节访问，不把 UNALIGNED 当成目标已支持的证明。
            let size_ty = self.usize_ty();
            if store {
                let src = self.operand_temp(ty)?;
                self.store_operand(src, &args[1])?;
                transfer_bytes(&mut self.builder, size_ty, address, src, size, true);
            } else {
                let dst = self.place_addr(destination);
                transfer_bytes(&mut self.builder, size_ty, dst, address, size, false);
            }
        }
        Ok(())
    }
}

fn load_scalar(b: &mut FunctionBuilder, addr: Value, ty: TypeId) -> Value {
    let memory_ty = if ty == TypeId::BOOL { TypeId::I8 } else { ty };
    let value = if ty.is_float() {
        b.fload_with_flags(addr, memory_ty, MemFlags::VOLATILE)
    } else {
        b.load_with_flags(addr, memory_ty, MemFlags::VOLATILE)
    };
    if ty == TypeId::BOOL {
        b.ireduce(value, ty)
    } else {
        value
    }
}

fn store_scalar(b: &mut FunctionBuilder, value: Value, addr: Value, ty: TypeId) {
    let value = if ty == TypeId::BOOL {
        b.uextend(value, TypeId::I8)
    } else {
        value
    };
    if ty.is_float() {
        b.fstore_with_flags(value, addr, MemFlags::VOLATILE);
    } else {
        b.store_with_flags(value, addr, MemFlags::VOLATILE);
    }
}

/// 每次恰好访问一字节，偏移运算使用目标 usize；零大小不发射任何访存。
fn transfer_bytes(
    b: &mut FunctionBuilder,
    size_ty: TypeId,
    dst: Value,
    src: Value,
    size: u64,
    store: bool,
) {
    if size == 0 {
        return;
    }
    let read_flags = if store {
        MemFlags::NONE
    } else {
        MemFlags::VOLATILE
    };
    let write_flags = if store {
        MemFlags::VOLATILE
    } else {
        MemFlags::NONE
    };
    // 对象可能是大型数组，循环保持 IR 大小固定；计数器不能使用宿主 usize。
    let entry = b.current_block();
    let (head, index) = b.create_block_with_tys(&[size_ty]);
    let body = b.create_block();
    let done = b.create_block();
    b.switch_to_block(entry);
    let zero = b.const_int(0, size_ty);
    let one = b.const_int(1, size_ty);
    let limit = b.const_int(i128::from(size), size_ty);
    b.jump(head, &[zero]);
    b.switch_to_block(head);
    let more = b.icmp(IntCC::Ult, index[0], limit);
    b.branch(more, body, &[], done, &[]);
    b.switch_to_block(body);
    let from = b.gep(src, &[index[0]], TypeId::I8);
    let to = b.gep(dst, &[index[0]], TypeId::I8);
    let byte = b.load_with_flags(from, TypeId::I8, read_flags);
    b.store_with_flags(byte, to, write_flags);
    let next = b.iadd(index[0], one);
    b.jump(head, &[next]);
    b.switch_to_block(done);
}

#[cfg(test)]
mod tests;
