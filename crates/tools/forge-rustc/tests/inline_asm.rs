//! LLVM 驱动检查 Forge 汇编输出的低位、符号、指针和相邻对象；两种优化等级。
#![cfg(all(windows, target_arch = "x86_64"))]
use std::path::Path;
use std::process::Command;

fn checked(command: &mut Command) {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn scalar_asm_outputs_keep_source_layout_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/rust-asm-carriers/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("asm.rs");
        let obj = dir.join("asm.obj");
        std::fs::write(&source, SOURCE).unwrap();
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!(
                    "-Zcodegen-backend={}",
                    root.join("target/debug/forge_rustc.dll").display()
                ))
                .args([
                    "--edition=2024",
                    "--crate-type=lib",
                    "-C",
                    "panic=abort",
                    "-C",
                    &format!("opt-level={opt}"),
                ])
                .arg(format!("--emit=obj={}", obj.display()))
                .arg(source),
        );
        let driver = dir.join("driver.rs");
        std::fs::write(&driver, DRIVER).unwrap();
        let exe = dir.join("driver.exe");
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args(["--edition=2024", "-C", "opt-level=2", "-C"])
                .arg(format!("link-arg={}", obj.display()))
                .arg(driver)
                .arg("-o")
                .arg(&exe),
        );
        checked(&mut Command::new(exe));
    }
}

#[test]
fn invalid_instructions_are_rejected_after_constraint_resolution() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let dir = root.join("target/rust-asm-carriers/reject");
    std::fs::create_dir_all(&dir).unwrap();
    for (index, body) in [
        "let x: u8; unsafe { core::arch::asm!(\"invalid_opcode {0}\", out(reg_byte) x) }; x as u64",
        "let x: u32; unsafe { core::arch::asm!(\"invalid_opcode {0:e}\", out(reg) x) }; x as u64",
        "let x: f64; unsafe { core::arch::asm!(\"invalid_opcode {0}\", out(xmm_reg) x) }; x as u64",
    ]
    .iter()
    .enumerate()
    {
        let source = dir.join(format!("reject{index}.rs"));
        std::fs::write(
            &source,
            format!("#![no_std]\n#[unsafe(no_mangle)] pub fn probe() -> u64 {{ {body} }}"),
        )
        .unwrap();
        let out = Command::new("rustc")
            .current_dir(&dir)
            .arg(format!(
                "-Zcodegen-backend={}",
                root.join("target/debug/forge_rustc.dll").display()
            ))
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--emit=obj",
                "-C",
                "panic=abort",
            ])
            .arg(source)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("无法被汇编器解析"), "{stderr}");
    }
}

const SOURCE: &str = r#"
#![no_std]
#![feature(asm_goto_with_outputs)]
#![allow(asm_sub_register)]
use core::arch::x86_64::__m128i;
// 字节约束和整数子视图仍执行真实机器指令，边界转换只改变有效位。
#[unsafe(no_mangle)]
pub extern "C" fn byte_step(mut x: u8) -> u8 {
    unsafe { core::arch::asm!("add {0}, 1", inout(reg_byte) x, options(pure, nomem, nostack)) };
    x
}
#[unsafe(no_mangle)]
pub extern "C" fn subregister(mut x: u32) -> u32 {
    unsafe { core::arch::asm!("add {0:e}, 1", inout(reg) x, options(pure, nomem, nostack)) };
    x
}
#[unsafe(no_mangle)]
pub extern "C" fn xmm_float(x: f64) -> f64 {
    let result;
    unsafe { core::arch::asm!("movsd {0}, {1}", lateout(xmm_reg) result, in(xmm_reg) x, options(pure, nomem, nostack, preserves_flags)) };
    result
}
#[unsafe(no_mangle)]
pub extern "C" fn xmm_bits(mut x: u64) -> u64 {
    unsafe { core::arch::asm!("movsd {0}, {0}", inout(xmm_reg) x, options(pure, nomem, nostack, preserves_flags)) };
    x
}
// stdarch SIMD对象进入寄存器并写回独立地址；保留常量时间库所需的SSE2机器语义。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn simd_mask(a: *const [u8;16], b: *const [u8;16], out: *mut [u8;16]) -> u32 {
    unsafe {
        let mut a: __m128i = core::mem::transmute(*a);
        let b: __m128i = core::mem::transmute(*b);
        let select: __m128i = core::mem::transmute([0x80u8;16]);
        core::arch::asm!("pcmpeqb {0}, {1}", inout(xmm_reg) a, in(xmm_reg) b, options(pure, nomem, nostack, preserves_flags));
        core::arch::asm!("pand {0}, {1}", inout(xmm_reg) a, in(xmm_reg) select, options(pure, nomem, nostack, preserves_flags));
        let mask: u32;
        core::arch::asm!("pmovmskb {mask:e}, {value}", mask=lateout(reg) mask, value=in(xmm_reg) a, options(pure, nomem, nostack, preserves_flags));
        *out=core::mem::transmute(a);
        mask
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn narrow(mut x: u16, y: u16) -> u64 {
    let z: u32;
    unsafe { core::arch::asm!("add {0}, {2}", "mov {1}, 4294967295", inout(reg) x, out(reg) z, in(reg) y) };
    ((x as u64) << 32) | z as u64
}
#[unsafe(no_mangle)]
pub extern "C" fn signed() -> i64 {
    let x: i16; unsafe { core::arch::asm!("mov {0}, 65535", out(reg) x) }; x as i64
}
#[repr(C)] pub struct Pair { pub x: u16, pub sentinel: u16, pub y: u32 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn adjacent(p: *mut Pair) {
    unsafe { core::arch::asm!("mov {0}, 65535", "mov {1}, 4294967295", out(reg) (*p).x, out(reg) (*p).y) };
}
#[unsafe(no_mangle)]
pub extern "C" fn pointer(mut p: *const u8) -> *const u8 {
    unsafe { core::arch::asm!("add {0}, 3", inout(reg) p) }; p
}
// 注释型模板仍是编译屏障；寄存器修饰符只在真实指令中决定拼写。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn comment_barrier(mut p: *const u32, mut x: u32) -> u64 {
    unsafe {
        core::arch::asm!("/*{0}*/", inout(reg) p);
        core::arch::asm!("/*{0:e}*/", inout(reg) x);
        core::arch::asm!("/* 多行\n块注释 */", "add/*中间*/ {0}, 1", inout(reg) x);
        ((x as u64) << 32) | *p as u64
    }
}
// 输出写回在进入 label 代码前完成；字段宽度不能变成寄存器宽度。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn label_outputs(p: *mut Pair, cond: u64) -> u64 {
    unsafe {
        core::arch::asm!(
            "mov {0}, 65535", "mov {1}, 41", "cmp {2}, 0", "jcc e, {3}", "add {0}, 3",
            out(reg) (*p).x, out(reg) (*p).y, in(reg) cond,
            label { return unsafe { ((*p).x as u64) + ((*p).y as u64) + 200 }; },
        );
        ((*p).x as u64) + ((*p).y as u64) + 100
    }
}
"#;

const DRIVER: &str = r#"
#[repr(C)] struct Pair { x: u16, sentinel: u16, y: u32 }
unsafe extern "C" {
    fn narrow(x: u16, y: u16) -> u64;
    fn signed() -> i64;
    fn adjacent(p: *mut Pair);
    fn pointer(p: *const u8) -> *const u8;
    fn comment_barrier(p: *const u32, x: u32) -> u64;
    fn label_outputs(p: *mut Pair, cond: u64) -> u64;
    fn byte_step(x: u8) -> u8;
    fn subregister(x: u32) -> u32;
    fn xmm_float(x: f64) -> f64;
    fn xmm_bits(x: u64) -> u64;
    fn simd_mask(a: *const [u8;16], b: *const [u8;16], out: *mut [u8;16]) -> u32;
}
fn main() {
    for x in [0u8, 1, 127, 254, 255] {
        assert_eq!(unsafe { byte_step(x) }, x.wrapping_add(1));
    }
    for x in [0u32, 1, 0x7fffffff, u32::MAX] {
        assert_eq!(unsafe { subregister(x) }, x.wrapping_add(1));
    }
    for bits in [0u64, 1, 0x8000000000000000, 0x7ff0000000000000, 0x7ff8000000000042, u64::MAX] {
        assert_eq!(unsafe { xmm_float(f64::from_bits(bits)) }.to_bits(), bits);
        assert_eq!(unsafe { xmm_bits(bits) }, bits);
    }
    for changed in 0..=16 {
        let a=[0x39u8;16];
        let mut b=a;
        b[..changed].fill(0x71);
        #[repr(C)] struct Output { before: [u8;16], value: [u8;16], after: [u8;16] }
        let mut out=Output { before: [0x12;16], value: [0x34;16], after: [0x56;16] };
        assert_eq!(unsafe { simd_mask(&a,&b,&mut out.value) }, (0xffffu32 << changed)&0xffff);
        for i in 0..16 { assert_eq!(out.value[i], if i < changed {0} else {0x80}); }
        assert_eq!(out.before,[0x12;16]);
        assert_eq!(out.after,[0x56;16]);
        // 输出与输入原位别名时，源值必须在写回前完整读入。
        let mut alias=a;
        let p=&mut alias as *mut [u8;16];
        assert_eq!(unsafe { simd_mask(p,&b,p) }, (0xffffu32 << changed)&0xffff);
        assert_eq!(alias,out.value);
    }
    for (x, y) in [(0, 0), (65535, 1), (32768, 32769), (123, 97)] {
        assert_eq!(unsafe { narrow(x, y) }, ((x.wrapping_add(y) as u64) << 32) | u32::MAX as u64);
    }
    assert_eq!(unsafe { signed() }, -1);
    let mut p = Pair { x: 0, sentinel: 0xabcd, y: 0 };
    unsafe { adjacent(&mut p) };
    assert_eq!((p.x, p.sentinel, p.y), (65535, 0xabcd, u32::MAX));
    let bytes = [1u8, 2, 3, 4, 5];
    assert_eq!(unsafe { pointer(bytes.as_ptr()) }, unsafe { bytes.as_ptr().add(3) });
    for x in [0u32, 17, u32::MAX] {
        let value=0x12345678u32;
        assert_eq!(unsafe { comment_barrier(&value,x) }, ((x.wrapping_add(1) as u64)<<32)|value as u64);
    }
    for cond in [0, 7] {
        p.x = 17; p.y = 19;
        let result = unsafe { label_outputs(&mut p, cond) };
        let x = if cond == 0 { 65535 } else { 2 };
        assert_eq!((p.x, p.sentinel, p.y), (x, 0xabcd, 41));
        assert_eq!(result, x as u64 + 41 + if cond == 0 { 200 } else { 100 });
    }
}
"#;
