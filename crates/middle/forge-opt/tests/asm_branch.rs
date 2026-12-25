//! 有内存效果的终结符必须参与跨块 load 可用性和循环写集合。
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::*;
use forge_opt::{OptimizationPass, advanced::aegraph::AeGraphPass, loops::licm::LicmPass};

#[test]
fn aegraph_keeps_load_after_asm_exit() {
    let mut b = FunctionBuilder::new(
        "asm_memory",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I64]),
    );
    let (entry, p) = b.create_entry_block();
    let before = b.load(p[0], TypeId::I64);
    let done = b.create_block();
    b.switch_to_block(entry);
    b.asm_br("i,g", "", &p, Some((done, &[])), &[("exit", done, &[])]);
    b.switch_to_block(done);
    let after = b.load(p[0], TypeId::I64);
    let difference = b.isub(after, before);
    b.ret(&[difference]);
    let mut f = b.finish().unwrap();
    AeGraphPass::new().run_on_function(&mut f).unwrap();
    assert_eq!(
        f.dfg
            .insts()
            .filter(|(_, i)| i.opcode == Opcode::Load)
            .count(),
        2
    );
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
}

#[test]
fn licm_keeps_read_inside_loop_with_asm_write() {
    let mut b = FunctionBuilder::new(
        "asm_loop_memory",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::BOOL, "again")], &[]),
    );
    let (entry, p) = b.create_entry_block();
    let object = b.alloca(TypeId::I64, 1);
    let head = b.create_block();
    let tail = b.create_block();
    let done = b.create_block();
    b.switch_to_block(entry);
    b.jump(head, &[]);
    b.switch_to_block(head);
    let value = b.load_with_flags(object, TypeId::I64, MemFlags::NOTRAP);
    b.asm_br("i,g", "", &[object], Some((tail, &[])), &[]);
    b.switch_to_block(tail);
    b.branch(p[0], head, &[], done, &[]);
    b.switch_to_block(done);
    b.ret(&[]);
    let mut f = b.finish().unwrap();
    LicmPass::new().run_on_function(&mut f).unwrap();
    let ValueDef::Inst(id, _) = f.dfg.value_data(value).def else {
        panic!("load")
    };
    assert_eq!(f.dfg.inst_data(id).block, head);
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
}

#[test]
fn unroll_clones_output_captures_with_the_owning_branch() {
    use forge_opt::loops::loop_unroll::LoopUnrollPass;
    let mut b = FunctionBuilder::new(
        "asm_counted_loop",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I32]),
    );
    let (entry, _) = b.create_entry_block();
    let (head, iv) = b.create_block_with_tys(&[TypeId::I32]);
    let body = b.create_block();
    let normal = b.create_block();
    let label = b.create_block();
    let (done, result) = b.create_block_with_tys(&[TypeId::I32]);
    b.switch_to_block(entry);
    let zero = b.constant(0i32);
    let one = b.constant(1i32);
    let bound = b.constant(3i32);
    b.jump(head, &[zero]);
    b.switch_to_block(head);
    let more = b.icmp(IntCC::Slt, iv[0], bound);
    b.branch(more, body, &[], done, &iv);
    b.switch_to_block(body);
    b.asm_br("o,g", "", &[], Some((normal, &[])), &[("exit", label, &[])]);
    b.switch_to_block(normal);
    b.asm_result(0, TypeId::I32);
    let next = b.iadd(iv[0], one);
    b.jump(head, &[next]);
    b.switch_to_block(label);
    let output = b.asm_result(0, TypeId::I32);
    b.ret(&[output]);
    b.switch_to_block(done);
    b.ret(&result);
    let mut f = b.finish().unwrap();
    forge_opt::scalar::dead_code::DeadCodeElimPass::new()
        .run_on_function(&mut f)
        .unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    assert!(
        LoopUnrollPass::new()
            .run_on_function(&mut f)
            .unwrap()
            .changed
    );
    forge_opt::scalar::sccp::SccpPass::new()
        .run_on_function(&mut f)
        .unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    f.use_lists.verify(&f.dfg).unwrap();
    let branches: Vec<_> = f
        .dfg
        .blocks()
        .filter(|(block, _)| f.dfg.term_asm_br(*block).is_some())
        .map(|(block, _)| block)
        .collect();
    assert!(branches.len() > 1);
    for block in branches {
        assert_eq!(f.asm_output_captures(block).unwrap().len(), 2);
    }
}
