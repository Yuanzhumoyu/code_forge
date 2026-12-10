//! AST → forge IR。v1 覆盖打印器当前输出：函数/声明、块与块参数、常量、
//! 算术/比较/转换/内存指令与 ret/jmp/br/unreachable。

use crate::ast::*;
use forge_ir::ir::function::{FunctionAttributes, ParamAttributes};
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::ir::symbol::{Linkage, SymbolInfo};
use forge_ir::ir::types::{FloatFmt, FunctionSignature, TypeContext};
use forge_ir::{
    Block, CallConvId, Endianness, FloatCC, Function, FunctionBuilder, GlobalVariable, ImmStr,
    IntCC, IrError, Module, TypeId, Value,
};
use std::collections::HashMap;

fn unquote(s: &str) -> String {
    s.strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(s)
        .replace("\\\"", "\"")
}

fn strip(name: &str) -> &str {
    name.strip_prefix('%')
        .or_else(|| name.strip_prefix('@'))
        .unwrap_or(name)
}

pub fn build(items: Vec<Item>) -> Result<Module, IrError> {
    let mut module = Module::new();
    // 模块头先落位，函数构建使用同一份类型上下文。
    for item in &items {
        match item {
            Item::Triple(t) => module.set_target_triple(&unquote(t)),
            Item::Layout(l) => {
                module.set_data_layout(forge_ir::ir::data_layout::DataLayout::parse(&unquote(l))?)
            }
            Item::Source(s) => module.source_filename = Some(forge_ir::ImmStr::from(unquote(s))),
            Item::ModuleAsm(s) => module.module_asm.push(forge_ir::ImmStr::from(unquote(s))),
            _ => {}
        }
    }
    let ctx = module.types.clone();
    let mut named: HashMap<String, TypeId> = HashMap::new();
    for item in &items {
        if let Item::TypeDef { name, ty } = item {
            let types = Types {
                ctx: &ctx,
                named: &named,
            };
            let id = types.resolve(ty)?;
            named.insert(strip(name).to_string(), id);
        }
    }
    for item in &items {
        if let Item::Global {
            prefix,
            name,
            ty,
            constant,
            init,
            align,
        } = item
        {
            let types = Types {
                ctx: &ctx,
                named: &named,
            };
            let ty_id = types.resolve(ty)?;
            let mut gv = if *constant {
                GlobalVariable::constant(strip(name), ty_id)
            } else {
                GlobalVariable::mutable(strip(name), ty_id)
            };
            gv.alignment = *align;
            apply_global_prefix(&mut gv, prefix)?;
            if let Some(init) = init {
                gv.init = Some(encode_init(&module.data_layout(), &types, ty_id, init)?);
            }
            module.add_global(gv)?;
        }
    }
    for item in &items {
        match item {
            Item::Function(f) => {
                let func = build_fn(&ctx, &named, &module, f, false)?;
                module.add_function(func);
            }
            Item::Decl(f) => {
                let func = build_fn(&ctx, &named, &module, f, true)?;
                module.add_function(func);
            }
            _ => {}
        }
    }
    Ok(module)
}

struct Types<'a> {
    ctx: &'a TypeContext,
    named: &'a HashMap<String, TypeId>,
}

impl Types<'_> {
    fn resolve(&self, t: &TypeAst) -> Result<TypeId, IrError> {
        match t {
            TypeAst::Void => Ok(self.ctx.int_ty(0)),
            TypeAst::Int(s) => {
                let bits: u32 = s[1..]
                    .parse()
                    .map_err(|_| IrError::Semantic(format!("非法整数类型 `{s}`")))?;
                Ok(self.ctx.int_ty(bits))
            }
            TypeAst::Fmt(s) => Ok(self.ctx.float_ty_fmt(parse_float_fmt(s)?)),
            TypeAst::Ptr => Ok(self.ctx.pointer_ty(0)),
            TypeAst::Name(s) => {
                if let Some(fmt) = named_float(s) {
                    Ok(self.ctx.float_ty_fmt(fmt))
                } else if let Some(id) = self.named.get(s) {
                    Ok(*id)
                } else {
                    Err(IrError::Semantic(format!("未知类型名 `{s}`")))
                }
            }
            TypeAst::Named(s) => self
                .named
                .get(strip(s))
                .copied()
                .ok_or_else(|| IrError::Semantic(format!("未定义的类型 `{s}`"))),
            TypeAst::Array(n, t) => {
                let elem = self.resolve(t)?;
                let len: u64 = n
                    .parse()
                    .map_err(|_| IrError::Semantic(format!("非法数组长度 `{n}`")))?;
                Ok(self.ctx.array_ty(elem, len))
            }
            TypeAst::Vector(n, t) => {
                let elem = self.resolve(t)?;
                let len: u32 = n
                    .parse()
                    .map_err(|_| IrError::Semantic(format!("非法向量长度 `{n}`")))?;
                Ok(self.ctx.vector_ty(elem, len))
            }
            TypeAst::Struct(fields) => {
                let tys = fields
                    .iter()
                    .map(|f| self.resolve(f))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(self.ctx.borrow_mut().struct_anon(tys, false))
            }
        }
    }
}

fn parse_float_fmt(s: &str) -> Result<FloatFmt, IrError> {
    if let Some(fmt) = named_float(s) {
        return Ok(fmt);
    }
    let rest = s
        .strip_prefix('f')
        .and_then(|r| r.split_once('_'))
        .ok_or_else(|| IrError::Semantic(format!("非法浮点格式 `{s}`")))?;
    let exp_bits: u8 = rest
        .0
        .parse()
        .map_err(|_| IrError::Semantic(format!("非法浮点格式 `{s}`")))?;
    let mant_bits: u16 = rest
        .1
        .parse()
        .map_err(|_| IrError::Semantic(format!("非法浮点格式 `{s}`")))?;
    Ok(FloatFmt {
        exp_bits,
        mant_bits,
    })
}

fn named_float(s: &str) -> Option<FloatFmt> {
    Some(match s {
        "half" | "f16" => FloatFmt::F16,
        "float" | "f32" => FloatFmt::F32,
        "double" | "f64" => FloatFmt::F64,
        "fp128" | "f128" => FloatFmt::F128,
        "bfloat" | "bf16" => FloatFmt::BF16,
        _ => return None,
    })
}

fn arg_type(types: &Types, arg: &Arg) -> Result<TypeId, IrError> {
    match arg {
        Arg::IntTy(s) => types.resolve(&TypeAst::Int(s.clone())),
        Arg::Fmt(s) => types.resolve(&TypeAst::Fmt(s.clone())),
        Arg::Ptr => Ok(types.ctx.pointer_ty(0)),
        Arg::Void => Ok(types.ctx.int_ty(0)),
        Arg::Local(s) => types
            .named
            .get(strip(s))
            .copied()
            .ok_or_else(|| IrError::Semantic(format!("此处需要类型，`{s}` 不是已定义类型"))),
        Arg::Ident(s) => types.resolve(&TypeAst::Name(s.clone())),
        _ => Err(IrError::Semantic("此处需要类型".into())),
    }
}

fn build_fn(
    ctx: &TypeContext,
    named: &HashMap<String, TypeId>,
    module: &Module,
    f: &FnAst,
    decl: bool,
) -> Result<Function, IrError> {
    let types = Types { ctx, named };
    let name = strip(&f.name);
    let params: Vec<(TypeId, &str)> = f
        .params
        .iter()
        .map(|p| Ok((types.resolve(&p.ty)?, strip(&p.name))))
        .collect::<Result<_, IrError>>()?;
    let rets: Vec<TypeId> = match &f.ret {
        TypeAst::Void => Vec::new(),
        t => vec![types.resolve(t)?],
    };
    let mut sig = FunctionSignature::new(&params, &rets).with_variadic(f.variadic);
    if let Some(cc) = &f.cc {
        sig = sig.with_calling_convention(CallConvId::from_text(cc).map_err(IrError::Semantic)?);
    }
    if decl {
        let conv = sig.calling_convention.clone();
        let sig_ref = ctx.register_signature(sig);
        let mut func = Function::new(name, ctx.clone(), sig_ref, conv);
        apply_symbol(&mut func, &f.prefix)?;
        func.param_attrs = build_param_attrs(&types, &f.params)?;
        if !f.ret_attrs.is_empty() {
            func.ret_attrs = vec![build_param_attrs_one(&types, &f.ret_attrs)?];
        }
        apply_fn_attrs(&mut func, &f.fn_attrs);
        return Ok(func);
    }
    if f.blocks.is_empty() {
        return Err(IrError::Semantic(format!("函数 `{name}` 没有基本块")));
    }
    let mut fb = FunctionBuilder::new(name, ctx.clone(), sig);
    apply_symbol(&mut fb.func, &f.prefix)?;
    fb.set_param_attrs(build_param_attrs(&types, &f.params)?);
    if !f.ret_attrs.is_empty() {
        fb.func.ret_attrs = vec![build_param_attrs_one(&types, &f.ret_attrs)?];
    }
    apply_fn_attrs(&mut fb.func, &f.fn_attrs);
    let mut block_map: HashMap<String, (Block, Vec<Value>)> = HashMap::new();
    for (i, b) in f.blocks.iter().enumerate() {
        if i == 0 {
            let (blk, vals) = fb.create_entry_block();
            fb.bind_block_name(blk, &b.label);
            if vals.len() != f.params.len() {
                return Err(IrError::Semantic("入口块参数与函数形参数量不一致".into()));
            }
            for (p, v) in f.params.iter().zip(vals.iter()) {
                fb.bind_name(*v, strip(&p.name));
            }
            block_map.insert(b.label.clone(), (blk, vals));
        } else {
            let tys = b
                .params
                .iter()
                .map(|p| types.resolve(&p.ty))
                .collect::<Result<Vec<_>, _>>()?;
            let (blk, vals) = fb.create_block_with_tys(&tys);
            fb.bind_block_name(blk, &b.label);
            for (p, v) in b.params.iter().zip(vals.iter()) {
                fb.bind_name(*v, strip(&p.name));
            }
            block_map.insert(b.label.clone(), (blk, vals));
        }
    }
    let mut values: HashMap<String, Value> = HashMap::new();
    for (i, b) in f.blocks.iter().enumerate() {
        let (_, vals) = &block_map[&b.label];
        let src = if i == 0 { &f.params } else { &b.params };
        for (p, v) in src.iter().zip(vals.iter()) {
            values.insert(strip(&p.name).to_string(), *v);
        }
    }
    for b in &f.blocks {
        let (blk, _) = block_map[&b.label];
        fb.switch_to_block(blk);
        for st in &b.stmts {
            emit(&mut fb, &types, module, &block_map, &mut values, st, &rets)?;
        }
    }
    Ok(fb.finish()?)
}

#[allow(clippy::too_many_arguments)]
fn emit(
    fb: &mut FunctionBuilder,
    types: &Types,
    module: &Module,
    blocks: &HashMap<String, (Block, Vec<Value>)>,
    values: &mut HashMap<String, Value>,
    st: &StmtAst,
    rets: &[TypeId],
) -> Result<(), IrError> {
    let args = &st.args;
    let mut done: Option<Vec<Value>> = None;
    match st.op.as_str() {
        "const" => {
            let Arg::Const(t, _) = &args[0] else {
                return Err(IrError::Semantic("const 需要类型与值".into()));
            };
            let ty = types.resolve(t)?;
            let v = const_value(fb, types, ty, &args[0])?;
            done = Some(vec![v]);
        }
        "iadd" | "isub" | "imul" | "udiv" | "sdiv" | "urem" | "srem" | "fadd" | "fsub" | "fmul"
        | "fdiv" | "frem" | "and" | "or" | "xor" | "shl" | "ushr" | "sshr" => {
            let expected =
                operand_type(fb, values, &args[0]).or_else(|| operand_type(fb, values, &args[1]));
            let a = materialize(fb, types, values, &args[0], expected)?;
            let b = materialize(fb, types, values, &args[1], fb.value_type(a))?;
            let v = match st.op.as_str() {
                "iadd" => fb.iadd(a, b),
                "isub" => fb.isub(a, b),
                "imul" => fb.imul(a, b),
                "udiv" => fb.udiv(a, b),
                "sdiv" => fb.sdiv(a, b),
                "urem" => fb.urem(a, b),
                "srem" => fb.srem(a, b),
                "fadd" => fb.fadd(a, b),
                "fsub" => fb.fsub(a, b),
                "fmul" => fb.fmul(a, b),
                "fdiv" => fb.fdiv(a, b),
                "frem" => fb.frem(a, b),
                "and" => fb.band(a, b),
                "or" => fb.bor(a, b),
                "xor" => fb.bxor(a, b),
                "shl" => fb.ishl(a, b),
                "ushr" => fb.ushr(a, b),
                "sshr" => fb.sshr(a, b),
                _ => unreachable!(),
            };
            done = Some(vec![v]);
        }
        "icmp" | "fcmp" => {
            let Arg::Ident(cond) = &args[0] else {
                return Err(IrError::Semantic("比较需要条件名".into()));
            };
            let expected =
                operand_type(fb, values, &args[1]).or_else(|| operand_type(fb, values, &args[2]));
            let a = materialize(fb, types, values, &args[1], expected)?;
            let b = materialize(fb, types, values, &args[2], fb.value_type(a))?;
            let v = if st.op == "icmp" {
                fb.icmp(parse_int_cc(cond)?, a, b)
            } else {
                fb.fcmp(parse_float_cc(cond)?, a, b)
            };
            done = Some(vec![v]);
        }
        "select" => {
            let cond = materialize(fb, types, values, &args[0], None)?;
            let expected =
                operand_type(fb, values, &args[1]).or_else(|| operand_type(fb, values, &args[2]));
            let a = materialize(fb, types, values, &args[1], expected)?;
            let b = materialize(fb, types, values, &args[2], fb.value_type(a))?;
            done = Some(vec![fb.select(cond, a, b)]);
        }
        "load" => {
            let ty = arg_type(types, &args[0])?;
            let addr = materialize(fb, types, values, &args[1], Some(types.ctx.pointer_ty(0)))?;
            let flags = parse_mem_flags(&st.mem)?;
            done = Some(vec![fb.load_with_flags(addr, ty, flags)]);
        }
        "store" => {
            let val = materialize(fb, types, values, &args[0], None)?;
            let addr = materialize(fb, types, values, &args[1], Some(types.ctx.pointer_ty(0)))?;
            let flags = parse_mem_flags(&st.mem)?;
            fb.store_with_flags(val, addr, flags);
        }
        "alloca" => {
            let Arg::AllocaMeta { ty, meta } = &args[0] else {
                return Err(IrError::Semantic("alloca 载荷缺失".into()));
            };
            let ty = types.resolve(ty)?;
            let mut count: u64 = 1;
            let mut align: u32 = 0;
            for (k, v) in meta {
                match k.as_str() {
                    "count" => {
                        count = v
                            .parse()
                            .map_err(|_| IrError::Semantic(format!("非法 count `{v}`")))?
                    }
                    "align" => {
                        align = v
                            .parse()
                            .map_err(|_| IrError::Semantic(format!("非法对齐 `{v}`")))?
                    }
                    "addrspace" => {
                        let space: u32 = v
                            .parse()
                            .map_err(|_| IrError::Semantic(format!("非法地址空间 `{v}`")))?;
                        if space != 0 {
                            return Err(IrError::Semantic(
                                "forge-text v1 暂不支持 alloca addrspace".into(),
                            ));
                        }
                    }
                    other => {
                        return Err(IrError::Semantic(format!("未知 alloca 元数据 `{other}`")));
                    }
                }
            }
            done = Some(vec![fb.alloca_aligned(ty, count, align)]);
        }
        "gep" => {
            let ty = arg_type(types, &args[0])?;
            let ptr = materialize(fb, types, values, &args[1], Some(types.ctx.pointer_ty(0)))?;
            let idx_ty = types.ctx.int_ty(64);
            let mut indices = Vec::new();
            for a in &args[2..] {
                indices.push(materialize(fb, types, values, a, Some(idx_ty))?);
            }
            done = Some(vec![fb.gep(ptr, &indices, ty)]);
        }
        "copy" => {
            let v = materialize(fb, types, values, &args[0], None)?;
            done = Some(vec![fb.copy(v)]);
        }
        "sextend" | "uextend" | "ireduce" | "fptrunc" | "fpext" | "fptosi" | "fptoui"
        | "sitofp" | "uitofp" | "ptrtoint" | "inttoptr" | "bitcast" => {
            let v = materialize(fb, types, values, &args[0], None)?;
            let to = arg_type(types, &args[2])?;
            let out = match st.op.as_str() {
                "sextend" => fb.sextend(v, to),
                "uextend" => fb.uextend(v, to),
                "ireduce" => fb.ireduce(v, to),
                "fptrunc" => fb.fptrunc(v, to),
                "fpext" => fb.fpext(v, to),
                "fptosi" => fb.fptosi(v, to),
                "fptoui" => fb.fptoui(v, to),
                "sitofp" => fb.sitofp(v, to),
                "uitofp" => fb.uitofp(v, to),
                "ptrtoint" => fb.ptrtoint(v, to),
                "inttoptr" => fb.inttoptr(v, to),
                "bitcast" => fb.bitcast(v, to),
                _ => unreachable!(),
            };
            done = Some(vec![out]);
        }
        "call" => {
            let Arg::Global(g) = &args[0] else {
                return Err(IrError::Semantic("call 需要 @函数名".into()));
            };
            let name = strip(g);
            let fr = module.find_function(name).ok_or_else(|| {
                IrError::Semantic(format!(
                    "call 目标 `{name}` 未声明（v1 要求先声明或先定义）"
                ))
            })?;
            let callee = module.get_function(fr);
            let sig = types.ctx.get_signature(callee.signature);
            let mut vals = Vec::new();
            for (i, a) in args[1..].iter().enumerate() {
                vals.push(materialize(
                    fb,
                    types,
                    values,
                    a,
                    sig.params.get(i).map(|(t, _)| *t),
                )?);
            }
            done = Some(fb.call(fr, &vals, &sig.returns));
        }
        "vconst" => {
            let Arg::Vconst { ty, lanes, big } = &args[0] else {
                return Err(IrError::Semantic("vconst 载荷缺失".into()));
            };
            let ty = types.resolve(ty)?;
            let (elem, len) = match types.ctx.borrow().entry_opt(ty).cloned() {
                Some(forge_ir::ir::types::TypeEntry::Vector { elem, len }) => (elem, len),
                _ => return Err(IrError::Semantic("vconst 目标类型必须是向量".into())),
            };
            let bits = match types.ctx.borrow().entry_opt(elem).cloned() {
                Some(forge_ir::ir::types::TypeEntry::Int { bits }) => bits,
                Some(forge_ir::ir::types::TypeEntry::Float { fmt }) => u32::from(fmt.total_bits()),
                _ => return Err(IrError::Semantic("vconst 元素必须是整数/浮点".into())),
            };
            if lanes.len() != len as usize {
                return Err(IrError::Semantic(format!(
                    "vconst lane 数不符：类型 {len}，实际 {}",
                    lanes.len()
                )));
            }
            let width = usize::try_from(bits.div_ceil(8)).unwrap_or(0);
            let endian = if *big {
                Endianness::Big
            } else {
                Endianness::Little
            };
            let mut data = Vec::with_capacity(width * lanes.len());
            for lane in lanes {
                let value = parse_lane(lane)?;
                let bytes = match endian {
                    Endianness::Little => value.to_le_bytes(),
                    Endianness::Big => value.to_be_bytes(),
                };
                data.extend_from_slice(&bytes[..width]);
            }
            done = Some(vec![fb.const_vector_bytes_endian(data, ty, endian)]);
        }
        "switch" => {
            let disc = materialize(fb, types, values, &args[0], None)?;
            let Arg::Switch { cases, default } = &args[1] else {
                return Err(IrError::Semantic("switch 载荷缺失".into()));
            };
            let def = default
                .as_ref()
                .ok_or_else(|| IrError::Semantic("switch 缺少 default".into()))?;
            let (def_b, def_args) = block_target(blocks, def)?;
            if !def_args.is_empty() {
                return Err(IrError::Semantic(
                    "forge-text v1 暂不支持带实参的 switch default".into(),
                ));
            }
            let mut owned: Vec<(i64, Block, Vec<Value>)> = Vec::new();
            for (v, tgt) in cases {
                let val: i64 = v
                    .parse()
                    .map_err(|_| IrError::Semantic(format!("非法 switch case `{v}`")))?;
                let (b, a) = block_target(blocks, tgt)?;
                let vals = materialize_block_args(fb, types, values, blocks, b, &a)?;
                owned.push((val, b, vals));
            }
            let refs: Vec<(i64, Block, &[Value])> = owned
                .iter()
                .map(|(v, b, a)| (*v, *b, a.as_slice()))
                .collect();
            fb.switch(disc, def_b, &refs);
        }
        "ret" => {
            let mut vals = Vec::new();
            for (i, a) in args.iter().enumerate() {
                vals.push(materialize(fb, types, values, a, rets.get(i).copied())?);
            }
            fb.ret(&vals);
        }
        "jmp" => {
            let (target, targs) = block_target(blocks, &args[0])?;
            let vals = materialize_block_args(fb, types, values, blocks, target, &targs)?;
            fb.jump(target, &vals);
        }
        "br" => {
            let cond = materialize(fb, types, values, &args[0], Some(types.ctx.int_ty(1)))?;
            let (then_b, then_args) = block_target(blocks, &args[1])?;
            let (else_b, else_args) = block_target(blocks, &args[2])?;
            let tvals = materialize_block_args(fb, types, values, blocks, then_b, &then_args)?;
            let evals = materialize_block_args(fb, types, values, blocks, else_b, &else_args)?;
            fb.branch(cond, then_b, &tvals, else_b, &evals);
        }
        "unreachable" => fb.unreachable(),
        other => {
            return Err(IrError::Semantic(format!(
                "forge-text v1 尚未支持指令 `{other}`"
            )));
        }
    }
    if let Some(vals) = done {
        if st.results.len() != vals.len() {
            return Err(IrError::Semantic(format!(
                "`{}` 需要 {} 个结果名，实际 {}",
                st.op,
                vals.len(),
                st.results.len()
            )));
        }
        for (n, v) in st.results.iter().zip(vals.iter()) {
            values.insert(strip(n).to_string(), *v);
            fb.bind_name(*v, strip(n));
        }
    }
    Ok(())
}

fn operand_type(
    fb: &FunctionBuilder,
    values: &HashMap<String, Value>,
    arg: &Arg,
) -> Option<TypeId> {
    match arg {
        Arg::Local(n) => values.get(strip(n)).and_then(|v| fb.value_type(*v)),
        _ => None,
    }
}

fn materialize(
    fb: &mut FunctionBuilder,
    types: &Types,
    values: &HashMap<String, Value>,
    arg: &Arg,
    expected: Option<TypeId>,
) -> Result<Value, IrError> {
    match arg {
        Arg::Local(n) => values
            .get(strip(n))
            .copied()
            .ok_or_else(|| IrError::Semantic(format!("未定义的值 `{n}`"))),
        Arg::Const(t, _) => {
            let ty = types.resolve(t)?;
            const_value(fb, types, ty, arg)
        }
        other => {
            let ty = expected.ok_or_else(|| {
                IrError::Semantic("字面量缺少可推导的类型（请写 `const <ty> <v>`）".into())
            })?;
            const_value(fb, types, ty, other)
        }
    }
}

/// 从 `Arg::Const` 或裸字面量构造常量；`ty` 是已解析的目标类型。
fn const_value(
    fb: &mut FunctionBuilder,
    types: &Types,
    ty: TypeId,
    arg: &Arg,
) -> Result<Value, IrError> {
    let is_float = matches!(
        types.ctx.borrow().entry_opt(ty),
        Some(forge_ir::ir::types::TypeEntry::Float { .. })
    );
    let val = match arg {
        Arg::Const(_, v) => v,
        Arg::Int(s) => return Ok(fb.const_int(parse_int(s)?, ty)),
        Arg::Hex(s) => {
            let bits = parse_u128(s)?;
            return if is_float {
                Ok(fb.const_float(bits, ty))
            } else {
                Ok(fb.const_int(bits as i128, ty))
            };
        }
        Arg::Float(s) => {
            let f: f64 = s
                .parse()
                .map_err(|_| IrError::Semantic(format!("非法浮点字面量 `{s}`")))?;
            return Ok(fb.const_float(f.to_bits(), ty));
        }
        _ => return Err(IrError::Semantic("此处需要常量".into())),
    };
    match val {
        ConstVal::Int(s) => Ok(fb.const_int(parse_int(s)?, ty)),
        ConstVal::Hex(s) => {
            let bits = parse_u128(s)?;
            if is_float {
                Ok(fb.const_float(bits, ty))
            } else {
                Ok(fb.const_int(bits as i128, ty))
            }
        }
        ConstVal::Float(s) => {
            let f: f64 = s
                .parse()
                .map_err(|_| IrError::Semantic(format!("非法浮点字面量 `{s}`")))?;
            Ok(fb.const_float(f.to_bits(), ty))
        }
    }
}

fn parse_int(s: &str) -> Result<i128, IrError> {
    s.parse()
        .map_err(|_| IrError::Semantic(format!("非法整数字面量 `{s}`")))
}

fn parse_u128(s: &str) -> Result<u128, IrError> {
    let t = s.strip_prefix("0x").unwrap_or(s);
    u128::from_str_radix(t, 16).map_err(|_| IrError::Semantic(format!("非法十六进制字面量 `{s}`")))
}

fn block_target(
    blocks: &HashMap<String, (Block, Vec<Value>)>,
    arg: &Arg,
) -> Result<(Block, Vec<Arg>), IrError> {
    let (name, args) = match arg {
        Arg::Local(n) => (n.as_str(), Vec::new()),
        Arg::BlockCall(n, a) => (n.as_str(), a.clone()),
        _ => return Err(IrError::Semantic("此处需要块引用".into())),
    };
    let (blk, _) = blocks
        .get(strip(name))
        .ok_or_else(|| IrError::Semantic(format!("未定义的块 `{name}`")))?;
    Ok((*blk, args))
}

fn materialize_block_args(
    fb: &mut FunctionBuilder,
    types: &Types,
    values: &HashMap<String, Value>,
    blocks: &HashMap<String, (Block, Vec<Value>)>,
    target: Block,
    args: &[Arg],
) -> Result<Vec<Value>, IrError> {
    let params = blocks
        .values()
        .find(|(b, _)| *b == target)
        .map(|(_, p)| p.clone())
        .ok_or_else(|| IrError::Semantic("目标块缺少参数表".into()))?;
    if params.len() != args.len() {
        return Err(IrError::Semantic(format!(
            "块参数数量不一致：目标需要 {}，实际 {}",
            params.len(),
            args.len()
        )));
    }
    let mut vals = Vec::new();
    for (a, p) in args.iter().zip(params.iter()) {
        let expected = fb.value_type(*p);
        vals.push(materialize(fb, types, values, a, expected)?);
    }
    Ok(vals)
}

fn parse_int_cc(s: &str) -> Result<IntCC, IrError> {
    Ok(match s {
        "eq" => IntCC::Eq,
        "ne" => IntCC::Ne,
        "slt" => IntCC::Slt,
        "sgt" => IntCC::Sgt,
        "sle" => IntCC::Sle,
        "sge" => IntCC::Sge,
        "ult" => IntCC::Ult,
        "ugt" => IntCC::Ugt,
        "ule" => IntCC::Ule,
        "uge" => IntCC::Uge,
        _ => return Err(IrError::Semantic(format!("未知 icmp 条件 `{s}`"))),
    })
}

fn parse_float_cc(s: &str) -> Result<FloatCC, IrError> {
    Ok(match s {
        "false" => FloatCC::False,
        "true" => FloatCC::True,
        "oeq" => FloatCC::Oeq,
        "one" => FloatCC::One,
        "olt" => FloatCC::Olt,
        "ole" => FloatCC::Ole,
        "ogt" => FloatCC::Ogt,
        "oge" => FloatCC::Oge,
        "ord" => FloatCC::Ord,
        "uno" => FloatCC::Uno,
        "ueq" => FloatCC::Ueq,
        "ugt" => FloatCC::Ugt,
        "uge" => FloatCC::Uge,
        "ult" => FloatCC::Ult,
        "ule" => FloatCC::Ule,
        "une" => FloatCC::Une,
        _ => return Err(IrError::Semantic(format!("未知 fcmp 条件 `{s}`"))),
    })
}

fn encode_init(
    layout: &forge_ir::ir::data_layout::DataLayout,
    types: &Types,
    ty: TypeId,
    init: &InitVal,
) -> Result<Vec<u8>, IrError> {
    let entry = types
        .ctx
        .borrow()
        .entry_opt(ty)
        .cloned()
        .ok_or_else(|| IrError::Semantic("全局初值类型不存在".into()))?;
    let le = layout.endianness == Endianness::Little;
    let mut raw: Vec<u8> = match &entry {
        forge_ir::ir::types::TypeEntry::Int { bits } => {
            let value = match init {
                InitVal::Int(s) => parse_int(s)? as u128,
                InitVal::Hex(s) => parse_u128(s)?,
                _ => return Err(IrError::Semantic("整数全局初值需要整数字面量".into())),
            };
            let size = usize::try_from(bits.div_ceil(8)).unwrap_or(16);
            let bytes = if le {
                value.to_le_bytes().to_vec()
            } else {
                value.to_be_bytes().to_vec()
            };
            bytes[..size.min(16)].to_vec()
        }
        forge_ir::ir::types::TypeEntry::Float { fmt } => {
            let bits = match init {
                InitVal::Hex(s) => parse_u128(s)?,
                InitVal::Int(s) => parse_int(s)? as u128,
                InitVal::Float(s) => {
                    let f: f64 = s
                        .parse()
                        .map_err(|_| IrError::Semantic(format!("非法浮点初值 `{s}`")))?;
                    f.to_bits() as u128
                }
                _ => return Err(IrError::Semantic("浮点全局初值需要数字".into())),
            };
            let width = fmt.total_bits();
            let size = usize::from(width.div_ceil(8));
            let bytes = if le {
                bits.to_le_bytes().to_vec()
            } else {
                bits.to_be_bytes().to_vec()
            };
            bytes[..size.min(16)].to_vec()
        }
        forge_ir::ir::types::TypeEntry::Array { elem, len } => {
            let InitVal::CString(s) = init else {
                return Err(IrError::Semantic("数组全局初值 v1 只支持 c\"...\"".into()));
            };
            let elem_bits = match types.ctx.borrow().entry_opt(*elem).cloned() {
                Some(forge_ir::ir::types::TypeEntry::Int { bits }) => bits,
                _ => return Err(IrError::Semantic("c 字符串元素必须是 i8".into())),
            };
            if elem_bits != 8 {
                return Err(IrError::Semantic("c 字符串元素必须是 i8".into()));
            }
            let mut bytes = decode_c_string(s)?;
            let len = usize::try_from(*len).unwrap_or(usize::MAX);
            if bytes.len() > len {
                return Err(IrError::Semantic("c 字符串超出数组长度".into()));
            }
            bytes.resize(len, 0);
            bytes
        }
        _ => {
            return Err(IrError::Semantic(
                "forge-text v1 只支持标量或 [N x i8] 全局初值".into(),
            ));
        }
    };
    raw.shrink_to_fit();
    Ok(raw)
}

fn decode_c_string(s: &str) -> Result<Vec<u8>, IrError> {
    let body = s
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(s);
    let mut out = Vec::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c as u8);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push(b'\\'),
            Some('"') => out.push(b'"'),
            Some(a) => {
                let b = chars
                    .next()
                    .ok_or_else(|| IrError::Semantic("c 字符串转义不完整".into()))?;
                let hex = format!("{a}{b}");
                let byte = u8::from_str_radix(&hex, 16)
                    .map_err(|_| IrError::Semantic(format!("非法 c 字符串转义 `\\{hex}`")))?;
                out.push(byte);
            }
            None => return Err(IrError::Semantic("c 字符串以反斜杠结尾".into())),
        }
    }
    Ok(out)
}

fn parse_lane(s: &str) -> Result<u128, IrError> {
    if let Some(hex) = s.strip_prefix("0x") {
        u128::from_str_radix(hex, 16)
            .map_err(|_| IrError::Semantic(format!("非法 vconst lane `{s}`")))
    } else {
        s.parse()
            .map_err(|_| IrError::Semantic(format!("非法 vconst lane `{s}`")))
    }
}

fn apply_symbol(func: &mut Function, prefix: &[ItemPrefix]) -> Result<(), IrError> {
    if func.symbol.linkage != Linkage::External {
        return Ok(());
    }
    let mut symbol = SymbolInfo::new();
    for p in prefix {
        let ItemPrefix::Simple(name) = p else {
            return Err(IrError::Semantic(
                "函数链接前缀只接受简单名字（带参数的只用于全局）".into(),
            ));
        };
        match name.as_str() {
            "private" => symbol.linkage = Linkage::Private,
            "internal" => symbol.linkage = Linkage::Internal,
            "weak" => symbol.linkage = Linkage::WeakAny,
            "weak_odr" => symbol.linkage = Linkage::WeakODR,
            "linkonce" => symbol.linkage = Linkage::LinkOnceAny,
            "linkonce_odr" => symbol.linkage = Linkage::LinkOnceODR,
            "appending" => symbol.linkage = Linkage::Appending,
            "available_externally" => symbol.linkage = Linkage::AvailableExternally,
            "common" => symbol.linkage = Linkage::Common,
            "extern_weak" => symbol.linkage = Linkage::ExternalWeak,
            "dso_local" => symbol.dso_local = true,
            other => {
                return Err(IrError::Semantic(format!(
                    "未知函数链接前缀 `{other}`（v1）"
                )));
            }
        }
    }
    func.symbol = symbol;
    Ok(())
}

fn build_param_attrs(types: &Types, params: &[Param]) -> Result<Vec<ParamAttributes>, IrError> {
    params
        .iter()
        .map(|p| build_param_attrs_one(types, &p.attrs))
        .collect()
}

fn build_param_attrs_one(types: &Types, attrs: &[ParamAttr]) -> Result<ParamAttributes, IrError> {
    let mut pa = ParamAttributes::new();
    for a in attrs {
        match a {
            ParamAttr::Simple(name) => match name.as_str() {
                "zeroext" => pa.zeroext = true,
                "signext" => pa.signext = true,
                "noalias" => pa.noalias = true,
                "readonly" => pa.readonly = true,
                "writeonly" => pa.writeonly = true,
                "inreg" => pa.inreg = true,
                "consecutive" => pa.consecutive = true,
                "nocapture" => pa.nocapture = true,
                "nonnull" => pa.nonnull = true,
                "noundef" => pa.noundef = true,
                other => pa.extra.push(ImmStr::from(other)),
            },
            ParamAttr::WithType(name, ty) => {
                let ty = types.resolve(ty)?;
                match name.as_str() {
                    "byval" => pa.byval = Some(ty),
                    "sret" => pa.sret = Some(ty),
                    other => {
                        return Err(IrError::Semantic(format!(
                            "未知带类型参数属性 `{other}(...)`（v1）"
                        )));
                    }
                }
            }
            ParamAttr::WithInt(name, n) => match name.as_str() {
                "align" => {
                    pa.align = n
                        .parse()
                        .map_err(|_| IrError::Semantic(format!("非法对齐 `{n}`")))?
                }
                other => {
                    return Err(IrError::Semantic(format!(
                        "未知带整数参数属性 `{other}(...)`（v1）"
                    )));
                }
            },
        }
    }
    Ok(pa)
}

fn apply_fn_attrs(func: &mut Function, attrs: &[String]) {
    for a in attrs {
        match a.as_str() {
            "alwaysinline" => func.attributes.set(FunctionAttributes::INLINE_ALWAYS),
            "noinline" => func.attributes.set(FunctionAttributes::INLINE_NEVER),
            "readnone" => func.attributes.set(FunctionAttributes::CONST),
            "readonly" => func.attributes.set(FunctionAttributes::PURE),
            "norecurse" => func.attributes.set(FunctionAttributes::NO_RECURSE),
            "nounwind" => func.attributes.set(FunctionAttributes::NO_UNWIND),
            "willreturn" => func.attributes.set(FunctionAttributes::WILL_RETURN),
            "noreturn" => func.attributes.set(FunctionAttributes::NO_RETURN),
            "cold" => func.attributes.set(FunctionAttributes::COLD),
            "hot" => func.attributes.set(FunctionAttributes::HOT),
            "optnone" => func.attributes.set(FunctionAttributes::OPT_NONE),
            "optsize" => func.attributes.set(FunctionAttributes::OPT_SIZE),
            "noredzone" => func.attributes.set(FunctionAttributes::NO_RED_ZONE),
            "speculatable" => func.attributes.set(FunctionAttributes::SPECULATABLE),
            "naked" => func.attributes.set(FunctionAttributes::NO_FRAME),
            other => func.extra_attrs.push(ImmStr::from(other)),
        }
    }
}

fn apply_global_prefix(gv: &mut GlobalVariable, prefix: &[ItemPrefix]) -> Result<(), IrError> {
    use forge_ir::TlsModel;
    use forge_ir::ir::symbol::{DllStorageClass, Visibility};
    for p in prefix {
        match p {
            ItemPrefix::Simple(name) => match name.as_str() {
                "private" => gv.symbol.linkage = Linkage::Private,
                "internal" => gv.symbol.linkage = Linkage::Internal,
                "weak" => gv.symbol.linkage = Linkage::WeakAny,
                "weak_odr" => gv.symbol.linkage = Linkage::WeakODR,
                "linkonce" => gv.symbol.linkage = Linkage::LinkOnceAny,
                "linkonce_odr" => gv.symbol.linkage = Linkage::LinkOnceODR,
                "appending" => gv.symbol.linkage = Linkage::Appending,
                "available_externally" => gv.symbol.linkage = Linkage::AvailableExternally,
                "common" => gv.symbol.linkage = Linkage::Common,
                "extern_weak" => gv.symbol.linkage = Linkage::ExternalWeak,
                "dso_local" => gv.symbol.dso_local = true,
                "unnamed_addr" => gv.symbol.unnamed_addr = true,
                "hidden" => gv.symbol.visibility = Visibility::Hidden,
                "protected" => gv.symbol.visibility = Visibility::Protected,
                "dllimport" => gv.symbol.dll_storage_class = DllStorageClass::DllImport,
                "dllexport" => gv.symbol.dll_storage_class = DllStorageClass::DllExport,
                other => {
                    return Err(IrError::Semantic(format!(
                        "未知全局链接前缀 `{other}`（v1）"
                    )));
                }
            },
            ItemPrefix::WithIdent(name, model) => {
                if name != "thread_local" {
                    return Err(IrError::Semantic(format!(
                        "未知全局前缀 `{name}({model})`（v1）"
                    )));
                }
                gv.symbol.tls_model = Some(
                    TlsModel::from_name(model)
                        .ok_or_else(|| IrError::Semantic(format!("未知 TLS 模型 `{model}`")))?,
                );
            }
            ItemPrefix::WithInt(name, n) => {
                if name != "addrspace" {
                    return Err(IrError::Semantic(format!(
                        "未知全局前缀 `{name}({n})`（v1）"
                    )));
                }
                gv.addr_space = n
                    .parse()
                    .map_err(|_| IrError::Semantic(format!("非法地址空间 `{n}`")))?;
            }
        }
    }
    Ok(())
}

fn parse_mem_flags(mem: &Option<(String, Vec<String>)>) -> Result<MemFlags, IrError> {
    let Some((name, flags)) = mem else {
        return Ok(MemFlags::NONE);
    };
    if name != "mem" {
        return Err(IrError::Semantic(format!("未知语句修饰 `{name}(...)`")));
    }
    let mut out = MemFlags::NONE;
    for f in flags {
        out |= match f.as_str() {
            "volatile" => MemFlags::VOLATILE,
            "nt" => MemFlags::NON_TEMPORAL,
            "inv" => MemFlags::INVARIANT,
            "noalias" => MemFlags::NO_ALIAS,
            "notrap" => MemFlags::NOTRAP,
            "le" => MemFlags::LITTLE_ENDIAN,
            "be" => MemFlags::BIG_ENDIAN,
            "unaligned" => MemFlags::UNALIGNED,
            "readonly" => MemFlags::READ_ONLY,
            "writeonly" => MemFlags::WRITE_ONLY,
            "heap" => MemFlags::HEAP,
            "tls" => MemFlags::TLS,
            other => {
                return Err(IrError::Semantic(format!("未知内存标志 `{other}`")));
            }
        };
    }
    Ok(out)
}
