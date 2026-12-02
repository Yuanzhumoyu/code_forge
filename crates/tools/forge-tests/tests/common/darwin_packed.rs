//! Darwin ARM64 的窄命名栈槽和匿名区边界；不注册尚未验证的正式平台绑定。
use super::{execute_aarch64, llvm_c_abi};
use code_forge::backend::{CompileContext, CompileOptions, CompileSession, arm64};
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use std::sync::Arc;

const CONV: &str = "packed_arm64_probe";
const VALUES: [u64; 12] = [
    1,
    2,
    3,
    4,
    5,
    6,
    7,
    8,
    0x91,
    0xb6,
    0xe3a5f089,
    0x1177aabbccdd9922,
];

fn registry() -> forge_abi::AbiRegistry {
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules("aapcs64").unwrap().clone();
    rules.name = CONV.into();
    rules.aliases.clear();
    rules.variadic_stack_only = true;
    rules.stack.named_slot_bytes = Some(1);
    rules.hidden.va_list = Some(forge_abi::rules::VaListDecl::Preset(
        "darwin_arm64_stack".into(),
    ));
    let mut binding = registry.binding("arm64", "aapcs64").unwrap().clone();
    binding.conv = CONV.into();
    binding.frontend.clear();
    binding.object.clear();
    // Mach-O 的调用重定位由独立链接器消费；不沿用 ELF 编号，也不发布为正式 Apple 绑定。
    binding.link = forge_abi::AbiBinding::from_toml(
        r#"
isa="arm64"
conv="packed_arm64_probe"
[pools]
[link.macho]
call26={encoding="native", type=2, clear_bits=[{start=0,width=26}]}
"#,
    )
    .unwrap()
    .link;
    registry.insert_rules(rules).unwrap();
    registry.insert_binding(binding).unwrap();
    registry
}

fn module(receiver: bool) -> Module {
    let mut module = Module::new();
    let convention = CallConvId::named(CONV);
    let mut params = vec![(TypeId::I64, "gp"); 8];
    params.extend([(TypeId::I8, "i"), (TypeId::I8, "j")]);
    let signature = FunctionSignature::new(&params, &[TypeId::I64])
        .with_calling_convention(convention.clone())
        .with_variadic(true);
    let mut b = if receiver {
        FunctionBuilder::new("forge", module.types.clone(), signature)
    } else {
        let decl = FunctionBuilder::new("native", module.types.clone(), signature)
            .finish()
            .unwrap();
        let native = module.add_function(decl);
        let mut b = FunctionBuilder::new(
            "forge",
            module.types.clone(),
            FunctionSignature::new(&[], &[TypeId::I64]).with_calling_convention(convention),
        );
        b.create_entry_block();
        let args: Vec<_> = params
            .iter()
            .map(|p| p.0)
            .chain([TypeId::I32, TypeId::I64])
            .zip(VALUES)
            .map(|(ty, v)| b.const_int(v, ty))
            .collect();
        let result = b.call(native, &args, &[TypeId::I64]);
        b.ret(&result);
        module.add_function(b.finish().unwrap());
        return module;
    };
    let (_, named) = b.create_entry_block();
    let ap = b.va_start();
    let k = b.va_arg(ap, TypeId::I32);
    let l = b.va_arg(ap, TypeId::I64);
    let mut values = named[..8].to_vec();
    for &v in &named[8..] {
        values.push(b.uextend(v, TypeId::I64));
    }
    values.push(b.uextend(k, TypeId::I64));
    values.push(l);
    let scale = b.constant(33i64);
    let mut r = b.constant(1i64);
    for v in values {
        let p = b.imul(r, scale);
        r = b.iadd(p, v);
    }
    b.ret(&[r]);
    module.add_function(b.finish().unwrap());
    module
}

#[test]
fn clang_darwin_packed_variadic_bidirectional() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("独立 Darwin ARM64 栈参数验收需要 QEMU");
    exercise(
        "darwin_arm64_packed_varargs",
        |name, function, image, expected| {
            assert_eq!(execute_aarch64(function, image), expected, "{name}");
        },
    );
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[path = "darwin_packed_sdk.rs"]
mod sdk;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn sdk_packed_variadic_bidirectional() {
    let suite = sdk::suite();
    exercise(
        "darwin_arm64_packed_native_sdk",
        |name, _, image, expected| {
            sdk::verify(&suite, name, &image.directory, expected);
        },
    );
}

// 两种消费方式共用声明、布局与对象构造，但原生门禁不执行 QEMU，亦不据裸机结果判定通过。
fn exercise(
    matrix: &str,
    verify: impl Fn(&str, &super::CompiledFunction, llvm_c_abi::Image, u64) + std::panic::RefUnwindSafe,
) {
    let expected = VALUES
        .into_iter()
        .fold(1_u64, |s, v| s.wrapping_mul(33).wrapping_add(v));
    let mut cases = Vec::new();
    for (level, options) in [
        ("O0", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        for (receiver, direction) in [(true, "clang_to_forge"), (false, "forge_to_clang")] {
            let name = format!("{level}-{direction}");
            cases.push(CaseResult::observe(name.clone(), || {
                let mut flags = vec!["-std=c23"];
                if receiver {
                    flags.push("-DFORGE_RECEIVES");
                }
                let (function, image) = llvm_c_abi::build(
                    &format!("darwin-packed-{name}"),
                    "arm64-apple-macos11",
                    ("native.c", include_str!("../fixtures/darwin-packed.c")),
                    &flags,
                    |target, layout| {
                        let mut module = module(receiver);
                        module.set_data_layout(layout);
                        let context = CompileContext::new_with_abi(
                            Arc::new(arm64::TargetMachine::new()),
                            options.clone().with_object_target(Some(Arc::new(target))),
                            Arc::new(registry()),
                        );
                        CompileSession::from_context(Arc::new(context))
                            .compile_module(&module)
                            .unwrap()
                    },
                );
                verify(&name, &function, image, expected);
                Outcome::Executed
            }));
        }
    }
    let report = MatrixReport::new(matrix, cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 4, "{report:?}");
}
