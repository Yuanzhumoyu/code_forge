//! 完整模块产物的镜像链接与真实 QEMU 执行：声明、局部编号、地址初值和实例能力。
use code_forge::SymbolRef;
use code_forge::backend::{
    CompileOptions, CompileSession, CompiledModule, TargetMachine, arm64, riscv64, x86,
};
use code_forge::ir::Endianness;
use code_forge::prelude::*;
use forge_tests::exec::image::ImageInput;

fn compile<M: TargetMachine>(machine: M, source: &str, options: CompileOptions) -> CompiledModule {
    let module = forge_ir_llvm::parse_module(source).unwrap();
    CompileSession::new(machine)
        .with_options(options)
        .compile_module(&module)
        .unwrap()
}

const CALLER: &str = r#"
target datalayout = "e-p:64:64-i24:32-i64:64"
@shared = external global i64, align 64
@padding = private global i8 204
@odd = private global i24 66051, align 16
@pointer = private constant ptr @shared
@function_pointer = private constant ptr @helper
@cycle_a = private constant ptr @cycle_b
@cycle_b = private constant ptr @cycle_a
declare i64 @helper(i64)
define private i64 @local() {
entry:
    ret i64 5
}
define i64 @main() {
entry:
    %called = call i64 @helper(i64 20)
    %local = call i64 @local()
    %pointer = load ptr, ptr @pointer
    %value = load i64, ptr %pointer
    %odd = load i24, ptr @odd
    %odd64 = zext i24 %odd to i64
    %odd_diff = xor i64 %odd64, 66051
    %a = load ptr, ptr @cycle_a
    %b = load ptr, ptr %a
    %cycle = icmp eq ptr %b, @cycle_a
    %cycle64 = zext i1 %cycle to i64
    %cycle_diff = xor i64 %cycle64, 1
    %fp = load ptr, ptr @function_pointer
    %fp_bits = ptrtoint ptr %fp to i64
    %helper_bits = ptrtoint ptr @helper to i64
    %fp_diff = xor i64 %fp_bits, %helper_bits
    %s0 = add i64 %called, %local
    %s1 = add i64 %s0, %value
    %d0 = or i64 %odd_diff, %cycle_diff
    %d1 = or i64 %d0, %fp_diff
    %result = xor i64 %s1, %d1
    ret i64 %result
}
"#;

const PROVIDER: &str = r#"
target datalayout = "e-p:64:64-i24:32-i64:64"
@prefix = private global i8 170
@shared = global i64 22, align 4096
@zero = private global [33 x i8] zeroinitializer, align 32
define private i64 @local() {
entry:
    ret i64 7
}
define i64 @helper(i64 %input) {
entry:
    %local = call i64 @local()
    %result = add i64 %input, %local
    ret i64 %result
}
"#;

fn execute_modules<M: TargetMachine>(machine: fn() -> M, exec: ModuleExecutor) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let caller = compile(machine(), CALLER, options.clone());
        let provider = compile(machine(), PROVIDER, options);
        // id=0 是导入，首个代码单元 id=1；另一模块 id=0 是私有 local，不能被混用。
        assert_eq!(caller.imports()[0].id.index(), 0);
        assert_eq!(caller.iter_units().next().unwrap().id.index(), 1);
        assert_eq!(provider.iter_units().next().unwrap().id.index(), 0);
        for (modules, entry) in [([&caller, &provider], 0), ([&provider, &caller], 1)] {
            assert_eq!(exec(&modules, entry, "main", &[]).unwrap(), 54);
        }
    }
}

type ModuleExecutor = fn(&[&CompiledModule], usize, &str, &[u64]) -> Result<u64, String>;

#[test]
fn guest_tls_relocations_reject_missing_providers_before_symbol_lookup() {
    use code_forge::{RelocKind, Relocation, ir::TlsRelocationKind as T};
    let module = compile(
        x86::TargetMachine::new(),
        "define i64 @main() { entry: ret i64 7 }",
        CompileOptions::off(),
    );
    for kind in [
        T::ThreadOffset,
        T::ModuleOffset,
        T::GotThreadOffset,
        T::GotDynamicIndex,
        T::GotModuleIndex,
        T::GotDescriptor,
        T::DescriptorCall,
    ] {
        let mut code = module.function("main").unwrap().clone();
        code.relocations = vec![Relocation {
            offset: 0,
            kind: RelocKind::Tls {
                width: 1,
                kind,
                relative: false,
                adjustment: 0,
            },
            endian: Endianness::Little,
            symbol: SymbolRef::named("missing_tls"),
            reloc: "tls".into(),
            addend: 0,
        }];
        let original = code.code.clone();
        let functions = [(0, code)];
        let input = ImageInput::code(&functions, None).unwrap();
        let error = match input.link(&[], 0x1000, 1, 4096) {
            Ok(_) => panic!("没有 TLS 提供者的镜像不能链接成功"),
            Err(error) => error,
        };
        assert!(error.contains("[cap:TLS]"), "{error}");
        assert_eq!(functions[0].1.code, original);
    }
}

#[test]
fn aarch64_complete_modules_execute_imports_and_relocated_data() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("完整模块验收需要 qemu-system-aarch64");
    execute_modules(
        arm64::TargetMachine::new,
        forge_tests::exec::qemu_aarch64::exec_aarch64_modules,
    );
}

#[test]
fn riscv64_complete_modules_execute_imports_and_relocated_data() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("完整模块验收需要 qemu-system-riscv64");
    execute_modules(
        riscv64::TargetMachine::new,
        forge_tests::exec::qemu::exec_riscv64_modules,
    );
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn native_linked_modules_execute_imports_and_function_addresses() {
    execute_modules(
        x86::TargetMachine::new,
        |modules, main_module, main, args| {
            forge_tests::exec::executor::NativeExecutor::execute_modules(
                std::sync::Arc::new(code_forge::backend::CompileContext::new(
                    std::sync::Arc::new(x86::TargetMachine::new()),
                    CompileOptions::off(),
                )),
                modules,
                main_module,
                main,
                args,
            )
        },
    );
}

#[test]
fn image_layout_uses_target_width_endian_allocation_and_alignment() {
    for bits in [8, 16, 24, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            let mark = if endian == Endianness::Little {
                "e"
            } else {
                "E"
            };
            let source = format!(
                r#"
target datalayout = "{mark}-p:{bits}:8-i24:32"
@a = private global i24 66051
@b = private global i8 204
@p = private constant ptr @b
@z = private global [9 x i8] zeroinitializer, align 16
"#
            );
            let module = compile(x86::TargetMachine::new(), &source, CompileOptions::off());
            let image = ImageInput::compiled(&[&module])
                .unwrap()
                .link(&[0xab; 3], 32, 1, 128)
                .unwrap();
            let offset = |name| (image.named(0, name).unwrap() - 32) as usize;
            let a = offset("a");
            let b = offset("b");
            assert_eq!(image.named(0, "a").unwrap() % 4, 0);
            assert_eq!(b - a, 4, "i24 allocation includes one padding byte");
            assert_eq!(
                &image.bytes[a..a + 4],
                if endian == Endianness::Little {
                    &[3, 2, 1, 0]
                } else {
                    &[1, 2, 3, 0]
                }
            );
            assert_eq!(image.bytes[b], 204);
            let bytes = (bits / 8) as usize;
            let pointer = image.named(0, "b").unwrap();
            let expected = if endian == Endianness::Little {
                pointer.to_le_bytes()[..bytes].to_vec()
            } else {
                pointer.to_be_bytes()[8 - bytes..].to_vec()
            };
            let p = offset("p");
            assert_eq!(&image.bytes[p..p + bytes], expected);
            let z = offset("z");
            assert_eq!(image.named(0, "z").unwrap() % 16, 0);
            assert_eq!(&image.bytes[z..z + 9], &[0; 9]);
            assert_eq!(&image.bytes[..3], &[0xab; 3]);
        }
    }
}

fn error(modules: &[&CompiledModule]) -> String {
    match ImageInput::compiled(modules) {
        Err(error) => error,
        Ok(input) => input
            .link(&[], 0x1000, 1, 65536)
            .err()
            .expect("link must reject invalid artifact"),
    }
}

#[test]
fn image_rejects_missing_imports_contracts_and_unsupported_storage() {
    let provider = compile(
        x86::TargetMachine::new(),
        "@data = global i32 42, align 4",
        CompileOptions::off(),
    );
    for declaration in [
        "@data = external global i64",
        "@data = external constant i32",
        "@data = external global i32, align 64",
    ] {
        let module = compile(
            x86::TargetMachine::new(),
            declaration,
            CompileOptions::off(),
        );
        assert!(error(&[&module, &provider]).contains("contract mismatch"));
    }
    for (source, expected) in [
        ("@missing = external global i8", "unresolved guest import"),
        ("declare i64 @missing()", "unresolved guest import"),
        ("@missing = internal global i64", "local declaration"),
        ("@tls = thread_local global i64 0", "TLS"),
        ("@weak = weak global i64 0", "linkage"),
        ("@space = addrspace(7) global i64 0", "address-space"),
    ] {
        let module = compile(x86::TargetMachine::new(), source, CompileOptions::off());
        assert!(error(&[&module]).contains(expected), "{source}");
    }
    // 声明的扩展链接属性由 IR 构造，避免依赖文本层尚未提供的前缀拼法。
    for (linkage, expected) in [
        (code_forge::ir::ir::symbol::Linkage::ExternalWeak, "linkage"),
        (
            code_forge::ir::ir::symbol::Linkage::Internal,
            "local declaration",
        ),
    ] {
        let mut source = forge_ir_llvm::parse_module("declare i64 @missing()").unwrap();
        source.get_function_mut(FuncRef::new(0)).symbol.linkage = linkage;
        let module = CompileSession::new(x86::TargetMachine::new())
            .compile_module(&source)
            .unwrap();
        assert!(error(&[&module]).contains(expected));
    }
    assert!(error(&[&provider, &provider]).contains("duplicate guest export"));
    let function = compile(
        x86::TargetMachine::new(),
        "define i64 @data() { entry: ret i64 1 }",
        CompileOptions::off(),
    );
    assert!(error(&[&provider, &function]).contains("symbol kind mismatch"));
    let wrong_call = compile(
        x86::TargetMachine::new(),
        "declare i32 @data()",
        CompileOptions::off(),
    );
    assert!(error(&[&function, &wrong_call]).contains("function contract mismatch"));
}

#[test]
fn image_requires_delivered_instance_patcher_and_preserves_code_on_failure() {
    use code_forge::backend::machine::reloc_patcher::RelocPatcher;
    use code_forge::backend::{CompiledUnit, RelocationCapability};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Patcher(Arc<AtomicUsize>);
    impl RelocPatcher for Patcher {
        fn encode(
            &self,
            field: &mut [u8],
            _: code_forge::RelocKind,
            _: &str,
            value: i128,
            _: Endianness,
        ) -> Result<(), IrError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            field.copy_from_slice(&(value as u64).to_le_bytes());
            Ok(())
        }
    }
    let mut b = FunctionBuilder::new(
        "main",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    b.create_entry_block();
    let v = b.constant(42i64);
    b.ret(&[v]);
    let mut artifact = CompileSession::new(x86::TargetMachine::new())
        .compile(&b.finish().unwrap())
        .unwrap();
    artifact.function.code = vec![0; 8];
    artifact.function.code_size = 8;
    artifact.function.relocations = vec![code_forge::Relocation {
        endian: Endianness::Little,
        offset: 0,
        kind: code_forge::RelocKind::absolute(8),
        symbol: code_forge::SymbolRef::CodeOffset(0),
        addend: 7,
        reloc: "vendor-address".into(),
    }];
    artifact.relocations = RelocationCapability::Unavailable;
    let unit = |artifact| CompiledUnit {
        id: FuncRef::new(19),
        name: "main".into(),
        artifact,
        symbol: Default::default(),
    };
    assert!(
        error(&[&CompiledModule::single(unit(artifact.clone()))])
            .contains("capability was not delivered")
    );
    let calls = Arc::new(AtomicUsize::new(0));
    artifact.relocations = RelocationCapability::Backend(Arc::new(Patcher(calls.clone())));
    let module = CompiledModule::single(unit(artifact));
    let input = ImageInput::compiled(&[&module]).unwrap();
    let linked = input.link(&[], 0x1000, 1, 64).unwrap();
    assert_eq!(
        u64::from_le_bytes(linked.bytes[..8].try_into().unwrap()),
        0x1007
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(module.function("main").unwrap().code, [0; 8]);
    assert!(input.link(&[], 0x1000, 1, 7).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // 补丁器写入暂存字段后报错，也不能改动借用的原始产物。
    struct FailingPatcher;
    impl RelocPatcher for FailingPatcher {
        fn encode(
            &self,
            field: &mut [u8],
            _: code_forge::RelocKind,
            _: &str,
            _: i128,
            _: Endianness,
        ) -> Result<(), IrError> {
            field.fill(0xcc);
            Err(IrError::Emit("instance patch failure".into()))
        }
    }
    let mut artifact = module.unit("main").unwrap().artifact.clone();
    artifact.relocations = RelocationCapability::Backend(Arc::new(FailingPatcher));
    let failed = CompiledModule::single(unit(artifact));
    assert!(error(&[&failed]).contains("instance patch failure"));
    assert_eq!(failed.function("main").unwrap().code, [0; 8]);
    let mut artifact = failed.unit("main").unwrap().artifact.clone();
    artifact.function.relocations[0].symbol = SymbolRef::Runtime("host-callback".into());
    struct HostResolver(Arc<AtomicUsize>);
    impl code_forge::backend::RuntimeResolver for HostResolver {
        fn resolve(&self, _: &str) -> Result<usize, IrError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(0xdeadbeef)
        }
    }
    let host_calls = Arc::new(AtomicUsize::new(0));
    artifact.runtime =
        code_forge::backend::RuntimeCapability::new(Arc::new(HostResolver(host_calls.clone())));
    let runtime = CompiledModule::single(unit(artifact));
    assert!(error(&[&runtime]).contains("host addresses cannot enter a guest image"));
    assert_eq!(
        host_calls.load(Ordering::SeqCst),
        0,
        "客体链接不能查询已有的宿主解析器"
    );
}

#[test]
fn image_checks_entry_scope_code_alignment_and_address_bounds() {
    let module = compile(
        x86::TargetMachine::new(),
        "@data = global i8 3\ndefine i64 @main() { entry: ret i64 42 }",
        CompileOptions::off(),
    );
    let image = ImageInput::compiled(&[&module])
        .unwrap()
        .link(&[], 0x1000, 1, 4096)
        .unwrap();
    assert!(image.offset(0, "main").is_ok());
    assert!(
        image
            .offset(0, "data")
            .unwrap_err()
            .contains("no function entry")
    );
    assert!(
        image
            .offset(1, "main")
            .unwrap_err()
            .contains("unknown guest module")
    );
    assert!(image.resolve(1, &SymbolRef::named("main")).is_err());
    assert!(image.code_offset(99).is_err());
    let empty = compile(x86::TargetMachine::new(), "", CompileOptions::off());
    let linked = ImageInput::compiled(&[&empty, &module])
        .unwrap()
        .link(&[], 0x1000, 1, 4096)
        .unwrap();
    assert!(
        linked.offset(0, "main").is_err(),
        "另一个模块的导出不能补造本模块入口"
    );
    for alignment in [3, 13] {
        let mut code = module.function("main").unwrap().clone();
        code.alignment = alignment;
        let functions = [(7, code)];
        let input = ImageInput::code(&functions, None).unwrap();
        let budget = functions[0].1.code_size + alignment as usize + 5;
        let linked = input.link(&[0xab; 5], 0x1001, 1, budget).unwrap();
        let offset = linked.code_offset(7).unwrap();
        assert_eq!((0x1001 + offset as u64) % u64::from(alignment), 0);
        assert_eq!(&linked.bytes[offset..], functions[0].1.code);
        assert!(input.link(&[0; 4], 0x1001, 1, 3).is_err());
        assert!(input.link(&[], u64::MAX - 1, 1, 128).is_err());
    }
    let narrow = compile(
        x86::TargetMachine::new(),
        "target datalayout = \"e-p:8:8\"\n@last = global i8 42",
        CompileOptions::off(),
    );
    let input = ImageInput::compiled(&[&narrow]).unwrap();
    assert_eq!(
        input
            .link(&[], 255, 1, 1)
            .unwrap()
            .named(0, "last")
            .unwrap(),
        255
    );
    assert!(input.link(&[0], 255, 1, 2).is_err());
    let zero = compile(
        x86::TargetMachine::new(),
        "target datalayout = \"e-p:8:8\"\n@zero = global [0 x i8] zeroinitializer",
        CompileOptions::off(),
    );
    assert!(
        ImageInput::compiled(&[&zero])
            .unwrap()
            .link(&[0], 255, 1, 1)
            .is_err()
    );
}
