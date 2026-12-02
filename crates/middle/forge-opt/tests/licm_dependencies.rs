//! 外提必须保留 preheader 定义/初始化次序及跨块依赖，块编号不代表执行顺序。
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::*;
use forge_opt::{OptimizationPass, loops::licm::LicmPass};

#[test]
fn hoisted_object_access_follows_initialization_and_dependency_order() {
    for bits in [8, 16, 32, 64] {
        let mut b = FunctionBuilder::new(
            "licm_objects",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::BOOL, "condition")], &[]),
        );
        let mut layout = DataLayout::default();
        layout.pointer_layout.insert(0, (bits / 8, bits / 8));
        b.set_data_layout(layout);
        let (entry, args) = b.create_entry_block();
        let p = b.alloca_aligned(TypeId::I8, 8, 2);
        let zero = b.const_int(0, TypeId::I8);
        b.store(zero, p);
        // 先分配使用者块，再分配定义块，揭露按编号克隆指令的错误。
        let user = b.create_block();
        let header = b.create_block();
        let exit = b.create_block();
        b.switch_to_block(entry);
        b.jump(header, &[]);
        b.switch_to_block(header);
        let int = match bits {
            8 => TypeId::I8,
            16 => TypeId::I16,
            32 => TypeId::I32,
            _ => TypeId::I64,
        };
        let index = b.const_int(1, int);
        let ptr = b.gep(p, &[index], TypeId::I8);
        b.branch(args[0], user, &[], exit, &[]);
        b.switch_to_block(user);
        let loaded = b.load_with_flags(ptr, TypeId::I8, MemFlags::NOTRAP);
        let one = b.const_int(1, TypeId::I8);
        let _sum = b.iadd(loaded, one);
        b.jump(header, &[]);
        b.switch_to_block(exit);
        b.ret(&[]);
        let mut f = b.finish().unwrap();
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        assert!(LicmPass::new().run_on_function(&mut f).unwrap().changed);
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        let order = &f.dfg.block(entry).inst_order;
        let store = order
            .iter()
            .position(|i| f.dfg.inst_data(*i).opcode == Opcode::Store)
            .unwrap();
        let load = order
            .iter()
            .position(|i| f.dfg.inst_data(*i).opcode == Opcode::Load)
            .unwrap();
        assert!(store < load);
        let ValueDef::Inst(id, _) = *f.dfg.value_def(loaded).unwrap() else {
            unreachable!()
        };
        assert_eq!(
            f.dfg.inst_data(id).block,
            entry,
            "外提保留原始 Value/Inst 身份"
        );
    }
}
