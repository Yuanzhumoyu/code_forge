//! 独立叶汇编检查每个主载体及其全部副本；避免调用两端共用错误分类而相互抵消。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
use forge_codegen::{CompileContext, CompileOptions, CompileSession};
use forge_ir::{
    CallConvId, CallSignature, CallSite, ConvName, FunctionBuilder, FunctionSignature, TypeContext,
    TypeId,
};
use std::sync::Arc;

#[unsafe(naked)]
unsafe extern "sysv64" fn observe_copies() -> u64 {
    // 主落点 XMM0/1，各复制到 RDI/RSI 和 XMM2/3。逐个比较原始位模式，
    // 任意漏发、交换载体或浮点数值转换都会返回 0；汇编不读 Forge 的计划。
    core::arch::naked_asm!(
        "movq rax, xmm0",
        "cmp rax, rdi",
        "jne 2f",
        "movq r10, xmm2",
        "cmp rax, r10",
        "jne 2f",
        "mov r10, {first}",
        "cmp rax, r10",
        "jne 2f",
        "movq rax, xmm1",
        "cmp rax, rsi",
        "jne 2f",
        "movq r10, xmm3",
        "cmp rax, r10",
        "jne 2f",
        "mov r10, {second}",
        "cmp rax, r10",
        "jne 2f",
        "mov eax, 1",
        "ret",
        "2:",
        "xor eax, eax",
        "ret",
        first = const 1.25f64.to_bits(),
        second = const (-9.5f64).to_bits(),
    );
}

#[test]
fn scalar_and_aggregate_calls_emit_all_copies() {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let mut registry = forge_abi::builtin::registry().unwrap();
        registry
            .insert_rules_toml(
                r#"
name = 'copy_probe'
parent = 'sysv64'
classify = [
  {when={kind='aggregate'}, do={direct={pool='float', slots=2, mapping='fields'}}},
  {when={kind='float'}, do={direct={pool='float'}}},
]
# 聚合必须**内联**读取：观察者按寄存器传值检查两个 f64。用 win64_stack 预置
# 会得到 `IndirectNonWord{max_bytes=8}`，16 字节聚合被引擎按"调用方副本+指针"
# 传递（那是该 va_list 对真实被调方的承诺），副本规则也就无从发射。
hidden = {va_list={size=8, align=8,
  fields=[{name='cursor', offset=0, size=8}],
  int_arg={cursor='cursor'},
  float_arg={cursor='cursor'},
  aggregate_arg={linear={rule={cursor='cursor'}}}}, variadic_copies=[
  {from='float', to='copy_int'},
  {from='float', to='copy_float'},
]}
"#,
            )
            .unwrap();
        let mut binding = registry.binding("x86_64", "sysv64").unwrap().clone();
        binding.conv = "copy_probe".into();
        for (pool, names) in [
            ("float", ["XMM0", "XMM1"]),
            ("copy_int", ["RDI", "RSI"]),
            ("copy_float", ["XMM2", "XMM3"]),
        ] {
            binding.pools.insert(
                pool.into(),
                names
                    .into_iter()
                    .map(|name| forge_abi::RegSelector::Name(name.into()))
                    .collect(),
            );
        }
        registry.insert_binding(binding).unwrap();
        let context = Arc::new(
            CompileContext::new(Arc::new(forge_codegen::x86::TargetMachine::new()), options)
                .with_abi_registry(Arc::new(registry)),
        );
        for aggregate in [false, true] {
            let types = TypeContext::new();
            let object = types.borrow_mut().struct_anon(vec![TypeId::F64; 2], false);
            let mut builder = FunctionBuilder::new(
                "copies",
                types,
                FunctionSignature::new(&[(TypeId::PTR, "observer")], &[TypeId::I64])
                    .with_calling_convention(CallConvId::builtin(ConvName::SysV64)),
            );
            let (_, params) = builder.create_entry_block();
            let first = builder.constant(1.25f64);
            let second = builder.constant(-9.5f64);
            let args = if aggregate {
                let value = builder.undef(object);
                let value = builder.insert_value(value, first, 0);
                vec![builder.insert_value(value, second, 1)]
            } else {
                vec![first, second]
            };
            let result = builder.call_indirect_with_site(
                params[0],
                &args,
                &[TypeId::I64],
                &[],
                CallSite {
                    convention: Some(CallConvId::named("copy_probe")),
                    signature: Some(CallSignature {
                        params: vec![],
                        variadic: true,
                    }),
                    ..Default::default()
                },
            );
            builder.ret(&result);
            let code = CompileSession::from_context(context.clone())
                .compile(&builder.finish().unwrap())
                .unwrap();
            let memory = forge_isa_runtime::ExecutableMemory::new(&code.function.code).unwrap();
            // SAFETY: 入口显式 SysV 指针参数；目标叶汇编只改调用者保存寄存器，代码均存活。
            let function: unsafe extern "sysv64" fn(*const ()) -> u64 =
                unsafe { memory.get_fn(0) }.unwrap();
            assert_eq!(
                unsafe { function(observe_copies as *const ()) },
                1,
                "aggregate={aggregate}"
            );
        }
    }
}
