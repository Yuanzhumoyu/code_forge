//! lowering / 编译管线的**类型快照预算**守卫（v3 S3 余项①）。
//!
//! 背景：`LowerCtx` 曾经只带 `Option<TypeContext>`，生成的 lowering（`forge-dsl` 的
//! `quote!` 模板）在**每条指令**上 `tc.borrow()`（11 处），属性计算还各调一次
//! `is_vector`/`size_bytes`/`scalar_bits` 这类"一次性读封装"（每个又是一次取锁）；
//! 宿主的宽向量门（`compiler.rs`）也在"每指令 × 每类型"上各取一次锁。
//!
//! 现在：`LowerCtx.type_store: Option<TypeStoreRef>`（lowering 入口取**一次**快照，
//! lowering 期间类型表只读），模板与宿主门都改读这份快照。本文件把这条纪律钉成
//! **可测不变量**：编译一个函数的快照次数**不随指令数增长**。
//!
//! 度量用 `TypeContext::debug_read_count`（仅 `debug_assertions`）——本文件整块随
//! `cfg(debug_assertions)` 编译（release 下为空，与 forge-ir 的同名守卫一致）。
#![cfg(debug_assertions)]

mod common;

use common::demo8::TargetMachine;
use forge_codegen::CompileSession;
use forge_codegen::pipeline::signature::{JitSigShape, JitType};
use forge_ir::TypeId;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::function::Function;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use quote::ToTokens;
use syn::visit::Visit;

/// `fn f(a: i8) -> i8 { a + a + … }`（`extra` 条 `iadd`）。
///
/// 用 demo8（1 字节寄存器池）夹具：它是**库外**测试夹具，编译路径与发行后端一致。
fn build(ctx: &TypeContext, extra: usize) -> Function {
    let sig = FunctionSignature::new(&[(TypeId::I8, "a")], &[TypeId::I8]);
    let mut b = FunctionBuilder::new("snap", ctx.clone(), sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I8, "a")]);
    b.switch_to_block(entry);
    let mut acc = params[0];
    for _ in 0..extra {
        acc = b.iadd(acc, params[0]);
    }
    b.ret(&[acc]);
    b.finish().expect("build")
}

/// 编译一次函数：返回 `(类型快照次数, COW 克隆次数)`。计数在**编译前**清零，
/// 因此只统计编译管线（建 IR 阶段的 intern 不计）。
fn compile_counts(extra: usize) -> (usize, usize) {
    let ctx = TypeContext::new();
    let func = build(&ctx, extra);
    // v20 A5-3：夹具谱没有约定数据，先注册**测试本地约定**（否则走无 plan 回退）。
    common::ensure_demo_conventions();
    let compiler = CompileSession::new(TargetMachine::new());
    ctx.debug_reset_read_count();
    ctx.debug_reset_cow_clone_count();
    let cf = compiler.compile(&func).expect("编译应成功");
    assert!(!cf.function.code.is_empty(), "生成代码非空");
    (ctx.debug_read_count(), ctx.debug_cow_clone_count())
}

/// 快照次数**不随指令数增长**（改前：1 条 15 次、80 条 252 次 ≈ 每条指令 3 次）。
///
/// 负向验证（本切片实测）：把 `compiler.rs` 的宽向量门改回"每指令 `types.borrow()`"
/// ⇒ 1 条 10 次 vs 80 条 252+ 次，本用例 FAILED。
#[test]
fn compile_type_snapshots_do_not_scale_with_ir_size() {
    let (small, _) = compile_counts(1);
    let (large, _) = compile_counts(80);
    eprintln!("type snapshots: 1 instruction = {small}, 80 instructions = {large}");
    assert_eq!(
        small, large,
        "编译的类型快照次数不得随 IR 规模增长（1 条指令 {small} 次 vs 80 条 {large} 次）"
    );
    assert!(
        small <= 16,
        "每次编译应是常数级快照（实测 {small} 次；改前 1 条指令就已 15 次、80 条 252 次）"
    );
}

/// 编译期间不得出现"快照跨 intern"（否则每次写都要克隆整表）。
#[test]
fn compile_never_holds_a_snapshot_across_interning() {
    let (_, cows) = compile_counts(40);
    assert_eq!(
        cows, 0,
        "编译管线不得持快照去 intern 类型（实测 {cows} 次整表克隆）"
    );
}

/// load 的聚合分类也必须批量读类型，不能只让无访存的算术夹具保持常数预算。
#[test]
fn scalar_load_scan_does_not_acquire_a_snapshot_per_instruction() {
    let compile = |loads| {
        let types = TypeContext::new();
        let signature = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I8]);
        let mut b = FunctionBuilder::new("loads", types.clone(), signature);
        let (_, params) = b.create_entry_block();
        let mut total = b.const_int(0, TypeId::I8);
        for _ in 0..loads {
            let value = b.load(params[0], TypeId::I8);
            total = b.iadd(total, value);
        }
        b.ret(&[total]);
        let function = b.finish().unwrap();
        types.debug_reset_read_count();
        types.debug_reset_cow_clone_count();
        // 本用例需要 Load 规则，demo8 仅声明算术；只编译，不执行目标机器码。
        CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .compile(&function)
            .unwrap();
        assert_eq!(types.debug_cow_clone_count(), 0);
        types.debug_read_count()
    };
    assert_eq!(compile(1), compile(80));
}

/// **源码级**守卫：lowering 生成器模板不得再出现 `type_ctx` / `.borrow()`
/// （v3 S3 余项①：模板改读 `LowerCtx::type_store` 快照）。
///
/// 运行时用例只能证明"次数不随规模增长"，这条把**做法**也钉住：任何人把
/// `ctx.type_ctx` 或逐指令取锁写回模板，这里立刻红。
#[test]
fn lowering_templates_stay_on_the_snapshot() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..");
    for rel in [
        "crates/frontend/forge-isa-dsl/src/dsl/codegen/lowering.rs",
        "crates/frontend/forge-isa-dsl/src/dsl/codegen/integration.rs",
    ] {
        let path = root.join(rel);
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读不到 {}：{e}", path.display()));
        for bad in ["type_ctx", ".borrow()"] {
            assert!(
                !text.contains(bad),
                "{rel} 里仍有 `{bad}`——lowering 模板必须用 `ctx.type_store` 快照\
                 （lowering 入口取一次；见 v3 S3 余项①）"
            );
        }
    }
    // 属性读取由 integration 生成后嵌入 lowering；验证完整生成结果，
    // 不要求拆分后的每个模板文件都直接出现同一表达式。测试也不依赖发行后端名单。
    for spec in ["demo8.toml", "demo16.toml", "demo_mixed16_32.toml"] {
        let path = root
            .join("crates/backend/forge-codegen/tests/isa")
            .join(spec);
        let options = forge_isa_dsl::ExpandOptions {
            spec_tests: false,
            // 只检查编译侧；汇编解析器的 RefCell 符号表不属于类型快照纪律。
            parts: forge_isa_dsl::Parts::from_names(&["encode".into(), "tm".into()]).unwrap(),
            ..forge_isa_dsl::ExpandOptions::new()
        };
        let tokens = forge_isa_dsl::expand_file(path.to_str().unwrap(), &options).unwrap();
        let file = syn::parse2::<syn::File>(tokens).unwrap();
        let mut check = LoweringSnapshotCheck::default();
        check.visit_file(&file);
        assert_eq!(check.lowering, 1, "{spec}: missing or duplicated lowering");
        assert_eq!(
            check.attributes, 1,
            "{spec}: missing or duplicated attribute cache"
        );
        assert!(check.reads_snapshot, "{spec}: missing snapshot reader");
    }
}

#[derive(Default)]
struct LoweringSnapshotCheck {
    lowering: usize,
    attributes: usize,
    reads_snapshot: bool,
}

impl<'ast> Visit<'ast> for LoweringSnapshotCheck {
    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let lowering = item.trait_.as_ref().is_some_and(|(path, _)| {
            path.segments
                .last()
                .is_some_and(|part| part.ident == "TargetLowering")
        });
        let attributes = matches!(item.self_ty.as_ref(), syn::Type::Path(ty)
            if ty.path.segments.last().is_some_and(|part| part.ident == "__AC"));
        if lowering || attributes {
            self.lowering += usize::from(lowering);
            self.attributes += usize::from(attributes);
            let code: String = item
                .to_token_stream()
                .to_string()
                .split_whitespace()
                .collect();
            self.reads_snapshot |= code.contains("ctx.type_store");
            for forbidden in [".type_ctx", ".borrow(", ".borrow_mut("] {
                assert!(!code.contains(forbidden), "lowering generated {forbidden}");
            }
        }
        syn::visit::visit_item_impl(self, item);
    }
}

/// 已交付快照的投影不应再访问共享类型库；源布局不能随另一次取锁而改变。
#[test]
fn signature_projection_uses_only_the_delivered_snapshot() {
    let ctx = TypeContext::new();
    let function = build(&ctx, 1);
    let snapshot = ctx.borrow();
    ctx.debug_reset_read_count();
    let shape = JitSigShape::from_store(&snapshot, &function, false, false).unwrap();
    assert_eq!(shape.params, vec![JitType::Int { bits: 8 }]);
    assert_eq!(shape.returns, shape.params);
    assert_eq!(ctx.debug_read_count(), 0);
}
