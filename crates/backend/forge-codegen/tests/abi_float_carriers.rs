//! 自定义 HFA 约定沿用 SysV 栈/保存集，显式把每个 f32 放到独立 XMM。
//! 独立 Rust 标量调用者与手写机器码验证两侧；不把此约定宣称为系统 SysV 聚合分类。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
use forge_codegen::{CompileContext, CompileOptions, CompileSession};
use forge_ir::{CallConvId, FunctionBuilder, FunctionSignature, TypeContext, TypeId};
use forge_isa_runtime::ExecutableMemory;
use std::sync::Arc;

fn session() -> CompileSession<forge_codegen::x86::TargetMachine> {
    let mut registry = forge_abi::builtin::registry().unwrap();
    registry.insert_rules_toml(r#"
name = "hfa_probe"
parent = "sysv64"
classify = [
  { when = { kind = "aggregate", hfa_max = 4 }, do = { direct = { pool = "float", slots = "hfa", mapping = "fields" } } },
  { when = { kind = "float" }, do = { direct = { pool = "float" } } },
]
ret_classify = [
  { when = { kind = "aggregate", hfa_max = 4 }, do = { direct = { pool = "ret_float", slots = "hfa", mapping = "fields" } } },
  { when = { kind = "float" }, do = { direct = { pool = "ret_float" } } },
]
"#).unwrap();
    let mut binding = registry.binding("x86_64", "sysv64").unwrap().clone();
    binding.conv = "hfa_probe".into();
    binding.pools.insert(
        "ret_float".into(),
        (0..4)
            .map(|i| forge_abi::binding::RegSelector::Name(format!("XMM{i}")))
            .collect(),
    );
    registry.insert_binding(binding).unwrap();
    CompileSession::from_context(Arc::new(
        CompileContext::new(
            Arc::new(forge_codegen::x86::TargetMachine::new()),
            CompileOptions::off(),
        )
        .with_abi_registry(Arc::new(registry)),
    ))
}

fn sig(args: &[(TypeId, &str)], returns: &[TypeId]) -> FunctionSignature {
    FunctionSignature::new(args, returns).with_calling_convention(CallConvId::named("hfa_probe"))
}

#[test]
fn hfa_entry_preserves_float_registers_and_following_argument() {
    let types = TypeContext::new();
    let object = types.borrow_mut().struct_anon(vec![TypeId::F32; 3], false);
    let mut b = FunctionBuilder::new(
        "hfa_entry",
        types,
        sig(&[(object, "obj"), (TypeId::F32, "tail")], &[TypeId::F32]),
    );
    let (_, args) = b.create_entry_block();
    let a = b.extract_value(args[0], 0);
    let c = b.extract_value(args[0], 2);
    let sum = b.fadd(a, c);
    let sum = b.fadd(sum, args[1]);
    b.ret(&[sum]);
    let code = session().compile(&b.finish().unwrap()).unwrap();
    let memory = ExecutableMemory::new(&code.function.code).unwrap();
    // SAFETY: 本约定的三个聚合字段和 tail 对应四个独立 SysV f32 参数寄存器。
    let function: unsafe extern "sysv64" fn(f32, f32, f32, f32) -> f32 =
        unsafe { memory.get_fn(0) }.unwrap();
    assert_eq!(unsafe { function(1.25, 99.0, 3.5, 7.0) }, 11.75);
}

extern "sysv64" fn sum_four(a: f32, b: f32, c: f32, d: f32) -> f32 {
    a + b + c + d
}

#[test]
fn hfa_call_arguments_match_independent_scalar_callee() {
    let types = TypeContext::new();
    let object = types.borrow_mut().struct_anon(vec![TypeId::F32; 3], false);
    let mut b = FunctionBuilder::new(
        "send_hfa",
        types,
        sig(&[(object, "obj"), (TypeId::F32, "tail")], &[TypeId::F32]),
    );
    let (_, args) = b.create_entry_block();
    let target = b.constant(sum_four as *const () as usize as u64);
    let target = b.inttoptr(target, TypeId::PTR);
    let result = b.call_indirect(target, &args, &[TypeId::F32])[0];
    b.ret(&[result]);
    let code = session().compile(&b.finish().unwrap()).unwrap();
    let memory = ExecutableMemory::new(&code.function.code).unwrap();
    // SAFETY: 自定义 HFA 的物理寄存器次序与四个 SysV f32 参数一致。
    let function: unsafe extern "sysv64" fn(f32, f32, f32, f32) -> f32 =
        unsafe { memory.get_fn(0) }.unwrap();
    assert_eq!(unsafe { function(1.25, 2.5, 3.75, 4.0) }, 11.5);
}

#[test]
fn hfa_call_results_and_returns_match_independent_machine_code() {
    for fields in [3u32, 4] {
        let types = TypeContext::new();
        let object = types
            .borrow_mut()
            .struct_anon(vec![TypeId::F32; fields as usize], false);
        // mov eax, f32_bits; movd xmmN,eax; ret。独立定义返回寄存器中的位模式。
        let mut leaf = Vec::new();
        for i in 0..fields {
            leaf.push(0xb8);
            leaf.extend_from_slice(&((i + 1) as f32).to_bits().to_le_bytes());
            leaf.extend_from_slice(&[0x66, 0x0f, 0x6e, 0xc0 + (i as u8) * 8]);
        }
        leaf.push(0xc3);
        let native = ExecutableMemory::new(&leaf).unwrap();
        let address: unsafe extern "C" fn() = unsafe { native.get_fn(0) }.unwrap();
        let mut b = FunctionBuilder::new("receive_hfa", types.clone(), sig(&[], &[TypeId::F32]));
        b.create_entry_block();
        let ptr = b.constant(address as *const () as usize as u64);
        let ptr = b.inttoptr(ptr, TypeId::PTR);
        let result = b.call_indirect(ptr, &[], &[object])[0];
        let first = b.extract_value(result, 0);
        let last = b.extract_value(result, fields - 1);
        let sum = b.fadd(first, last);
        b.ret(&[sum]);
        let code = session().compile(&b.finish().unwrap()).unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: 零参数和 f32 返回的物理 ABI 与 SysV 一致，代码和目标内存均保持存活。
        let function: unsafe extern "sysv64" fn() -> f32 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { function() }, (fields + 1) as f32);

        let mut b = FunctionBuilder::new("return_hfa", types, sig(&[(object, "obj")], &[object]));
        let (_, args) = b.create_entry_block();
        b.ret(&[args[0]]);
        let code = session().compile(&b.finish().unwrap()).unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        let target: unsafe extern "C" fn() = unsafe { memory.get_fn(0) }.unwrap();
        // SysV 调用栈对齐；调用后把 xmm0+xmm(last) 合成单个标量返回交给 Rust 判断。
        let mut trampoline = vec![0x48, 0x83, 0xec, 8, 0x48, 0xb8];
        trampoline.extend_from_slice(&(target as *const () as usize as u64).to_le_bytes());
        trampoline.extend_from_slice(&[
            0xff,
            0xd0,
            0xf3,
            0x0f,
            0x58,
            0xc0 + (fields - 1) as u8,
            0x48,
            0x83,
            0xc4,
            8,
            0xc3,
        ]);
        let trampoline = ExecutableMemory::new(&trampoline).unwrap();
        // SAFETY: 标量参数与 HFA 物理输入一致；桥代码显式将多寄存器结果转成 f32。
        let function: unsafe extern "sysv64" fn(f32, f32, f32, f32) -> f32 =
            unsafe { trampoline.get_fn(0) }.unwrap();
        assert_eq!(unsafe { function(1.0, 2.0, 3.0, 4.0) }, (fields + 1) as f32);
    }
}
