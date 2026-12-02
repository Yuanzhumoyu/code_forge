//! rustc 入口查询 → 平台入口包装函数。Rust main 的函数地址交给 start lang item，
//! 由运行时处理初始化与 Termination；不能按名字复制函数体来冒充 C 入口。
use crate::compile::Compilation;
use crate::error::ForgeError;
use crate::func_ref::FuncRefTable;
use crate::prelude::*;
use rustc_middle::ty::Unnormalized;
use rustc_session::config::EntryFnType;

pub(crate) struct EntryWrapper<'tcx> {
    pub name: String,
    pub body: CompiledFunction,
    pub referenced: Vec<(String, Instance<'tcx>)>,
}

/// 平台启动接口是 rustc target 的事实，与 ISA 名、宿主位宽无关。
#[derive(Clone, Copy)]
enum Arguments {
    ArgcArgv,
    None,
    Uefi,
}

pub(crate) fn build<'tcx>(
    tcx: TyCtxt<'tcx>,
    compilation: &Compilation,
    options: &CompileOptions,
) -> Result<Option<EntryWrapper<'tcx>>, ForgeError> {
    let Some((main_id, EntryFnType::Main { sigpipe })) = tcx.entry_fn(()) else {
        return Ok(None); // lib、no_main 等没有编译器生成的入口。
    };
    let main = Instance::mono(tcx, main_id);
    let result = tcx.fn_sig(main_id).no_bound_vars().unwrap().output();
    let result = tcx.normalize_erasing_regions(
        ty::TypingEnv::fully_monomorphized(),
        Unnormalized::new_wip(result.no_bound_vars().unwrap()),
    );
    let start_id = tcx
        .lang_items()
        .start_fn()
        .ok_or_else(|| ForgeError::Message("entry requires the start lang item".into()))?;
    let start = Instance::expect_resolve(
        tcx,
        ty::TypingEnv::fully_monomorphized(),
        start_id,
        tcx.mk_args(&[result.into()]),
        rustc_span::DUMMY_SP,
    );
    let main_name = crate::lower::symbol_name_for_instance(tcx, &main, compilation.traces());
    let start_name = crate::lower::symbol_name_for_instance(tcx, &start, compilation.traces());
    let name = tcx.sess.target.entry_name.to_string();
    let arguments = if tcx.sess.target.os == rustc_target::spec::Os::Uefi {
        Arguments::Uefi
    } else if tcx.sess.target.main_needs_argc_argv {
        Arguments::ArgcArgv
    } else {
        Arguments::None
    };
    let mut table = FuncRefTable::default();
    let main_ref = GlobalId::new(table.intern_global_named(&main_name));
    let start_ref = FuncRef::new(table.intern(&start_name));
    // 平台入口与 Rust start 均使用目标绑定，不能让入口绕过普通函数的映射检查。
    let conv = crate::abi::convention(tcx, compilation, tcx.sess.target.entry_abi)?;
    let function = wrapper(
        &name,
        crate::types::ir_data_layout(tcx),
        tcx.sess.target.c_int_width,
        arguments,
        conv,
        crate::abi::ir_convention(tcx, compilation, &start)?,
        main_ref,
        start_ref,
        sigpipe,
        crate::trace::trace_enabled("IR", compilation.traces()),
    )?;
    // 合成入口继承会话的目标特性；用户 main 的函数级扩展只属于 main，
    // 不能让调用它的平台入口隐式要求同一组扩展。
    let mut body = compilation.compile(&function, options)?;
    table
        .resolve_relocs(&mut body)
        .map_err(ForgeError::Message)?;
    table
        .resolve_global_relocs(&mut body)
        .map_err(ForgeError::Message)?;
    Ok(Some(EntryWrapper {
        name,
        body,
        referenced: vec![(main_name, main), (start_name, start)],
    }))
}

#[allow(clippy::too_many_arguments)]
fn wrapper(
    name: &str,
    layout: DataLayout,
    c_int_bits: u16,
    arguments: Arguments,
    entry_conv: CallConvId,
    start_conv: CallConvId,
    main: GlobalId,
    start: FuncRef,
    sigpipe: u8,
    instruction_trace: bool,
) -> Result<Function, ForgeError> {
    let &(pointer_bytes, pointer_align) = layout
        .pointer_layout
        .get(&0)
        .ok_or_else(|| ForgeError::Message("entry requires explicit pointer layout".into()))?;
    let pointer_bits = pointer_bytes
        .checked_mul(8)
        .filter(|bits| *bits > 0)
        .ok_or_else(|| ForgeError::Message("invalid entry pointer size".into()))?;
    if c_int_bits == 0 || !pointer_align.is_power_of_two() {
        return Err(ForgeError::Message(
            "invalid entry integer width or pointer alignment".into(),
        ));
    }
    // 类型在同一个目标 TypeContext 内建立，支持非宿主位宽，不按 1/2/4/8 字节枚举。
    let types = TypeContext::new();
    types.borrow_mut().data_layout = layout;
    let size_ty = types.int_ty(pointer_bits);
    let int_ty = types.int_ty(u32::from(c_int_bits));
    let (params, ret) = match arguments {
        Arguments::ArgcArgv => (vec![(int_ty, "argc"), (TypeId::PTR, "argv")], int_ty),
        Arguments::None => (vec![], int_ty),
        Arguments::Uefi => (
            vec![(TypeId::PTR, "handle"), (TypeId::PTR, "system_table")],
            size_ty,
        ),
    };
    let signature = FunctionSignature::new(&params, &[ret]).with_calling_convention(entry_conv);
    let mut b =
        FunctionBuilder::new(name, types, signature).with_instruction_trace(instruction_trace);
    let (_, params) = b.create_entry_block();
    let (argc, argv) = match arguments {
        Arguments::ArgcArgv => (
            signed_cast(
                &mut b,
                params[0],
                u32::from(c_int_bits),
                size_ty,
                pointer_bits,
            ),
            params[1],
        ),
        Arguments::None => {
            let argc = b.const_int(0u8, size_ty);
            let zero = b.const_int(0u8, size_ty);
            (argc, b.inttoptr(zero, TypeId::PTR))
        }
        Arguments::Uefi => {
            // 与 rustc 的启动协议一致：两个固件指针打包成目标指针数组。
            let argv = b.alloca_aligned(TypeId::PTR, 2, pointer_align);
            b.store(params[0], argv);
            let index = b.const_int(1u8, size_ty);
            let second = b.gep(argv, &[index], TypeId::PTR);
            b.store(params[1], second);
            (b.const_int(2u8, size_ty), argv)
        }
    };
    let main = b.global_addr(main);
    let sigpipe = b.const_int(sigpipe, TypeId::I8);
    let result = b.call_with_site(
        start,
        &[main, argc, argv, sigpipe],
        &[size_ty],
        &[],
        CallSite {
            convention: Some(start_conv),
            ..Default::default()
        },
    )[0];
    let result = if matches!(arguments, Arguments::Uefi) {
        result
    } else {
        signed_cast(&mut b, result, pointer_bits, int_ty, u32::from(c_int_bits))
    };
    b.ret(&[result]);
    Ok(b.finish()?)
}

fn signed_cast(b: &mut FunctionBuilder, value: Value, from: u32, to_ty: TypeId, to: u32) -> Value {
    match from.cmp(&to) {
        std::cmp::Ordering::Less => b.sextend(value, to_ty),
        std::cmp::Ordering::Equal => value,
        std::cmp::Ordering::Greater => b.ireduce(value, to_ty),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_entry_contract_preserves_target_widths_and_start_arguments() {
        for bits in [8, 16, 32, 64, 128] {
            for c_int in [16, 32, 64] {
                for endian in [Endianness::Little, Endianness::Big] {
                    for arguments in [Arguments::ArgcArgv, Arguments::None, Arguments::Uefi] {
                        let f = wrapper(
                            "platform_entry",
                            crate::types::data_layout_for(bits, endian, Mangling::Elf),
                            c_int,
                            arguments,
                            CallConvId::named("platform-entry"),
                            CallConvId::named("platform-start"),
                            GlobalId::new(9),
                            FuncRef::new(17),
                            2,
                            false,
                        )
                        .unwrap();
                        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                        let types = f.types.borrow();
                        let calls: Vec<_> = f
                            .dfg
                            .insts()
                            .filter(|(_, i)| i.opcode == Opcode::Call)
                            .collect();
                        assert_eq!(calls.len(), 1);
                        let call = calls[0].1;
                        let operand_types: Vec<_> = call
                            .operands
                            .iter()
                            .map(|v| f.dfg.value_type(*v).unwrap())
                            .collect();
                        assert_eq!(operand_types.len(), 4);
                        assert_eq!(operand_types[0], TypeId::PTR);
                        assert_eq!(types.scalar_bits(operand_types[1]), Some(u32::from(bits)));
                        assert_eq!(operand_types[2], TypeId::PTR);
                        assert_eq!(operand_types[3], TypeId::I8);
                        assert_eq!(
                            types.scalar_bits(f.dfg.value_type(call.results[0]).unwrap()),
                            Some(u32::from(bits))
                        );
                        let term = f.dfg.inst_data(f.dfg.block(f.entry()).terminator());
                        let ret_bits = types
                            .scalar_bits(f.dfg.value_type(term.operands[0]).unwrap())
                            .unwrap();
                        assert_eq!(
                            ret_bits,
                            u32::from(if matches!(arguments, Arguments::Uefi) {
                                bits
                            } else {
                                c_int
                            })
                        );
                        let expected_params = match arguments {
                            Arguments::ArgcArgv | Arguments::Uefi => 2,
                            Arguments::None => 0,
                        };
                        assert_eq!(f.param_types().len(), expected_params);
                        assert_eq!(types.data_layout.endianness, endian);
                    }
                }
            }
        }
    }
}
