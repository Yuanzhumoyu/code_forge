//! 传出区字节数是帧布局参数，指针结果的宽度由目标 DataLayout 决定。
use forge_ir::*;

fn function(bits: u32) -> (Function, Inst) {
    let mut b = FunctionBuilder::new(
        "outgoing",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::PTR]),
    );
    let mut layout = DataLayout::default();
    layout.pointer_layout.insert(0, (bits / 8, bits / 8));
    b.set_data_layout(layout);
    let (block, _) = b.create_entry_block();
    let zero = b.const_int(0, TypeId::I8);
    let ptr = b.inttoptr(zero, TypeId::PTR);
    b.ret(&[ptr]);
    let mut f = b.finish().unwrap();
    let inst = f.make_inst(
        Opcode::OutgoingArgAddr,
        block,
        smallvec::smallvec![],
        smallvec::smallvec![Immediate::Uint(37)],
        &[TypeId::PTR],
        InstFlags::NONE,
    );
    f.ret(block, [f.dfg.inst_data(inst).results[0]]);
    (f, inst)
}

#[test]
fn outgoing_address_contract_rejects_malformed_ir_on_every_pointer_width() {
    for bits in [8, 16, 32, 64] {
        let (f, id) = function(bits);
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        let mut module = Module::new();
        module.types = f.types.clone();
        module.add_function(f.clone());
        let decoded = Module::from_binary(&module.to_binary()).unwrap();
        let restored = decoded.get_function(FuncRef::new(0));
        let address = restored
            .dfg
            .insts()
            .find(|(_, i)| i.opcode == Opcode::OutgoingArgAddr)
            .unwrap()
            .1;
        assert_eq!(address.immediates.as_slice(), &[Immediate::Uint(37)]);
        assert_eq!(restored.types.borrow().scalar_bits(TypeId::PTR), Some(bits));
        for imms in [
            smallvec::smallvec![],
            smallvec::smallvec![Immediate::Int(37)],
            smallvec::smallvec![Immediate::Uint(u64::from(u32::MAX) + 1)],
            smallvec::smallvec![Immediate::Uint(37), Immediate::Uint(0)],
        ] {
            let mut bad = f.clone();
            bad.dfg.inst_mut(id).immediates = imms;
            assert!(Verifier::with_ctx(bad.types.clone()).verify(&bad).is_err());
        }
        let mut bad = f.clone();
        let value = bad.dfg.inst_data(id).results[0];
        bad.dfg.inst_mut(id).operands.push(value);
        assert!(Verifier::with_ctx(bad.types.clone()).verify(&bad).is_err());
        let mut bad = f.clone();
        bad.dfg.inst_mut(id).results.clear();
        assert!(Verifier::with_ctx(bad.types.clone()).verify(&bad).is_err());
        let mut bad = f.clone();
        let result = bad.dfg.make_value(TypeId::I64, ValueDef::Inst(id, 0));
        bad.dfg.inst_mut(id).results[0] = result;
        assert!(Verifier::with_ctx(bad.types.clone()).verify(&bad).is_err());
    }
}
