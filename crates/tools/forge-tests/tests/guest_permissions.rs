//! 客体只读权限必须由真实机器异常证明；读取、可写邻居及重定位均在同一模块组中。
use code_forge::backend::{
    CompileOptions, CompileSession, CompiledModule, TargetMachine, arm64, riscv64,
};
use code_forge::prelude::*;

const PROVIDER: &str = r#"
@before = global i8 17, align 4096
@ro = private constant [8193 x i8] zeroinitializer, align 4096
@address = global ptr @ro
@after = global i8 34, align 4096
"#;

const CALLER: &str = r#"
@address = external global ptr
@before = external global i8, align 4096
@after = external global i8, align 4096
define i64 @read(i64 %offset) {
entry:
    %base = load ptr, ptr @address
    %p = getelementptr i8, ptr %base, i64 %offset
    %value = load volatile i8, ptr %p
    %result = zext i8 %value to i64
    ret i64 %result
}
define i64 @write(i64 %offset, i64 %input) {
entry:
    %base = load ptr, ptr @address
    %p = getelementptr i8, ptr %base, i64 %offset
    %value = trunc i64 %input to i8
    store volatile i8 %value, ptr %p
    ret i64 83
}
define i64 @writable(i64 %input) {
entry:
    %value = trunc i64 %input to i8
    store volatile i8 %value, ptr @before
    store volatile i8 %value, ptr @after
    %a = load volatile i8, ptr @before
    %b = load volatile i8, ptr @after
    %x = zext i8 %a to i64
    %y = zext i8 %b to i64
    %result = add i64 %x, %y
    ret i64 %result
}
"#;

#[test]
fn image_permission_boundary_separates_interleaved_modules_and_relocated_objects() {
    use forge_tests::exec::image::ImageInput;
    for page in [4u32, 16, 64, 4096] {
        let compile = |source: &str| {
            CompileSession::new(riscv64::TargetMachine::new())
                .with_options(CompileOptions::off())
                .compile_module(&forge_ir_llvm_parser::parse_module(source).unwrap())
                .unwrap()
        };
        let provider = compile(PROVIDER);
        let caller = compile(CALLER);
        for modules in [[&caller, &provider], [&provider, &caller]] {
            let input = ImageInput::compiled(&modules).unwrap();
            let base = 0x8000_0000;
            let image = input.link(&[0xab; 13], base, page, 65536).unwrap();
            assert_eq!(&image.bytes[..13], &[0xab; 13]);
            let boundary = base + image.read_only_end as u64;
            assert_eq!(boundary % u64::from(page), 0);
            let ro_module = usize::from(std::ptr::eq(modules[1], &provider));
            let ro = image.named(ro_module, "ro").unwrap();
            assert!(ro >= base + image.data_start as u64);
            assert!(ro + 8193 <= boundary);
            for name in ["before", "address", "after"] {
                assert!(image.named(0, name).unwrap() >= boundary, "{name}");
            }
            let pointer = (image.named(0, "address").unwrap() - base) as usize;
            assert_eq!(
                u64::from_le_bytes(image.bytes[pointer..pointer + 8].try_into().unwrap()),
                ro,
                "全局地址重定位必须使用权限重排后的最终地址"
            );
            // 预算检查在增加权限边界填充时同样成立，失败不能改变借用的源产物。
            assert!(input.link(&[0xab; 13], base, page, 4096).is_err());
        }
    }
}

type Executor = fn(&[&CompiledModule], usize, &str, &[u64]) -> Result<u64, String>;

fn verify<M: TargetMachine>(machine: fn() -> M, execute: Executor, syndrome: &str) {
    let mut executions = 0;
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let compile = |source: &str| {
            CompileSession::new(machine())
                .with_options(options.clone())
                .compile_module(&forge_ir_llvm_parser::parse_module(source).unwrap())
                .unwrap()
        };
        let caller = compile(CALLER);
        // 第二个对象跨过 AArch64 的 2 MiB 页表边界，也验证 PMP 不只保护首个小对象。
        for (size, offsets) in [
            (8193, [0, 4095, 4096, 8192]),
            (2 * 1024 * 1024 + 8193, [0, 2_097_151, 2_097_152, 2_105_344]),
        ] {
            let source = PROVIDER.replace("8193", &size.to_string());
            let provider = compile(&source);
            for (modules, entry) in [([&caller, &provider], 0), ([&provider, &caller], 1)] {
                for offset in offsets {
                    assert_eq!(execute(&modules, entry, "read", &[offset]).unwrap(), 0);
                    executions += 1;
                }
                for value in [83, 171] {
                    assert_eq!(
                        execute(&modules, entry, "writable", &[value]).unwrap(),
                        value * 2
                    );
                    executions += 1;
                }
                for offset in offsets {
                    let error = execute(&modules, entry, "write", &[offset, 83])
                        .expect_err("写入只读客体对象必须产生硬件访问异常");
                    // 精确异常记录避免把启动失败、未解析符号或超时误认为权限兑现。
                    assert!(error.contains(syndrome), "offset={offset}: {error}");
                    executions += 1;
                }
            }
        }
    }
    assert_eq!(executions, 80);
    eprintln!("guest permissions: {executions} machine executions, including 32 rejected writes");
}

#[test]
fn riscv64_readonly_permissions_apply_in_machine_mode() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("权限验收需要 qemu-system-riscv64");
    verify(
        riscv64::TargetMachine::new,
        forge_tests::exec::qemu::exec_riscv64_modules,
        "客体异常：0x7",
    );
}

#[test]
fn aarch64_readonly_permissions_apply_to_el1_pages() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path().expect("权限验收需要 qemu-system-aarch64");
    verify(
        arm64::TargetMachine::new,
        forge_tests::exec::qemu_aarch64::exec_aarch64_modules,
        "客体异常：0x9600004f",
    );
}
