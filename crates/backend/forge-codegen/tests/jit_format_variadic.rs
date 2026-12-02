#![cfg(feature = "jit")]
//! v32 M3：format 截止 demo——callee 扫描 "iii\0"，每个 'i' 读一个 va_arg。
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::FunctionSignature;
use forge_ir::{GlobalVariable, IntCC, Module, TypeId};

#[test]
fn variadic_format_loop() {
    x86::ensure_registered();
    let mut module = Module::new();
    // 全局类型属于模块类型库，不能把另一类型库的动态 TypeId 移入模块。
    let ctx = module.types.clone();
    let i8_ty = TypeId::I8;
    let i64_ty = TypeId::I64;
    let fmt_ty = ctx.array_ty(i8_ty, 4);
    let fmt_g = module
        .add_global(GlobalVariable::constant("fmt", fmt_ty).with_init(b"iii\0".to_vec()))
        .expect("global");

    let sig_c = FunctionSignature::new(&[(TypeId::PTR, "fmt")], &[i64_ty]).with_variadic(true);
    let mut c = FunctionBuilder::new("sum_fmt", ctx.clone(), sig_c);
    let (entry, ep) = c.create_block_with_params(&[(TypeId::PTR, "fmt")]);
    c.switch_to_block(entry);
    let ap = c.va_start();
    let (loop_b, lp) = c.create_block_with_params(&[(TypeId::PTR, "p"), (i64_ty, "acc")]);
    let (body, _bodyp) = c.create_block_with_params(&[]);
    let (add_b, _addp) = c.create_block_with_params(&[]);
    let (step_b, step_p) = c.create_block_with_params(&[(i64_ty, "acc")]);
    let (exit, xp) = c.create_block_with_params(&[(i64_ty, "acc")]);
    c.switch_to_block(entry);
    let zero64 = c.const_int(0, i64_ty);
    c.jump(loop_b, &[ep[0], zero64]);

    c.switch_to_block(loop_b);
    let byte = c.load(lp[0], i8_ty);
    let zero8 = c.const_int(0, i8_ty);
    let end = c.icmp(IntCC::Eq, byte, zero8);
    c.branch(end, exit, &[lp[1]], body, &[]);

    c.switch_to_block(body);
    let ich = c.const_int(b'i' as i64, i8_ty);
    let is_i = c.icmp(IntCC::Eq, byte, ich);
    c.branch(is_i, add_b, &[], step_b, &[lp[1]]);

    c.switch_to_block(add_b);
    let v = c.va_arg(ap, i64_ty);
    let acc2 = c.iadd(lp[1], v);
    c.jump(step_b, &[acc2]);

    c.switch_to_block(step_b);
    let one = c.const_int(1, i64_ty);
    let next = c.gep(lp[0], &[one], i8_ty);
    c.jump(loop_b, &[next, step_p[0]]);

    c.switch_to_block(exit);
    c.ret(&[xp[0]]);
    let cref = module.add_function(c.finish().expect("sum_fmt"));

    let sig_m = FunctionSignature::new(&[], &[i64_ty]);
    let mut m = FunctionBuilder::new("main", ctx, sig_m);
    let (me, _) = m.create_block_with_params(&[]);
    m.switch_to_block(me);
    let fmt_ptr = m.global_addr(fmt_g);
    let a = m.const_int(10, i64_ty);
    let b = m.const_int(20, i64_ty);
    let d = m.const_int(30, i64_ty);
    let got = m.call(cref, &[fmt_ptr, a, b, d], &[i64_ty])[0];
    m.ret(&[got]);
    module.add_function(m.finish().expect("main"));

    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).expect("compile module");
    let f = jit
        .bind::<extern "C" fn() -> i64>("main")
        .expect("bind main");
    assert_eq!(unsafe { f.call() }, 60, "格式串 iii\\0 应读取 10+20+30");
    println!("variadic_format(iii,10,20,30)=60");
}
