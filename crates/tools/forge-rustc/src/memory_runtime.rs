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
    let word = target.pointer_bytes();
    let sig = FunctionSignature::new(
        &[(TypeId::PTR, "dst"), (TypeId::PTR, "src"), (ty, "n")],
        &[TypeId::PTR],
    );
    let mut b = target.builder(if overlapping { "memmove" } else { "memcpy" }, sig);
    let (entry, p) = b.create_entry_block();
    let done = b.create_block();
    let fast_check = b.create_block();
    let fast_copy = b.create_block();
    let (fwd_head, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
    let (fwd_check, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
    let (fwd_head_step, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
    let (fwd_words, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
    let (fwd_word_body, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
    let (fwd_tail, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
    let (fwd_tail_body, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
    // 向后路径只在 memmove 里创建：memcpy 若留下无前驱块会破坏支配/单入口校验。
    let back = if overlapping {
        let dispatch = b.create_block();
        let back_init = b.create_block();
        let (back_head, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
        let (back_check, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
        let (back_head_step, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
        let (back_words, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
        let (back_word_body, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
        let (back_tail, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
        let (back_tail_body, _) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR, ty]);
        Some((
            dispatch,
            back_init,
            back_head,
            back_check,
            back_head_step,
            back_words,
            back_word_body,
            back_tail,
            back_tail_body,
        ))
    } else {
        None
    };

    // 入口：零长度/自复制直接返回；重叠版再按地址决定前向或后向。
    b.switch_to_block(entry);
    let zero = b.const_int(0, ty);
    let one = b.const_int(1, ty);
    let word_const = b.const_int(word as i64, ty);
    let mask = b.const_int(word as i64 - 1, ty);
    let neg_one = b.const_int(-1i64, ty);
    let neg_word = b.const_int(-(word as i64), ty);
    let empty = b.icmp(IntCC::Eq, p[2], zero);
    if let Some((dispatch, back_init, back_head, ..)) = back {
        let dst_int = b.ptrtoint(p[0], ty);
        let src_int = b.ptrtoint(p[1], ty);
        let same = b.icmp(IntCC::Eq, dst_int, src_int);
        let no_work = b.bor(empty, same);
        b.branch(no_work, done, &[], fast_check, &[]);
        b.switch_to_block(dispatch);
        let dst_int = b.ptrtoint(p[0], ty);
        let src_int = b.ptrtoint(p[1], ty);
        let before = b.icmp(IntCC::Ult, dst_int, src_int);
        b.branch(before, fwd_head, &[p[0], p[1], p[2]], back_init, &[]);
        b.switch_to_block(back_init);
        let dend = b.gep(p[0], &[p[2]], TypeId::I8);
        let send = b.gep(p[1], &[p[2]], TypeId::I8);
        b.jump(back_head, &[dend, send, p[2]]);
    } else {
        b.branch(empty, done, &[], fast_check, &[]);
    }
    // 单字常量长度（sort 热路径大量 1 元素拷贝）且两端对齐：一条读写即可。
    b.switch_to_block(fast_check);
    let one_word = b.icmp(IntCC::Eq, p[2], word_const);
    let d_addr = b.ptrtoint(p[0], ty);
    let s_addr = b.ptrtoint(p[1], ty);
    let d_mis = b.band(d_addr, mask);
    let s_mis = b.band(s_addr, mask);
    let mis = b.bor(d_mis, s_mis);
    let both_aligned = b.icmp(IntCC::Eq, mis, zero);
    let fast_ok = b.band(one_word, both_aligned);
    match back {
        Some((dispatch, ..)) => {
            b.branch(fast_ok, fast_copy, &[], dispatch, &[]);
        }
        None => {
            b.branch(fast_ok, fast_copy, &[], fwd_head, &[p[0], p[1], p[2]]);
        }
    }
    b.switch_to_block(fast_copy);
    let fast_value = b.load(p[1], ty);
    b.store(fast_value, p[0]);
    b.ret(&[p[0]]);
    b.switch_to_block(done);
    b.ret(&[p[0]]);

    // ── 前向：先把两个地址凑到整字对齐（头部逐字节），再整字搬运，尾部逐字节 ──
    b.switch_to_block(fwd_head);
    let d = b.block_params(fwd_head)[0];
    let s = b.block_params(fwd_head)[1];
    let rem = b.block_params(fwd_head)[2];
    let rem_zero = b.icmp(IntCC::Eq, rem, zero);
    b.branch(rem_zero, done, &[], fwd_check, &[d, s, rem]);

    b.switch_to_block(fwd_check);
    let d = b.block_params(fwd_check)[0];
    let s = b.block_params(fwd_check)[1];
    let rem = b.block_params(fwd_check)[2];
    let d_addr = b.ptrtoint(d, ty);
    let s_addr = b.ptrtoint(s, ty);
    let d_mis = b.band(d_addr, mask);
    let s_mis = b.band(s_addr, mask);
    let mis = b.bor(d_mis, s_mis);
    let aligned = b.icmp(IntCC::Eq, mis, zero);
    b.branch(
        aligned,
        fwd_words,
        &[d, s, rem],
        fwd_head_step,
        &[d, s, rem],
    );

    b.switch_to_block(fwd_head_step);
    let d = b.block_params(fwd_head_step)[0];
    let s = b.block_params(fwd_head_step)[1];
    let rem = b.block_params(fwd_head_step)[2];
    copy_byte_ptr(&mut b, d, s);
    let d1 = b.gep(d, &[one], TypeId::I8);
    let s1 = b.gep(s, &[one], TypeId::I8);
    let rem1 = b.isub(rem, one);
    b.jump(fwd_head, &[d1, s1, rem1]);

    b.switch_to_block(fwd_words);
    let d = b.block_params(fwd_words)[0];
    let s = b.block_params(fwd_words)[1];
    let rem = b.block_params(fwd_words)[2];
    let enough = b.icmp(IntCC::Uge, rem, word_const);
    b.branch(enough, fwd_word_body, &[d, s, rem], fwd_tail, &[d, s, rem]);

    b.switch_to_block(fwd_word_body);
    let d = b.block_params(fwd_word_body)[0];
    let s = b.block_params(fwd_word_body)[1];
    let rem = b.block_params(fwd_word_body)[2];
    let value = b.load(s, ty);
    b.store(value, d);
    let d1 = b.gep(d, &[word_const], TypeId::I8);
    let s1 = b.gep(s, &[word_const], TypeId::I8);
    let rem1 = b.isub(rem, word_const);
    b.jump(fwd_words, &[d1, s1, rem1]);

    b.switch_to_block(fwd_tail);
    let d = b.block_params(fwd_tail)[0];
    let s = b.block_params(fwd_tail)[1];
    let rem = b.block_params(fwd_tail)[2];
    let rem_zero = b.icmp(IntCC::Eq, rem, zero);
    b.branch(rem_zero, done, &[], fwd_tail_body, &[d, s, rem]);

    b.switch_to_block(fwd_tail_body);
    let d = b.block_params(fwd_tail_body)[0];
    let s = b.block_params(fwd_tail_body)[1];
    let rem = b.block_params(fwd_tail_body)[2];
    copy_byte_ptr(&mut b, d, s);
    let d1 = b.gep(d, &[one], TypeId::I8);
    let s1 = b.gep(s, &[one], TypeId::I8);
    let rem1 = b.isub(rem, one);
    b.jump(fwd_tail, &[d1, s1, rem1]);

    if let Some((
        _,
        _,
        back_head,
        back_check,
        back_head_step,
        back_words,
        back_word_body,
        back_tail,
        back_tail_body,
    )) = back
    {
        // ── 后向（dst > src 重叠）：末尾凑齐整字后从后往前整字搬运，尾部逐字节 ──
        b.switch_to_block(back_head);
        let d = b.block_params(back_head)[0];
        let s = b.block_params(back_head)[1];
        let rem = b.block_params(back_head)[2];
        let rem_zero = b.icmp(IntCC::Eq, rem, zero);
        b.branch(rem_zero, done, &[], back_check, &[d, s, rem]);

        b.switch_to_block(back_check);
        let d = b.block_params(back_check)[0];
        let s = b.block_params(back_check)[1];
        let rem = b.block_params(back_check)[2];
        let d_addr = b.ptrtoint(d, ty);
        let s_addr = b.ptrtoint(s, ty);
        let d_mis = b.band(d_addr, mask);
        let s_mis = b.band(s_addr, mask);
        let mis = b.bor(d_mis, s_mis);
        let aligned = b.icmp(IntCC::Eq, mis, zero);
        b.branch(
            aligned,
            back_words,
            &[d, s, rem],
            back_head_step,
            &[d, s, rem],
        );

        b.switch_to_block(back_head_step);
        let d = b.block_params(back_head_step)[0];
        let s = b.block_params(back_head_step)[1];
        let rem = b.block_params(back_head_step)[2];
        let d1 = b.gep(d, &[neg_one], TypeId::I8);
        let s1 = b.gep(s, &[neg_one], TypeId::I8);
        copy_byte_ptr(&mut b, d1, s1);
        let rem1 = b.isub(rem, one);
        b.jump(back_head, &[d1, s1, rem1]);

        b.switch_to_block(back_words);
        let d = b.block_params(back_words)[0];
        let s = b.block_params(back_words)[1];
        let rem = b.block_params(back_words)[2];
        let enough = b.icmp(IntCC::Uge, rem, word_const);
        b.branch(
            enough,
            back_word_body,
            &[d, s, rem],
            back_tail,
            &[d, s, rem],
        );

        b.switch_to_block(back_word_body);
        let d = b.block_params(back_word_body)[0];
        let s = b.block_params(back_word_body)[1];
        let rem = b.block_params(back_word_body)[2];
        let d1 = b.gep(d, &[neg_word], TypeId::I8);
        let s1 = b.gep(s, &[neg_word], TypeId::I8);
        let value = b.load(s1, ty);
        b.store(value, d1);
        let rem1 = b.isub(rem, word_const);
        b.jump(back_words, &[d1, s1, rem1]);

        b.switch_to_block(back_tail);
        let d = b.block_params(back_tail)[0];
        let s = b.block_params(back_tail)[1];
        let rem = b.block_params(back_tail)[2];
        let rem_zero = b.icmp(IntCC::Eq, rem, zero);
        b.branch(rem_zero, done, &[], back_tail_body, &[d, s, rem]);

        b.switch_to_block(back_tail_body);
        let d = b.block_params(back_tail_body)[0];
        let s = b.block_params(back_tail_body)[1];
        let rem = b.block_params(back_tail_body)[2];
        let d1 = b.gep(d, &[neg_one], TypeId::I8);
        let s1 = b.gep(s, &[neg_one], TypeId::I8);
        copy_byte_ptr(&mut b, d1, s1);
        let rem1 = b.isub(rem, one);
        b.jump(back_tail, &[d1, s1, rem1]);
    }

    Ok(b.finish()?)
}

fn copy_byte_ptr(b: &mut FunctionBuilder, dst: Value, src: Value) {
    let byte = b.load(src, TypeId::I8);
    b.store(byte, dst);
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
