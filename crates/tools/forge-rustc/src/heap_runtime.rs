//! Windows 裸堆：用户指针与 VirtualAlloc 保留区基址分离。
//!
//! 布局为 [padding | base: ptr | aligned payload]。头大小、对齐和 usize 均来自目标布局，
//! dealloc 用它释放原始保留区；alloc_zeroed 的 payload 仍由 Windows 零填充。
//! 所有尺寸运算先验证，分配失败返回 null；realloc 只有在新块和复制完成后才释放旧块。
//! 不接受零尺寸或非二次幂对齐；dealloc(null) 无操作。其余释放/重分配要求指针与旧布局有效。

use crate::compile::Compilation;
use crate::error::ForgeError;
use crate::func_ref::FuncRefTable;
use crate::prelude::*;

pub(crate) fn build(
    table: &mut FuncRefTable,
    compilation: &Compilation,
    options: &CompileOptions,
    data_layout: DataLayout,
) -> Result<Vec<(String, CompiledFunction)>, ForgeError> {
    let target = HeapLayout::new(
        data_layout,
        crate::trace::trace_enabled("IR", compilation.traces()),
    )?;
    let functions = [
        alloc(table, &target)?,
        dealloc(table, &target)?,
        alloc_zeroed(table, &target)?,
        realloc(table, &target)?,
    ];
    functions
        .into_iter()
        .map(|f| {
            let compiled = compilation.compile(&f, options)?;
            Ok((f.name.to_string(), compiled))
        })
        .collect()
}

/// 堆算法只依赖目标数据布局；能构建窄指针 IR 不代表已有该目标的 Windows 系统 ABI。
/// 平台 API、符号修饰和目标后端的可用性仍由 link_runtime 的支持面决定。
struct HeapLayout {
    data: DataLayout,
    size_ty: TypeId,
    header_size: i64,
    header_align: i64,
    max_size: i64,
    instruction_trace: bool,
}

impl HeapLayout {
    fn new(data: DataLayout, instruction_trace: bool) -> Result<Self, ForgeError> {
        // 不使用 DataLayout 的缺省指针回退：目标必须显式声明地址空间 0。
        let &(bytes, align) = data.pointer_layout.get(&0).ok_or_else(|| {
            ForgeError::Message("heap runtime requires a target pointer layout".into())
        })?;
        let size_ty = match bytes {
            1 => TypeId::I8,
            2 => TypeId::I16,
            4 => TypeId::I32,
            8 => TypeId::I64,
            _ => {
                return Err(ForgeError::Message(format!(
                    "unsupported heap pointer size: {bytes}"
                )));
            }
        };
        let max_size = (u64::MAX >> (65 - bytes * 8)) as i64;
        if !align.is_power_of_two() || i64::from(align) > max_size {
            return Err(ForgeError::Message(format!(
                "invalid heap pointer alignment: {align}"
            )));
        }
        // 对齐可以不同于指针大小；头跨度须是指针对齐的倍数，保证 user - header 仍对齐。
        let header_size = i64::from(bytes.div_ceil(align)) * i64::from(align);
        Ok(Self {
            data,
            size_ty,
            header_size,
            header_align: i64::from(align),
            max_size,
            instruction_trace,
        })
    }

    fn builder(&self, name: &str, sig: FunctionSignature) -> FunctionBuilder {
        let mut builder = FunctionBuilder::new(name, TypeContext::new(), sig)
            .with_instruction_trace(self.instruction_trace);
        builder.set_data_layout(self.data.clone());
        builder
    }
}

fn alloc(table: &mut FuncRefTable, target: &HeapLayout) -> Result<Function, ForgeError> {
    let size_ty = target.size_ty;
    let sig = FunctionSignature::new(&[(size_ty, "size"), (size_ty, "align")], &[TypeId::PTR]);
    let mut b = target.builder("__rust_alloc", sig);
    let (entry, p) = b.create_entry_block();
    let layout = b.create_block();
    let reserve = b.create_block();
    let initialize = b.create_block();
    let fail = b.create_block();
    b.switch_to_block(entry);
    let zero = b.const_int(0, size_ty);
    let one = b.const_int(1, size_ty);
    let header_size = b.const_int(target.header_size, size_ty);
    let header_align = b.const_int(target.header_align, size_ty);
    let max = b.const_int(target.max_size, size_ty);
    let null = b.inttoptr(zero, TypeId::PTR);
    let nonzero = b.icmp(IntCC::Ne, p[1], zero);
    let mask = b.isub(p[1], one);
    let bits = b.band(p[1], mask);
    let power_of_two = b.icmp(IntCC::Eq, bits, zero);
    let bounded = b.icmp(IntCC::Ule, p[1], max);
    let valid = b.band(nonzero, power_of_two);
    let valid = b.band(valid, bounded);
    b.branch(valid, layout, &[], fail, &[]);

    b.switch_to_block(layout);
    // 至少按目标指针对齐，额外 align - 1 + header_size 字节容纳头与 padding。
    // align 与 header 各自受目标 isize 上界约束，和不超过目标 usize；再检查总开销。
    // 不能用宿主 i64::MAX 来判断 16/32 位目标的溢出。
    let small = b.icmp(IntCC::Ult, p[1], header_align);
    let align = b.select(small, header_align, p[1]);
    let header_tail = b.const_int(target.header_size - 1, size_ty);
    let overhead = b.iadd(align, header_tail);
    let overhead_fits = b.icmp(IntCC::Ule, overhead, max);
    let limit = b.isub(max, overhead);
    let fits = b.icmp(IntCC::Ule, p[0], limit);
    let nonempty = b.icmp(IntCC::Ne, p[0], zero);
    let valid = b.band(fits, nonempty);
    let valid = b.band(valid, overhead_fits);
    b.branch(valid, reserve, &[], fail, &[]);

    b.switch_to_block(reserve);
    let bytes = b.iadd(p[0], overhead);
    let flags = b.const_int(0x3000, TypeId::I32);
    let protection = b.const_int(4, TypeId::I32);
    let base = b.call(
        FuncRef::new(table.intern("VirtualAlloc")),
        &[null, bytes, flags, protection],
        &[TypeId::PTR],
    )[0];
    let success = b.is_not_null(base);
    b.branch(success, initialize, &[], fail, &[]);

    b.switch_to_block(initialize);
    // VirtualAlloc 成功保证整个范围可寻址，base + overhead 及向上对齐不会越出保留区。
    let address = b.ptrtoint(base, size_ty);
    let end_of_padding = b.iadd(address, overhead);
    let align_mask = b.isub(zero, align);
    let user_address = b.band(end_of_padding, align_mask);
    let header_address = b.isub(user_address, header_size);
    let header = b.inttoptr(header_address, TypeId::PTR);
    b.store(base, header);
    let user = b.inttoptr(user_address, TypeId::PTR);
    b.ret(&[user]);
    b.switch_to_block(fail);
    b.ret(&[null]);
    Ok(b.finish()?)
}

fn dealloc(table: &mut FuncRefTable, target: &HeapLayout) -> Result<Function, ForgeError> {
    let size_ty = target.size_ty;
    let sig = FunctionSignature::new(
        &[(TypeId::PTR, "ptr"), (size_ty, "size"), (size_ty, "align")],
        &[],
    );
    let mut b = target.builder("__rust_dealloc", sig);
    let (entry, p) = b.create_entry_block();
    let release = b.create_block();
    let done = b.create_block();
    b.switch_to_block(entry);
    let valid = b.is_not_null(p[0]);
    b.branch(valid, release, &[], done, &[]);
    b.switch_to_block(release);
    let address = b.ptrtoint(p[0], size_ty);
    let header_size = b.const_int(target.header_size, size_ty);
    let header_address = b.isub(address, header_size);
    let header = b.inttoptr(header_address, TypeId::PTR);
    let base = b.load(header, TypeId::PTR);
    let zero = b.const_int(0, size_ty);
    let release_flag = b.const_int(0x8000, TypeId::I32);
    b.call(
        FuncRef::new(table.intern("VirtualFree")),
        &[base, zero, release_flag],
        &[TypeId::I32],
    );
    b.jump(done, &[]);
    b.switch_to_block(done);
    b.ret(&[]);
    Ok(b.finish()?)
}

fn alloc_zeroed(table: &mut FuncRefTable, target: &HeapLayout) -> Result<Function, ForgeError> {
    let size_ty = target.size_ty;
    let sig = FunctionSignature::new(&[(size_ty, "size"), (size_ty, "align")], &[TypeId::PTR]);
    let mut b = target.builder("__rust_alloc_zeroed", sig);
    let (_, p) = b.create_entry_block();
    // 新保留区零填充；头记录只写在 payload 之前，因此无需再次清零。
    let result = b.call(
        FuncRef::new(table.intern("__rust_alloc")),
        &p,
        &[TypeId::PTR],
    );
    b.ret(&result);
    Ok(b.finish()?)
}

fn realloc(table: &mut FuncRefTable, target: &HeapLayout) -> Result<Function, ForgeError> {
    let size_ty = target.size_ty;
    let sig = FunctionSignature::new(
        &[
            (TypeId::PTR, "ptr"),
            (size_ty, "old_size"),
            (size_ty, "align"),
            (size_ty, "new_size"),
        ],
        &[TypeId::PTR],
    );
    let mut b = target.builder("__rust_realloc", sig);
    let (entry, p) = b.create_entry_block();
    let copy = b.create_block();
    let done = b.create_block();
    b.switch_to_block(entry);
    let fresh = b.call(
        FuncRef::new(table.intern("__rust_alloc")),
        &[p[3], p[2]],
        &[TypeId::PTR],
    )[0];
    let success = b.is_not_null(fresh);
    b.branch(success, copy, &[], done, &[]);
    b.switch_to_block(copy);
    // 精确复制 min(old_size, new_size) 字节。逐 8 字节循环会在非整倍数尾部越界，
    // 且失败时绝不能读取、修改或释放旧块。新旧块不重叠，复用 memcpy 的精确长度契约。
    let grow = b.icmp(IntCC::Ult, p[1], p[3]);
    let bytes = b.select(grow, p[1], p[3]);
    b.call(
        FuncRef::new(table.intern("memcpy")),
        &[fresh, p[0], bytes],
        &[TypeId::PTR],
    );
    b.call(
        FuncRef::new(table.intern("__rust_dealloc")),
        &[p[0], p[1], p[2]],
        &[],
    );
    b.jump(done, &[]);
    b.switch_to_block(done);
    b.ret(&[fresh]);
    Ok(b.finish()?)
}

#[cfg(test)]
mod tests;
