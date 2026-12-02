//! AAPCS64 未命名 HVA 必须按整组分配；不能因部分 SIMD 槽空闲而拆到栈上。
use super::*;

#[derive(Clone, Copy, Debug)]
enum Shape {
    Pair,
    DifferentLanes,
    NestedFour,
}

impl Shape {
    fn members(self) -> usize {
        match self {
            Self::NestedFour => 4,
            _ => 2,
        }
    }

    fn ir(self, module: &Module) -> TypeId {
        let mut types = module.types.borrow_mut();
        let fields = match self {
            Self::Pair => vec![types.vector_ty(TypeId::I32, 4); 2],
            Self::DifferentLanes => vec![
                types.vector_ty(TypeId::I32, 4),
                types.vector_ty(TypeId::F32, 4),
            ],
            Self::NestedFour => {
                let words = types.vector_ty(TypeId::I32, 2);
                let halves = types.vector_ty(TypeId::I16, 4);
                let a = types.array_ty(words, 2);
                let inner = types.struct_anon(vec![a], false);
                vec![inner, types.array_ty(halves, 2)]
            }
        };
        types.struct_anon(fields, false)
    }
}

fn fixture(shape: Shape, fp: usize, receiver: bool) -> Module {
    let mut m = Module::new();
    let hva = shape.ir(&m);
    let types = m.types.clone();
    let cc = CallConvId::named("aapcs64");
    let mut params = vec![
        (TypeId::PTR, "seen"),
        (TypeId::PTR, "next_fp"),
        (TypeId::PTR, "next_gp"),
    ];
    params.extend(std::iter::repeat_n((TypeId::F64, "fixed"), fp));
    let sig = FunctionSignature::new(&params, &[])
        .with_variadic(true)
        .with_calling_convention(cc.clone());
    if receiver {
        let mut b = FunctionBuilder::new("forge", types, sig);
        let (_, args) = b.create_entry_block();
        let ap = b.va_start();
        // 输出分别写回独立对象；不能把向量值转成指针或用无序的 lane 求和代替。
        for (i, ty) in [hva, TypeId::F64, TypeId::I64].into_iter().enumerate() {
            let v = b.va_arg(ap, ty);
            if ty == TypeId::F64 {
                b.fstore(v, args[i]);
            } else {
                b.store(v, args[i]);
            }
        }
        b.ret(&[]);
        m.add_function(b.finish().unwrap());
    } else {
        let external = m.add_function(
            FunctionBuilder::new("native", types.clone(), sig)
                .finish()
                .unwrap(),
        );
        let wrapper = FunctionSignature::new(
            &[
                (TypeId::PTR, "input"),
                (TypeId::PTR, "seen"),
                (TypeId::PTR, "next_fp"),
                (TypeId::PTR, "next_gp"),
            ],
            &[],
        )
        .with_calling_convention(cc);
        let mut b = FunctionBuilder::new("forge", types, wrapper);
        let (_, args) = b.create_entry_block();
        let mut call = args[1..].to_vec();
        call.extend((0..fp).map(|i| b.constant((i + 1) as f64)));
        // 只有前缀进入签名。对象按值传递，随后两个哨兵单独检查两类游标。
        call.push(b.load(args[0], hva));
        call.push(b.constant(-75.25f64));
        call.push(b.constant(0x0123_4567_89ab_cdefi64));
        b.call(external, &call, &[]);
        b.ret(&[]);
        m.add_function(b.finish().unwrap());
    }
    m
}

pub(super) fn cases(triple: &str, observe: HvaObserver) -> Vec<CaseResult> {
    let mut cases = vec![];
    for shape in [Shape::Pair, Shape::DifferentLanes, Shape::NestedFour] {
        for (pressure, fp) in [
            ("room", 1),
            ("exact", 8 - shape.members()),
            ("partial", 9 - shape.members()),
            ("exhausted", 8),
        ] {
            for (level, options) in [
                ("O0", CompileOptions::off()),
                ("O2", CompileOptions::speed(OptimizationLevel::O2)),
            ] {
                for receiver in [true, false] {
                    let side = if receiver {
                        "clang_to_forge"
                    } else {
                        "forge_to_clang"
                    };
                    let name = format!("{shape:?}-{pressure}-{level}-{side}");
                    cases.push(CaseResult::observe(name.clone(), || {
                        let mut m = fixture(shape, fp, receiver);
                        let ext = m.find_function("native");
                        assert_eq!(ext.is_some(), !receiver);
                        let shape_flag = format!("-DSHAPE={shape:?}");
                        let prefix = format!(
                            "-DPREFIX={}",
                            (0..fp)
                                .map(|i| format!("double f{i}"))
                                .collect::<Vec<_>>()
                                .join(",")
                        );
                        let values = format!(
                            "-DVALUES={}",
                            (1..=fp)
                                .map(|i| format!("{i}.0"))
                                .collect::<Vec<_>>()
                                .join(",")
                        );
                        let last = format!("-DLAST=f{}", fp - 1);
                        let mut flags =
                            vec!["-DHVA_VARIADIC", &shape_flag, &prefix, &values, &last];
                        if receiver {
                            flags.push("-DFORGE_RECEIVES");
                        }
                        let (function, image) = llvm_c_abi::build(
                            &format!("va-hva-{name}"),
                            triple,
                            ("native.c", include_str!("../fixtures/aapcs64-hva.c")),
                            &flags,
                            |target, layout| {
                                m.set_data_layout(layout);
                                CompileSession::for_module(arm64::TargetMachine::new(), &m)
                                    .unwrap()
                                    .with_options(
                                        options.clone().with_object_target(Some(Arc::new(target))),
                                    )
                                    .compile_module(&m)
                                    .unwrap()
                            },
                        );
                        assert_external_dependencies(&function, ext);
                        observe(&name, &function, image)
                    }));
                }
            }
        }
    }
    cases
}

#[test]
fn clang_aapcs64_variadic_hva() {
    let cases = cases("aarch64-none-elf", execute_hva);
    let report = MatrixReport::new("clang_aapcs64_variadic_hva", cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 48, "{report:?}");
}
