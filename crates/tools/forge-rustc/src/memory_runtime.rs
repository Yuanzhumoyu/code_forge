//! no_std 最终链接使用的 C 字节函数；std 链接继续由 CRT 提供。
//! 签名遵守目标数据模型：地址为 PTR，长度为 size_t，memset/memcmp 使用 C int。
//! 字节循环不依赖端序或指针对齐；循环状态用 SSA 块参数，不保留固定栈偏移绕法。

use crate::compile::Compilation;
use crate::error::ForgeError;
use crate::prelude::*;
use crate::runtime_layout::{RuntimeLayout, c_int_type};

pub(crate) fn build(
    compilation: &Compilation,
    options: &CompileOptions,
    data: DataLayout,
    c_int_bits: u16,
) -> Result<Vec<(String, CompiledFunction)>, ForgeError> {
    functions(
        data,
        c_int_bits,
        crate::trace::trace_enabled("IR", compilation.traces()),
    )?
    .into_iter()
    .map(|f| {
        let compiled = compilation.compile(&f, options)?;
        Ok((f.name.to_string(), compiled))
    })
    .collect()
}

fn functions(
    data: DataLayout,
    c_int_bits: u16,
    instruction_trace: bool,
) -> Result<Vec<Function>, ForgeError> {
    let target = RuntimeLayout::new(data, instruction_trace)?;
    let int_ty = c_int_type(c_int_bits)?;
    Ok(vec![
        copy(&target, false)?,
        copy(&target, true)?,
        set(&target, int_ty)?,
        compare(&target, int_ty)?,
        length(&target)?,
    ])
}

fn copy(target: &RuntimeLayout, overlapping: bool) -> Result<Function, ForgeError> {
    let ty = target.size_ty;
    let sig = FunctionSignature::new(
        &[(TypeId::PTR, "dst"), (TypeId::PTR, "src"), (ty, "n")],
        &[TypeId::PTR],
    );
    let mut b = target.builder(if overlapping { "memmove" } else { "memcpy" }, sig);
    let (entry, p) = b.create_entry_block();
    let (forward, index) = b.create_block_with_tys(&[ty]);
    let body = b.create_block();
    let done = b.create_block();
    b.switch_to_block(entry);
    let zero = b.const_int(0, ty);
    let one = b.const_int(1, ty);
    if overlapping {
        let dispatch = b.create_block();
        let (backward, remaining) = b.create_block_with_tys(&[ty]);
        let reverse_body = b.create_block();
        b.switch_to_block(entry);
        // 零长度和自复制无需访问内存；比较地址时显式转换为目标 uintptr。
        let empty = b.icmp(IntCC::Eq, p[2], zero);
        let dst = b.ptrtoint(p[0], ty);
        let src = b.ptrtoint(p[1], ty);
        let same = b.icmp(IntCC::Eq, dst, src);
        let no_work = b.bor(empty, same);
        b.branch(no_work, done, &[], dispatch, &[]);
        b.switch_to_block(dispatch);
        let before = b.icmp(IntCC::Ult, dst, src);
        b.branch(before, forward, &[zero], backward, &[p[2]]);
        b.switch_to_block(backward);
        let more = b.icmp(IntCC::Ne, remaining[0], zero);
        b.branch(more, reverse_body, &[], done, &[]);
        b.switch_to_block(reverse_body);
        // 从 n 倒数到 0：先检查再减，窄整数也不需要下溢哨兵。
        let i = b.isub(remaining[0], one);
        copy_byte(&mut b, p[0], p[1], i);
        b.jump(backward, &[i]);
    } else {
        b.jump(forward, &[zero]);
    }
    b.switch_to_block(forward);
    let more = b.icmp(IntCC::Ult, index[0], p[2]);
    b.branch(more, body, &[], done, &[]);
    b.switch_to_block(body);
    copy_byte(&mut b, p[0], p[1], index[0]);
    let next = b.iadd(index[0], one);
    b.jump(forward, &[next]);
    b.switch_to_block(done);
    b.ret(&[p[0]]);
    Ok(b.finish()?)
}

fn copy_byte(b: &mut FunctionBuilder, dst: Value, src: Value, index: Value) {
    let source = b.gep(src, &[index], TypeId::I8);
    let byte = b.load(source, TypeId::I8);
    let destination = b.gep(dst, &[index], TypeId::I8);
    b.store(byte, destination);
}

fn set(target: &RuntimeLayout, int_ty: TypeId) -> Result<Function, ForgeError> {
    let ty = target.size_ty;
    let sig = FunctionSignature::new(
        &[(TypeId::PTR, "dst"), (int_ty, "c"), (ty, "n")],
        &[TypeId::PTR],
    );
    let mut b = target.builder("memset", sig);
    let (entry, p) = b.create_entry_block();
    let (head, index) = b.create_block_with_tys(&[ty]);
    let body = b.create_block();
    let done = b.create_block();
    b.switch_to_block(entry);
    let zero = b.const_int(0, ty);
    let one = b.const_int(1, ty);
    let byte = b.ireduce(p[1], TypeId::I8);
    b.jump(head, &[zero]);
    b.switch_to_block(head);
    let more = b.icmp(IntCC::Ult, index[0], p[2]);
    b.branch(more, body, &[], done, &[]);
    b.switch_to_block(body);
    let dst = b.gep(p[0], &[index[0]], TypeId::I8);
    b.store(byte, dst);
    let next = b.iadd(index[0], one);
    b.jump(head, &[next]);
    b.switch_to_block(done);
    b.ret(&[p[0]]);
    Ok(b.finish()?)
}

fn compare(target: &RuntimeLayout, int_ty: TypeId) -> Result<Function, ForgeError> {
    let ty = target.size_ty;
    let sig = FunctionSignature::new(
        &[(TypeId::PTR, "a"), (TypeId::PTR, "b"), (ty, "n")],
        &[int_ty],
    );
    let mut b = target.builder("memcmp", sig);
    let (entry, p) = b.create_entry_block();
    let (head, index) = b.create_block_with_tys(&[ty]);
    let body = b.create_block();
    let advance = b.create_block();
    let equal = b.create_block();
    let mismatch = b.create_block();
    b.switch_to_block(entry);
    let zero = b.const_int(0, ty);
    let one = b.const_int(1, ty);
    b.jump(head, &[zero]);
    b.switch_to_block(head);
    let more = b.icmp(IntCC::Ult, index[0], p[2]);
    b.branch(more, body, &[], equal, &[]);
    b.switch_to_block(body);
    let a = b.gep(p[0], &[index[0]], TypeId::I8);
    let a = b.load(a, TypeId::I8);
    let c = b.gep(p[1], &[index[0]], TypeId::I8);
    let c = b.load(c, TypeId::I8);
    let same = b.icmp(IntCC::Eq, a, c);
    b.branch(same, advance, &[], mismatch, &[]);
    b.switch_to_block(advance);
    let next = b.iadd(index[0], one);
    b.jump(head, &[next]);
    b.switch_to_block(equal);
    let result = b.const_int(0, int_ty);
    b.ret(&[result]);
    b.switch_to_block(mismatch);
    // 先将两个 unsigned char 零扩展到 C int 再相减；I8 相减会改变符号。
    let a = b.uextend(a, int_ty);
    let c = b.uextend(c, int_ty);
    let result = b.isub(a, c);
    b.ret(&[result]);
    Ok(b.finish()?)
}

fn length(target: &RuntimeLayout) -> Result<Function, ForgeError> {
    let ty = target.size_ty;
    let mut b = target.builder(
        "strlen",
        FunctionSignature::new(&[(TypeId::PTR, "s")], &[ty]),
    );
    let (entry, p) = b.create_entry_block();
    let (head, index) = b.create_block_with_tys(&[ty]);
    let advance = b.create_block();
    let done = b.create_block();
    b.switch_to_block(entry);
    let zero = b.const_int(0, ty);
    let one = b.const_int(1, ty);
    let nul = b.const_int(0, TypeId::I8);
    b.jump(head, &[zero]);
    b.switch_to_block(head);
    let address = b.gep(p[0], &[index[0]], TypeId::I8);
    let byte = b.load(address, TypeId::I8);
    let end = b.icmp(IntCC::Eq, byte, nul);
    b.branch(end, done, &[], advance, &[]);
    b.switch_to_block(advance);
    let next = b.iadd(index[0], one);
    b.jump(head, &[next]);
    b.switch_to_block(done);
    b.ret(&[index[0]]);
    Ok(b.finish()?)
}

#[cfg(test)]
pub(crate) mod tests;
