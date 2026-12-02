//! Rust ABI 作为独立参照；保护页保证末尾不足一个机器字时也不能扩大源访问。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::*;
use forge_isa_runtime::ExecutableMemory;

#[repr(C)]
#[derive(Clone, Copy)]
struct Bytes<const N: usize>([u8; N]);

extern "sysv64" fn native(
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    head: u64,
    a: Bytes<17>,
    b: Bytes<23>,
    tail: u64,
) -> u64 {
    head + a.0.iter().map(|v| u64::from(*v)).sum::<u64>() * 10
        + b.0.iter().map(|v| u64::from(*v)).sum::<u64>() * 100
        + tail * 1000
}

fn signature(params: &[(TypeId, &str)]) -> FunctionSignature {
    FunctionSignature::new(params, &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::SysV64))
}

#[cfg(windows)]
struct Guarded(*mut u8);
#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(p: *mut u8, n: usize, flags: u32, protect: u32) -> *mut u8;
    fn VirtualProtect(p: *mut u8, n: usize, protect: u32, old: *mut u32) -> i32;
    fn VirtualFree(p: *mut u8, n: usize, flags: u32) -> i32;
}
#[cfg(windows)]
impl Guarded {
    fn new() -> Self {
        // SAFETY: 两个已提交页；第二页变为不可访问，第一页面向测试对象。
        unsafe {
            let p = VirtualAlloc(core::ptr::null_mut(), 8192, 0x3000, 4);
            assert!(!p.is_null());
            let mut old = 0;
            assert_ne!(VirtualProtect(p.add(4096), 4096, 1, &mut old), 0);
            Self(p)
        }
    }
    fn object(&self, bytes: &[u8]) -> *const u8 {
        // SAFETY: 对象以第一页面末尾为边界，任何超出尾部的读立即触发保护页。
        unsafe {
            let dst = self.0.add(4096 - bytes.len());
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            dst
        }
    }
}
#[cfg(windows)]
impl Drop for Guarded {
    fn drop(&mut self) {
        // SAFETY: 释放本对象唯一持有的 VirtualAlloc 区域。
        assert_ne!(unsafe { VirtualFree(self.0, 0, 0x8000) }, 0);
    }
}

#[test]
fn stack_byval_exact_tails_and_neighboring_scalars() {
    let a = Bytes([3; 17]);
    let b = Bytes([5; 23]);
    #[cfg(windows)]
    let (ga, gb) = (Guarded::new(), Guarded::new());
    #[cfg(windows)]
    let (pa, pb) = (ga.object(&a.0), gb.object(&b.0));
    #[cfg(not(windows))]
    let (pa, pb) = (a.0.as_ptr(), b.0.as_ptr());
    for explicit in [false, true] {
        for options in [CompileOptions::off(), CompileOptions::default()] {
            let tc = TypeContext::new();
            let ta = tc.borrow_mut().array_ty(TypeId::I8, 17);
            let tb = tc.borrow_mut().array_ty(TypeId::I8, 23);
            let mut builder = FunctionBuilder::new(
                "send_bytes",
                tc,
                signature(&[(TypeId::PTR, "a"), (TypeId::PTR, "b")]),
            );
            let (_, p) = builder.create_entry_block();
            let mut args: Vec<_> = (0..7).map(|i| builder.const_int(i, TypeId::I64)).collect();
            args.extend(if explicit {
                p.to_vec()
            } else {
                vec![builder.load(p[0], ta), builder.load(p[1], tb)]
            });
            args.push(builder.const_int(7, TypeId::I64));
            let target = builder.const_int(native as *const () as usize as i64, TypeId::I64);
            let target = builder.inttoptr(target, TypeId::PTR);
            let value = builder.call_indirect(target, &args, &[TypeId::I64])[0];
            builder.ret(&[value]);
            let mut f = builder.finish().unwrap();
            if explicit {
                let id = f
                    .dfg
                    .insts()
                    .find(|(_, i)| i.opcode == Opcode::CallIndirect)
                    .unwrap()
                    .0;
                let inst = f.dfg.inst_mut(id);
                inst.param_attrs.resize(args.len(), Default::default());
                inst.param_attrs[7].byval = Some(ta);
                inst.param_attrs[8].byval = Some(tb);
            }
            let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(options)
                .compile(&f)
                .unwrap();
            let memory = ExecutableMemory::new(&code.function.code).unwrap();
            // SAFETY: 源对象和代码的生命周期覆盖调用；IR 入口使用相同 SysV 指针签名。
            let call: unsafe extern "sysv64" fn(*const u8, *const u8) -> u64 =
                unsafe { memory.get_fn(0) }.unwrap();
            assert_eq!(
                unsafe { call(pa, pb) },
                native(0, 1, 2, 3, 4, 5, 6, a, b, 7)
            );
        }
    }
}

fn receive<const N: usize>() {
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let tc = TypeContext::new();
        let object = tc.borrow_mut().array_ty(TypeId::I8, N as u64);
        let mut b = FunctionBuilder::new("receive_bytes", tc, signature(&[(TypeId::PTR, "obj")]));
        let (_, p) = b.create_entry_block();
        let offset = b.const_int((N - 1) as i64, TypeId::I64);
        let offset = b.inttoptr(offset, TypeId::PTR);
        let at = b.iadd(p[0], offset);
        let byte = b.load(at, TypeId::I8);
        let value = b.uextend(byte, TypeId::I64);
        b.ret(&[value]);
        let mut f = b.finish().unwrap();
        f.param_attrs = vec![ParamAttributes {
            byval: Some(object),
            ..Default::default()
        }];
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options)
            .compile(&f)
            .unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: byval(T) 按对象 T 的 ABI 传递，Rust 提供独立的实际调用者。
        let call: unsafe extern "sysv64" fn(Bytes<N>) -> u64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { call(Bytes([42; N])) }, 42);
    }
}

#[test]
fn explicit_byval_entry_receives_register_and_stack_objects() {
    receive::<7>();
    receive::<17>();
}

/// 外部构造 Win64 va_list；来源副本紧贴保护页，JIT 只能读取对象有效字节。
#[cfg(windows)]
#[test]
fn va_arg_indirect_objects_end_at_guard_page() {
    use forge_codegen::CompileContext;
    use std::sync::Arc;
    // 默认目录使用内部寄存器保存区形状。外部构造原生 Win64 va_list 时必须
    // 显式选择单指针形状；两者的入口调用 ABI 相同，但 va_list 对象布局不同。
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules("win64").unwrap().clone();
    rules.hidden.va_list = Some(forge_abi::rules::VaListDecl::Preset("win64_stack".into()));
    registry.insert_rules(rules).unwrap();
    let registry = Arc::new(registry);
    for size in [9, 17, 31] {
        for options in [CompileOptions::off(), CompileOptions::default()] {
            let tc = TypeContext::new();
            let object = tc.array_ty(TypeId::I8, size);
            let sig = FunctionSignature::new(&[(TypeId::PTR, "ap")], &[TypeId::I64])
                .with_variadic(true)
                .with_calling_convention(CallConvId::builtin(ConvName::Win64));
            let mut b = FunctionBuilder::new("guarded_va", tc, sig);
            let (_, p) = b.create_entry_block();
            let value = b.va_arg(p[0], object);
            let byte = b.extract_value(value, (size - 1) as u32);
            let value = b.uextend(byte, TypeId::I64);
            b.ret(&[value]);
            let context =
                CompileContext::new(Arc::new(forge_codegen::x86::TargetMachine::new()), options)
                    .with_abi_registry(registry.clone());
            let code = CompileSession::from_context(Arc::new(context))
                .compile(&b.finish().unwrap())
                .unwrap();
            let memory = ExecutableMemory::new(&code.function.code).unwrap();
            let guard = Guarded::new();
            let src = guard.object(&vec![0x6d; size as usize]);
            let args = [src];
            let mut cursor = args.as_ptr();
            // SAFETY: va_list 是指向参数槽的指针；该槽保存有效对象地址，生命周期覆盖调用。
            let call: unsafe extern "win64" fn(*mut *const *const u8) -> u64 =
                unsafe { memory.get_fn(0) }.unwrap();
            assert_eq!(unsafe { call(&mut cursor) }, 0x6d);
            assert_eq!(cursor, unsafe { args.as_ptr().add(1) });
        }
    }
}
