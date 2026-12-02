//! **`reg_name` 守卫**（v27 M2.5/S2 的前置条件）。
//!
//! S2（内联 asm 的寄存器约束）要在**汇编文本里**写物理寄存器名、再交给本 ISA 的汇编器。
//! 两件事都必须成立：
//!
//! 1. `TargetRegInfo::reg_name(reg)` **拿得到**名字；
//! 2. 汇编器**认得**这个名字（拿到的名字若拼不出可解析的指令，S2 会变成离现场很远的
//!    "解析失败"，甚至静默错）。
//!
//! 本守卫把两件都钉住：对 x86 的三个通用寄存器做"名字 → 汇编 → 解析成功"的往返。

use forge_codegen::arch::x86::{Reg, TargetMachine};
use forge_codegen::machine::target::TargetMachine as _;
use forge_ir::PhysReg;

#[test]
fn reg_name_is_assembler_compatible() {
    let tm = TargetMachine::new();
    let asm = tm
        .assembler()
        .expect("x86 谱必须接汇编器（S2 依赖它把替换后的文本编成指令）");

    for (reg, expect) in [(Reg::RAX, "rax"), (Reg::RCX, "rcx"), (Reg::RDX, "rdx")] {
        let idx = PhysReg::to_index(reg);
        let name = tm
            .reg_info()
            .reg_name(idx, PhysReg::class(reg))
            .unwrap_or_else(|| panic!("x86 必须给出 {reg:?} 的汇编拼写（编号 {idx}）"));
        assert_eq!(
            name.to_ascii_lowercase(),
            expect,
            "拼写不符：{reg:?} → {name:?}（期望 {expect}）"
        );
        // 名字必须能被汇编器消费（用一条寄存器-寄存器指令做见证）
        let text = format!("add {name}, {name}");
        let insts = asm
            .parse_insts(&text)
            .unwrap_or_else(|e| panic!("汇编器不认 {text:?}（reg_name 给出 {name:?}）：{e:?}"));
        assert_eq!(insts.len(), 1, "{text:?} 应编成恰好一条指令");
    }

    // v27 M2.5/S2b：**短名别名**必须能反查回同一个寄存器。
    // rustc 对 x86 传统寄存器的规范名是短名（`out("rax")` → `ax`），而本谱主名是
    // `RAX` ⇒ 谱里的 `aliases` 必须同时被**汇编器**和 `reg_by_name` 认。
    let rax_idx = PhysReg::to_index(Reg::RAX);
    let rax_cls = PhysReg::class(Reg::RAX);
    assert_eq!(
        tm.reg_info().reg_by_name("ax", rax_cls),
        Some(rax_idx),
        "短名 `ax` 必须解析到 RAX（同组主名 {rax_idx}）"
    );
    // 大小写不敏感
    assert_eq!(tm.reg_info().reg_by_name("AX", rax_cls), Some(rax_idx));
    // 类必须一致：16 位类里也有 `ax`（它就是 AX）；两个类里**编号恰好都是 0**，
    // 所以这里只能断言"能查到"，区分靠的是传入的类而不是返回值（这正是
    // `to_index` 跨组冲突的由来）。
    assert!(
        tm.reg_info()
            .reg_by_name("AX", forge_ir::RegClass::GPR(16))
            .is_some(),
        "16 位类里必须能查到 AX"
    );
}

#[test]
fn asm_constraints_keep_target_views_and_aliases() {
    use forge_codegen::machine::inline_asm::AsmRegisterFile;
    let tm = TargetMachine::new();
    let file = AsmRegisterFile::from_target(tm.reg_info().as_ref());
    let specs = file.resolve("i,@reg_byte;i,@xmm_reg;o,ax").unwrap();
    assert_eq!(specs[2].register.unwrap().class, forge_ir::RegClass::GPR64);
    let byte = file.spelling(&specs[0], None).unwrap();
    assert!(
        tm.reg_info()
            .reg_by_name(byte, forge_ir::RegClass::GPR(8))
            .is_some()
    );
    let vector = file.spelling(&specs[1], Some('x')).unwrap();
    assert!(
        tm.reg_info()
            .reg_by_name(vector, forge_ir::RegClass::FPR(128))
            .is_some()
    );
    assert!(file.resolve("i,RAX;o,AL").is_err());
    assert!(file.resolve("i,@reg_abcd;o,RAX;o,RCX;o,RDX").is_err());
    // 与真实stdarch保存RBX的前置条件一致；选池只作用于源语言约束。
    let rbx = forge_ir::PReg::new(PhysReg::to_index(Reg::RBX), PhysReg::class(Reg::RBX));
    for class in ["reg", "reg_byte", "reg_abcd"] {
        let specs = file.resolve(&format!("o,@{class};io,ax;io,cx;o,dx"));
        if let Ok(specs) = specs {
            assert!(!file.topology.conflicts(specs[0].register.unwrap(), rbx));
        } else {
            assert_eq!(class, "reg_abcd");
        }
    }
    let tm = forge_codegen::arch::arm64::TargetMachine::new();
    let file = AsmRegisterFile::from_target(tm.reg_info().as_ref());
    let specs = file.resolve("i,@reg").unwrap();
    let name = file.spelling(&specs[0], Some('w')).unwrap();
    assert!(
        tm.reg_info()
            .reg_by_name(name, forge_ir::RegClass::GPR32)
            .is_some()
    );
    let specs = file.resolve("i,@vreg;i,@vreg_low16").unwrap();
    for spec in &specs {
        assert_eq!(spec.class.as_ref().unwrap().max_bits, 128);
        assert_eq!(spec.register.unwrap().class, forge_ir::RegClass::VEC(128));
        assert!(file.spelling(spec, Some('v')).unwrap().starts_with('V'));
        assert!(file.spelling(spec, Some('q')).unwrap().starts_with('Q'));
    }
    assert_eq!(file.resolve("i,V0").unwrap()[0].max_bits, 128);
}

#[test]
fn sse2_asm_bytes_match_independent_llvm() {
    use std::{path::Path, process::Command};
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join(format!("target/asm-llvm-oracle/{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cases = [
        "pcmpeqb XMM0, XMM1",
        "pcmpeqb XMM8, XMM15",
        "pand XMM1, XMM0",
        "pand XMM15, XMM8",
        "pmovmskb EAX, XMM1",
        "pmovmskb R9D, XMM15",
        "cpuid",
        "xgetbv",
        "xchg RSI, RBX",
        "xchg R12D, R9D",
        "xchg R9W, R12W",
    ];
    let source = dir.join("oracle.s");
    let object = dir.join("oracle.o");
    let binary = dir.join("oracle.bin");
    std::fs::write(
        &source,
        format!(".intel_syntax noprefix\n.text\n{}\n", cases.join("\n")),
    )
    .unwrap();
    // 路径只来自显式环境配置或PATH；LLVM可以在任意宿主为x86生成独立对象。
    let clang = std::env::var_os("FORGE_CLANG").unwrap_or_else(|| "clang".into());
    let objcopy = std::env::var_os("FORGE_OBJCOPY").unwrap_or_else(|| "llvm-objcopy".into());
    let output = Command::new(clang)
        .args(["--target=x86_64-unknown-linux-gnu", "-c"])
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = Command::new(objcopy)
        .args(["-O", "binary", "-j", ".text"])
        .arg(&object)
        .arg(&binary)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual: Vec<_> = cases
        .iter()
        .flat_map(|text| {
            forge_codegen::x86::encode(&forge_codegen::x86::assemble(text).unwrap()).unwrap()
        })
        .collect();
    assert_eq!(actual, std::fs::read(binary).unwrap());
}
