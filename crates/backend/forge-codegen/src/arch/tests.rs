#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests {
    use crate::arch::x86::*;
    use crate::pipeline::compiler::CompileSession;
    use forge_ir::{FunctionSignature, TypeContext, TypeId};

    /// 端到端：IR → DSL lowering → regalloc → frame → encode 全链路。
    #[test]
    fn e2e_compile_add() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
        let mut builder = crate::FunctionBuilder::new("add", TypeContext::new(), sig);
        let (entry, params) =
            builder.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
        builder.switch_to_block(entry);
        let sum = builder.iadd(params[0], params[1]);
        builder.ret(&[sum]);
        let func = builder.finish().expect("build");
        let compiler = CompileSession::new(TargetMachine::new());
        let compiled = compiler.compile(&func).expect("compile add").function;
        eprintln!("ISA-DSL e2e add ({} bytes):", compiled.code.len());
        for (i, &byte) in compiled.code.iter().enumerate() {
            eprint!("{byte:02x} ");
            if (i + 1) % 16 == 0 {
                eprintln!();
            }
        }
        eprintln!();
        assert!(!compiled.code.is_empty(), "生成代码非空");
        assert!(compiled.code.contains(&0x55), "prologue push rbp");
        assert!(compiled.code.contains(&0xC3), "ret");
    }

    /// 编译 const42 并打印字节（不执行——用于调试 JIT 崩溃）。
    #[test]
    fn e2e_compile_const_print() {
        use forge_ir::{Module, TypeId};
        ensure_registered();
        let mut m = Module::new();
        {
            let sig = FunctionSignature::new(&[], &[TypeId::I64]);
            let mut b = crate::FunctionBuilder::new("const42", TypeContext::new(), sig);
            b.create_block_here();
            let v = b.constant(42i64);
            b.ret(&[v]);
            m.add_function(b.finish().expect("build"));
        }
        let compiler = CompileSession::new(TargetMachine::new());
        let func = m.get_function(forge_ir::FuncRef::new(0));
        let cf = compiler.compile(func).expect("compile const42").function;
        eprintln!("const42 code ({} bytes):", cf.code.len());
        for (i, &byte) in cf.code.iter().enumerate() {
            eprint!("{byte:02x} ");
            if (i + 1) % 16 == 0 {
                eprintln!();
            }
        }
        eprintln!();
    }

    /// 端到端 + JIT 执行：DSL 后端编译并运行 fn const42() -> i64 { 42 }。
    #[cfg(all(target_arch = "x86_64", feature = "jit"))]
    #[test]
    fn e2e_jit_run_const() {
        use forge_ir::{Module, TypeId};
        ensure_registered();
        let mut m = Module::new();
        {
            let sig = FunctionSignature::new(&[], &[TypeId::I64]);
            let mut b = crate::FunctionBuilder::new("const42", TypeContext::new(), sig);
            b.create_block_here();
            let v = b.constant(42i64);
            b.ret(&[v]);
            m.add_function(b.finish().expect("build"));
        }
        let mut jit = crate::jit::JitLoader::new(TargetMachine::new());
        jit.compile_module(&m).expect("module compile");
        let f = jit
            .bind::<extern "C" fn() -> i64>("const42")
            .expect("const42");
        // SAFETY: callee 只返回整数常量，没有外部内存访问。
        assert_eq!(
            unsafe { f.call() },
            42,
            "ISA-DSL JIT 执行 const42 应返回 42"
        );
    }

    /// 端到端 + JIT 执行：fn add(a: i64, b: i64) -> i64 { a + b }。
    #[cfg(all(target_arch = "x86_64", feature = "jit"))]
    #[test]
    fn e2e_jit_run_add() {
        use forge_ir::{Module, TypeId};
        ensure_registered();
        let mut m = Module::new();
        {
            let sig =
                FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
            let mut b = crate::FunctionBuilder::new("add", TypeContext::new(), sig);
            let (entry, params) =
                b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
            b.switch_to_block(entry);
            let sum = b.iadd(params[0], params[1]);
            b.ret(&[sum]);
            m.add_function(b.finish().expect("build"));
        }
        let mut jit = crate::jit::JitLoader::new(TargetMachine::new());
        jit.compile_module(&m).expect("module compile");
        let f = jit
            .bind::<extern "C" fn(i64, i64) -> i64>("add")
            .expect("add");
        // SAFETY: 上面的 IR 仅做整数加法，输入与返回均为无额外有效值约束的 i64。
        assert_eq!(unsafe { f.call(2, 3) }, 5, "ISA-DSL JIT add(2,3) 应返回 5");
        assert_eq!(
            unsafe { f.call(-7, 100) },
            93,
            "ISA-DSL JIT add(-7,100) 应返回 93"
        );
    }
}
