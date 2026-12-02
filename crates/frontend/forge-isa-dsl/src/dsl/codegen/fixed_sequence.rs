//! 序列范围和调用契约由 DSL 声明，公共生成器不分派 ISA 或 TLS 模型。
use super::super::model::{Effect, OperandKind};
use super::super::model::{IsaModel, Lowering};
use super::InstInfo;
use proc_macro2::TokenStream;
use quote::quote;

pub(super) fn lower(rule: &Lowering, model: &IsaModel) -> Result<TokenStream, String> {
    let Some(sequence) = &rule.fixed_sequence else {
        return Ok(quote! {});
    };
    let [start, end] = bounds(rule)?;
    let branches = branch_indices(rule)?
        .into_iter()
        .map(|[from, to]| quote! { [#from, #to] })
        .collect::<Vec<_>>();
    let clobbers = match &sequence.call {
        None if matches!(rule.op.as_str(), "Call" | "CallIndirect") => {
            // 普通调用已由共享包装读取实际调用点计划；不能另声明一个固定 ABI。
            quote! { Some(ctx.current_clobbers.clone()) }
        }
        None => quote! { None },
        Some(call) => match (&call.abi, &call.clobbers) {
            (Some(abi), None) if !abi.trim().is_empty() => {
                quote! { Some(ctx.call_clobbers_for(#abi)?) }
            }
            (None, Some(names)) => {
                let mut clobbers = Vec::new();
                for name in names {
                    let (class, index) = crate::dsl::register_alloc::named(model, name)?;
                    clobbers.push(quote! { forge_ir::RegClobber::all(#index, #class) });
                }
                quote! { Some(vec![#(#clobbers),*]) }
            }
            _ => {
                return Err(format!(
                    "[lower.{}].fixed_sequence.call: 必须选择非空 abi 或 clobbers",
                    rule.op
                ));
            }
        },
    };
    Ok(quote! {
        __pack.bundle_fixed((__sequence_start + #start)..(__sequence_start + #end), #clobbers, vec![#(#branches),*],
            |sequence| Inst::FixedSequence(Box::new(sequence)))?;
    })
}

/// 分支来源必须是实际指令行；目标可以是片段末尾或任意内部指令边界。
/// 禁止重复来源及逃出片段，避免编写者的模板行号变成无约束机器偏移。
pub(super) fn branch_indices(rule: &Lowering) -> Result<Vec<[usize; 2]>, String> {
    let sequence = rule.fixed_sequence.as_ref().expect("已检查片段声明");
    let [start, end] = sequence.range;
    bounds(rule)?;
    let emits = |line: &String| !line.trim().is_empty() && !line.trim().starts_with('#');
    let index = |boundary: usize| {
        rule.insts[start..boundary]
            .iter()
            .filter(|line| emits(line))
            .count()
    };
    let mut branches = Vec::new();
    for &[from, to] in &sequence.branches {
        if from < start || from >= end || to < start || to > end || !emits(&rule.insts[from]) {
            return Err(format!(
                "[lower.{}].fixed_sequence: 局部分支必须位于 range 内的指令边界",
                rule.op
            ));
        }
        let from = index(from);
        if branches.iter().any(|link: &[usize; 2]| link[0] == from) {
            return Err(format!(
                "[lower.{}].fixed_sequence: 局部分支来源重复",
                rule.op
            ));
        }
        branches.push([from, index(to)]);
    }
    Ok(branches)
}

/// 子指令的实际编码长度决定局部偏移；定宽、混合字长与变长共用这一算法。
/// 分配后才解析，禁止缓存模板字节数或让 spill/reload 改变预留循环的跨度。
pub(super) fn encoding(infos: &[InstInfo], model: &IsaModel) -> TokenStream {
    let mut arms = Vec::new();
    for info in infos {
        if !info
            .inst
            .effect
            .iter()
            .any(|e| matches!(e, Effect::Branch | Effect::Jump))
        {
            continue;
        }
        let labels = info
            .operands
            .iter()
            .filter(|(_, _, slot, _)| slot.kind == OperandKind::Label)
            .collect::<Vec<_>>();
        if labels.len() == 1 && info.inst.reloc.is_none() {
            let vn = &info.vn;
            let fid = &labels[0].1;
            let slot = &labels[0].2;
            let (min, max) = slot.imm_range().expect("标签具有数值范围");
            let unit = slot.unit();
            let range_check = if (min, max) == (i64::MIN, i64::MAX) {
                quote! {}
            } else {
                quote! { if !(#min..=#max).contains(&__sequence_offset) {
                    return Err("局部分支偏移超出标签范围".into());
                } }
            };
            let unit_check = if unit == 1 {
                quote! {}
            } else {
                quote! { if __sequence_offset % #unit != 0 {
                    return Err("局部分支偏移不满足编码单位".into());
                } }
            };
            arms.push(quote! { Inst::#vn { #fid: __label, .. } => {
                // 函数块标签在普通编码中只是占位；此处已是真实字节偏移，
                // 必须核对字段范围与编码单位，不能让短跳转截断或错位。
                #range_check
                #unit_check
                *__label = __sequence_offset;
                Ok(())
            } });
        }
    }
    let next_pc = model.is_prefix_scan();
    quote! {
        fn __set_sequence_label(inst: &mut Inst, __sequence_offset: i64) -> Result<(), String> {
            match inst {
                #(#arms,)*
                _ => Err("局部分支缺少唯一可重写的相对标签".into()),
            }
        }
        fn __resolve_sequence(
            sequence: &crate::machine::fixed_sequence::FixedSequence<Inst>,
            encode_child: impl Fn(&Inst) -> Result<Vec<u8>, String>,
        ) -> Result<Vec<Inst>, String> {
            let mut offsets = vec![0usize];
            for child in sequence.instructions() {
                // 长度必须来自当前阶段实际使用的编码策略：纯编码处理数值，
                // 链接发射先分离符号身份。原始子指令仍保留符号供后续重定位。
                let length = encode_child(child)?.len();
                let end = offsets.last().copied().unwrap().checked_add(length)
                    .ok_or("固定序列编码长度溢出")?;
                offsets.push(end);
            }
            let mut instructions = sequence.instructions().to_vec();
            for &[from, to] in sequence.branches() {
                let origin = if #next_pc { offsets[from + 1] } else { offsets[from] };
                let target = i64::try_from(offsets[to] as i128 - origin as i128)
                    .map_err(|_| "固定序列相对偏移超出标签范围")?;
                __set_sequence_label(&mut instructions[from], target)?;
                if encode_child(&instructions[from])?.len() != offsets[from + 1] - offsets[from] {
                    return Err("局部分支解析改变编码长度".into());
                }
            }
            Ok(instructions)
        }
    }
}

/// 作者范围按模板行编号；注释与空行不发指令，先投影为实际指令索引。
/// 校验与封装共用此换算，不能让注释改变片段边界或把末尾结果搬运封入。
pub(super) fn bounds(rule: &Lowering) -> Result<[usize; 2], String> {
    let [start, end] = rule
        .fixed_sequence
        .as_ref()
        .expect("片段调用者已判定声明")
        .range;
    let error = || {
        format!(
            "[lower.{}].fixed_sequence: range 必须是非空的 insts 半开范围",
            rule.op
        )
    };
    if start >= end || end > rule.insts.len() {
        return Err(error());
    }
    let emits = |line: &&String| !line.trim().is_empty() && !line.trim().starts_with('#');
    let before = rule.insts[..start].iter().filter(emits).count();
    let length = rule.insts[start..end].iter().filter(emits).count();
    if length == 0 {
        return Err(error());
    }
    Ok([before, before + length])
}
