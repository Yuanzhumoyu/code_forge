//! crate 内 LLVM 文本打印测试。

use crate::dfg::DfgDisplay;
use crate::function::FunctionDisplay;
use forge_ir::entity::TypeId;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};

/// Helper: build a simple function returning i32 and return its text.
fn display_simple_func(name: &str) -> String {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(ctx.i32_ty(), "x")], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new(name, ctx.clone(), sig);
    let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "x")]);
    fb.switch_to_block(entry);
    let r = fb.iadd(params[0], params[0]);
    fb.ret(&[r]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    )
}

#[test]
fn display_simple_arithmetic_function() {
    let text = display_simple_func("double");
    // Should contain fn name, param, opcode, ret
    assert!(
        text.contains("define i32 @double(i32 %x)"),
        "expected define header, got: {}",
        text
    );
    assert!(
        text.contains("i32 %x"),
        "expected typed param, got: {}",
        text
    );
    assert!(
        text.contains("add i32 %x, %x"),
        "expected add opcode, got: {}",
        text
    );
    assert!(
        text.contains("ret"),
        "expected ret terminator, got: {}",
        text
    );
}

#[test]
fn display_value_type_annotation() {
    let text = display_simple_func("typed");
    // Values should have type annotations: "v2: i32 = iadd"
    assert!(
        text.contains("= add i32"),
        "expected LLVM instruction, got: {}",
        text
    );
}

#[test]
fn display_block_has_label() {
    let text = display_simple_func("blocks");
    // Block should have a label and colon
    assert!(text.contains(":"), "expected block colon, got: {}", text);
    // Should have indentation for instructions
    assert!(text.contains("    "), "expected indentation, got: {}", text);
}

#[test]
fn display_function_with_branch() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(ctx.i32_ty(), "c")], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "c")]);
    let then_blk = fb.create_block();
    let else_blk = fb.create_block();
    fb.switch_to_block(entry);
    fb.branch(params[0], then_blk, &[], else_blk, &[]);
    fb.switch_to_block(then_blk);
    let v1 = fb.constant(1i32);
    fb.ret(&[v1]);
    fb.switch_to_block(else_blk);
    let v2 = fb.constant(0i32);
    fb.ret(&[v2]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(text.contains("br "), "expected br, got: {}", text);
    assert!(
        text.contains("br i32 %c, label %b1, label %b2"),
        "expected branch, got: {}",
        text
    );
}

#[test]
fn display_dfg_debug() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    fb.switch_to_block(entry);
    let v = fb.constant(42i32);
    fb.ret(&[v]);
    let func = fb.finish().expect("build");
    let text = format!("{}", DfgDisplay(&func.dfg));
    assert!(text.contains("DFG:"), "expected DFG header, got: {}", text);
    assert!(text.contains("values"), "expected values, got: {}", text);
    assert!(text.contains("insts"), "expected insts, got: {}", text);
    assert!(text.contains("blocks"), "expected blocks, got: {}", text);
}

#[test]
fn display_terminator_switch() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(ctx.i32_ty(), "c")], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "c")]);
    let default_blk = fb.create_block();
    let case1_blk = fb.create_block();
    fb.switch_to_block(entry);
    fb.switch(params[0], default_blk, &[(1, case1_blk, &[])]);
    fb.switch_to_block(default_blk);
    let v = fb.constant(0i32);
    fb.ret(&[v]);
    fb.switch_to_block(case1_blk);
    let v1 = fb.constant(1i32);
    fb.ret(&[v1]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(text.contains("switch"), "expected switch, got: {}", text);
    assert!(
        text.contains("switch i32 %c, label %b1"),
        "expected switch header, got: {}",
        text
    );
}

#[test]
fn display_terminator_return_void() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    fb.switch_to_block(entry);
    fb.ret(&[]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(text.contains("ret"), "expected ret, got: {}", text);
}

#[test]
fn display_terminator_jump() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    let target = fb.create_block();
    fb.switch_to_block(entry);
    fb.jump(target, &[]);
    fb.switch_to_block(target);
    let v = fb.constant(42i32);
    fb.ret(&[v]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(
        text.contains("br label"),
        "expected br label, got: {}",
        text
    );
}

#[test]
fn display_terminator_unreachable() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    fb.switch_to_block(entry);
    fb.unreachable();
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(
        text.contains("unreachable"),
        "expected unreachable, got: {}",
        text
    );
}

#[test]
fn display_function_signature_with_return_types() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(
        &[(ctx.i32_ty(), "a"), (ctx.f64_ty(), "b")],
        &[ctx.i32_ty(), ctx.f64_ty()],
    );
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _params) = fb.create_block_with_params(&[(TypeId::I32, "a"), (TypeId::F64, "b")]);
    fb.switch_to_block(entry);
    let v = fb.constant(2i32);
    let fv = fb.constant(1.0f64);
    fb.ret(&[v, fv]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(
        text.contains("define i32 @test(i32 %a, double %b)"),
        "expected define header with params, got: {}",
        text
    );
    assert!(
        text.contains("i32 %a, double %b"),
        "expected typed params, got: {}",
        text
    );
    assert!(text.contains("ret"), "expected ret, got: {}", text);
}

#[test]
fn display_param_names_bound() {
    // create_block_with_params 的参数名现在绑定到参数 value → 块参数显示 %x
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(ctx.i32_ty(), "x")], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("f", ctx.clone(), sig);
    let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "x")]);
    fb.switch_to_block(entry);
    let r = fb.iadd(params[0], params[0]);
    fb.ret(&[r]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(
        text.contains("define i32 @f(i32 %x)"),
        "param value should bind to its name, got: {}",
        text
    );
    assert!(
        text.contains("add i32 %x, %x"),
        "param name used in operands, got: {}",
        text
    );
    assert!(
        text.contains("ret i32 %"),
        "ret should use % name, got: {}",
        text
    );
}

#[test]
fn display_unnamed_values_get_indexed_names() {
    // 不绑定的值自动编号（%v{index}），唯一且带 % 前缀
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("f", ctx.clone(), sig);
    let entry = fb.create_block();
    fb.switch_to_block(entry);
    let a = fb.constant(1i32);
    let b = fb.constant(2i32);
    let r = fb.iadd(a, b);
    fb.ret(&[r]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(
        text.contains("%v"),
        "unnamed values get %v names, got: {}",
        text
    );
    // %v 前缀（LLVM 合法），不是裸 v
    assert!(!text.contains("iadd v"), "no bare v names, got: {}", text);
}

#[test]
fn display_disambiguates_duplicate_names() {
    // 两个值绑定同名 → display 消歧为 %x / %x_1（SSA 唯一）
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(ctx.i32_ty(), "x")], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("f", ctx.clone(), sig);
    let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "x")]);
    fb.switch_to_block(entry);
    let a = fb.iadd(params[0], params[0]);
    fb.bind_name(a, "x"); // 与参数同名 → 消歧 %x / %x_1
    let r = fb.iadd(a, a);
    fb.ret(&[r]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(
        text.contains("%x_1 = add i32 %x, %x"),
        "duplicate names disambiguated, got: {}",
        text
    );
    assert!(
        text.contains("ret i32 %"),
        "result uses name, got: {}",
        text
    );
}

#[test]
fn bind_name_overwrites() {
    // bind_name 可覆盖更新（同名重绑）
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("f", ctx.clone(), sig);
    let entry = fb.create_block();
    fb.switch_to_block(entry);
    let x = fb.constant(1i32);
    let a = fb.iadd(x, x);
    fb.bind_name(a, "first");
    fb.bind_name(a, "second");
    let r = fb.iadd(a, a);
    fb.ret(&[r]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(
        text.contains("%second"),
        "bind_name overwrites, got: {}",
        text
    );
    assert!(!text.contains("%first"), "old name gone, got: {}", text);
}

#[test]
fn bind_block_name_shows_label() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("f", ctx.clone(), sig);
    let entry = fb.create_block();
    fb.bind_block_name(entry, "entry");
    fb.switch_to_block(entry);
    let r = fb.constant(1i32);
    fb.ret(&[r]);
    let func = fb.finish().expect("build");
    // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    let text = format!(
        "{}",
        FunctionDisplay {
            func: &func,
            store: &store,
            module: None,
        }
    );
    assert!(
        text.contains("\"entry\":"),
        "block name shown, got: {}",
        text
    );
}
