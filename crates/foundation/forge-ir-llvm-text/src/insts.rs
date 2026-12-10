//! 指令文本：逐 opcode 的 LLVM 形式。

use crate::attrs::{
    fmt_atomic_align, fmt_atomic_scope, fmt_call_attrs, fmt_mem_attrs, fmt_param_attrs,
    ordering_name, rmw_op_name,
};
use crate::consts::{fmt_agg_const, fmt_agg_scalar, fmt_vconst_lane, value_as_literal};
use crate::metadata::fmt_inst_metadata;
use crate::names::llvm_mnemonic;
use crate::typefmt::{NameResolver, fmt_llvm_type, size_bytes_or_zero};
use forge_ir::entity::Value;
use forge_ir::ir::dfg::Instruction;
use forge_ir::ir::function::{Function, Module};
use forge_ir::ir::immediate::Immediate;
use forge_ir::ir::opcode::Opcode;
use forge_ir::ir::types::{TypeEntry, TypeStore};
use std::fmt;

pub(crate) struct InstDisplay<'a> {
    pub(crate) func: &'a Function,
    pub(crate) store: &'a TypeStore,
    pub(crate) module: Option<&'a Module>,
    pub(crate) inst: &'a Instruction,
    pub(crate) names: &'a NameResolver,
}

impl<'a> fmt::Display for InstDisplay<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let instruction = self.inst;

        // 值定义指令（iconst/fconst/undef/poison）内联为操作数，不输出指令行。
        // 小端 Vconst 同样内联为 LLVM 向量常量字面量 `<ty> <lane, ...>`；
        // 大端 Vconst 无法用 LLVM 文本表达，保留 `vconst <ty> [...] big` 扩展行。
        // GlobalAddr 同样内联为 `ptr @g` 操作数字面量（标准 LLVM 无此指令行）
        if instruction.opcode == Opcode::GlobalAddr {
            return Ok(());
        }
        let vconst_inline = if instruction.opcode == Opcode::Vconst {
            instruction.results.first().is_some_and(|value| {
                value_as_literal(self.func, self.store, self.module, *value).is_some()
            })
        } else {
            false
        };
        if matches!(
            instruction.opcode,
            Opcode::Iconst | Opcode::Fconst | Opcode::Undef | Opcode::Poison
        ) || vconst_inline
        {
            return Ok(());
        }

        write!(f, "    ")?;

        // Results（LLVM 无类型注解）
        if !instruction.results.is_empty() {
            for (i, &r) in instruction.results.iter().enumerate() {
                if i > 0 {
                    write!(f, ", ")?;
                }
                write!(f, "%{}", self.names.value(r))?;
            }
            write!(f, " = ")?;
        }

        // call 属性：`tail` 前置、`fastcc` 后置（LLVM：`tail call fastcc i32 @f(...)`）
        if matches!(instruction.opcode, Opcode::Call | Opcode::CallIndirect)
            && (instruction.flags.contains(forge_ir::InstFlags::TAIL_CALL)
                || instruction.call.as_ref().is_some_and(|c| c.must_tail))
        {
            write!(
                f,
                "{} ",
                if instruction.call.as_ref().is_some_and(|c| c.must_tail) {
                    "musttail"
                } else {
                    "tail"
                }
            )?;
        }
        // LLVM 指令名（含 icmp/fcmp 条件）
        write!(
            f,
            "{}",
            llvm_mnemonic(&instruction.opcode, &instruction.immediates)
        )?;
        if let Some(conv) = instruction
            .call
            .as_ref()
            .and_then(|call| call.convention.as_ref())
        {
            let name = conv.to_text();
            // 此处空串代表显式 C，不能省略后变成“继承 caller”。
            write!(f, " {}", if name.is_empty() { "c" } else { &name })?;
        }
        // fast-math 标志（LLVM：`fmul fast float %a, %b`；全位 → "fast" 别名）
        let fmf = instruction
            .flags
            .intersection(forge_ir::InstFlags::FMF_FAST);
        if fmf == forge_ir::InstFlags::FMF_FAST {
            write!(f, " fast")?;
        } else {
            for (flag, name) in [
                (forge_ir::InstFlags::FMF_NNAN, "nnan"),
                (forge_ir::InstFlags::FMF_NINF, "ninf"),
                (forge_ir::InstFlags::FMF_NSZ, "nsz"),
                (forge_ir::InstFlags::FMF_ARCP, "arcp"),
                (forge_ir::InstFlags::FMF_CONTRACT, "contract"),
                (forge_ir::InstFlags::FMF_AFN, "afn"),
                (forge_ir::InstFlags::FMF_REASSOC, "reassoc"),
            ] {
                if instruction.flags.contains(flag) {
                    write!(f, " {name}")?;
                }
            }
        }
        // 算术标志（LLVM：`add nsw i32 %a, i32 %b`；仅整数算术指令）
        if instruction.flags.contains(forge_ir::InstFlags::NSW) {
            write!(f, " nsw")?;
        }
        if instruction.flags.contains(forge_ir::InstFlags::NUW) {
            write!(f, " nuw")?;
        }
        if instruction.flags.contains(forge_ir::InstFlags::EXACT) {
            write!(f, " exact")?;
        }
        // store 的 volatile 关键字（指令名后、值类型前）
        if matches!(instruction.opcode, Opcode::Store | Opcode::Fstore)
            && instruction
                .mem_flags
                .contains(forge_ir::ir::mem_flags::MemFlags::VOLATILE)
        {
            write!(f, " volatile")?;
        }

        // call / call_indirect：call <retty> @callee(<ty> <arg>, ...)
        if matches!(instruction.opcode, Opcode::Call | Opcode::CallIndirect) {
            if let Some(attrs) = instruction
                .call
                .as_ref()
                .and_then(|call| call.ret_attrs.first())
            {
                let attrs = fmt_param_attrs(attrs, self.store);
                if !attrs.is_empty() {
                    write!(f, " {attrs}")?;
                }
            }
            if let Some(rty) = instruction
                .results
                .first()
                .and_then(|r| self.func.dfg.value_type(*r))
            {
                write!(f, " {}", fmt_llvm_type(self.store, rty))?;
            } else {
                write!(f, " void")?;
            }
            if let Some(sig) = instruction
                .call
                .as_ref()
                .and_then(|call| call.signature.as_ref())
            {
                write!(f, " (")?;
                for (i, ty) in sig.params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", fmt_llvm_type(self.store, *ty))?;
                }
                if sig.variadic {
                    if !sig.params.is_empty() {
                        write!(f, ", ")?;
                    }
                    write!(f, "...")?;
                }
                write!(f, ")")?;
            }
            // inline asm（第二十九轮:asm 串/约束经 Immediate::String 还原——
            // `call void asm sideeffect "mov", "~{...}"()`——位于 ret 类型之后）
            let strings: Vec<String> = instruction
                .immediates
                .iter()
                .filter_map(|im| match im {
                    forge_ir::Immediate::String(s) => Some(self.store.lookup_str(*s).to_string()),
                    _ => None,
                })
                .collect();
            if !strings.is_empty() {
                write!(f, " asm sideeffect \"{}\"", strings[0])?;
                for s in &strings[1..] {
                    write!(f, ", \"{s}\"")?;
                }
            }
            match instruction.opcode {
                Opcode::Call => {
                    if let Some(Immediate::Func(fr)) = instruction.immediates.first() {
                        match self.module {
                            Some(m) => write!(f, " @{}", m.get_function(*fr).name)?,
                            None => write!(f, " @f{}", fr.index())?,
                        }
                    }
                }
                // CallIndirect：callee 是 operands[0]（函数指针）
                Opcode::CallIndirect => {
                    if let Some(&p) = instruction.operands.first() {
                        match value_as_literal(self.func, self.store, self.module, p) {
                            Some(lit) => write!(f, " {}", lit)?,
                            None => write!(f, " %{}", self.names.value(p))?,
                        }
                    }
                }
                _ => {}
            }
            write!(f, "(")?;
            // 可变参数 `...`（第二十九轮:Int(3) 标记——call 尾参 ellipsis）
            let ellipsis = instruction
                .call
                .as_ref()
                .is_some_and(|call| call.forward_varargs);
            let start = if matches!(instruction.opcode, Opcode::CallIndirect) || !strings.is_empty()
            {
                1
            } else {
                0
            };
            for (i, &op) in instruction.operands.iter().enumerate().skip(start) {
                if i > start {
                    write!(f, ", ")?;
                }
                let attrs = instruction
                    .param_attrs
                    .get(i - start)
                    .map(|a| fmt_param_attrs(a, self.store))
                    .unwrap_or_default();
                match value_as_literal(self.func, self.store, self.module, op) {
                    Some(lit) => {
                        // 常量打印器带类型前缀；属性必须插在完整类型后，不能按
                        // 第一个空格拆分（聚合和 addrspace 类型自身也含空格）。
                        if let Some(ty) = self.func.dfg.value_type(op) {
                            let prefix = format!("{} ", fmt_llvm_type(self.store, ty));
                            if !attrs.is_empty()
                                && let Some(value) = lit.strip_prefix(&prefix)
                            {
                                write!(f, "{prefix}{attrs} {value}")?;
                            } else {
                                write!(f, "{lit}")?;
                            }
                        } else {
                            write!(f, "{lit}")?;
                        }
                    }
                    None => {
                        if let Some(ty) = self.func.dfg.value_type(op) {
                            write!(f, "{} ", fmt_llvm_type(self.store, ty))?;
                        }
                        // call 实参属性：`i32 signext %a`（LLVM：属性在类型后、值前）
                        if !attrs.is_empty() {
                            write!(f, "{attrs} ")?;
                        }
                        write!(f, "%{}", self.names.value(op))?;
                    }
                }
            }
            if ellipsis {
                if !instruction.operands.is_empty() {
                    write!(f, ", ")?;
                }
                write!(f, "...")?;
            }
            write!(f, ")")?;
            // call-site 函数属性（LLVM：`call i32 @g(...) nounwind`）
            fmt_call_attrs(f, instruction.fn_attrs)?;
            // 指令尾 metadata 附加
            fmt_inst_metadata(f, instruction, self.module)?;
            return Ok(());
        }

        // landingpad <resultty> <clause>[, ...]（指令名已由 mnemonic 输出；
        // immediates 编码子句：cleanup → Uint(0)；catch/filter → [String, Type, Func]）
        if matches!(instruction.opcode, Opcode::LandingPad) {
            if let Some(rty) = instruction
                .results
                .first()
                .and_then(|r| self.func.dfg.value_type(*r))
            {
                write!(f, " {}", fmt_llvm_type(self.store, rty))?;
            }
            let store = self.store;
            let mut i = 0usize;
            let mut first = true;
            while i < instruction.immediates.len() {
                match &instruction.immediates[i] {
                    Immediate::Uint(0) => {
                        write!(f, "{}cleanup", if first { " " } else { ", " })?;
                        i += 1;
                    }
                    Immediate::String(s) => {
                        let name = store.lookup_str(*s);
                        if let (Some(Immediate::Type(ty)), Some(Immediate::Func(fr))) = (
                            instruction.immediates.get(i + 1),
                            instruction.immediates.get(i + 2),
                        ) {
                            write!(
                                f,
                                "{}{name} {} @{}",
                                if first { " " } else { ", " },
                                fmt_llvm_type(store, *ty),
                                self.module
                                    .map(|m| m.get_function(*fr).name.as_str())
                                    .unwrap_or("")
                            )?;
                        }
                        i += 3;
                    }
                    _ => break,
                }
                first = false;
            }
            fmt_inst_metadata(f, instruction, self.module)?;
            return Ok(());
        }

        // 原子指令：atomicrmw <op> <ptrty> <ptr>, <valty> <val> <ord>
        //          cmpxchg [weak] <ptrty> <ptr>, <ty> <cmp>, <ty> <new> <succ> <fail>
        //          fence <ord>
        match instruction.opcode {
            Opcode::AtomicLoad | Opcode::AtomicStore => {
                write!(f, " atomic")?;
                if instruction
                    .mem_flags
                    .contains(forge_ir::ir::mem_flags::MemFlags::VOLATILE)
                {
                    write!(f, " volatile")?;
                }
                if instruction.opcode == Opcode::AtomicLoad {
                    let ty = self
                        .func
                        .dfg
                        .value_type(instruction.results[0])
                        .ok_or(fmt::Error)?;
                    write!(f, " {},", fmt_llvm_type(self.store, ty))?;
                }
                for (i, &v) in instruction.operands.iter().enumerate() {
                    if i != 0 {
                        write!(f, ",")?;
                    }
                    if let Some(lit) = value_as_literal(self.func, self.store, self.module, v) {
                        write!(f, " {lit}")?;
                    } else {
                        let ty = self.func.dfg.value_type(v).ok_or(fmt::Error)?;
                        write!(
                            f,
                            " {} %{}",
                            fmt_llvm_type(self.store, ty),
                            self.names.value(v)
                        )?;
                    }
                }
                fmt_atomic_scope(f, instruction)?;
                write!(f, " {}", ordering_name(instruction.immediates.first()))?;
                fmt_atomic_align(f, instruction)?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            Opcode::AtomicRmw => {
                let op = rmw_op_name(instruction.immediates.first());
                let ord = ordering_name(instruction.immediates.get(1));
                if instruction
                    .mem_flags
                    .contains(forge_ir::ir::mem_flags::MemFlags::VOLATILE)
                {
                    write!(f, " volatile")?;
                }
                write!(f, " {op}")?;
                if let (Some(&pv), Some(&vv)) =
                    (instruction.operands.first(), instruction.operands.get(1))
                {
                    // 字面量（undef/null/常量）经 fmt_operand_llvm 自带类型前缀;
                    // %name 值需显式类型（第二十九轮:原双输出致 `ptr ptr undef`）
                    let store = self.store;
                    let p_lit = value_as_literal(self.func, self.store, self.module, pv);
                    let v_lit = value_as_literal(self.func, self.store, self.module, vv);
                    match (p_lit, v_lit) {
                        (Some(pl), Some(vl)) => {
                            write!(f, " {pl}, {vl}")?;
                        }
                        (Some(pl), None) => {
                            write!(f, " {pl}")?;
                            if let Some(vt) = self.func.dfg.value_type(vv) {
                                write!(
                                    f,
                                    ", {} %{}",
                                    fmt_llvm_type(store, vt),
                                    self.names.value(vv)
                                )?;
                            }
                        }
                        (None, Some(vl)) => {
                            if let Some(pt) = self.func.dfg.value_type(pv) {
                                write!(
                                    f,
                                    " {} %{}",
                                    fmt_llvm_type(store, pt),
                                    self.names.value(pv)
                                )?;
                            }
                            write!(f, ", {vl}")?;
                        }
                        (None, None) => {
                            if let Some(pt) = self.func.dfg.value_type(pv) {
                                write!(
                                    f,
                                    " {} %{}",
                                    fmt_llvm_type(store, pt),
                                    self.names.value(pv)
                                )?;
                            }
                            if let Some(vt) = self.func.dfg.value_type(vv) {
                                write!(
                                    f,
                                    ", {} %{}",
                                    fmt_llvm_type(store, vt),
                                    self.names.value(vv)
                                )?;
                            }
                        }
                    }
                }
                fmt_atomic_scope(f, instruction)?;
                write!(f, " {ord}")?;
                fmt_atomic_align(f, instruction)?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            Opcode::Cmpxchg => {
                let weak = instruction
                    .immediates
                    .get(2)
                    .and_then(|i| i.as_u64())
                    .unwrap_or(0)
                    != 0;
                let succ = ordering_name(instruction.immediates.first());
                let fail = ordering_name(instruction.immediates.get(1));
                write!(f, "")?;
                if weak {
                    write!(f, " weak")?;
                }
                if instruction
                    .mem_flags
                    .contains(forge_ir::ir::mem_flags::MemFlags::VOLATILE)
                {
                    write!(f, " volatile")?;
                }
                // 字面量自带类型前缀;%name 值需显式类型
                //（第二十九轮:原双输出致 `i32 i32 1` 类型重复）
                let store = self.store;
                for (i, &v) in instruction.operands.iter().enumerate() {
                    if let Some(lit) = value_as_literal(self.func, self.store, self.module, v) {
                        write!(f, " {lit}")?;
                    } else if let Some(t) = self.func.dfg.value_type(v) {
                        write!(f, " {} %{}", fmt_llvm_type(store, t), self.names.value(v))?;
                    }
                    if i < instruction.operands.len() - 1 {
                        write!(f, ",")?;
                    }
                }
                fmt_atomic_scope(f, instruction)?;
                write!(f, " {succ} {fail}")?;
                fmt_atomic_align(f, instruction)?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            Opcode::Fence => {
                let ord = ordering_name(instruction.immediates.first());
                fmt_atomic_scope(f, instruction)?;
                write!(f, " {ord}")?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            Opcode::Vextract | Opcode::Vinsert | Opcode::ShuffleVector => {
                let store = self.store;
                // extractelement <vecty> <v>, <i32> <idx> / insertelement ... / shufflevector ... <mask>
                if let Some(&a) = instruction.operands.first()
                    && let Some(t) = self.func.dfg.value_type(a)
                {
                    write!(f, " {}", fmt_llvm_type(store, t))?;
                    write!(f, " {}", fmt_operand_llvm(self, a))?;
                }
                if matches!(instruction.opcode, Opcode::Vinsert | Opcode::ShuffleVector)
                    && let Some(&e) = instruction.operands.get(1)
                    && let Some(et) = self.func.dfg.value_type(e)
                {
                    write!(f, ", {}", fmt_llvm_type(store, et))?;
                    write!(f, " {}", fmt_operand_llvm(self, e))?;
                }
                if instruction.opcode == Opcode::ShuffleVector {
                    // 保存结果长度和每个掩码位置；poison 不能被 filter_map 丢掉。
                    let lanes: Vec<String> = instruction
                        .immediates
                        .iter()
                        .map(|im| match im {
                            Immediate::Uint(index) => format!("i32 {index}"),
                            Immediate::Int(-1) => "i32 poison".into(),
                            _ => "i32 invalid".into(),
                        })
                        .collect();
                    write!(f, ", <{} x i32> <{}>", lanes.len(), lanes.join(", "))?;
                } else {
                    // extractelement/insertelement：idx 是 i32 操作数（常量或变量）
                    let idx_pos = if instruction.opcode == Opcode::Vinsert {
                        2
                    } else {
                        1
                    };
                    if let Some(&idx) = instruction.operands.get(idx_pos) {
                        // 常量（iconst）经 fmt_operand_llvm 已带类型（`i32 1`）；变量补 `i32` 前缀
                        let is_const = matches!(
                            self.func.dfg.value_def(idx),
                            Some(forge_ir::ir::dfg::ValueDef::Inst(inst, _))
                                if self.func.dfg.inst_data_opt(*inst).map(|d| d.opcode)
                                    == Some(forge_ir::ir::opcode::Opcode::Iconst)
                        );
                        if is_const {
                            write!(f, ", {}", fmt_operand_llvm(self, idx))?;
                        } else {
                            write!(f, ", i32 {}", fmt_operand_llvm(self, idx))?;
                        }
                    }
                }
                return Ok(());
            }
            Opcode::ExtractValue | Opcode::InsertValue => {
                let store = self.store;
                // 聚合常量 agg：immediates = [idx, tag, Type(agg_ty)]
                //   tag = Uint(0) → zeroinitializer；Agg(id) → 聚合常量池还原
                if let (Some(tag), Some(Immediate::Type(agg_ty))) =
                    (instruction.immediates.get(1), instruction.immediates.get(2))
                {
                    write!(f, " {}", fmt_llvm_type(store, *agg_ty))?;
                    match tag {
                        Immediate::Uint(0) => write!(f, " zeroinitializer")?,
                        Immediate::String(s) => write!(f, " {}", store.lookup_str(*s))?,
                        Immediate::Const(id) if matches!(id, forge_ir::ConstId::Agg(_)) => {
                            write!(f, " {}", fmt_agg_const(store, &self.func.constants, *id))?;
                            // insertvalue 聚合字面量：补出 elem 值（折叠后 children[idx] 即插入元素）
                            if matches!(instruction.opcode, Opcode::InsertValue)
                                && let Some(Immediate::Uint(idx)) = instruction.immediates.first()
                                && let Some(agg) = self.func.constants.agg(*id)
                                && let Some(cid) = agg.children.get(*idx as usize)
                            {
                                let ety = store
                                    .aggregate_elem_type(agg.ty, *idx as u32)
                                    .unwrap_or(forge_ir::TypeId::I32);
                                write!(
                                    f,
                                    ", {}",
                                    fmt_agg_scalar(store, &self.func.constants, ety, *cid)
                                )?;
                            }
                        }
                        _ => {}
                    }
                    if let Some(Immediate::Uint(idx)) = instruction.immediates.first() {
                        write!(f, ", {idx}")?;
                    }
                    return Ok(());
                }
                // 普通聚合值：extractvalue <aggty> <agg>, <idx>
                //              insertvalue <aggty> <agg>, <elemty> <elem>, <idx>
                if let Some(&agg) = instruction.operands.first() {
                    // 字面量（undef/聚合常量）自带类型前缀;%name 值需显式类型
                    //（第二十九轮:原双输出致 `%struct.test %struct.test undef`）
                    match value_as_literal(self.func, self.store, self.module, agg) {
                        Some(lit) => write!(f, " {lit}")?,
                        None => {
                            if let Some(t) = self.func.dfg.value_type(agg) {
                                write!(
                                    f,
                                    " {} %{}",
                                    fmt_llvm_type(store, t),
                                    self.names.value(agg)
                                )?;
                            }
                        }
                    }
                    if instruction.opcode == Opcode::InsertValue
                        && let Some(&elem) = instruction.operands.get(1)
                        && let Some(et) = self.func.dfg.value_type(elem)
                    {
                        // 字面量自带类型前缀;%name 值需显式类型
                        //（第二十九轮:原双输出致 `f64 f64 0x...` 类型重复）
                        match value_as_literal(self.func, self.store, self.module, elem) {
                            Some(lit) => write!(f, ", {lit}")?,
                            None => {
                                write!(
                                    f,
                                    ", {} %{}",
                                    fmt_llvm_type(store, et),
                                    self.names.value(elem)
                                )?;
                            }
                        }
                    }
                }
                if let Some(Immediate::Uint(idx)) = instruction.immediates.first() {
                    write!(f, ", {idx}")?;
                }
                return Ok(());
            }
            _ => {}
        }

        // 内存/地址/向量常量指令：forge 内部结构（类型存 immediates、操作数缺省）
        // 与 LLVM 文本形式不同，显式输出类型信息保证 parser 可读回。
        match instruction.opcode {
            // load <valty>, <ptrty> <ptr>
            Opcode::Load | Opcode::Fload => {
                let val_ty = instruction
                    .results
                    .first()
                    .and_then(|r| self.func.dfg.value_type(*r));
                let ptr_ty = instruction
                    .operands
                    .first()
                    .and_then(|&p| self.func.dfg.value_type(p));
                if let (Some(vt), Some(pt)) = (val_ty, ptr_ty) {
                    let store = self.store;
                    if instruction
                        .mem_flags
                        .contains(forge_ir::ir::mem_flags::MemFlags::VOLATILE)
                    {
                        write!(f, " volatile")?;
                    }
                    write!(f, " {},", fmt_llvm_type(store, vt))?;
                    if let Some(&p) = instruction.operands.first() {
                        match value_as_literal(self.func, self.store, self.module, p) {
                            // 字面量自带类型（`ptr @g` / `i32 42`）→ 不再重复 ptr_ty
                            Some(lit) => write!(f, " {}", lit)?,
                            None => {
                                write!(f, " {} %{}", fmt_llvm_type(store, pt), self.names.value(p))?
                            }
                        }
                    }
                    fmt_mem_attrs(f, instruction)?;
                }
                // 类型缺失：退化裸 load（可读但不可 round-trip）
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            // alloca <ty> [, i64 <count>] [, align N]；数量按完整 u64 输出。
            Opcode::Alloca => {
                let store = self.store;
                if instruction.flags.contains(forge_ir::InstFlags::INALLOCA) {
                    write!(f, " inalloca")?;
                }
                if let Some(Immediate::Type(ty)) = instruction.immediates.first() {
                    write!(f, " {}", fmt_llvm_type(store, *ty))?;
                    if let Some(Immediate::Uint(count)) = instruction.immediates.get(1)
                        && *count != 1
                    {
                        write!(f, ", i64 {}", count)?;
                    }
                }
                if let Some(Immediate::Uint(align)) = instruction.immediates.get(2)
                    && *align != 0
                {
                    write!(f, ", align {align}")?;
                }
                if let Some(Immediate::Uint(space)) = instruction.immediates.get(3)
                    && *space != 0
                {
                    write!(f, ", addrspace({space})")?;
                }
                return Ok(());
            }
            // getelementptr [inbounds] <base>, <ptrty> <ptr>, <idxty> <idx>, ...
            Opcode::GetElementPtr => {
                let store = self.store;
                if instruction.flags.contains(forge_ir::InstFlags::INBOUNDS) {
                    write!(f, " inbounds")?;
                }
                if let Some(Immediate::Type(base)) = instruction.immediates.first() {
                    write!(f, " {}", fmt_llvm_type(store, *base))?;
                }
                for &op in instruction.operands.iter() {
                    write!(f, ", ")?;
                    match value_as_literal(self.func, self.store, self.module, op) {
                        Some(lit) => write!(f, "{}", lit)?,
                        None => {
                            if let Some(ty) = self.func.dfg.value_type(op) {
                                write!(f, "{} ", fmt_llvm_type(store, ty))?;
                            }
                            write!(f, "%{}", self.names.value(op))?;
                        }
                    }
                }
                return Ok(());
            }
            // asm_result <源类型> <输出序号>，序号属于汇编槽，与目标字宽无关。
            Opcode::AsmResult => {
                let ty = self
                    .func
                    .dfg
                    .value_type(instruction.results[0])
                    .ok_or(fmt::Error)?;
                let [Immediate::Uint(index)] = instruction.immediates.as_slice() else {
                    return Err(fmt::Error);
                };
                write!(f, " {} {}", fmt_llvm_type(self.store, ty), index)?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            // stack_addr i32 <offset>（forge 扩展）
            Opcode::StackAddr => {
                let offset = match instruction.immediates.first() {
                    Some(Immediate::Int(v)) => *v,
                    _ => 0,
                };
                write!(f, " i32 {}", offset)?;
                return Ok(());
            }
            Opcode::TlsAddr => {
                let address = forge_ir::TlsAddress::decode_inst(instruction, &self.func.dfg)
                    .map_err(|_| fmt::Error)?;
                let global = self
                    .module
                    .and_then(|m| m.get_global(address.global))
                    .ok_or(fmt::Error)?;
                // 保留独立指令行；内联成 ptr @name 会丢失当前线程与访问模型语义。
                write!(f, " ptr @{}, {}", global.name, address.model.name())?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            // global_addr @name（forge 扩展；GlobalId → 模块内全局名）
            Opcode::GlobalAddr => {
                // 函数地址引用（String 编码——第三十一轮:函数引用不再用
                // GlobalId,display 直接输出 @函数名）
                if let Some(Immediate::String(sid)) = instruction.immediates.first() {
                    write!(f, " ptr @{}", self.store.lookup_str(*sid))?;
                    return Ok(());
                }
                if let Some(Immediate::Global(gid)) = instruction.immediates.first()
                    && let Some(name) = self
                        .module
                        .and_then(|m| m.get_global(*gid))
                        .map(|g| g.name.to_string())
                        .or_else(|| {
                            // 函数引用(GlobalAddr 编码 FuncRef——间接调用场景,
                            // 第二十九轮:查全局失败回退查函数;u32::MAX 是
                            // 未注册哨兵,跳过函数回退(第三十一轮))
                            if gid.index() == u32::MAX {
                                None
                            } else {
                                self.module.map(|m| {
                                    m.get_function(forge_ir::FuncRef::new(gid.index()))
                                        .name
                                        .to_string()
                                })
                            }
                        })
                {
                    write!(f, " ptr @{}", name)?;
                } else {
                    write!(f, " ptr")?;
                }
                return Ok(());
            }
            // vconst <ty> [<lane>, ...] [big]（forge 扩展；lane 数据 round-trip，
            // 大端常量输出 `big` 标记——修复旧版只输出类型导致数据丢失）
            Opcode::Vconst => {
                let store = self.store;
                if let Some(&r) = instruction.results.first()
                    && let Some(ty) = self.func.dfg.value_type(r)
                {
                    write!(f, " {}", fmt_llvm_type(store, ty))?;
                    // 扩展 vconst 的方括号表示原始 lane 数值，指针也必须保留位模式；
                    // LLVM 风格的 null/zeroinitializer 只用于可内联的全零指针向量。
                    if let Some(Immediate::Const(cid)) = instruction.immediates.first()
                        && let Some(data) = self.func.constants.vector(*cid)
                        && let Some(endian) = self.func.constants.vector_endian(*cid)
                        && let Some(&TypeEntry::Vector { elem, len }) = store.entry_opt(ty)
                    {
                        let lane_size = size_bytes_or_zero(store, elem) as usize;
                        let n_lanes = len as usize;
                        if lane_size > 0 && data.len() >= n_lanes * lane_size {
                            write!(f, " [")?;
                            for i in 0..n_lanes {
                                if i > 0 {
                                    write!(f, ", ")?;
                                }
                                let chunk = &data[i * lane_size..(i + 1) * lane_size];
                                write!(f, "{}", fmt_vconst_lane(store, elem, chunk, endian))?;
                            }
                            write!(f, "]")?;
                            if matches!(endian, forge_ir::Endianness::Big) {
                                write!(f, " big")?;
                            }
                        }
                    }
                }
                return Ok(());
            }
            _ => {}
        }

        // va_arg <ptrty> <ptr>, <retty>（LLVM 可变参数读取——retty 为结果类型）
        if instruction.opcode == Opcode::VaArg {
            if let Some(&ap) = instruction.operands.first() {
                if let Some(ty) = self.func.dfg.value_type(ap) {
                    write!(f, " {} ", fmt_llvm_type(self.store, ty))?;
                } else {
                    write!(f, " ")?;
                }
                write!(f, "%{}", self.names.value(ap))?;
            }
            if let Some(rty) = instruction
                .results
                .first()
                .and_then(|r| self.func.dfg.value_type(*r))
            {
                write!(f, ", {}", fmt_llvm_type(self.store, rty))?;
            }
            fmt_inst_metadata(f, instruction, self.module)?;
            return Ok(());
        }

        // 类型化操作数（常量/undef 内联）
        if !instruction.operands.is_empty() {
            write!(f, " ")?;
            // LLVM 二元/比较指令只写一次类型：`add i32 %a, %b`、`icmp slt i32 %a, %b`。
            // 第二个类型前缀会被 clang 拒绝（"expected value token"）；parser 的
            // `BinaryOps`/`CmpOps` 也按"第二操作数类型由第一推导"解析。
            let single_ty = is_llvm_single_typed_binop(&instruction.opcode);
            let first_ty = self.func.dfg.value_type(instruction.operands[0]);
            for (i, &op) in instruction.operands.iter().enumerate() {
                if i > 0 {
                    write!(f, ", ")?;
                }
                let ty = self.func.dfg.value_type(op);
                match value_as_literal(self.func, self.store, self.module, op) {
                    Some(lit) => {
                        // 后续操作数的字面量去掉类型前缀；类型不同（如 Iadd 的
                        // 指针+整数偏移）时保留，否则 reparse 会把它改绑成首操作数类型。
                        if single_ty
                            && i > 0
                            && let Some(ty) = ty
                            && first_ty == Some(ty)
                            && let Some(rest) =
                                lit.strip_prefix(&format!("{} ", fmt_llvm_type(self.store, ty)))
                        {
                            write!(f, "{}", rest)?;
                        } else {
                            write!(f, "{}", lit)?;
                        }
                    }
                    None => {
                        if !(single_ty && i > 0)
                            && let Some(ty) = ty
                        {
                            write!(f, "{} ", fmt_llvm_type(self.store, ty))?;
                        }
                        write!(f, "%{}", self.names.value(op))?;
                    }
                }
            }
        }

        // store 属性：`store volatile i32 %v, ptr %p, align 4`
        if matches!(instruction.opcode, Opcode::Store | Opcode::Fstore) {
            fmt_mem_attrs(f, instruction)?;
        }

        // 转换指令：... to <dstty>（LLVM 全 12 个转换；Ftrunc 是舍入无 to）
        if instruction.opcode.info().convert.is_some()
            && let Some(rty) = instruction
                .results
                .first()
                .and_then(|r| self.func.dfg.value_type(*r))
        {
            write!(f, " to {}", fmt_llvm_type(self.store, rty))?;
        }

        // 指令尾 metadata 附加（`..., !dbg !N`）
        fmt_inst_metadata(f, instruction, self.module)?;

        Ok(())
    }
}

fn fmt_operand_llvm(d: &InstDisplay<'_>, v: Value) -> String {
    match value_as_literal(d.func, d.store, d.module, v) {
        Some(lit) => lit.to_string(),
        None => format!("%{}", d.names.value(v)),
    }
}

/// LLVM 文本语法只写一次类型的二元/比较指令：`add i32 %a, %b`、
/// `icmp slt i32 %a, %b`（`select`/`store`/`call` 等按各自语法重复类型，不在此列）。
///
/// 集合对应 parser 的 `BinaryOp`/`CompareOp` 规则（第二操作数类型由第一推导）。
/// 向量 `Vadd`/`Vsub`/`Vmul` 的文本名就是 `add`/`sub`/`mul`，同样走 `BinaryOps`；
/// `Vdiv` 的文本名 `div` 不在 LLVM/`BinaryOp` 集合里，走通用类型化操作数规则。
fn is_llvm_single_typed_binop(opcode: &Opcode) -> bool {
    matches!(
        opcode,
        Opcode::Iadd
            | Opcode::Isub
            | Opcode::Imul
            | Opcode::Udiv
            | Opcode::Sdiv
            | Opcode::Urem
            | Opcode::Srem
            | Opcode::Fadd
            | Opcode::Fsub
            | Opcode::Fmul
            | Opcode::Fdiv
            | Opcode::Frem
            | Opcode::Band
            | Opcode::Bor
            | Opcode::Bxor
            | Opcode::Ishl
            | Opcode::Ushr
            | Opcode::Sshr
            | Opcode::Icmp
            | Opcode::Fcmp
            | Opcode::Vadd
            | Opcode::Vsub
            | Opcode::Vmul
    )
}
