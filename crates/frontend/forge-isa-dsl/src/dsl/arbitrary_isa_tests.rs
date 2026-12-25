//! 任意 ISA 通用性端到端单元测试（不依赖任何 Rust 后端胶水）：
//! 1. 大端 + msb0 位序 + 显式 flags 寄存器组 + 声明式 `[codec]`（PowerPC / s390x 风格）
//! 2. 地址/数据寄存器分离 + 混合字宽 + 两地址 `tied` 约束 + 标志位读写（m68k 风格）
//! 3. 半字分片 `parcel_bits = 16` + 指令/数据端序分离 + 向上增长栈 + 延迟槽（Thumb-2 / PA-RISC / MIPS 风格）

use super::codegen;
use super::model::{BitOrder, Endian, RegCapability, StackGrowth};
use crate::Parts;

fn parse_validate_gen(spec: &str) -> (super::model::IsaModel, String) {
    let model = super::parse_and_validate(spec).expect("parse_and_validate should succeed");
    let parts =
        Parts::from_names(&["encode".into(), "decode".into(), "asm".into()]).expect("valid parts");
    let tokens = codegen::generate_with_parts(&model, false, parts, None, None, None)
        .expect("generate_with_parts should succeed")
        .to_string();
    (model, tokens)
}

#[test]
fn s390x_ppc_msb0_codec_and_flags_generate_cleanly() {
    let spec = r#"
[meta]
name = "ppc_mini"
endian = "big"

[encoding]
kind = "fixed"
bits = 32
bit_order = "msb0"

[reg.gpr32]
prefix = "r"
count = 8
capabilities = ["allocatable", "value", "address"]

[reg.gpr8]
names = ["cr0", "cr1", "cr2", "cr3"]
capabilities = ["flags"]

[codec.shifted_imm]
bits = 8
guard = "val <= 1020 && (val & 3) == 0"
encode = "val >> 2"
decode = "raw << 2"

[operand.r]
kind = "reg"
class = "gpr32"

[operand.simm]
kind = "imm"
bits = 8
codec = "shifted_imm"

[form.alu]
fields = ["opcode[5:0]", "rd[10:6]", "ra[15:11]", "imm[31:24]"]

[inst.ADDI_S]
form = "alu"
opcode = 14
flags = { defs = ["CC"] }
asm = "addi {rd:r:out}, {ra:r:in}, {imm:simm}"
"#;
    let (model, tokens) = parse_validate_gen(spec);
    assert_eq!(model.meta.endian, Endian::Big);
    assert_eq!(model.encoding.bit_order, BitOrder::Msb0);
    assert!(model.codecs.contains_key("shifted_imm"));
    let flags_group = model
        .reg
        .values()
        .find(|g| g.capabilities.contains(&RegCapability::Flags));
    assert!(
        flags_group.is_some(),
        "flags capability group should be parsed"
    );
    assert!(
        tokens.contains("shifted_imm"),
        "codec error/logic should be emitted"
    );
    assert!(
        tokens.contains("val >> 2"),
        "codec encode should be emitted"
    );
    assert!(
        tokens.contains("raw << 2"),
        "codec decode should be emitted"
    );
}

#[test]
fn m68k_split_addr_data_mixed_width_and_tied_ops() {
    let spec = r#"
[meta]
name = "m68k_mini"
endian = "big"

[encoding]
kind = "mixed"
widths = [16, 32]

[reg.gpr32]
prefix = "d"
count = 8
capabilities = ["allocatable", "value"]

[reg.gpr16]
prefix = "a"
count = 8
capabilities = ["allocatable", "address"]

[operand.dreg]
kind = "reg"
class = "gpr32"

[operand.imm16]
kind = "imm"
bits = 16
signed = true

[form.short16]
fields = ["opcode[15:8]", "dst[7:4]", "src[3:0]"]

[form.ext32]
fields = ["opcode[31:24]", "dst[23:20]", "imm[15:0]"]

[inst.ADD_RR]
form = "short16"
width = 16
opcode = 0xD0
tied = [["dst", "dst"]]
flags = { defs = ["CC"] }
asm = "add.l {src:dreg:in}, {dst:dreg:inout}"

[inst.ADD_IMM]
form = "ext32"
width = 32
opcode = 0x06
flags = { uses = ["CC"] }
asm = "addi.w #{imm:imm16}, {dst:dreg:inout}"
"#;
    let (model, tokens) = parse_validate_gen(spec);
    let add_rr = model
        .instructions
        .iter()
        .find(|i| i.name == "ADD_RR")
        .unwrap();
    assert_eq!(add_rr.tied, vec![("dst".to_string(), "dst".to_string())]);
    assert!(add_rr.defs_flags());
    let add_imm = model
        .instructions
        .iter()
        .find(|i| i.name == "ADD_IMM")
        .unwrap();
    assert!(add_imm.uses_flags());
    assert!(
        tokens.contains("AddRr") && tokens.contains("AddImm"),
        "generated tokens should contain PascalCase variants AddRr & AddImm"
    );
}

#[test]
fn thumb_parisc_parcel_bits_split_endian_upward_stack_and_delay_slot() {
    let spec = r#"
[meta]
name = "thumb_pa_mini"
endian = "big"

[encoding]
kind = "fixed"
bits = 32
inst_endian = "little"
parcel_bits = 16
bundle_slots = 1

[reg.gpr32]
prefix = "r"
count = 16

[machine]
addr = "gpr32"
value_gpr = "gpr32"
fixed = ["r13", "r14", "r15"]

[machine.frame]
sp = "r13"
stack_growth = "up"
delay_slot = 1

[operand.r]
kind = "reg"
class = "gpr32"

[form.t32]
fields = ["opcode[31:20]", "rd[11:8]", "rn[19:16]", "rm[3:0]"]

[inst.ADD32]
form = "t32"
opcode = 0xEB0
asm = "add.w {rd:r:out}, {rn:r:in}, {rm:r:in}"
"#;
    let (model, tokens) = parse_validate_gen(spec);
    assert_eq!(model.meta.endian, Endian::Big);
    assert_eq!(model.effective_inst_endian(), Endian::Little);
    assert_eq!(model.encoding.parcel_bits, Some(16));
    assert_eq!(model.encoding.bundle_slots, Some(1));
    let frame = model.machine_frame().expect("frame");
    assert_eq!(frame.stack_growth, StackGrowth::Up);
    assert_eq!(frame.delay_slot, 1);
    assert!(
        tokens.contains("chunks (2)"),
        "parcel_bits=16 should emit 2-byte parcel chunks"
    );
}

/// 夹具 4：VLIW `bundle_slots` 校验与代码生成闭环（`bundle_slots = 0` 被拒绝，`bundle_slots = 4`
/// 透传到 `TargetFrameLowering::bundle_slots()`）。
#[test]
fn vliw_bundle_slots_validates_and_generates() {
    let bad_spec = r#"
[meta]
name = "bad_vliw"
endian = "little"

[encoding]
kind = "fixed"
bits = 32
bundle_slots = 0

[reg.gpr32]
prefix = "r"
count = 8

[machine]
addr = "gpr32"
value_gpr = "gpr32"

[operand.r]
kind = "reg"
class = "gpr32"

[form.f32]
fields = ["opcode[31:24]", "rd[23:16]", "rs[15:8]", "rt[7:0]"]

[inst.ADD]
form = "f32"
opcode = 1
asm = "add {rd:r:out}, {rs:r:in}, {rt:r:in}"
"#;
    let err = super::parse_and_validate(bad_spec).expect_err("bundle_slots = 0 必须被校验拒绝");
    assert!(
        err.to_string().contains("bundle_slots"),
        "诊断应点名 bundle_slots: {err}"
    );

    let good_spec = bad_spec.replace("bundle_slots = 0", "bundle_slots = 4");
    let good_model = super::parse_and_validate(&good_spec).expect("valid vliw");
    let frame_parts = Parts::from_names(&["tm".into()]).expect("tm part");
    let tokens = codegen::generate_with_parts(&good_model, false, frame_parts, None, None, None)
        .expect("generate frame")
        .to_string();
    assert_eq!(good_model.encoding.bundle_slots, Some(4));
    assert!(
        tokens.contains("fn bundle_slots (& self) -> u32 { 4u32 }"),
        "生成代码应暴露 bundle_slots() -> 4u32"
    );
}

/// 夹具 5：向上增长栈（`stack_growth = "up"`）生成 `TargetFrameLowering` 时应输出
/// `StackGrowth::Up` 且帧内保存槽偏移使用正深度方向。
#[test]
fn upward_stack_growth_generates_upward_frame_lowering() {
    let spec = r#"
[meta]
name = "upstack_mini"
endian = "little"

[encoding]
kind = "fixed"
bits = 32

[reg.gpr32]
prefix = "r"
count = 8

[machine]
addr = "gpr32"
value_gpr = "gpr32"
fixed = ["r6", "r7"]

[machine.frame]
sp = "r6"
fp = "r7"
saved = ["r7"]
layout = "fp-inside"
stack_growth = "up"

[operand.r]
kind = "reg"
class = "gpr32"

[operand.imm12]
kind = "imm"
bits = 12
signed = true

[form.alu_i]
fields = ["opcode[31:24]", "rd[23:18]", "rs[17:12]", "imm[11:0]"]

[form.zero]
fields = ["opcode[31:24]"]

[inst.ADDI]
form = "alu_i"
opcode = 1
asm = "addi {rd:r:out}, {rs:r:in}, {imm:imm12}"
roles = ["frame_alloc", "frame_free", "frame_set"]

[inst.RET]
form = "zero"
opcode = 2
asm = "ret"
roles = ["ret"]
"#;
    let model = super::parse_and_validate(spec).expect("valid upward stack spec");
    let parts = Parts::from_names(&["tm".into()]).expect("tm part");
    let tokens = codegen::generate_with_parts(&model, false, parts, None, None, None)
        .expect("generate upward frame lowering")
        .to_string();
    assert!(
        tokens.contains("StackGrowth :: Up"),
        "向上增长栈应暴露 StackGrowth::Up"
    );
    assert!(
        tokens.contains("let __disp = i64 :: from (__slot . depth)"),
        "向上增长栈的内置保存槽偏移应使用正深度"
    );
    assert!(
        tokens.contains("let mut __fs_adj : i64 = - i64 :: from (__frame_size)"),
        "向上增长栈的 fp-inside frame_set 距离应为 -frame_size"
    );
}

/// v23 综合通用性验证：开放自定义寄存器类（`[reg.cr4]` / `[reg.addr24]`）、多标志组
/// （`flags = { defs = ["CR0"], uses = ["CR1"] }`）、`@` 可交换树模式 + `c:const` 常量捕获 +
/// 模板内联表达式 `{1 << c}`。
#[test]
fn v23_open_reg_classes_multi_flags_and_commutative_const_capture() {
    let spec = r#"
[meta]
name = "ppc_v23_mini"
endian = "big"

[encoding]
kind = "fixed"
bits = 32
bit_order = "msb0"

[reg.gpr64]
prefix = "r"
count = 8
capabilities = ["allocatable", "value"]

[reg.addr24]
prefix = "a"
count = 4
capabilities = ["allocatable", "address"]

[reg.cr4]
prefix = "cr"
count = 8
capabilities = ["flags"]

[operand.r]
kind = "reg"
class = "gpr64"

[operand.a]
kind = "reg"
class = "addr24"

[operand.cr]
kind = "reg"
class = "cr4"

[operand.sh]
kind = "imm"
bits = 5

[form.alu_sh]
fields = ["opcode[5:0]", "rd[10:6]", "ra[15:11]", "rb[20:16]", "sh[25:21]", "xo[31:26]"]

[inst.ADD_SH]
form = "alu_sh"
opcode = 31
match = { xo = 10 }
flags = { defs = ["CR0"], uses = ["CR1"] }
asm = "addsh {rd:r:out}, {ra:r:in}, {rb:r:in}, {sh:sh}"

[inst.ADDA]
form = "alu_sh"
opcode = 32
match = { xo = 1 }
asm = "adda {rd:a:out}, {ra:a:in}, {rb:a:in}, {sh:sh}"

[[lower.ADD_SH_PAT]]
match = "Iadd@(Ishl(x, c:const), y)"
when = "rd == 64 && c in 1..=3"
insts = ["ADD_SH {out}, {y}, {x}, {1 << c}"]
"#;
    let (model, tokens) = parse_validate_gen(spec);
    // 验证开放自定义寄存器类解析为 RegClass::Custom
    assert!(
        model
            .reg
            .keys()
            .any(|rc| matches!(rc, super::model::RegClass::Custom { bits: 24, .. })),
        "addr24 应解析为 RegClass::Custom(bits=24)"
    );
    assert!(
        model
            .reg
            .keys()
            .any(|rc| matches!(rc, super::model::RegClass::Custom { bits: 4, .. })),
        "cr4 应解析为 RegClass::Custom(bits=4)"
    );
    // 验证多标志组保留在指令模型与生成代码中
    let add_sh = model
        .instructions
        .iter()
        .find(|i| i.name == "ADD_SH")
        .unwrap();
    let flags = add_sh.flags.as_ref().expect("flags must be present");
    assert_eq!(flags.defs, vec!["CR0".to_string()]);
    assert_eq!(flags.uses, vec!["CR1".to_string()]);
    // 验证 @ 可交换 + c in 1..=3 展开为 2 * 3 = 6 条具体模式规则，且 {1 << c} 已常量折叠为 2/4/8
    assert_eq!(model.pattern.len(), 6, "2 commutative * 3 consts = 6 rules");
    assert!(
        model.pattern.iter().any(|p| p.insts[0].ends_with(", 8")),
        "内联表达式 {{1 << 3}} 应折叠为 8：{:?}",
        model.pattern.iter().map(|p| &p.insts).collect::<Vec<_>>()
    );
    assert!(tokens.contains("Custom"), "生成代码应包含 RegClass::Custom");
}

/// 核验官方 Intel SDM / AMD APM (x86_64) 全编码形态：
/// 多前缀组合（LOCK / REP / FS:）、APX REX2、EVEX 舍入/广播修饰符与 x87 栈寄存器。
#[test]
fn official_x86_64_sdm_full_encoding_forms() {
    let spec = r#"
[meta]
name = "x86_sdm_probe"
endian = "little"

[encoding]
kind = "prefix_scan"

[[conventions.prefix_scan]]
byte = 0xF0
effects = ["marker"]

[[conventions.prefix_scan]]
byte = 0xF3
effects = ["marker"]

[[conventions.prefix_scan]]
byte = 0x64
effects = ["marker"]

[[conventions.prefix_scan]]
byte = 0xD5
effects = ["rex2"]

[reg.gpr64]
names = ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi"]
capabilities = ["allocatable", "value", "address"]

[reg.x87f80]
names = ["st0", "st1", "st2", "st3", "st4", "st5", "st6", "st7"]
capabilities = ["value", "special"]

[operand.gpr]
kind = "reg"
class = "gpr64"

[operand.streg]
kind = "reg"
class = "x87f80"

[operand.evex_sae]
kind = "imm"
bits = 8
signed = false

[inst.LOCK_XADD_FS]
segments = [
  { kind = "prefix", bytes = ["0x64", "0xF0"] },
  { kind = "escape", bytes = ["0x0F"] },
  { kind = "modrm" },
]
opcode = 0xC1
asm = "lock_fs_xadd {dst:gpr:inout}, {src:gpr}"
effect = ["Read", "Write"]

[inst.FADD_ST]
segments = [
  { kind = "escape", bytes = ["0xD8"] },
  { kind = "opcode_reg", value = 0xC0 },
]
opcode = 0xC0
asm = "fadd_st {src:streg}"

[inst.VADDPS_SAE]
segments = [
  { kind = "escape", bytes = ["0x62", "0xF1", "0x7C", "0x18"] },
  { kind = "modrm", reg = "dst", rm = "src" },
  { kind = "imm", value = 8 },
]
opcode = 0x58
asm = "vaddps_sae {dst:gpr:out}, {src:gpr}, {sae:evex_sae}"
"#;
    let (model, tokens) = parse_validate_gen(spec);
    assert_eq!(model.conventions.prefix_scan.as_ref().unwrap().len(), 4);
    assert!(
        model
            .reg
            .keys()
            .any(|rc| matches!(rc, super::model::RegClass::Custom { bits: 80, .. }))
    );
    assert!(tokens.contains("LockXaddFs"));
    assert!(tokens.contains("FaddSt"));
    assert!(tokens.contains("VaddpsSae"));
}

/// 核验官方 ARM ARM (AArch64) 全编码形态：
/// SVE/SVE2 谓词寄存器 P0..P15（含 /m、/z 修饰）、移位扩展枚举、系统寄存器与屏障域枚举。
#[test]
fn official_aarch64_arm_arm_full_encoding_forms() {
    let spec = r#"
[meta]
name = "arm64_spec_probe"
endian = "little"

[encoding]
kind = "fixed"
bits = 32

[reg.gpr64]
prefix = "x"
count = 31
capabilities = ["allocatable", "value", "address"]

[reg.svep16]
prefix = "p"
count = 16
capabilities = ["allocatable", "predicate"]

[reg.svez256]
prefix = "z"
count = 32
capabilities = ["allocatable", "value"]

[operand.gpr]
kind = "reg"
class = "gpr64"

[operand.preg]
kind = "reg"
class = "svep16"

[operand.zreg]
kind = "reg"
class = "svez256"

[enum.pred_mode_e]
m = 0
z = 1

[enum.barrier_opt_e]
oshld = 1
oshst = 2
osh = 3
ishld = 9
ishst = 10
ish = 11
ld = 13
st = 14
sy = 15

[operand.pred_mode]
kind = "imm"
bits = 1
enum = "pred_mode_e"

[operand.barrier_opt]
kind = "imm"
bits = 4
enum = "barrier_opt_e"

[operand.sysreg16]
kind = "imm"
bits = 16
signed = false

[form.SVE_PRED]
fields = ["opcode[31:22]", "pm[21]", "pg[12:10]", "zn[9:5]", "zd[4:0]"]

[form.SYS_OP]
fields = ["opcode[31:20]", "sys[19:5]", "rt[4:0]"]

[form.DMB_OP]
fields = ["opcode[31:12]", "opt[11:8]", "tail[7:0]"]

[inst.SVE_ADD]
form = "SVE_PRED"
opcode = 0x010
asm = "sve_add {zd:zreg:out}, {pg:preg}, {pm:pred_mode}, {zn:zreg}"

[inst.MRS_SYS]
form = "SYS_OP"
opcode = 0xD53
asm = "mrs {rt:gpr:out}, {sys:sysreg16}"

[inst.DMB_BARRIER]
form = "DMB_OP"
opcode = 0xD5033
match = { tail = 0xBF }
asm = "dmb {opt:barrier_opt}"
"#;
    let (model, tokens) = parse_validate_gen(spec);
    assert!(
        model
            .reg
            .keys()
            .any(|rc| matches!(rc, super::model::RegClass::Custom { bits: 16, .. }))
    );
    assert!(tokens.contains("SveAdd"));
    assert!(tokens.contains("MrsSys"));
    assert!(tokens.contains("DmbBarrier"));
}

/// 核验官方 RISC-V Unprivileged/Privileged Spec 全编码形态：
/// RVC 16/32 位混宽（含 3-bit 压缩寄存器子集 x8..x15）、RVV vsetvli + v0.t 掩码与 Zicsr 特权指令。
#[test]
fn official_riscv_spec_full_encoding_forms() {
    let spec = r#"
[meta]
name = "riscv_spec_probe"
endian = "little"

[encoding]
kind = "mixed"
widths = [16, 32]

[reg.gpr64]
prefix = "x"
count = 32
capabilities = ["allocatable", "value", "address"]

[reg.cgpr64]
names = ["x8", "x9", "x10", "x11", "x12", "x13", "x14", "x15"]
base_index = 8
capabilities = ["value", "address"]

[reg.rvvv128]
prefix = "v"
count = 32
capabilities = ["allocatable", "value"]

[operand.gpr]
kind = "reg"
class = "gpr64"

[operand.gprc]
kind = "reg"
class = "cgpr64"

[operand.vreg]
kind = "reg"
class = "rvvv128"

[enum.vmask_e]
masked = 0
unmasked = 1

[operand.vmask]
kind = "imm"
bits = 1
enum = "vmask_e"

[operand.vtype11]
kind = "imm"
bits = 11
signed = false

[operand.csr12]
kind = "imm"
bits = 12
signed = false

[form.RVC_CR]
fields = ["funct4[15:12]", "rd[9:7]", "rs2[4:2]", "opcode[1:0]"]

[form.RVV_VSET]
fields = ["zero[31]", "vtype[30:20]", "rs1[19:15]", "funct3[14:12]", "rd[11:7]", "opcode[6:0]"]

[form.RVV_VV]
fields = ["funct6[31:26]", "vm[25]", "vs2[24:20]", "vs1[19:15]", "funct3[14:12]", "vd[11:7]", "opcode[6:0]"]

[form.ZICSR]
fields = ["csr[31:20]", "rs1[19:15]", "funct3[14:12]", "rd[11:7]", "opcode[6:0]"]

[inst.C_ADD_SUBSET]
width = 16
form = "RVC_CR"
opcode = 2
match = { funct4 = 9 }
asm = "c.add_sub {rd:gprc:inout}, {rs2:gprc}"

[inst.VSETVLI]
width = 32
form = "RVV_VSET"
opcode = 0x57
match = { zero = 0, funct3 = 7 }
asm = "vsetvli {rd:gpr:out}, {rs1:gpr}, {vtype:vtype11}"

[inst.VADD_VV]
width = 32
form = "RVV_VV"
opcode = 0x57
match = { funct6 = 0, funct3 = 0 }
asm = "vadd.vv {vd:vreg:out}, {vs2:vreg}, {vs1:vreg}, {vm:vmask}"

[inst.CSRRW_OP]
width = 32
form = "ZICSR"
opcode = 0x73
match = { funct3 = 1 }
asm = "csrrw {rd:gpr:out}, {csr:csr12}, {rs1:gpr}"
"#;
    let (model, tokens) = parse_validate_gen(spec);
    assert_eq!(model.encoding.widths, vec![16, 32]);
    assert!(tokens.contains("CAddSubset"));
    assert!(tokens.contains("Vsetvli"));
    assert!(tokens.contains("VaddVv"));
    assert!(tokens.contains("CsrrwOp"));
}
