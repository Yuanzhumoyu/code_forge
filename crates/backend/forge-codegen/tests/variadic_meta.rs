//! **变参元信息寄存器**（v20 V7，SysV 的 `%al`）：调用变参函数时，调用方要把"用了几个向量
//! 寄存器"写进约定的元信息寄存器——glibc 的 `printf` 一族靠它决定从寄存器保存区里读几个 XMM
//! （`%al = 0` = 一个都没用）。不写就是**静默错值**（外部变参函数的浮点实参会读错）。
//!
//! 值由原始 ABI 计划计算，随后成为普通常量实参；这里验证低字节落点及物化边界。

use forge_codegen::CompileSession;
use forge_codegen::arch::x86::TargetMachine;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::function::Module;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use forge_ir::{CallConvId, ConvName, TypeId};

/// 最终物理搬运必须只写 AL；常量的中间寄存器由分配器决定。
fn has_al_transfer(code: &[u8]) -> bool {
    code.windows(2)
        .any(|w| (w[0] == 0x8a && w[1] & 0xf8 == 0xc0) || (w[0] == 0x88 && w[1] & 0xc7 == 0xc0))
}

/// 建一个"被调方 + 调用方"的模块：调用方用 sysv64 调一个带 `(i64, f64)` 实参的函数。
/// `callee_variadic` 决定被调方是不是变参（只有变参才要求写 `%al`）。
fn caller_calling(callee_variadic: bool) -> Vec<u8> {
    let mut m = Module::new();
    let mut params = vec![(TypeId::I64, "fmt")];
    if !callee_variadic {
        params.push((TypeId::F64, "value"));
    }
    let sig_c = FunctionSignature::new(&params, &[TypeId::I64])
        .with_variadic(callee_variadic)
        .with_calling_convention(CallConvId::builtin(ConvName::SysV64));
    let mut bc = FunctionBuilder::new("callee", TypeContext::new(), sig_c);
    let (blk, p) = bc.create_block_with_params(&params);
    bc.switch_to_block(blk);
    bc.ret(&[p[0]]);
    let callee = m.add_function(bc.finish().expect("callee"));

    // 调用方（sysv64）：`callee(0, 1.5)` —— 一个整数 + 一个浮点（用掉 XMM0）。
    let sig_m = FunctionSignature::new(&[], &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::SysV64));
    let mut bm = FunctionBuilder::new("caller", TypeContext::new(), sig_m);
    bm.create_block_here();
    let fmt = bm.constant(0i64);
    let x = bm.const_float(1.5f64.to_bits(), TypeId::F64);
    let r = bm.call(callee, &[fmt, x], &[TypeId::I64]);
    bm.ret(&[r[0]]);
    let caller = m.add_function(bm.finish().expect("caller"));

    CompileSession::for_module(TargetMachine::new(), &m)
        .unwrap()
        .compile(m.get_function(caller))
        .expect("调用点应当能编")
        .function
        .code
}

/// ① 调**变参**函数且用了一个 XMM ⇒ 必须写 `%al = 1`（`mov rax, 1`）。
#[test]
fn variadic_call_reports_the_vector_register_count() {
    let code = caller_calling(true);
    assert!(
        has_al_transfer(&code),
        "变参调用点要写 `%al = 用掉的向量寄存器数`（这里 1）：{:02x?}",
        code
    );
}

/// ② 被调方**不是**变参 ⇒ 不写（非变参函数不读 `%al`）；同一段代码因此在两种情形下分叉，
/// 证明这个数来自"被调方是变参"这条运行期信息，而不是无条件的常量。
#[test]
fn non_variadic_call_leaves_the_meta_register_alone() {
    let code = caller_calling(false);
    assert!(
        !has_al_transfer(&code),
        "非变参调用点不该写 `%al`：{:02x?}",
        code
    );
}

#[test]
fn unmaterialized_metadata_is_rejected_without_silent_recomputation() {
    use forge_codegen::TargetMachine as _;
    let machine = TargetMachine::new();
    for variadic in [false, true] {
        let mut signature = forge_abi::Signature::new(vec![], None);
        if variadic {
            signature = signature.variadic(0);
        }
        let plan = forge_codegen::pipeline::abi_target::plan_for_signature(
            &machine,
            &forge_abi::builtin::registry().unwrap(),
            "sysv64",
            &signature,
            forge_abi::TyView::ptr(8),
        )
        .unwrap();
        let mut ctx = forge_codegen::LowerCtx::new();
        ctx.current_func_ref = Some(forge_ir::FuncRef::new(0));
        let inst = forge_ir::Inst::new(1);
        ctx.conv.current_inst = Some(inst);
        ctx.conv.materialized_calls.insert(inst, plan);
        // 没有模块签名或类型表，也不提供 planner；全部调用事实已物化。
        let result = machine
            .lowering()
            .lower_inst(&forge_ir::Opcode::Call, &[], &[], &mut ctx);
        if variadic {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("metadata must be materialized")
            );
        } else {
            result.unwrap();
        }
    }
}

include!("isa/declarations/variadic_meta.rs");

#[test]
fn materialized_metadata_uses_declared_files_without_integer_immediate_moves() {
    use forge_codegen::{LowerCtx, TargetMachine as _};
    use forge_ir::{PReg, RegClass};
    use forge_isa_runtime::machine::inst::{MachineInst, OperandRole};
    let machine = files::TargetMachine::new();
    for (class, bits, destination, opcode) in [
        (RegClass::KReg(16), 16u16, "K1", 0x12),
        (RegClass::FPR(48), 24, "F1", 0x10),
        (RegClass::VEC(48), 24, "V1", 0x11),
    ] {
        let mut registry = forge_abi::AbiRegistry::new();
        registry.insert_rules_toml(&format!("name='metadata'\nint_pool='unused'\nstack_align=4\nstack={{slot_bytes=4}}\nhidden={{va_list='win64_stack',variadic=[{{pool='meta',carrier={{integer={{bits={bits}}}}},value={{kind='constant',bytes=[7]}}}}]}}\n")).unwrap();
        registry.insert_binding_toml(&format!("isa='entry_receive32'\nconv='metadata'\n[pools]\nunused=['A0']\nmeta=['{destination}']\n")).unwrap();
        let mut plan = forge_codegen::pipeline::abi_target::plan_for_signature(
            &machine,
            &registry,
            "metadata",
            &forge_abi::Signature::new(vec![], None).variadic(0),
            forge_abi::TyView::ptr(2),
        )
        .unwrap();
        let meta = plan.hidden.variadic.pop().unwrap();
        // 物化完成后就是一个普通实参；不提供模块表或 planner，避免重新分类。
        plan.args.push(forge_abi::ArgLoc {
            what: "metadata".into(),
            index: Some(0),
            size: meta.carrier.bits() / 8,
            place: forge_abi::Placement::Reg {
                reg: meta.reg,
                ext: forge_abi::Extension::None,
                purpose: forge_abi::Purpose::VariadicMeta,
            },
            parts: vec![],
            copies: vec![],
        });
        let mut ctx = LowerCtx::new();
        let types = TypeContext::new();
        let ty = types.int_ty(u32::from(bits));
        ctx.type_store = Some(types.borrow());
        let value = ctx.alloc_xreg(class);
        ctx.set_value_desc(value, ty);
        let call = forge_ir::Inst::new(0);
        ctx.current_func_ref = Some(forge_ir::FuncRef::new(0));
        ctx.conv.current_inst = Some(call);
        ctx.conv.materialized_calls.insert(call, plan);
        let packet = machine
            .lowering()
            .lower_inst(&forge_ir::Opcode::Call, &[value], &[], &mut ctx)
            .unwrap();
        assert_eq!(packet.insts.len(), 2);
        assert_eq!(files::encode(&packet.insts[0]).unwrap()[0], opcode);
        let output = packet.insts[0]
            .operands()
            .into_iter()
            .find(|o| o.role == OperandRole::Def)
            .unwrap();
        assert_eq!(
            packet.insts[0].reg_field_physical(output.field as usize),
            Some(PReg::new(1, class))
        );
        assert!(
            packet.inst_ops[0]
                .iter()
                .all(|b| b.role == OperandRole::Use && b.vreg == value)
        );
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[unsafe(naked)]
unsafe extern "sysv64" fn read_protocol_byte() -> u64 {
    // 独立消费者只读实际 AL；不执行 Forge 的参数分类或元信息计算。
    core::arch::naked_asm!("movzx eax, al", "ret");
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[unsafe(naked)]
unsafe extern "sysv64" fn read_complete_protocol() -> u64 {
    // 分别观测完整向量的高低肢、浮点位模式与整数；目标不读取 ABI 计划。
    core::arch::naked_asm!(
        "mov r11d, 1", "movq rax, xmm0", "mov r10, 0x0706050403020100", "cmp rax, r10", "jne 2f",
        "mov r11d, 2", "psrldq xmm0, 8", "movq rax, xmm0", "mov r10, 0x0f0e0d0c0b0a0908", "cmp rax, r10", "jne 2f",
        "mov r11d, 3", "movq rax, xmm1", "mov r10, {float}", "cmp rax, r10", "jne 2f",
        "mov r11d, 4", "mov r10, 0xfedcba9876543210", "cmp rdi, r10", "jne 2f",
        "xor eax, eax", "ret", "2:", "mov eax, r11d", "ret",
        float = const (-9.5f64).to_bits(),
    );
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn native_observer_reads_high_protocol_bits_and_explicit_carriers() {
    use forge_codegen::{CompileContext, CompileOptions};
    use forge_ir::{CallSignature, CallSite};
    use std::sync::Arc;
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let mut registry = forge_abi::builtin::registry().unwrap();
        registry.insert_rules_toml(&format!(r#"
name='complete_protocol'
parent='sysv64'
hidden={{va_list='win64_stack',variadic=[
  {{pool='protocol_vec',carrier={{vector={{bits=128}}}},value={{kind='constant',bytes={vector:?}}}}},
  {{pool='protocol_float',carrier={{float={{format={{exp_bits=11,mant_bits=52}}}}}},value={{kind='constant',bytes={float:?}}}}},
  {{pool='protocol_int',carrier={{integer={{bits=64}}}},value={{kind='constant',bytes={integer:?}}}}},
]}}
"#, vector=(0..16).collect::<Vec<u8>>(), float=(-9.5f64).to_bits().to_le_bytes(), integer=0xfedcba9876543210u64.to_le_bytes())).unwrap();
        let mut binding = registry.binding("x86_64", "sysv64").unwrap().clone();
        binding.conv = "complete_protocol".into();
        for (pool, reg) in [
            ("protocol_vec", "XMM0"),
            ("protocol_float", "XMM1"),
            ("protocol_int", "RDI"),
        ] {
            binding
                .pools
                .insert(pool.into(), vec![forge_abi::RegSelector::Name(reg.into())]);
        }
        registry.insert_binding(binding).unwrap();
        let mut builder = FunctionBuilder::new(
            "observe_complete",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::PTR, "observer")], &[TypeId::I64])
                .with_calling_convention(CallConvId::builtin(ConvName::SysV64)),
        );
        let (_, params) = builder.create_entry_block();
        let result = builder.call_indirect_with_site(
            params[0],
            &[],
            &[TypeId::I64],
            &[],
            CallSite {
                convention: Some(CallConvId::named("complete_protocol")),
                signature: Some(CallSignature {
                    params: vec![],
                    variadic: true,
                }),
                ..Default::default()
            },
        );
        builder.ret(&result);
        let context = Arc::new(
            CompileContext::new(Arc::new(TargetMachine::new()), options)
                .with_abi_registry(Arc::new(registry)),
        );
        let code = CompileSession::from_context(context)
            .compile(&builder.finish().unwrap())
            .unwrap();
        let memory = forge_isa_runtime::ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: 外层入口为 SysV 指针参数；叶汇编只破坏调用者保存寄存器且两段代码存活。
        let invoke: unsafe extern "sysv64" fn(*const ()) -> u64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe { invoke(read_complete_protocol as *const ()) },
            0,
            "1=向量低位，2=向量高位，3=浮点，4=整数"
        );
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn vector_constant_bytes_are_independent_of_element_type() {
    use forge_codegen::{CompileContext, CompileOptions};
    use std::sync::Arc;
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        for element in [
            TypeId::I8,
            TypeId::I16,
            TypeId::I32,
            TypeId::I64,
            TypeId::F32,
            TypeId::F64,
        ] {
            let types = TypeContext::new();
            let bytes = types.borrow().size_bytes(element);
            let vector = types.vector_ty(element, 16 / bytes);
            let mut builder = FunctionBuilder::new(
                "vector_bytes",
                types,
                FunctionSignature::new(&[(TypeId::PTR, "out")], &[])
                    .with_calling_convention(CallConvId::builtin(ConvName::SysV64)),
            );
            let (_, params) = builder.create_entry_block();
            let expected: Vec<u8> = (0..16).map(|i| i * 7 + 3).collect();
            let value = builder.const_vector_bytes(expected.clone(), vector);
            builder.store(value, params[0]);
            builder.ret(&[]);
            let context = Arc::new(CompileContext::new(
                Arc::new(TargetMachine::new()),
                options.clone(),
            ));
            let code = CompileSession::from_context(context)
                .compile(&builder.finish().unwrap())
                .unwrap();
            let memory = forge_isa_runtime::ExecutableMemory::new(&code.function.code).unwrap();
            let mut output = [0u8; 16];
            // SAFETY: 写入有效的 16 字节缓冲，入口为 SysV 单指针，代码保持存活。
            let invoke: unsafe extern "sysv64" fn(*mut u8) = unsafe { memory.get_fn(0) }.unwrap();
            unsafe { invoke(output.as_mut_ptr()) };
            assert_eq!(output.as_slice(), expected, "element={element:?}");
        }
    }
}

#[test]
fn external_backend_emits_declared_copies_with_independent_widths() {
    use forge_codegen::{LowerCtx, TargetMachine as _};
    use forge_ir::{PReg, RegClass};
    use forge_isa_runtime::machine::inst::{MachineInst, OperandRole};
    let machine = files::TargetMachine::new();
    for (class, bits, source, destination, opcode) in [
        (RegClass::VEC(48), 24, "V0", "V1", 0x11),
        (RegClass::KReg(16), 8, "K0", "K1", 0x12),
        (RegClass::KReg(16), 16, "K0", "K1", 0x12),
    ] {
        let mut registry = forge_abi::AbiRegistry::new();
        registry.insert_rules_toml("name='copies'\nstack_align=4\nstack={slot_bytes=2}\nfallback={direct={pool='source'}}\nhidden={va_list='win64_stack',variadic_copies=[{from='source',to='copy'}]}\n").unwrap();
        registry.insert_binding_toml(&format!("isa='entry_receive32'\nconv='copies'\n[pools]\nsource=['{source}']\ncopy=['{destination}']\n")).unwrap();
        let plan = forge_codegen::pipeline::abi_target::plan_for_signature(
            &machine,
            &registry,
            "copies",
            &forge_abi::Signature::new(
                vec![("value".into(), forge_abi::TyView::int(bits / 8, 1))],
                None,
            )
            .variadic(0),
            forge_abi::TyView::ptr(2),
        )
        .unwrap();
        let mut ctx = LowerCtx::new();
        let types = TypeContext::new();
        let ty = types.int_ty(bits);
        ctx.type_store = Some(types.borrow());
        let value = ctx.alloc_xreg(class);
        ctx.set_value_desc(value, ty);
        let call = forge_ir::Inst::new(0);
        ctx.current_func_ref = Some(forge_ir::FuncRef::new(0));
        ctx.conv.current_inst = Some(call);
        ctx.conv.materialized_calls.insert(call, plan);
        // 16 位指针、32 位编码与 8/16/24 位对象独立；搬运直接消费外部后端声明。
        let packet = machine
            .lowering()
            .lower_inst(&forge_ir::Opcode::Call, &[value], &[], &mut ctx)
            .unwrap();
        assert_eq!(packet.insts.len(), 3);
        for (index, inst) in packet.insts[..2].iter().enumerate() {
            assert_eq!(files::encode(inst).unwrap()[0], opcode);
            let output = inst
                .operands()
                .into_iter()
                .find(|op| op.role == OperandRole::Def)
                .unwrap();
            assert_eq!(
                inst.reg_field_physical(output.field as usize),
                Some(PReg::new(index as u32, class))
            );
            assert!(
                packet.inst_ops[index]
                    .iter()
                    .all(|operand| operand.role == OperandRole::Use && operand.vreg == value)
            );
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn native_observer_reads_zero_scalar_pair_and_exhausted_pool_counts() {
    use forge_codegen::{CompileContext, CompileOptions};
    use forge_ir::{CallSignature, CallSite};
    use std::sync::Arc;
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        for count in [0usize, 1, 2, 8, 10] {
            let types = TypeContext::new();
            let object = types
                .borrow_mut()
                .struct_anon(vec![TypeId::F64, TypeId::F64], false);
            let mut builder = FunctionBuilder::new(
                "observe",
                types,
                FunctionSignature::new(&[(TypeId::PTR, "observer")], &[TypeId::I64])
                    .with_calling_convention(CallConvId::builtin(ConvName::SysV64)),
            );
            let (_, params) = builder.create_entry_block();
            let mut args = Vec::new();
            if count == 2 {
                // 一个语言聚合占两个 SSE 槽，不能因为不是 as_reg() 就漏计。
                let value = builder.undef(object);
                let first = builder.constant(1.25f64);
                let second = builder.constant(2.5f64);
                let value = builder.insert_value(value, first, 0);
                args.push(builder.insert_value(value, second, 1));
            } else {
                for index in 0..count {
                    args.push(builder.constant(index as f64 + 0.25));
                }
            }
            let result = builder.call_indirect_with_site(
                params[0],
                &args,
                &[TypeId::I64],
                &[],
                CallSite {
                    convention: Some(CallConvId::builtin(ConvName::SysV64)),
                    signature: Some(CallSignature {
                        params: vec![],
                        variadic: true,
                    }),
                    ..Default::default()
                },
            );
            builder.ret(&result);
            let context = Arc::new(CompileContext::new(
                Arc::new(TargetMachine::new()),
                options.clone(),
            ));
            let compiled = CompileSession::from_context(context)
                .compile(&builder.finish().unwrap())
                .unwrap();
            let memory = forge_isa_runtime::ExecutableMemory::new(&compiled.function.code).unwrap();
            // SAFETY: 入口为显式 SysV 指针参数，observer 为上面的叶汇编且两段代码均存活。
            let invoke: unsafe extern "sysv64" fn(*const ()) -> u64 =
                unsafe { memory.get_fn(0) }.unwrap();
            assert_eq!(
                unsafe { invoke(read_protocol_byte as *const ()) },
                count.min(8) as u64
            );
        }
    }
}
