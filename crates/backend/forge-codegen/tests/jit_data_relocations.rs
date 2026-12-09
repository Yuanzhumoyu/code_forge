#![cfg(feature = "jit")]
use forge_codegen::{CompileSession, CompiledModule, SymbolRef, jit::JitLoader, x86};

fn compiled(source: &str) -> CompiledModule {
    // 数据读取测试使用宿主指针布局；产品代码仍只消费模块显式目标布局。
    let endian = if cfg!(target_endian = "little") {
        "e"
    } else {
        "E"
    };
    let align = std::mem::align_of::<usize>() * 8;
    let source = format!(
        "target datalayout = \"{endian}-p:{}:{align}\"\n{source}",
        usize::BITS
    );
    let module = forge_ir_llvm_parser::parse_module(&source).unwrap();
    let module = forge_ir::Module::from_binary(&module.to_binary()).unwrap();
    CompileSession::new(x86::TargetMachine::new())
        .compile_module(&module)
        .unwrap()
}

#[test]
fn circular_globals_link_before_read_only_sealing() {
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    let id = jit
        .install(compiled("@a = constant ptr @b @b = constant ptr @a"))
        .unwrap();
    let a = jit
        .module(id)
        .unwrap()
        .lookup(&SymbolRef::named("a"))
        .unwrap();
    let b = jit
        .module(id)
        .unwrap()
        .lookup(&SymbolRef::named("b"))
        .unwrap();
    // SAFETY: 两个完整指针对象由 loader 保活；本测试不执行生成指令。
    unsafe {
        assert_eq!((a as usize as *const usize).read(), b as usize);
        assert_eq!((b as usize as *const usize).read(), a as usize);
    }
}

#[test]
fn private_symbols_and_forward_cross_module_offsets_use_final_addresses() {
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    let mut link = jit.link_session();
    let first = link.add(compiled("@value = external global [2 x i32] @local = private global i32 11 @table = constant [2 x ptr] [ptr @local, ptr getelementptr ([2 x i32], ptr @value, i32 0, i32 1)]")).unwrap();
    let second = link.add(compiled("@value = global [2 x i32] [i32 19, i32 23] @local = private global i32 7 @ptr = private constant ptr @local")).unwrap();
    link.finish().unwrap();
    let local_a = jit
        .module(first)
        .unwrap()
        .lookup(&SymbolRef::named("local"))
        .unwrap();
    let local_b = jit
        .module(second)
        .unwrap()
        .lookup(&SymbolRef::named("local"))
        .unwrap();
    let table = jit.lookup_symbol("table").unwrap() as usize as *const usize;
    let value = jit.lookup_symbol("value").unwrap() as usize;
    let ptr = jit
        .module(second)
        .unwrap()
        .lookup(&SymbolRef::named("ptr"))
        .unwrap();
    assert_ne!(local_a, local_b);
    // SAFETY: 所有指针槽与其指向的 i32 对象都属于本 loader，长度与对齐由 IR 指定。
    unsafe {
        assert_eq!(table.read(), local_a as usize);
        assert_eq!(table.add(1).read(), value + 4);
        assert_eq!((table.add(1).read() as *const i32).read(), 23);
        assert_eq!((ptr as usize as *const usize).read(), local_b as usize);
    }
}

#[test]
fn unresolved_data_reference_rolls_back_all_symbols_and_allows_retry() {
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    let mut link = jit.link_session();
    let id = link
        .add(compiled(
            "@good = global i32 42 @table = constant [2 x ptr] [ptr @good, ptr @missing]",
        ))
        .unwrap();
    assert!(
        link.finish()
            .unwrap_err()
            .to_string()
            .contains("unresolved JIT data reference missing")
    );
    assert!(jit.module(id).is_none());
    assert!(jit.lookup_symbol("good").is_none());
    assert!(jit.lookup_symbol("table").is_none());
    jit.install(compiled(
        "@good = global i64 42 @table = constant ptr @good",
    ))
    .unwrap();
}

#[cfg(target_arch = "x86_64")]
#[test]
fn function_pointer_initializer_executes_after_the_source_is_dropped() {
    let mut module = forge_ir_llvm_parser::parse_module(
        r#"
@callback = constant ptr @answer
define i64 @answer() { entry: ret i64 42 }
define i64 @entry() { entry: %f = load ptr, ptr @callback %v = call i64 %f() ret i64 %v }
"#,
    )
    .unwrap();
    for f in module.iter_functions_mut() {
        f.calling_convention =
            forge_ir::CallConvId::named(if cfg!(windows) { "win64" } else { "sysv64" });
    }
    let artifact = CompileSession::new(x86::TargetMachine::new())
        .compile_module(&module)
        .unwrap();
    drop(module);
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.install(artifact).unwrap();
    let f = jit.bind::<extern "C" fn() -> i64>("entry").unwrap();
    // SAFETY: 宿主 ABI 已核对，调用只访问 loader 保活的代码与完整指针槽。
    assert_eq!(unsafe { f.call() }, 42);
}
