//! 入边变换保留真实边身份与非边输入，覆盖重复目标的四种终结符。
use forge_ir::*;

#[test]
fn edge_mapping_preserves_distinct_payloads_and_operation_inputs() {
    for kind in [
        TermKind::Branch,
        TermKind::Switch,
        TermKind::Invoke,
        TermKind::AsmBr,
    ] {
        let mut b = FunctionBuilder::new(
            "edge_map",
            TypeContext::new(),
            FunctionSignature::new(
                &[
                    (TypeId::I8, "left"),
                    (TypeId::I8, "right"),
                    (TypeId::BOOL, "choose"),
                ],
                &[],
            ),
        );
        let (entry, p) = b.create_entry_block();
        let (target, original_param) = b.create_block_with_tys(&[TypeId::I8]);
        b.switch_to_block(entry);
        b.branch(p[2], target, &[p[0]], target, &[p[1]]);
        b.switch_to_block(target);
        b.ret(&[]);
        let mut f = b.finish().unwrap();
        let empty = f.types.intern_str("");
        let label = f.types.intern_str("exit");
        match kind {
            TermKind::Switch => f.switch(entry, p[0], target, [p[0]], &[(1, target, &[p[1]])]),
            TermKind::Invoke => f.invoke(
                entry,
                FuncRef::new(0),
                [p[2]],
                TypeId::VOID,
                target,
                [p[0]],
                target,
                [p[1]],
            ),
            TermKind::AsmBr => f.asm_br(
                entry,
                empty,
                empty,
                &[p[2]],
                true,
                &[(empty, target, &[p[0]]), (label, target, &[p[1]])],
            ),
            _ => {}
        }
        f.split_block_param_shallow(target, 0, &[TypeId::I8, TypeId::I8]);
        f.dfg.set_value_type(original_param[0], TypeId::VOID);
        assert_eq!(
            f.dfg.edge_args_to(entry, target),
            vec![&[p[0]][..], &[p[1]][..]]
        );
        assert_eq!(f.dfg.common_edge_arg(entry, target, 0), None);
        let mut seen = Vec::new();
        f.try_map_edge_args(entry, |_, destination, args| -> Result<_, IrError> {
            assert_eq!(destination, target);
            seen.push(args.to_vec());
            Ok(vec![args[0], args[0]])
        })
        .unwrap();
        assert_eq!(seen, vec![vec![p[0]], vec![p[1]]]);
        match kind {
            TermKind::Branch => {
                let (cond, _, yes, _, no) = f.dfg.term_branch(entry).unwrap();
                assert_eq!(cond, p[2]);
                assert_eq!((yes, no), (&[p[0], p[0]][..], &[p[1], p[1]][..]));
            }
            TermKind::Switch => {
                let view = f.dfg.term_switch(entry).unwrap();
                assert_eq!(view.discriminant, p[0]);
                assert_eq!(view.default_args, [p[0], p[0]]);
                assert_eq!(view.cases[0].args, [p[1], p[1]]);
            }
            TermKind::Invoke => {
                let (callee, args, ty, _, normal, _, unwind) = f.dfg.term_invoke(entry).unwrap();
                assert_eq!(callee, FuncRef::new(0));
                assert_eq!(args, [p[2]]);
                assert_eq!(ty, TypeId::VOID);
                assert_eq!(normal, [p[0], p[0]]);
                assert_eq!(unwind, [p[1], p[1]]);
            }
            TermKind::AsmBr => {
                let view = f.dfg.term_asm_br(entry).unwrap();
                assert_eq!(view.inputs, [p[2]]);
                assert!(view.fallthrough);
                assert_eq!(view.edges[1].name, label);
                assert_eq!(view.edges[0].args, [p[0], p[0]]);
                assert_eq!(view.edges[1].args, [p[1], p[1]]);
            }
            _ => unreachable!(),
        }
        f.use_lists.verify(&f.dfg).unwrap();
        // 删除必须对两条边同步执行，并更新剩余参数的定义下标。
        let remaining = f.dfg.block_param_values(target)[1];
        f.remove_block_param(target, 0);
        assert_eq!(
            f.dfg.value_def(remaining),
            Some(&ValueDef::Param(target, 0))
        );
        assert_eq!(
            f.dfg.edge_args_to(entry, target),
            vec![&[p[0]][..], &[p[1]][..]]
        );
        f.replace_terminator_args(entry, target, [p[0]]);
        assert_eq!(f.dfg.common_edge_arg(entry, target, 0), Some(p[0]));
        f.splice_terminator_args(entry, target, 0, &[p[0], p[1]]);
        assert_eq!(
            f.dfg.edge_args_to(entry, target),
            vec![&[p[0], p[1]][..], &[p[0], p[1]][..]]
        );
        f.use_lists.verify(&f.dfg).unwrap();
    }
}

#[cfg(feature = "text")]
#[test]
fn repeated_target_text_preserves_each_value() {
    for switch in [false, true] {
        let mut b = FunctionBuilder::new(
            "edge_text",
            TypeContext::new(),
            FunctionSignature::new(
                &[
                    (TypeId::I32, "left"),
                    (TypeId::I32, "right"),
                    (TypeId::BOOL, "cond"),
                ],
                &[TypeId::I32],
            ),
        );
        let (entry, p) = b.create_entry_block();
        let (merge, m) = b.create_block_with_tys(&[TypeId::I32]);
        b.switch_to_block(entry);
        b.branch(p[2], merge, &[p[0]], merge, &[p[1]]);
        b.switch_to_block(merge);
        b.ret(&m);
        let mut f = b.finish().unwrap();
        if switch {
            f.switch(entry, p[0], merge, [p[0]], &[(1, merge, &[p[1]])]);
        }
        let text =
            forge_ir::text::TextExt::to_text(&f, &forge_ir_llvm_text::LlvmPrint).expect("print");
        let module = forge_ir_llvm::parse_module(&text).unwrap();
        let decoded = module.get_function(module.find_function("edge_text").unwrap());
        let source = decoded.entry();
        let target = decoded.dfg.block_successors(source)[0];
        let params = decoded.dfg.block_param_values(source);
        assert_eq!(
            decoded.dfg.edge_args_to(source, target),
            vec![&[params[0]][..], &[params[1]][..]]
        );
        Verifier::with_ctx(decoded.types.clone())
            .verify(decoded)
            .unwrap();
    }
}
