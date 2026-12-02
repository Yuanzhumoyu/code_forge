//! AArch64 镜像模型与真实执行用例；执行缺测使用共享协议。
use super::*;
use code_forge::backend::CompiledFunction;

fn compiled_const(w0_imm: u32) -> CompiledFunction {
    // movz w0, #imm（op9 W 基 0xA5<<23=0x52800000 | imm<<5）
    let movz = (0xA5u32 << 23) | ((w0_imm & 0xFFFF) << 5);
    // ret
    let ret = 0xD65F03C0u32;
    let mut code = Vec::new();
    code.extend_from_slice(&movz.to_le_bytes());
    code.extend_from_slice(&ret.to_le_bytes());
    CompiledFunction {
        target: super::super::artifact::target(
            "arm64",
            code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
            &[32, 64],
        ),
        alignment: 4,
        code,
        relocations: vec![],
        code_size: 8,
        line_entries: vec![],
        cfi: None,
        stack_objects: Vec::new(),
    }
}

#[test]
fn stack_follows_large_code_and_data_image() {
    // 超过旧栈顶的代码、超过一页的全局数据都必须位于栈底之前。
    for code_bytes in [8, 700_000] {
        let mut cf = compiled_const(42);
        cf.code.resize(code_bytes, 0);
        cf.code_size = code_bytes;
        let raw = [(0, cf)];
        let input =
            ImageInput::code(&raw, Some(&code_forge::backend::arm64::RelocPatcherImpl)).unwrap();
        let raw_elf = build_elf(&input, Entry::Code(0), &[], false, ResultKind::Integer).unwrap();
        let source = format!(
            "@data = global [{} x i8] zeroinitializer\ndefine i64 @main() {{ entry: ret i64 42 }}",
            code_bytes + 8193
        );
        let module = code_forge::ir::text::parse_module(&source).unwrap();
        let compiled = code_forge::backend::CompileSession::new(
            code_forge::backend::arm64::TargetMachine::new(),
        )
        .compile_module(&module)
        .unwrap();
        let input = ImageInput::compiled(&[&compiled]).unwrap();
        let data_elf = build_elf(
            &input,
            Entry::Named {
                module: 0,
                name: "main",
            },
            &[],
            false,
            ResultKind::Integer,
        )
        .unwrap();
        for elf in [raw_elf, data_elf] {
            let mut stack = 0u64;
            for hw in 0..4 {
                let at = 0x1000 + hw * 4;
                let word = u32::from_le_bytes(elf[at..at + 4].try_into().unwrap());
                stack |= u64::from((word >> 5) & 0xFFFF) << (hw * 16);
            }
            assert_eq!(stack % 16, 0);
            let count = u16::from_le_bytes(elf[56..58].try_into().unwrap()) as usize;
            let ph = 64 + 56 * (count - 1); // 最后一个实际程序头；裸代码与完整数据均核对。
            let start = u64::from_le_bytes(elf[ph + 16..ph + 24].try_into().unwrap());
            let size = u64::from_le_bytes(elf[ph + 40..ph + 48].try_into().unwrap());
            assert!(stack - STACK_BYTES >= start + size);
            assert!(stack <= ENTRY + RAM_MIB * 1024 * 1024);
        }
    }
}

#[test]
fn qemu_aarch64_stack_does_not_overwrite_large_function() {
    crate::exec::evidence::with_tool(
        "qemu_aarch64_stack_does_not_overwrite_large_function",
        "qemu-system-aarch64",
        qemu_aarch64_path(),
        || {
            let mut cf = compiled_const(42);
            let mut code = Vec::new();
            w(&mut code, 0xA9BF7BFD); // stp x29,x30,[sp,#-16]!
            // 旧固定栈写入会落进随后执行的 NOP 区，覆盖成保存的寄存器值。
            for _ in 0..175_000 {
                w(&mut code, 0xD503201F);
            }
            w(&mut code, 0x52800540); // mov w0,#42
            w(&mut code, 0xA8C17BFD); // ldp x29,x30,[sp],#16
            w(&mut code, 0xD65F03C0); // ret
            cf.code_size = code.len();
            cf.code = code;
            assert_eq!(exec_aarch64_single_code(&cf, &[]).unwrap(), 42);
        },
    );
}

#[test]
fn qemu_aarch64_exec_returns_const() {
    crate::exec::evidence::with_tool(
        "qemu_aarch64_exec_returns_const",
        "qemu-system-aarch64",
        qemu_aarch64_path(),
        || {
            let cf = compiled_const(42);
            let r =
                exec_aarch64_single_code(&cf, &[]).unwrap_or_else(|e| panic!("exec_aarch64: {e}"));
            assert_eq!(r, 42, "got {r}");
        },
    );
}

/// P3① 大立即数（完整编译链 + QEMU 真执行）：
/// return 0x12345678 (i32) → W 序列 movz w,hw1 + movk w,hw0。
/// 完整检查寄存器值：0x12345678 > imm16u 单条域，
/// 必须走多序列（MOVZW1+MOVKW）。
#[test]
fn qemu_aarch64_exec_large_const_i32() {
    crate::exec::evidence::with_tool(
        "qemu_aarch64_exec_large_const_i32",
        "qemu-system-aarch64",
        qemu_aarch64_path(),
        || {
            use code_forge::backend::CompileSession;
            use code_forge::backend::arm64::TargetMachine;
            use code_forge::prelude::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};
            let sig = FunctionSignature::new(&[], &[TypeId::I32]);
            let mut b = FunctionBuilder::new("ret_0x12345678", TypeContext::new(), sig);
            b.create_block_here();
            let c = b.constant(0x1234_5678i32);
            b.ret(&[c]);
            let func = b.finish().expect("build");
            let compiled = CompileSession::new(TargetMachine::new())
                .compile(&func)
                .expect("compile");
            let r = exec_aarch64(&compiled, &[]).unwrap_or_else(|e| panic!("exec_aarch64: {e}"));
            assert_eq!(r, 0x1234_5678, "应保留完整 i32 常量；got {r:#x}");
        },
    );
}

/// i64 负大值：return -1_000_000_007 → X 序列 movz(hw3)+movk(hw2/1/0)
/// 构造完整两补码位型 0xFFFF_FFFF_C465_35F9。
#[test]
fn qemu_aarch64_exec_large_const_i64_neg() {
    crate::exec::evidence::with_tool(
        "qemu_aarch64_exec_large_const_i64_neg",
        "qemu-system-aarch64",
        qemu_aarch64_path(),
        || {
            use code_forge::backend::CompileSession;
            use code_forge::backend::arm64::TargetMachine;
            use code_forge::prelude::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};
            let sig = FunctionSignature::new(&[], &[TypeId::I64]);
            let mut b = FunctionBuilder::new("ret_neg1b", TypeContext::new(), sig);
            b.create_block_here();
            let c = b.constant(-1_000_000_007i64);
            b.ret(&[c]);
            let func = b.finish().expect("build");
            let compiled = CompileSession::new(TargetMachine::new())
                .compile(&func)
                .expect("compile");
            let r = exec_aarch64(&compiled, &[]).unwrap_or_else(|e| panic!("exec_aarch64: {e}"));
            assert_eq!(
                r,
                (-1_000_000_007i64) as u64,
                "应保留完整 i64 负值；got {r:#x}"
            );
        },
    );
}

/// 构建多块 if/else + phi merge 函数（P3②：跨块分支/跳转/多 return
/// block + 统一尾声经 epilogue_label）。cond=true → then 翼 40、
/// cond=false → else 翼 2；end 块 phi 参数承载两翼值。
fn compile_if_else(cond: bool) -> code_forge::backend::CompiledArtifact {
    use code_forge::backend::CompileSession;
    use code_forge::backend::arm64::TargetMachine;
    use code_forge::prelude::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};
    let sig = FunctionSignature::new(&[], &[TypeId::I32]);
    let mut b = FunctionBuilder::new("ifelse", TypeContext::new(), sig);
    let entry = b.create_block();
    let then = b.create_block();
    let els = b.create_block();
    let (end, phi) = b.create_block_with_params(&[(TypeId::I32, "phi")]);
    b.switch_to_block(entry);
    let c = b.const_bool(cond);
    b.branch(c, then, &[], els, &[]);
    b.switch_to_block(then);
    let v1 = b.constant(40i32);
    b.jump(end, &[v1]);
    b.switch_to_block(els);
    let v2 = b.constant(2i32);
    b.jump(end, &[v2]);
    b.switch_to_block(end);
    let z = b.constant(0i32);
    let r = b.iadd(phi[0], z);
    b.ret(&[r]);
    let func = b.finish().expect("build");
    CompileSession::new(TargetMachine::new())
        .compile(&func)
        .expect("compile")
}

/// P3② 端到端：B（imm26）+ CBZ（imm19）label 槽跨块分支 + 多 return
/// block 经统一尾声（epilogue_label=true）——reloc patcher 位段重排
/// 后 QEMU 真执行验证控制流。
#[test]
fn qemu_aarch64_exec_multi_block_if_else() {
    crate::exec::evidence::with_tool(
        "qemu_aarch64_exec_multi_block_if_else",
        "qemu-system-aarch64",
        qemu_aarch64_path(),
        || {
            // cond=true → then 翼 40
            let cf = compile_if_else(true);
            let r = exec_aarch64(&cf, &[]).unwrap_or_else(|e| panic!("exec_aarch64: {e}"));
            assert_eq!(r, 40, "if(true) 应走 then 翼返回 40；got {r:#x}");
            // cond=false → else 翼 2
            let cf2 = compile_if_else(false);
            let r2 = exec_aarch64(&cf2, &[]).unwrap_or_else(|e| panic!("exec_aarch64: {e}"));
            assert_eq!(r2, 2, "if(false) 应走 else 翼返回 2；got {r2:#x}");
        },
    );
}

/// **P3 执行级：函数间 `Call`（v27 M6-97）**。`add(a,b)` 与 `main = add(20,22)`
/// 分别编译，模块级 ELF 布局 + Function 重定位回填后交给 QEMU 真执行。
/// 这是 arm64 `[inst.BL]` 拿到 `roles=["call"]` 后的端到端验收：寄存器实参
/// （x0/x1）、寄存器返回（x0）、BL 的 imm26 相对位移全部走真实机器码。
#[test]
fn qemu_aarch64_exec_direct_call() {
    crate::exec::evidence::with_tool(
        "qemu_aarch64_exec_direct_call",
        "qemu-system-aarch64",
        qemu_aarch64_path(),
        || {
            use code_forge::backend::CompileSession;
            use code_forge::backend::arm64::TargetMachine;
            use code_forge::prelude::{
                FuncRef, FunctionBuilder, FunctionSignature, TypeContext, TypeId,
            };
            // add(a, b) = a + b
            let mut b = FunctionBuilder::new(
                "add",
                TypeContext::new(),
                FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]),
            );
            let (e, ps) = b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
            b.switch_to_block(e);
            let s = b.iadd(ps[0], ps[1]);
            b.ret(&[s]);
            let add = b.finish().expect("add");
            // main() = add(20, 22)
            let mut b = FunctionBuilder::new(
                "main",
                TypeContext::new(),
                FunctionSignature::new(&[], &[TypeId::I64]),
            );
            b.create_block_here();
            let x = b.constant(20i64);
            let y = b.constant(22i64);
            let r = b.call(FuncRef::new(0), &[x, y], &[TypeId::I64])[0];
            b.ret(&[r]);
            let main = b.finish().expect("main");

            let mut module = code_forge::ir::Module::new();
            module.add_function(add);
            module.add_function(main);
            let compiled = CompileSession::new(TargetMachine::new())
                .compile_module(&module)
                .unwrap();
            assert!(
                !compiled.function("main").unwrap().relocations.is_empty(),
                "caller 应带 Function 重定位（BL 的 imm26 由夹具回填）"
            );
            let r = exec_aarch64_module(&compiled, "main", &[])
                .unwrap_or_else(|e| panic!("exec_aarch64_module: {e}"));
            assert_eq!(r, 42, "add(20,22) 应返回 42；got {r:#x}");
        },
    );
}

/// **P3 执行级：带栈实参的 `Call`（v27 M6-97）**。AAPCS64 前 8 个整型实参走
/// x0..x7，第 9 个起走调用者栈；`main = sum9(1..9) = 45`。这条同时验证
/// 调用点栈实参区与 `@move_args` 的栈形参收参（两侧独立布局）。
#[test]
fn qemu_aarch64_exec_call_with_stack_args() {
    crate::exec::evidence::with_tool(
        "qemu_aarch64_exec_call_with_stack_args",
        "qemu-system-aarch64",
        qemu_aarch64_path(),
        || {
            use code_forge::backend::CompileSession;
            use code_forge::backend::arm64::TargetMachine;
            use code_forge::prelude::{
                FuncRef, FunctionBuilder, FunctionSignature, TypeContext, TypeId,
            };
            let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
            let params: Vec<(TypeId, &str)> = names.iter().map(|n| (TypeId::I64, *n)).collect();
            let mut b = FunctionBuilder::new(
                "sum9",
                TypeContext::new(),
                FunctionSignature::new(&params, &[TypeId::I64]),
            );
            let (e, ps) = b.create_block_with_params(&params);
            b.switch_to_block(e);
            let mut acc = ps[0];
            for p in &ps[1..] {
                acc = b.iadd(acc, *p);
            }
            b.ret(&[acc]);
            let sum9 = b.finish().expect("sum9");
            // main() = sum9(1..=9) = 45
            let mut b = FunctionBuilder::new(
                "main",
                TypeContext::new(),
                FunctionSignature::new(&[], &[TypeId::I64]),
            );
            b.create_block_here();
            let args: Vec<_> = (1..=9).map(|v| b.constant(v as i64)).collect();
            let r = b.call(FuncRef::new(0), &args, &[TypeId::I64])[0];
            b.ret(&[r]);
            let main = b.finish().expect("main");

            let mut module = code_forge::ir::Module::new();
            module.add_function(sum9);
            module.add_function(main);
            let compiled = CompileSession::new(TargetMachine::new())
                .compile_module(&module)
                .unwrap();
            let r = exec_aarch64_module(&compiled, "main", &[])
                .unwrap_or_else(|e| panic!("exec_aarch64_module: {e}"));
            assert_eq!(r, 45, "sum9(1..9) 应返回 45；got {r:#x}");
        },
    );
}

/// **NEON f32x4 端到端真执行**（v27 KD-05）：`Vbroadcast`（splat）
/// + `Vinsert` 组 lane + `Vadd`/`Vsub`/`Vmul`/`Vdiv` + `Vextract`（f32 lane）。
///
/// 为什么必须有这一档：M6-134..138 的降级守卫只钉"落到哪条指令 + 编码字节"，
/// 而 `Vbroadcast` 的**源寄存器堆**选错（f32 标量在 FPR 值类里，规则却发
/// `dup vD.4s, wN` 读 GPR）只有真跑才暴露——实测端到端 splat 全零。
/// 这里把 4 个 lane 折成 `l0*1000 + l1*100 + l2*10 + l3 = 11233`，
/// 任何一个 lane/运算/提取错位都会改变这个数。
#[test]
fn qemu_aarch64_exec_neon_f32x4_splat_arith() {
    crate::exec::evidence::with_tool(
        "qemu_aarch64_exec_neon_f32x4_splat_arith",
        "qemu-system-aarch64",
        qemu_aarch64_path(),
        || {
            use code_forge::backend::CompileSession;
            use code_forge::backend::arm64::TargetMachine;
            use code_forge::prelude::*;

            let f32c = |b: &mut FunctionBuilder, v: f32| b.const_float(v.to_bits(), TypeId::F32);
            let mut b = FunctionBuilder::new(
                "neon_f32x4",
                TypeContext::new(),
                FunctionSignature::new(&[], &[TypeId::I32]),
            );
            b.create_block_here();
            let vt = b.type_ctx().vector_ty(TypeId::F32, 4);
            let splat = |b: &mut FunctionBuilder, v: f32| {
                let s = b.const_float(v.to_bits(), TypeId::F32);
                b.vbroadcast(s, vt)
            };

            // ① splat(10) 起手（**这条正是旧实现的坑**），再逐 lane 插入 [1,2,3,4]。
            let mut v = splat(&mut b, 10.0);
            for (i, val) in [1.0f32, 2.0, 3.0, 4.0].into_iter().enumerate() {
                let s = f32c(&mut b, val);
                let idx = b.constant(i as i32);
                v = b.vinsert(v, s, idx);
            }
            // ② [1,2,3,4] + 10 = [11,12,13,14]
            let v10 = splat(&mut b, 10.0);
            let added = b.vadd(v, v10);
            // ③ -1 → [10,11,12,13]
            let v1 = splat(&mut b, 1.0);
            let subbed = b.vsub(added, v1);
            // ④ *2 → [20,22,24,26]
            let v2 = splat(&mut b, 2.0);
            let muled = b.vmul(subbed, v2);
            // ⑤ /2 → [10,11,12,13]（整除，无舍入）
            let dived = b.vdiv(muled, v2);

            // ⑥ 取 4 个 lane（f32 → i32），按 1000/100/10/1 折成 11233。
            let mut total: Option<Value> = None;
            for (lane, weight) in [(0i32, 1000i32), (1, 100), (2, 10), (3, 1)] {
                let idx = b.constant(lane);
                let l = b.vextract(dived, idx);
                let i = b.fptosi(l, TypeId::I32);
                let w = b.constant(weight);
                let term = b.imul(i, w);
                total = Some(match total {
                    None => term,
                    Some(acc) => b.iadd(acc, term),
                });
            }
            b.ret(&[total.expect("至少一个 lane")]);
            let func = b.finish().expect("build");
            let compiled = CompileSession::new(TargetMachine::new())
                .compile(&func)
                .expect("arm64 NEON f32x4 应能编出（splat/insert/arith/extract 均已接线）");
            let r = exec_aarch64(&compiled, &[]).unwrap_or_else(|e| panic!("exec_aarch64: {e}"));
            assert_eq!(r, 11233, "l0*1000+l1*100+l2*10+l3 应为 11233；got {r:#x}");
        },
    );
}

/// **NEON 向量值的活区间**（v27 KD-05 第二档）：一个向量要在**多次 lane 读取/另一
/// 个向量活跃值**之间保持存活——这正是 rustc 端到端探针（splat+add/mul/sub/div
/// 之后 `-q` 再读四次 `q[i]`）翻车的那种形态：孤立 splat/add 全对、组合起来错
/// ⇒ 指向**向量 spill/reload 或栈槽复用**，不是 NEON 指令编码。
///
/// 这里构造两个**同时活跃**的 f32x4（`q` 与 `-q`），先读 `-q` 的四条 lane 再读
/// `q` 的四条 lane，折成 `11233 - (-11233) = 22466`。
/// 任何一个向量被 8 字节槽截断/槽位复用到别的活值上，这个数都会变。
#[test]
fn qemu_aarch64_exec_neon_vector_live_range() {
    crate::exec::evidence::with_tool(
        "qemu_aarch64_exec_neon_vector_live_range",
        "qemu-system-aarch64",
        qemu_aarch64_path(),
        || {
            use code_forge::backend::CompileSession;
            use code_forge::backend::arm64::TargetMachine;
            use code_forge::prelude::*;

            let mut b = FunctionBuilder::new(
                "neon_f32x4_live",
                TypeContext::new(),
                FunctionSignature::new(&[], &[TypeId::I32]),
            );
            b.create_block_here();
            let vt = b.type_ctx().vector_ty(TypeId::F32, 4);
            let splat = |b: &mut FunctionBuilder, v: f32| {
                let s = b.const_float(v.to_bits(), TypeId::F32);
                b.vbroadcast(s, vt)
            };
            // q = [10,11,12,13]（与上一条守卫同一条链，splat 起手 + 逐 lane 插入）
            let mut v = splat(&mut b, 10.0);
            for (i, val) in [1.0f32, 2.0, 3.0, 4.0].into_iter().enumerate() {
                let s = b.const_float(val.to_bits(), TypeId::F32);
                let idx = b.constant(i as i32);
                v = b.vinsert(v, s, idx);
            }
            let v10 = splat(&mut b, 10.0);
            let added = b.vadd(v, v10);
            let v1 = splat(&mut b, 1.0);
            let subbed = b.vsub(added, v1);
            let v2 = splat(&mut b, 2.0);
            let muled = b.vmul(subbed, v2);
            let q = b.vdiv(muled, v2); // [10,11,12,13]
            // 同时存活的第二个向量：-q（**跨 q 的 lane 读取必须保活**）
            let neg = b.vneg(q);

            // 折叠：（-q 的 1000/100/10/1 加权和）+（q 的 1000/100/10/1 加权和）
            let fold = |b: &mut FunctionBuilder, vec: Value| {
                let mut acc: Option<Value> = None;
                for (lane, weight) in [(0i32, 1000i32), (1, 100), (2, 10), (3, 1)] {
                    let idx = b.constant(lane);
                    let l = b.vextract(vec, idx);
                    let i = b.fptosi(l, TypeId::I32);
                    let w = b.constant(weight);
                    let term = b.imul(i, w);
                    acc = Some(match acc {
                        None => term,
                        Some(a) => b.iadd(a, term),
                    });
                }
                acc.expect("四条 lane")
            };
            let neg_sum = fold(&mut b, neg); // -11233
            let pos_sum = fold(&mut b, q); // +11233
            let total = b.isub(pos_sum, neg_sum); // 22466
            b.ret(&[total]);
            let func = b.finish().expect("build");
            let compiled = CompileSession::new(TargetMachine::new())
                .compile(&func)
                .expect("两个同时活跃的 f32x4 应能编出（向量 spill 要按 16 字节搬）");
            let r = exec_aarch64(&compiled, &[]).unwrap_or_else(|e| panic!("exec_aarch64: {e}"));
            assert_eq!(r, 22466, "11233 - (-11233) 应为 22466；got {r:#x}");
        },
    );
}

/// **Vconst 材料化真执行**（v27 KD-05）：128 位常量按 `movz/movk` 8 片、`fmov d`、
/// `INS d[1]` 三步落进 Q 寄存器后逐 lane 取值。**必须包含高位 lane**（lane2/lane3
/// 来自 hi 半，也就是 `INS d[1]` 写进去的那半）——低半装错或 hi 半没写都会改变结果：
/// `const_vector([1,2,3,4])` → `1000*l0 + 100*l1 + 10*l2 + l3 = 1234`。
#[test]
fn qemu_aarch64_exec_neon_vconst() {
    crate::exec::evidence::with_tool(
        "qemu_aarch64_exec_neon_vconst",
        "qemu-system-aarch64",
        qemu_aarch64_path(),
        || {
            use code_forge::backend::CompileSession;
            use code_forge::backend::arm64::TargetMachine;
            use code_forge::prelude::*;

            let mut b = FunctionBuilder::new(
                "neon_vconst",
                TypeContext::new(),
                FunctionSignature::new(&[], &[TypeId::I32]),
            );
            b.create_block_here();
            let v = b.const_vector(vec![1i32, 2, 3, 4]);
            let mut total = None;
            for (lane, weight) in [(0i32, 1000i32), (1, 100), (2, 10), (3, 1)] {
                let idx = b.constant(lane);
                let l = b.vextract(v, idx);
                let w = b.constant(weight);
                let term = b.imul(l, w);
                total = Some(match total {
                    None => term,
                    Some(acc) => b.iadd(acc, term),
                });
            }
            b.ret(&[total.expect("四条 lane")]);
            let func = b.finish().expect("build");
            let compiled = CompileSession::new(TargetMachine::new())
                .compile(&func)
                .expect("Vconst(V128) 应能编出（材料化规则已接线）");
            let r = exec_aarch64(&compiled, &[]).unwrap_or_else(|e| panic!("exec_aarch64: {e}"));
            assert_eq!(r, 1234, "1000+200+30+4 应为 1234；got {r:#x}");
        },
    );
}
