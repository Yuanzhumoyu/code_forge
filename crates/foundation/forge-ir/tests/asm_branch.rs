//! 汇编出口参与 CFG/SSA；标签编号不能依赖指针位宽或编码位移单位。
use forge_ir::*;

fn branch(bits: u32) -> (Function, Block, Block) {
    let mut b = FunctionBuilder::new(
        "asm_edges",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]),
    );
    let mut layout = DataLayout::default();
    layout.pointer_layout.insert(0, (bits / 8, bits / 8));
    b.set_data_layout(layout);
    let (entry, p) = b.create_entry_block();
    let (done, q) = b.create_block_with_tys(&[TypeId::I32]);
    b.switch_to_block(entry);
    let next = b.const_int(73, TypeId::I32);
    b.asm_br(
        "i,g",
        "test {0}, {0}\njcc e, exit",
        &p,
        Some((done, &p)),
        &[("exit", done, &[next])],
    );
    b.switch_to_block(done);
    b.ret(&q);
    (b.finish().unwrap(), entry, done)
}

#[test]
fn cfg_and_binary_preserve_each_edge_on_all_pointer_widths() {
    for bits in [8, 16, 32, 64, 128] {
        let (mut f, entry, done) = branch(bits);
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        assert!(f.predecessors().get(done).unwrap().contains(&entry));
        let view = f.dfg.term_asm_br(entry).unwrap();
        assert_eq!(view.edges.len(), 2);
        assert_ne!(view.edges[0].args, view.edges[1].args);
        let mut m = Module::new();
        m.types = f.types.clone();
        m.add_function(f.clone());
        let decoded = Module::from_binary(&m.to_binary()).unwrap();
        let got = decoded
            .get_function(FuncRef::new(0))
            .dfg
            .term_asm_br(entry)
            .unwrap();
        assert_eq!(got.inputs, view.inputs);
        for (a, b) in got.edges.iter().zip(&view.edges) {
            assert_eq!((a.name, a.target, a.args), (b.name, b.target, b.args));
        }
        // 修改所有同目标边时，各边参数必须分别保留；use-list 由写入口更新。
        f.remove_block_param(done, 0);
        assert!(
            f.dfg
                .term_asm_br(entry)
                .unwrap()
                .edges
                .iter()
                .all(|e| e.args.is_empty())
        );
        assert!(f.use_lists.verify(&f.dfg).is_ok());
    }
}

#[test]
fn malformed_asm_edges_are_rejected() {
    let (f, entry, _) = branch(32);
    let term = f.dfg.block_terminator(entry).unwrap();
    for case in 0..7 {
        let mut bad = f.clone();
        let empty = bad.types.intern_str("");
        let output = bad.types.intern_str("o,g");
        let raw = bad.dfg.inst_mut(term);
        match case {
            0 => raw.immediates[2] = Immediate::Uint(u64::MAX),
            1 => raw.immediates[3] = Immediate::Uint(2),
            2 => raw.immediates[5] = Immediate::Uint(1),
            3 => raw.immediates[6] = Immediate::Uint(0),
            4 => raw.immediates[7] = Immediate::String(empty),
            5 => raw.immediates[0] = Immediate::String(output),
            _ => {
                raw.immediates.pop();
            }
        }
        assert!(
            Verifier::with_ctx(bad.types.clone()).verify(&bad).is_err(),
            "case={case}"
        );
    }
}

#[test]
fn retarget_refreshes_cfg_and_noreturn_has_no_fallthrough() {
    let (mut f, entry, done) = branch(32);
    let old_arg = f.dfg.term_asm_br(entry).unwrap().inputs[0];
    // 先填缓存，再改 CFG；两条同目标边都必须迁移。
    assert!(f.predecessors().get(done).unwrap().contains(&entry));
    let (replacement, _) = f.append_block(&[TypeId::I32]);
    f.unreachable(replacement);
    f.retarget_terminator(entry, done, replacement);
    assert_eq!(f.dfg.block_successors(entry), [replacement]);
    assert!(f.predecessors().get(done).is_none_or(|p| p.is_empty()));
    assert!(f.predecessors().get(replacement).unwrap().contains(&entry));
    f.replace_terminator_args(entry, replacement, [old_arg]);
    assert!(
        f.dfg
            .term_asm_br(entry)
            .unwrap()
            .edges
            .iter()
            .all(|e| e.args == [old_arg])
    );
    assert!(f.use_lists.verify(&f.dfg).is_ok());
    let empty = f.types.intern_str("");
    f.asm_br(entry, empty, empty, &[], false, &[]);
    assert!(f.dfg.block_successors(entry).is_empty());
    assert!(!f.dfg.term_asm_br(entry).unwrap().fallthrough);
}

#[cfg(feature = "text")]
#[test]
fn text_keeps_different_values_for_same_target_edges() {
    let (f, _, _) = branch(16);
    let text = forge_ir::text::TextExt::to_text(&f, &forge_ir_llvm_text::LlvmPrint).expect("print");
    let parsed = forge_ir_llvm::parse_module(&text).unwrap();
    let f = parsed.get_function(FuncRef::new(0));
    Verifier::with_ctx(f.types.clone()).verify(f).unwrap();
    let view = f.dfg.term_asm_br(f.entry_block.unwrap()).unwrap();
    assert_eq!(view.edges.len(), 2);
    assert_ne!(view.edges[0].args, view.edges[1].args);
    assert_eq!(
        text,
        forge_ir::text::TextExt::to_text(&f, &forge_ir_llvm_text::LlvmPrint).expect("print")
    );
}

#[cfg(feature = "text")]
#[test]
fn callbr_is_never_silently_replaced_by_a_jump() {
    let source = "define void @f() { entry: callbr void asm sideeffect \"jmp ${0:l}\", \"!i\"() to label %next [label %other] next: ret void other: ret void }";
    assert!(forge_ir_llvm::parse_module(source).is_err());
    for source in [
        include_str!("llvm_assembler_cases/callbr.ll"),
        include_str!("llvm_assembler_cases/call-arg-is-callee.ll"),
    ] {
        let error = forge_ir_llvm::parse_module(source)
            .err()
            .expect("callbr must be rejected");
        assert!(error.to_string().contains("callbr"), "{error}");
    }
}

fn output_branch(bits: u32) -> (Function, Block, [Block; 2]) {
    let mut b = FunctionBuilder::new(
        "asm_outputs",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I16, TypeId::PTR]),
    );
    let mut layout = DataLayout::default();
    layout.pointer_layout.insert(0, (bits / 8, bits / 8));
    b.set_data_layout(layout);
    let (entry, _) = b.create_entry_block();
    let exits = [b.create_block(), b.create_block()];
    b.switch_to_block(entry);
    b.asm_br(
        "o,g;o,g",
        "",
        &[],
        Some((exits[0], &[])),
        &[("exit", exits[1], &[])],
    );
    for exit in exits {
        b.switch_to_block(exit);
        let integer = b.asm_result(0, TypeId::I16);
        let pointer = b.asm_result(1, TypeId::PTR);
        b.ret(&[integer, pointer]);
    }
    (b.finish().unwrap(), entry, exits)
}

#[test]
fn outputs_are_defined_on_each_exit_independent_of_pointer_width() {
    for bits in [8, 16, 32, 64, 128] {
        let (f, entry, _) = output_branch(bits);
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        f.use_lists.verify(&f.dfg).unwrap();
        let captures = f.asm_output_captures(entry).unwrap();
        assert_eq!(captures.len(), 2);
        assert!(captures.iter().all(|c| c.len() == 2));
        assert_ne!(captures[0], captures[1]);
        let mut module = Module::new();
        module.types = f.types.clone();
        module.add_function(f.clone());
        let decoded = Module::from_binary(&module.to_binary()).unwrap();
        let decoded = decoded.get_function(FuncRef::new(0));
        Verifier::with_ctx(decoded.types.clone())
            .verify(decoded)
            .unwrap();
        assert_eq!(decoded.asm_output_captures(entry).unwrap(), captures);
        #[cfg(feature = "text")]
        {
            let text = forge_ir::text::TextExt::to_text(&f, &forge_ir_llvm_text::LlvmPrint)
                .expect("print");
            let parsed = forge_ir_llvm::parse_module(&text).unwrap();
            let parsed = parsed.get_function(FuncRef::new(0));
            Verifier::with_ctx(parsed.types.clone())
                .verify(parsed)
                .unwrap();
            assert_eq!(
                text,
                forge_ir::text::TextExt::to_text(&parsed, &forge_ir_llvm_text::LlvmPrint)
                    .expect("print")
            );
        }
    }
}

#[test]
fn malformed_output_ownership_and_capture_order_are_rejected() {
    let (f, entry, exits) = output_branch(32);
    let captures = f.asm_output_captures(entry).unwrap();
    for case in 0..9 {
        let mut bad = f.clone();
        match case {
            0 => bad.dfg.inst_mut(captures[0][0]).immediates[0] = Immediate::Uint(1),
            1 => bad.dfg.block_mut(exits[0]).inst_order.swap(0, 1),
            2 => {
                // 同一汇编的两条边也不能共享捕获块：入口必须对应唯一出口。
                bad.retarget_terminator(entry, exits[1], exits[0]);
            }
            3 => {
                let (extra, _) = bad.append_block(&[]);
                bad.jump(extra, exits[0], []);
            }
            4 => {
                let value = bad.dfg.inst_data(captures[0][0]).results[0];
                bad.dfg.set_value_type(value, TypeId::I32);
            }
            5 => bad.dfg.inst_mut(captures[0][0]).opcode = Opcode::Undef,
            6 => {
                let second = captures[0][1];
                bad.dfg.inst_mut(second).immediates[0] = Immediate::Uint(0);
            }
            7 => {
                // 脱离拥有者后，即使 SSA 使用仍局部合法，捕获也没有物理来源。
                bad.jump(entry, exits[0], []);
            }
            _ => {
                let value = bad.dfg.inst_data(captures[0][0]).results[0];
                let constraints = bad.types.intern_str("i,g;o,g;o,g");
                let text = bad.types.intern_str("");
                let label = bad.types.intern_str("exit");
                bad.asm_br(
                    entry,
                    constraints,
                    text,
                    &[value],
                    true,
                    &[(text, exits[0], &[]), (label, exits[1], &[])],
                );
            }
        }
        assert!(
            Verifier::with_ctx(bad.types.clone()).verify(&bad).is_err(),
            "case={case}"
        );
    }
}
