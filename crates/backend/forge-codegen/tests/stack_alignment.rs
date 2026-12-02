//! 原生调用方观察对象地址、读写两端并跨一次外部调用检查内容。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::*;
use forge_isa_runtime::ExecutableMemory;

unsafe extern "sysv64" fn inspect(a: *mut u8, c: *mut u8, align: u64, size: u64) -> u64 {
    let (a_start, c_start) = (a as usize, c as usize);
    // 对象大小不同，不能拿地址差与较大对象长度比较：小对象可紧邻在大对象之前。
    // 检查两个完整半开区间；失败码跨 FFI 返回，避免 panic 越过原生调用边界。
    if !a_start.is_multiple_of(align as usize)
        || !c_start.is_multiple_of(32)
        || !(a_start + size as usize <= c_start || c_start + 3 <= a_start)
    {
        return 1000;
    }
    // SAFETY: 调用者给每个指针分配了完整对象，二者独立且可写。
    unsafe {
        *a = 41;
        *a.add(size as usize - 1) = 42;
        *c = 43;
        *c.add(2) = 44;
    }
    0
}

#[test]
fn alloca_alignment_and_object_extents_survive_external_call() {
    for align in [2, 4, 8, 16, 32, 64, 256] {
        for options in [CompileOptions::off(), CompileOptions::default()] {
            let sig = FunctionSignature::new(&[], &[TypeId::I64])
                .with_calling_convention(CallConvId::builtin(ConvName::SysV64));
            let mut b = FunctionBuilder::new("aligned_locals", TypeContext::new(), sig);
            b.create_entry_block();
            let a = b.alloca_aligned(TypeId::I8, 17, align);
            let c = b.alloca_aligned(TypeId::I8, 3, 32);
            let target = b.const_int(inspect as *const () as usize as u64, TypeId::I64);
            let target = b.inttoptr(target, TypeId::PTR);
            let alignment = b.const_int(align, TypeId::I64);
            let size = b.const_int(17, TypeId::I64);
            let mut sum = b.call_indirect(target, &[a, c, alignment, size], &[TypeId::I64])[0];
            for (p, offset) in [(a, 0), (a, 16), (c, 0), (c, 2)] {
                let off = b.const_int(offset, TypeId::I64);
                let at = b.gep(p, &[off], TypeId::I8);
                let byte = b.load(at, TypeId::I8);
                let value = b.uextend(byte, TypeId::I64);
                sum = b.iadd(sum, value);
            }
            b.ret(&[sum]);
            let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(options)
                .compile(&b.finish().unwrap())
                .unwrap();
            let memory = ExecutableMemory::new(&code.function.code).unwrap();
            // SAFETY: IR 与调用端一致使用无参数、整数返回的 SysV 签名。
            let call: unsafe extern "sysv64" fn() -> u64 = unsafe { memory.get_fn(0) }.unwrap();
            assert_eq!(unsafe { call() }, 170);
        }
    }
}

unsafe extern "win64" fn inspect_copy(copy: *mut u8, source: *const u8) -> u64 {
    // 返回失败码，避免跨 FFI panic。copy 必须独立于源对象且满足声明的 64 字节对齐。
    if !(copy as usize).is_multiple_of(64) || std::ptr::eq(copy, source) {
        return 0;
    }
    // SAFETY: 被测调用按 byval([17 x i8]) 提供完整、可写的私有副本。
    unsafe {
        if *copy != 41 || *copy.add(16) != 42 {
            return 0;
        }
        *copy = 99;
        *copy.add(16) = 100;
    }
    1
}

#[test]
fn indirect_byval_copy_keeps_declared_alignment_and_source_bytes() {
    #[repr(align(64))]
    struct Source([u8; 17]);
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let tc = TypeContext::new();
        let object = tc.borrow_mut().array_ty(TypeId::I8, 17);
        let sig = FunctionSignature::new(&[(TypeId::PTR, "source")], &[TypeId::I64])
            .with_calling_convention(CallConvId::builtin(ConvName::Win64));
        let mut b = FunctionBuilder::new("aligned_byval", tc, sig);
        let (_, params) = b.create_entry_block();
        let target = b.const_int(inspect_copy as *const () as usize as u64, TypeId::I64);
        let target = b.inttoptr(target, TypeId::PTR);
        let result = b.call_indirect(target, &[params[0], params[0]], &[TypeId::I64])[0];
        b.ret(&[result]);
        let mut f = b.finish().unwrap();
        let call = f
            .dfg
            .insts()
            .find(|(_, i)| i.opcode == Opcode::CallIndirect)
            .unwrap()
            .0;
        f.dfg.inst_mut(call).param_attrs = smallvec::smallvec![
            ParamAttributes {
                byval: Some(object),
                align: 64,
                ..Default::default()
            },
            ParamAttributes::default(),
        ];
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options)
            .compile(&f)
            .unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        let mut source = Source([0u8; 17]);
        source.0[0] = 41;
        source.0[16] = 42;
        // SAFETY: 入口物理签名一致，源和生成代码在调用期间有效。
        let call: unsafe extern "win64" fn(*const u8) -> u64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { call(source.0.as_ptr()) }, 1);
        assert_eq!((source.0[0], source.0[16]), (41, 42));
    }
}

unsafe extern "win64" fn fill_result(out: *mut u8) -> *mut u8 {
    // 用对象数据反馈隐藏返回缓冲的对齐；地址回送也遵守 Win64 sret 约定。
    // SAFETY: 调用方按结果类型预留至少 17 字节，每个字段都由这里初始化。
    unsafe {
        std::ptr::write_bytes(out, 0, 17);
        *out = if (out as usize).is_multiple_of(64) {
            41
        } else {
            0
        };
        *out.add(16) = 42;
    }
    out
}

#[test]
fn indirect_result_buffer_keeps_target_type_alignment() {
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let tc = TypeContext::new();
        let object = tc.borrow_mut().struct_anon(vec![TypeId::I8; 17], false);
        let sig = FunctionSignature::new(&[], &[TypeId::I64])
            .with_calling_convention(CallConvId::builtin(ConvName::Win64));
        let mut b = FunctionBuilder::new("aligned_result", tc, sig);
        // 此布局模拟目标类型的高对齐；原生函数只按 ABI 隐藏指针访问有效字节。
        b.set_data_layout(DataLayout {
            aggregate_align: 64,
            ..Default::default()
        });
        b.create_entry_block();
        let target = b.const_int(fill_result as *const () as usize as u64, TypeId::I64);
        let target = b.inttoptr(target, TypeId::PTR);
        let result = b.call_indirect(target, &[], &[object])[0];
        let first = b.extract_value(result, 0);
        let last = b.extract_value(result, 16);
        let first = b.uextend(first, TypeId::I64);
        let last = b.uextend(last, TypeId::I64);
        let sum = b.iadd(first, last);
        b.ret(&[sum]);
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: IR 入口与调用方均为无参 Win64 整数返回。
        let call: unsafe extern "win64" fn() -> u64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { call() }, 83);
    }
}

#[test]
fn published_object_location_matches_machine_address() {
    for options in [CompileOptions::off(), CompileOptions::default()] {
        for align in [1, 16, 64, 256] {
            let sig = FunctionSignature::new(&[(TypeId::PTR, "out")], &[])
                .with_calling_convention(CallConvId::builtin(ConvName::SysV64));
            let mut b = FunctionBuilder::new("object_location", TypeContext::new(), sig);
            let (_, args) = b.create_entry_block();
            let addr = b.alloca_aligned(TypeId::I8, 17, align);
            let Some(ValueDef::Inst(id, _)) = b.value_def(addr) else {
                unreachable!()
            };
            // 独立汇编观察真实 RBP，不能用旧固定帧平移反推基址。
            let helper = b.const_int(
                observe_frame_pointer as *const () as usize as u64,
                TypeId::I64,
            );
            let helper = b.inttoptr(helper, TypeId::PTR);
            let base = b.call_indirect(helper, &[], &[TypeId::I64])[0];
            let addr = b.ptrtoint(addr, TypeId::I64);
            b.store(addr, args[0]);
            let step = b.const_int(8, TypeId::I64);
            let second = b.gep(args[0], &[step], TypeId::I8);
            b.store(base, second);
            b.ret(&[]);
            let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(options.clone())
                .compile(&b.finish().unwrap())
                .unwrap()
                .function;
            let slot = code
                .stack_objects
                .iter()
                .find(|s| s.id == id.index())
                .unwrap();
            assert_eq!(slot.align, align);
            let memory = ExecutableMemory::new(&code.code).unwrap();
            let call: unsafe extern "sysv64" fn(*mut u64) = unsafe { memory.get_fn(0) }.unwrap();
            let mut observed = [0u64; 2];
            unsafe { call(observed.as_mut_ptr()) };
            // 使用独立取回的真实基址，精确核对 DWARF 对象公式。
            let raw = observed[1].wrapping_add_signed(i64::from(slot.offset));
            assert_eq!(observed[0], raw.next_multiple_of(u64::from(align)));
        }
    }
}

// 裸函数不建立自己的栈帧，返回的是生成函数的帧寄存器。
#[unsafe(naked)]
unsafe extern "sysv64" fn observe_frame_pointer() -> u64 {
    core::arch::naked_asm!("mov rax, rbp", "ret");
}
