//! ISA lowering coverage matrix — 迁移自根 `tests/isa_lowering_coverage.rs`。
//!
//! 对每个代表性 IR opcode × 每个后端，构建最小函数并 `compile`，
//! 记录 lowering 是否成功。本文件的编译回归以 x86 为代表，实际跨 ISA 执行
//! 由 jit_matrix 与独立集成用例覆盖；通用合法化的操作不要求 ISA 重复声明。
//! 运行：cargo test -p forge-tests -- --nocapture

use code_forge::backend::CompileSession;
use code_forge::backend::TargetMachine;
use code_forge::ir::*;

/// 最小构造器实际覆盖的 opcode；新增行必须同时提供构造逻辑。
pub const COVERAGE_OPS: &[&str] = &[
    "Iadd",
    "Isub",
    "Imul",
    "Udiv",
    "Sdiv",
    "Urem",
    "Srem",
    "Band",
    "Bor",
    "Bxor",
    "Ishl",
    "Ushr",
    "Sshr",
    "Rotl",
    "Rotr",
    "Smin",
    "Smax",
    "Umin",
    "Umax",
    "SaddSat",
    "SsubSat",
    "UaddSat",
    "UsubSat",
    "Bnot",
    "Clz",
    "Ctz",
    "Popcnt",
    "Bitreverse",
    "Abs",
    "Bswap",
    "Fadd",
    "Fsub",
    "Fmul",
    "Fdiv",
    "Fmin",
    "Fmax",
    "Fcopysign",
    "Fma",
    "Fneg",
    "Fabs",
    "Fsqrt",
    "Ffloor",
    "Fceil",
    "Ftrunc",
    "Fround",
    "Icmp",
    "Fcmp",
    "Sextend",
    "Uextend",
    "Ireduce",
    "Bitcast",
    "Fptosi",
    "Fptoui",
    "FptosiSat",
    "FptouiSat",
    "Sitofp",
    "Uitofp",
    "Fpext",
    "Fptrunc",
    "Load",
    "StackAddr",
    "Alloca",
    "GetElementPtr",
    "GlobalAddr",
    "TlsAddr",
    "Iconst",
    "Fconst",
    "Nop",
    "Trap",
    "Copy",
    "Freeze",
    "SaddOverflow",
    "UaddOverflow",
    "SsubOverflow",
    "UsubOverflow",
    "SmulOverflow",
    "UmulOverflow",
    "IsNull",
    "IsNotNull",
    "Select",
    "Call",
    "CallIndirect",
    "AtomicRmw",
    "Fence",
];

/// 复用操作码元数据；拼错名字必须失败，不能静默生成 Nop。
pub fn parse_opcode_name(name: &str) -> Opcode {
    Opcode::from_name(name).unwrap_or_else(|| panic!("unknown coverage opcode: {name}"))
}

/// 构建一个最小函数，执行 `op`（带 i32/i64/f64 参数 a/b/x/y）。
pub fn build_min(op: Opcode) -> Function {
    // 四个参数分别覆盖整数和浮点路径，位置由所选目标的调用约定决定。
    let sig = FunctionSignature::new(
        &[
            (TypeId::I32, "a"),
            (TypeId::I32, "b"),
            (TypeId::F64, "x"),
            (TypeId::F64, "y"),
        ],
        &[TypeId::I32],
    );
    let mut b = FunctionBuilder::new("min", TypeContext::new(), sig);
    let (entry, p) = b.create_block_with_params(&[
        (TypeId::I32, "a"),
        (TypeId::I32, "b"),
        (TypeId::F64, "x"),
        (TypeId::F64, "y"),
    ]);
    b.switch_to_block(entry);
    let (a, bv, x, y) = (p[0], p[1], p[2], p[3]);

    let r: Value = match op {
        // ── integer binary ──
        Opcode::Iadd => b.iadd(a, bv),
        Opcode::Isub => b.isub(a, bv),
        Opcode::Imul => b.imul(a, bv),
        Opcode::Udiv => b.udiv(a, bv),
        Opcode::Sdiv => b.sdiv(a, bv),
        Opcode::Urem => b.urem(a, bv),
        Opcode::Srem => b.srem(a, bv),
        Opcode::Band => b.band(a, bv),
        Opcode::Bor => b.bor(a, bv),
        Opcode::Bxor => b.bxor(a, bv),
        Opcode::Ishl => b.ishl(a, bv),
        Opcode::Ushr => b.ushr(a, bv),
        Opcode::Sshr => b.sshr(a, bv),
        Opcode::Rotl => b.rotl(a, bv),
        Opcode::Rotr => b.rotr(a, bv),
        Opcode::Smin => b.smin(a, bv),
        Opcode::Smax => b.smax(a, bv),
        Opcode::Umin => b.umin(a, bv),
        Opcode::Umax => b.umax(a, bv),
        Opcode::SaddSat => b.sadd_sat(a, bv),
        Opcode::SsubSat => b.ssub_sat(a, bv),
        Opcode::UaddSat => b.uadd_sat(a, bv),
        Opcode::UsubSat => b.usub_sat(a, bv),
        // ── integer unary ──
        Opcode::Bnot => b.bnot(a),
        Opcode::Clz => b.clz(a),
        Opcode::Ctz => b.ctz(a),
        Opcode::Popcnt => b.popcnt(a),
        Opcode::Bitreverse => b.bitreverse(a),
        Opcode::Abs => b.abs(a),
        Opcode::Bswap => b.bswap(a),
        // ── float binary ──
        Opcode::Fadd => b.fadd(x, y),
        Opcode::Fsub => b.fsub(x, y),
        Opcode::Fmul => b.fmul(x, y),
        Opcode::Fdiv => b.fdiv(x, y),
        Opcode::Fmin => b.fmin(x, y),
        Opcode::Fmax => b.fmax(x, y),
        Opcode::Fcopysign => b.fcopysign(x, y),
        Opcode::Fma => b.fma(x, y, x),
        // ── float unary ──
        Opcode::Fneg => b.fneg(x),
        Opcode::Fabs => b.fabs(x),
        Opcode::Fsqrt => b.fsqrt(x),
        Opcode::Ffloor => b.ffloor(x),
        Opcode::Fceil => b.fceil(x),
        Opcode::Ftrunc => b.ftrunc(x),
        Opcode::Fround => b.fround(x),
        // ── compare ──
        Opcode::Icmp => b.icmp(IntCC::Sgt, a, bv),
        Opcode::Fcmp => b.fcmp(FloatCC::Ogt, x, y),
        // ── conversions ──
        Opcode::Sextend => b.sextend(a, TypeId::I64),
        Opcode::Uextend => b.uextend(a, TypeId::I64),
        Opcode::Ireduce => b.ireduce(bv, TypeId::I8),
        Opcode::Bitcast => b.bitcast(a, TypeId::I32),
        Opcode::Fptosi => b.fptosi(x, TypeId::I32),
        Opcode::Fptoui => b.fptoui(x, TypeId::I32),
        Opcode::FptosiSat => b.fptosi_sat(x, TypeId::I32),
        Opcode::FptouiSat => b.fptoui_sat(x, TypeId::I32),
        Opcode::Sitofp => b.sitofp(a, TypeId::F64),
        Opcode::Uitofp => b.uitofp(a, TypeId::F64),
        Opcode::Fptrunc => b.fptrunc(x, TypeId::F32),
        Opcode::Fpext => {
            let narrow = b.fptrunc(x, TypeId::F32);
            b.fpext(narrow, TypeId::F64)
        }
        // ── memory ──
        Opcode::Load => {
            let addr = b.alloca(TypeId::I32, 1);
            b.store(a, addr);
            b.load(addr, TypeId::I32)
        }
        Opcode::StackAddr => b.stack_addr(0),
        Opcode::Alloca => b.alloca(TypeId::I32, 4),
        Opcode::GetElementPtr => {
            let addr = b.alloca(TypeId::I32, 1);
            b.gep(addr, &[a], TypeId::I32)
        }
        Opcode::GlobalAddr => b.global_addr(GlobalId::new(0)),
        // TLS 取址保留显式模型和指针结果，不用普通 GlobalAddr 代替。
        // 此最小函数未指定 ELF 交付目标，不适用的格式应由编译器明确报告；
        // 实际四模型对象与系统消费由 native_tls_addresses 及 Linux TLS 门禁负责。
        Opcode::TlsAddr => b.tls_addr(GlobalId::new(0), TlsModel::GeneralDynamic),
        // ── constants / misc ──
        Opcode::Iconst => b.constant(1i32),
        Opcode::Fconst => b.constant(1.0f64),
        Opcode::Nop => {
            b.nop();
            b.constant(0i32)
        }
        Opcode::Trap => {
            b.trap();
            b.constant(0i32)
        }
        Opcode::Copy => b.copy(a),
        Opcode::Freeze => b.freeze(a),
        // ── overflow (2 results, keep first) ──
        Opcode::SaddOverflow => b.sadd_overflow(a, bv).0,
        Opcode::UaddOverflow => b.uadd_overflow(a, bv).0,
        Opcode::SsubOverflow => b.ssub_overflow(a, bv).0,
        Opcode::UsubOverflow => b.usub_overflow(a, bv).0,
        Opcode::SmulOverflow => b.smul_overflow(a, bv).0,
        Opcode::UmulOverflow => b.umul_overflow(a, bv).0,
        // ── misc: is_null / select ──
        Opcode::IsNull => b.is_null(bv),
        Opcode::IsNotNull => b.is_not_null(bv),
        Opcode::Select => {
            let condition = b.icmp(IntCC::Ne, a, bv);
            b.select(condition, x, y)
        }
        // ── call ──
        Opcode::Call => b.call(FuncRef::new(0), &[a], &[TypeId::I32])[0],
        Opcode::CallIndirect => {
            let target = b.inttoptr(bv, TypeId::PTR);
            b.call_indirect(target, &[a], &[TypeId::I32])[0]
        }
        // ── atomics (via builder) ──
        Opcode::AtomicRmw => {
            let addr = b.alloca(TypeId::I32, 1);
            b.atomic_rmw(AtomicRmwOp::Add, addr, bv, Ordering::SequentiallyConsistent)
        }
        Opcode::Fence => {
            b.fence(Ordering::SequentiallyConsistent);
            b.constant(0i32)
        }
        _ => panic!("minimal coverage builder missing for {}", op.name()),
    };
    // 返回签名必须与结果类型一致，不能凭相同机器寄存器把 i1/指针/f64 当 i32。
    let ret_ty = b.value_type(r).expect("result type");
    b.ret(&[r]);
    let mut function = b.finish().expect("build");
    let mut signature = function.types.get_signature(function.signature);
    signature.returns = vec![ret_ty];
    function.signature = function.types.borrow_mut().register_signature(signature);
    function
}

/// 对单个 ISA 跑全部矩阵行的 compile 检查，返回 (op 名, 结果)。
pub fn check_isa<M: TargetMachine>(machine: impl Fn() -> M) -> Vec<(String, String)> {
    let mut results = Vec::new();
    for &op_name in COVERAGE_OPS {
        let op = parse_opcode_name(op_name);
        let func = build_min(op);
        let outcome = CompileSession::new(machine())
            .compile(&func)
            .map(|_| "ok".to_string())
            .unwrap_or_else(|e| format!("{e:?}"));
        results.push((op_name.to_string(), outcome));
    }
    results
}

// ═══════════════════════════════════════════════
// 矩阵打印测试（--nocapture 可见）
// ═══════════════════════════════════════════════

/// 必须编译成功的回归基线，包含 ISA lowering 与通用合法化操作。
pub const LOWERING_OPS: &[&str] = &[
    "Iadd",
    "Isub",
    "Imul",
    "Udiv",
    "Sdiv",
    "Urem",
    "Srem",
    "Band",
    "Bor",
    "Bxor",
    "Ishl",
    "Ushr",
    "Sshr",
    "Bnot",
    "Icmp",
    "Sextend",
    "Copy",
    "Load",
    "StackAddr",
    "Iconst",
    "Fptosi",
    "Fptoui",
    "FptosiSat",
    "FptouiSat",
    "Sitofp",
    "Uitofp",
    "Fpext",
    "Fptrunc",
];

/// 打印 x86 的 lowering 覆盖矩阵（--nocapture 查看全表）。
#[cfg(test)]
mod coverage_matrix_tests {
    use super::*;

    #[test]
    fn lowering_coverage_matrix() {
        eprintln!("=== ISA lowering coverage matrix (forge-tests / x86) ===");
        let results = check_isa(code_forge::backend::x86::TargetMachine::new);
        for (op, outcome) in results {
            eprintln!("{op}: {outcome}");
        }
    }
}

// ═══════════════════════════════════════════════
// 回归守卫测试（迁移自根 capability_regression_guard）
// ═══════════════════════════════════════════════

/// 关键能力回归守卫：x86 的指定 opcode 必须编译通过。
#[cfg(test)]
mod capability_tests {
    use super::*;

    fn run_isa<M: TargetMachine>(machine: impl Fn() -> M) -> Vec<(String, String)> {
        check_isa(machine)
    }

    #[test]
    fn capability_regression_guard() {
        let results = run_isa(code_forge::backend::x86::TargetMachine::new);
        let mut failures: Vec<String> = Vec::new();
        for &op_name in LOWERING_OPS {
            if let Some((_, outcome)) = results.iter().find(|(n, _)| n == op_name)
                && outcome != "ok"
            {
                failures.push(format!("x86 {op_name}: {outcome}"));
            }
        }
        assert!(
            failures.is_empty(),
            "capability regression: {} failed to lower: {}",
            failures.len(),
            failures.join("; ")
        );
    }
}

// ═══════════════════════════════════════════════
// 零缺口断言（以 ISA-DSL TOML 声明集为基准）
// ═══════════════════════════════════════════════

/// **矩阵未覆盖**的 opcode（带原因）——`Opcode::ALL \ COVERAGE_OPS`。
///
/// 历史实现的 `check_isa` 用 `match op { ... _ => b.constant(0i32) }` 兜底：
/// 未覆盖的 opcode 静默走 fallback（既不算通过也不算失败），新增 opcode 也不会
/// 被发现。本清单把它变成**显式契约**：
/// - 每个 `Opcode` 要么在 `COVERAGE_OPS`（有矩阵行），要么在这里（有名有因）；
/// - 两边都必须能解析成真实 opcode（rot 检测）；
/// - 两者并集必须等于 `Opcode::ALL`。
#[cfg(test)]
mod no_coverage_list {
    /// (opcode 名, 原因)。
    pub const UNCOVERED_OPS: &[(&str, &str)] = &[
        // 内存类：矩阵只建代表性行；这三个由后端 lowering 用例（jit 矩阵、
        // x86 codegen 测试）覆盖。
        ("Store", "由后端 lowering 用例覆盖（矩阵只取代表性行）"),
        ("Fload", "浮点 load：由 f64/f32 用例覆盖"),
        ("Fstore", "浮点 store：由 f64/f32 用例覆盖"),
        (
            "AtomicLoad",
            "显式顺序与访问宽度：由 forge-codegen/tests/atomic_access.rs 覆盖",
        ),
        (
            "AtomicStore",
            "显式顺序与访问宽度：由 forge-codegen/tests/atomic_access.rs 覆盖",
        ),
        (
            "OutgoingArgAddr",
            "传出区坐标：由 forge-codegen/tests/call_outgoing_area.rs 覆盖",
        ),
        // 内联汇编：操作数/结果个数由宿主约束决定（variadic），矩阵无法用固定形状建行；
        // 由 forge-rustc 的 `inline_asm_*` e2e 与 x86 汇编器用例覆盖（v27 M2.5）。
        (
            "InlineAsm",
            "variadic 形状：由 inline asm e2e + 汇编器用例覆盖",
        ),
        (
            "AsmBr",
            "需要 CFG 与边操作数；由 tests/asm_branch.rs 的执行用例覆盖",
        ),
        (
            "AsmResult",
            "需要汇编操作数上下文；由 tests/asm_operands.rs 的执行用例覆盖",
        ),
        // 其余浮点与指针操作：这里记录最小构造器未覆盖的原因。
        ("Frem", "ISA-DSL 未声明 lowering（浮点取余）"),
        ("Ptrtoint", "ISA-DSL 未声明 lowering"),
        ("Inttoptr", "ISA-DSL 未声明 lowering"),
        ("AddrSpaceCast", "地址空间转换：ISA-DSL 未声明 lowering"),
        // 向量族：由 SIMD 用例（jit 矩阵 V64/V128/V256/V512 + codegen 测试）覆盖。
        ("Vconst", "向量常量：由 SIMD 用例覆盖"),
        ("Vadd", "向量算术：由 SIMD 用例覆盖"),
        ("Vsub", "向量算术：由 SIMD 用例覆盖"),
        ("Vmul", "向量算术：由 SIMD 用例覆盖"),
        ("Vdiv", "向量算术：由 SIMD 用例覆盖"),
        ("Vneg", "向量算术：由 SIMD 用例覆盖"),
        ("Vabs", "向量算术：由 SIMD 用例覆盖"),
        ("Vextract", "向量 lane 操作：由 SIMD 用例覆盖"),
        ("Vinsert", "向量 lane 操作：由 SIMD 用例覆盖"),
        ("Vbitcast", "向量位转换：由 SIMD 用例覆盖"),
        ("Vbroadcast", "向量广播：由 SIMD 用例覆盖"),
        ("ShuffleVector", "向量混洗：由 SIMD 用例覆盖"),
        ("Vsplit", "向量拆分：由 SIMD 用例覆盖"),
        ("Vconcat", "向量拼接：由 SIMD 用例覆盖"),
        // 值语义 / 异常 / 复合 / 原子：需要专门构造（多结果、landingpad 等）。
        ("Poison", "值语义：由 undef/poison 用例覆盖"),
        ("Undef", "值语义：由 undef/poison 用例覆盖"),
        // 变参 V2–V4：`va_start` 物化 va_list 对象、`va_arg` 取值并推进游标。
        // **架构无关的 `jit_matrix` 已覆盖**（用例 `variadic_va_arg_int_and_float`，x86 真跑）；
        // 这里列着的是 `check_isa` 的**逐 op 最小构造器**覆盖不了它们——那两个 op 需要
        // "变参签名 + 调用点模块签名表"的上下文，不是单条 op 能造出来的。
        (
            "VaArg",
            "check_isa 的逐 op 最小构造器造不出（要变参上下文）；jit_matrix 已覆盖",
        ),
        (
            "VaStart",
            "check_isa 的逐 op 最小构造器造不出（要变参上下文）；jit_matrix 已覆盖",
        ),
        ("Cmpxchg", "原子：由原子用例覆盖（多结果 + 配对语义）"),
        ("ExtractValue", "聚合取值：由聚合用例覆盖"),
        ("InsertValue", "聚合插入：由聚合用例覆盖"),
        (
            "LandingPad",
            "异常：ISA-DSL codegen 对含 landingpad 函数 Unsupported",
        ),
        // 终结符指令（S4 主体：终结符就是指令）：不走进逐指令 lowering 矩阵——
        // 它们由 `TargetLowering::lower_terminator` 按块处理，覆盖来自 codegen
        // 用例（terminator_return_packet/terminator_jump_packet、integration_tests）
        // 与 JIT 矩阵的控制流用例（Branch/Jump/Return）。
        (
            "Ret",
            "终结符：由 lower_terminator 路径 + JIT 控制流用例覆盖",
        ),
        (
            "Jmp",
            "终结符：由 lower_terminator 路径 + JIT 控制流用例覆盖",
        ),
        (
            "Br",
            "终结符：由 lower_terminator 路径 + JIT 控制流用例覆盖",
        ),
        (
            "Switch",
            "终结符：由 lower_terminator 路径 + JIT switch 用例覆盖",
        ),
        (
            "Unreachable",
            "终结符：由 lower_terminator 路径 + JIT trap 用例覆盖",
        ),
        (
            "Invoke",
            "终结符：ISA-DSL codegen 对含 invoke 函数 Unsupported",
        ),
        (
            "Resume",
            "终结符：ISA-DSL codegen 对含 resume 函数 Unsupported",
        ),
    ];
}

/// 基线操作必须编译成功；最小构造器未覆盖的操作逐条登记在 no_coverage_list。
#[cfg(test)]
mod zero_gaps_tests {
    use super::*;

    #[test]
    fn declared_ops_zero_gaps() {
        let results = check_isa(code_forge::backend::x86::TargetMachine::new);
        let mut failures: Vec<String> = Vec::new();
        for &op_name in LOWERING_OPS {
            if let Some((_, outcome)) = results.iter().find(|(n, _)| n == op_name)
                && outcome != "ok"
            {
                failures.push(format!("x86 {op_name}: {outcome}"));
            }
        }
        assert!(
            failures.is_empty(),
            "coverage not zero: {} gaps:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// 覆盖矩阵的**完整性契约**：`COVERAGE_OPS ∪ UNCOVERED_OPS == Opcode::ALL`，
    /// 两边名字都是真实 opcode 且互不相交（rot 检测：改名/删 opcode 会失败）。
    #[test]
    fn coverage_matrix_covers_every_opcode_or_declares_the_gap() {
        use std::collections::{BTreeMap, BTreeSet};

        let all: BTreeSet<&str> = Opcode::ALL.iter().map(|o| o.name()).collect();
        let covered: BTreeSet<&str> = COVERAGE_OPS.iter().copied().collect();
        let uncovered: BTreeMap<&str, &str> =
            no_coverage_list::UNCOVERED_OPS.iter().copied().collect();

        assert_eq!(covered.len(), COVERAGE_OPS.len(), "COVERAGE_OPS 有重复项");
        assert_eq!(
            uncovered.len(),
            no_coverage_list::UNCOVERED_OPS.len(),
            "UNCOVERED_OPS 有重复项"
        );

        // 名字必须都能解析成真实 opcode（防改名/删除后清单腐烂）——
        // 用生成的 O(1) `from_name` 查表，而不是线性扫 `Opcode::ALL`
        for name in covered.iter().chain(uncovered.keys()) {
            assert!(
                Opcode::from_name(name).is_some(),
                "'{name}' 不是已知 opcode（清单已腐烂）"
            );
        }
        // 两个清单互不相交
        let uncovered_names: BTreeSet<&str> = uncovered.keys().copied().collect();
        let overlap: Vec<&&str> = covered.intersection(&uncovered_names).collect();
        assert!(
            overlap.is_empty(),
            "这些名字同时出现在 COVERAGE_OPS 与 UNCOVERED_OPS：{overlap:?}"
        );
        // 并集 == 全部 opcode
        let union: BTreeSet<&str> = covered
            .iter()
            .copied()
            .chain(uncovered.keys().copied())
            .collect();
        let missing: Vec<&&str> = all.difference(&union).collect();
        assert!(
            missing.is_empty(),
            "这些 opcode 既没有矩阵行也没有登记缺口：{missing:?}"
        );
        let phantom: Vec<&&str> = union.difference(&all).collect();
        assert!(phantom.is_empty(), "清单里有非 opcode 项：{phantom:?}");
        // 缺口原因不得为空
        for (name, reason) in no_coverage_list::UNCOVERED_OPS {
            assert!(!reason.trim().is_empty(), "'{name}' 的缺口原因不能为空");
        }
    }
}
