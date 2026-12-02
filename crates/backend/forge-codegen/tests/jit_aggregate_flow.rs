#![cfg(all(feature = "jit", target_arch = "x86_64"))]
//! 用真实机器码观察聚合合流：同目标不同实参、循环并行交换和定义点快照。
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_ir::*;
use forge_opt::OptimizationLevel;
use std::sync::Arc;

#[test]
fn aggregate_loop_swaps_preserve_every_byte() {
    let types = TypeContext::new();
    let object = types.array_ty(TypeId::I8, 17);
    let mut b = FunctionBuilder::new(
        "aggregate_flow",
        types,
        FunctionSignature::new(
            &[
                (TypeId::PTR, "left"),
                (TypeId::PTR, "right"),
                (TypeId::PTR, "out"),
                (TypeId::I32, "count"),
                (TypeId::I32, "choice"),
            ],
            &[],
        ),
    );
    let (entry, p) = b.create_entry_block();
    let (repeat, r) =
        b.create_block_with_params(&[(object, "a"), (object, "b"), (TypeId::I32, "remaining")]);
    let (done, d) = b.create_block_with_params(&[(object, "a"), (object, "b")]);
    b.switch_to_block(entry);
    let left = b.load(p[0], object);
    let right = b.load(p[1], object);
    let changed = b.const_int(0xee, TypeId::I8);
    b.store(changed, p[0]);
    let zero = b.const_int(0, TypeId::I32);
    let reverse = b.icmp(IntCC::Ne, p[4], zero);
    b.branch(
        reverse,
        repeat,
        &[right, left, p[3]],
        repeat,
        &[left, right, p[3]],
    );
    b.switch_to_block(repeat);
    let again = b.icmp(IntCC::Ne, r[2], zero);
    let one = b.const_int(1, TypeId::I32);
    let next = b.isub(r[2], one);
    b.branch(again, repeat, &[r[1], r[0], next], done, &[r[0], r[1]]);
    b.switch_to_block(done);
    let two = b.const_int(2, TypeId::I32);
    let choose_second = b.icmp(IntCC::Eq, p[4], two);
    let selected = b.select(choose_second, d[1], d[0]);
    b.store(selected, p[2]);
    b.ret(&[]);
    let mut module = Module::new();
    module.add_function(b.finish().unwrap());
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).unwrap();
    let function = jit
        .bind::<extern "C" fn(*mut u8, *const u8, *mut u8, u32, u32)>("aggregate_flow")
        .unwrap();
    for count in 0..9 {
        for choice in 0..3 {
            let initial = std::array::from_fn::<_, 17, _>(|i| (i * 13 + 7) as u8);
            let right = std::array::from_fn::<_, 17, _>(|i| (i * 17 + 131) as u8);
            let mut left = initial;
            let mut output = [0; 17];
            // SAFETY: 所有对象具有精确的 17 字节有效范围，绑定签名与 IR 一致。
            unsafe {
                function.call(
                    left.as_mut_ptr(),
                    right.as_ptr(),
                    output.as_mut_ptr(),
                    count,
                    choice,
                );
            }
            let take_right = (choice != 0) ^ (count % 2 != 0) ^ (choice == 2);
            assert_eq!(
                output,
                if take_right { right } else { initial },
                "count={count}, choice={choice}"
            );
            assert_eq!(left[0], 0xee);
        }
    }
}

#[test]
fn aggregate_call_results_flow_into_selected_call_arguments() {
    for level in [OptimizationLevel::O0, OptimizationLevel::O2] {
        let types = TypeContext::new();
        // 嵌套 packed 字段与非整载体短尾共存，传递必须保留全部对象字节。
        let tail = types.array_ty(TypeId::I8, 14);
        let object = types
            .borrow_mut()
            .struct_anon(vec![TypeId::I8, TypeId::I16, tail], true);
        let mut module = Module::new();
        let mut b = FunctionBuilder::new(
            "make",
            types.clone(),
            FunctionSignature::new(&[(TypeId::PTR, "src")], &[object]),
        );
        let (_, args) = b.create_entry_block();
        let value = b.load(args[0], object);
        b.ret(&[value]);
        let make = module.add_function(b.finish().unwrap());
        let mut b = FunctionBuilder::new(
            "save",
            types.clone(),
            FunctionSignature::new(&[(object, "value"), (TypeId::PTR, "out")], &[]),
        );
        let (_, args) = b.create_entry_block();
        b.store(args[0], args[1]);
        b.ret(&[]);
        let save = module.add_function(b.finish().unwrap());
        let mut b = FunctionBuilder::new(
            "call_flow",
            types,
            FunctionSignature::new(
                &[
                    (TypeId::PTR, "left"),
                    (TypeId::PTR, "right"),
                    (TypeId::PTR, "out"),
                    (TypeId::I32, "choice"),
                ],
                &[],
            ),
        );
        let (entry, p) = b.create_entry_block();
        let (merge, m) = b.create_block_with_params(&[(object, "first"), (object, "second")]);
        b.switch_to_block(entry);
        let left = b.call(make, &[p[0]], &[object])[0];
        let right = b.call(make, &[p[1]], &[object])[0];
        let zero = b.const_int(0, TypeId::I32);
        let cond = b.icmp(IntCC::Ne, p[3], zero);
        b.branch(cond, merge, &[right, left], merge, &[left, right]);
        b.switch_to_block(merge);
        let selected = b.select(cond, m[0], m[1]);
        b.call(save, &[selected, p[2]], &[]);
        b.ret(&[]);
        module.add_function(b.finish().unwrap());
        let mut jit = JitLoader::from_context(Arc::new(forge_codegen::CompileContext::new(
            Arc::new(x86::TargetMachine::new()),
            forge_codegen::CompileOptions::new().with_opt_level(level),
        )));
        jit.compile_module(&module).unwrap();
        let function = jit
            .bind::<extern "C" fn(*const u8, *const u8, *mut u8, u32)>("call_flow")
            .unwrap();
        let left = std::array::from_fn::<_, 17, _>(|i| (i * 13 + 7) as u8);
        let right = std::array::from_fn::<_, 17, _>(|i| (i * 17 + 131) as u8);
        for choice in [0, 1] {
            let mut out = [0; 17];
            // SAFETY: packed 对象具有 17 字节有效存储，函数绑定与指针参数签名一致。
            unsafe {
                function.call(left.as_ptr(), right.as_ptr(), out.as_mut_ptr(), choice);
            }
            assert_eq!(out, right, "level={level:?}, choice={choice}");
        }
    }
}
