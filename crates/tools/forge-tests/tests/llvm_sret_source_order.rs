//! Both LLVM/Forge directions exercise source-position addresses after real ABI allocation.
use code_forge::backend::{
    CompileContext, CompileOptions, CompileSession, CompiledFunction, TargetMachine,
};
use code_forge::prelude::OptimizationLevel;
use forge_abi::rules::{PoolExhaustion, TyPred};
use forge_abi::{
    AbiRegistry, ClassAction, ClassRule, ObjectMapping, SlotsSpec, SretFallback, SretInput,
};
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use std::sync::Arc;

#[path = "common/llvm_c_abi.rs"]
mod llvm_c_abi;

const CONVENTION: &str = "llvm_source_result";
const SEED: u64 = 0x0123_4567_89ab_cdef;
const GUARD: u64 = 0x5a5a_6b6b_7c7c_8d8d;

struct Profile {
    base: &'static str,
    llvm_conv: &'static str,
    source_regular: bool,
    // This oracle starts from raw LLVM aggregate formals, which are already below
    // the C object-classification boundary. Forge formals must describe that same
    // lowered contract: independent elements or an indivisible register group.
    flatten_input: bool,
}

fn registry(isa: &str, profile: &Profile) -> AbiRegistry {
    let base = profile.base;
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules(base).unwrap().clone();
    rules.name = CONVENTION.into();
    rules.aliases.clear();
    let fallback = if profile.source_regular {
        SretFallback::default()
    } else {
        let SretInput::Fixed(location) = &rules.hidden.sret[0].input else {
            panic!("the grouped oracle requires a declared dedicated result register");
        };
        SretFallback::Fixed(location.clone())
    };
    let source = SretInput::SourceParameter {
        pool: "int".into(),
        start_align: Default::default(),
        on_exhaustion: Default::default(),
        fallback,
    };
    if profile.source_regular {
        rules.hidden.sret[0].input = source.clone();
    }
    let mut marked = rules.hidden.sret[0].clone();
    marked.inreg = true;
    marked.input = source;
    rules.hidden.sret.push(marked);
    if !profile.flatten_input {
        // LLVM groups these array elements before register assignment. A failed
        // group goes inline on the stack and exhausts its own pool; it never
        // becomes the pointer that the C ABI uses for a large source object.
        for floating in [false, true] {
            rules.classify.insert(
                0,
                ClassRule {
                    when: TyPred {
                        kind: Some("aggregate".into()),
                        fields: Some(vec![
                            TyPred {
                                kind: Some(if floating { "float" } else { "int" }.into()),
                                size_gt: Some(7),
                                size_le: Some(8),
                                ..Default::default()
                            };
                            9
                        ]),
                        ..Default::default()
                    },
                    inreg: false,
                    requires_registers: false,
                    do_: ClassAction::Direct {
                        pool: if floating { "float" } else { "int" }.into(),
                        slots: SlotsSpec::Fixed(9),
                        mapping: if floating {
                            ObjectMapping::Fields
                        } else {
                            ObjectMapping::Chunks
                        },
                        on_exhaustion: PoolExhaustion::Exhaust,
                        start_align: Default::default(),
                    },
                },
            );
        }
    }
    registry.insert_rules(rules).unwrap();
    let mut binding = registry.binding(isa, base).unwrap().clone();
    binding.conv = CONVENTION.into();
    binding.frontend.clear();
    registry.insert_binding(binding).unwrap();
    registry
}

struct Shape {
    floating: bool,
    count: usize,
}

impl Shape {
    fn name(&self) -> String {
        format!(
            "{}{}",
            if self.floating { "float" } else { "integer" },
            self.count
        )
    }

    fn element(&self) -> &'static str {
        if self.floating { "double" } else { "i64" }
    }

    fn ty(&self) -> String {
        if self.count == 1 {
            self.element().into()
        } else {
            format!("[{} x {}]", self.count, self.element())
        }
    }

    fn values(&self) -> Vec<u64> {
        (0..self.count)
            .map(|i| {
                if self.floating {
                    0x3ff0_0000_0000_0000 + ((i as u64) << 48)
                } else {
                    0x0102_0304_0506_0708 + i as u64 * 17
                }
            })
            .collect()
    }

    fn arguments(&self) -> Vec<String> {
        self.values()
            .into_iter()
            .map(|value| {
                if self.floating {
                    format!("double 0x{value:016X}")
                } else {
                    format!("i64 {}", value as i64)
                }
            })
            .collect()
    }

    fn argument(&self) -> String {
        let values = self.arguments();
        if self.count == 1 {
            values[0].clone()
        } else {
            format!("{} [{}]", self.ty(), values.join(", "))
        }
    }

    fn total(&self) -> u64 {
        self.values()
            .into_iter()
            .fold(SEED, |total, value| total ^ value)
    }
}

fn parameters(shape: &Shape, position: usize, marked: bool, actual: bool, flatten: bool) -> String {
    let mut params = if flatten {
        if actual {
            shape.arguments()
        } else {
            (0..shape.count)
                .map(|index| format!("{} %input{index}", shape.element()))
                .collect()
        }
    } else if actual {
        vec![shape.argument()]
    } else {
        vec![format!("{} %input", shape.ty())]
    };
    // Translate the logical LLVM position through the explicit input expansion.
    // The nine-element predecessor places the Forge sret formal at index nine.
    let lowered_position = position * params.len();
    params.insert(
        lowered_position,
        format!(
            "ptr sret([2 x i64]){} %out",
            if marked { " inreg" } else { "" }
        ),
    );
    params.push(if actual {
        format!("i64 {}", SEED as i64)
    } else {
        "i64 %seed".into()
    });
    params.join(", ")
}

fn writer(
    conv: &str,
    name: &str,
    shape: &Shape,
    position: usize,
    marked: bool,
    llvm: bool,
    flatten: bool,
) -> String {
    let mut body = String::new();
    for index in 0..shape.count {
        let value = if flatten {
            format!("%input{index}")
        } else if shape.count == 1 {
            "%input".into()
        } else {
            body.push_str(&format!(
                "%part{index} = extractvalue {} %input, {index}\n",
                shape.ty()
            ));
            format!("%part{index}")
        };
        let bits = if shape.floating {
            body.push_str(&format!("%bits{index} = bitcast double {value} to i64\n"));
            format!("%bits{index}")
        } else {
            value
        };
        let previous = if index == 0 {
            "%seed".into()
        } else {
            format!("%total{}", index - 1)
        };
        body.push_str(&format!("%total{index} = xor i64 {previous}, {bits}\n"));
    }
    format!(
        r#"
define {} {conv} void @{name}({}) {} {{
entry:
    {body}
    store volatile i64 %total{}, ptr %out
    %tail = getelementptr i64, ptr %out, i64 1
    store volatile i64 %seed, ptr %tail
    ret void
}}
"#,
        if llvm { "internal" } else { "" },
        parameters(shape, position, marked, false, flatten),
        if llvm { "noinline" } else { "" },
        shape.count - 1,
    )
}

fn caller(
    conv: &str,
    name: &str,
    formals: &str,
    call: &str,
    shape: &Shape,
    llvm_entry: bool,
) -> String {
    format!(
        r#"
define {conv} i64 @{name}({formals}) {} {{
entry:
    %buffer = alloca [4 x i64], align 16
    %out = getelementptr i64, ptr %buffer, i64 1
    %tail = getelementptr i64, ptr %buffer, i64 2
    %guard = getelementptr i64, ptr %buffer, i64 3
    store volatile i64 {GUARD}, ptr %buffer
    store volatile i64 {GUARD}, ptr %guard
    store volatile i64 0, ptr %out
    store volatile i64 0, ptr %tail
    {call}
    %x = load volatile i64, ptr %out
    %y = load volatile i64, ptr %tail
    %before = load volatile i64, ptr %buffer
    %after = load volatile i64, ptr %guard
    %a = icmp eq i64 %x, {}
    %b = icmp eq i64 %y, {SEED}
    %c = icmp eq i64 %before, {GUARD}
    %d = icmp eq i64 %after, {GUARD}
    %ab = and i1 %a, %b
    %cd = and i1 %c, %d
    %ok = and i1 %ab, %cd
    %result = zext i1 %ok to i64
    ret i64 %result
}}
"#,
        if llvm_entry {
            "section \".text.entry\""
        } else {
            ""
        },
        shape.total() as i64,
    )
}

type Execute = fn(&CompiledFunction, llvm_c_abi::Image) -> u64;

fn verify<M: TargetMachine + 'static>(
    name: &str,
    factory: fn() -> M,
    profile: Profile,
    triple: &str,
    execute: Execute,
) {
    let Profile {
        base,
        llvm_conv,
        flatten_input,
        ..
    } = profile;
    let mut cases = Vec::new();
    for (level, options) in [
        ("off", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        for position in [0, 1] {
            for marked in [false, true] {
                for shape in [
                    Shape {
                        floating: false,
                        count: 1,
                    },
                    Shape {
                        floating: true,
                        count: 1,
                    },
                    Shape {
                        floating: false,
                        count: 9,
                    },
                    Shape {
                        floating: true,
                        count: 9,
                    },
                ] {
                    for receiver in [false, true] {
                        let case = format!(
                            "{level}/position-{position}/inreg-{marked}/{}/{}",
                            shape.name(),
                            if receiver {
                                "llvm_to_forge"
                            } else {
                                "forge_to_llvm"
                            }
                        );
                        cases.push(CaseResult::observe(case.clone(), || {
                            let machine = factory();
                            let registry = registry(machine.isa_info().name(), &profile);
                            let native_actual = parameters(&shape, position, marked, true, false);
                            let forge_actual = parameters(&shape, position, marked, true, flatten_input);
                            // LLVM accepts sret at the first two source positions; that verifier
                            // restriction is confined to these oracle fixtures, never ABI policy.
                            let declarations = parameters(&shape, position, marked, false, false);
                            let (forge, native) = if receiver {
                                (writer(CONVENTION, "forge", &shape, position, marked, false, flatten_input), format!(
                                    "declare {llvm_conv} void @forge({declarations})\n{}",
                                    caller("", "entry", "", &format!("call {llvm_conv} void @forge({native_actual})"), &shape, true)))
                            } else {
                                (caller(base, "forge", "ptr %callee", &format!("call {CONVENTION} void %callee({forge_actual})"), &shape, false), format!(
                                    "{}\ndeclare {llvm_conv} i64 @forge(ptr)\ndefine i64 @entry() section \".text.entry\" {{ %r = call {llvm_conv} i64 @forge(ptr @native) ret i64 %r }}",
                                    writer(llvm_conv, "native", &shape, position, marked, true, false)))
                            };
                            let module = code_forge::ir::text::parse_module(&forge).unwrap();
                            let (function, linked) = llvm_c_abi::build(&format!("{name}-{}", case.replace('/', "-")),
                                triple, ("native.ll", &native), &[], |target, layout| {
                                    let mut module = module;
                                    module.set_data_layout(layout);
                                    let options = options.clone().with_object_target(Some(Arc::new(target)));
                                    let context = Arc::new(CompileContext::new_with_abi(
                                        Arc::new(machine), options, Arc::new(registry)));
                                    CompileSession::from_context(context).compile_module(&module).unwrap()
                                });
                            assert!(function.relocations.is_empty());
                            assert_eq!(execute(&function, linked), 1);
                            Outcome::Executed
                        }));
                    }
                }
            }
        }
    }
    let report = MatrixReport::new(name, cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.cases.len(), 64);
    assert_eq!(report.counts().executed, 64, "{report:?}");
}

#[cfg(target_arch = "x86_64")]
#[test]
fn llvm_source_sret_host_sysv64_and_win64() {
    for (name, base, llvm_conv) in [
        ("llvm_source_sret_sysv64", "sysv64", ""),
        ("llvm_source_sret_win64", "win64", "win64cc"),
    ] {
        verify(
            name,
            code_forge::backend::x86::TargetMachine::new,
            Profile {
                base,
                llvm_conv,
                source_regular: true,
                flatten_input: true,
            },
            "x86_64-unknown-linux-gnu",
            |_, linked| {
                let memory = code_forge::mem::ExecutableMemory::new(&linked.bytes).unwrap();
                // SAFETY: The complete linked image has a no-argument SysV i64 entry.
                let entry: unsafe extern "sysv64" fn() -> u64 =
                    unsafe { memory.get_fn(linked.entry).unwrap() };
                unsafe { entry() }
            },
        );
    }
}

#[test]
fn llvm_source_sret_guest_aarch64() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("source sret requires QEMU aarch64");
    verify(
        "llvm_source_sret_aarch64",
        code_forge::backend::arm64::TargetMachine::new,
        Profile {
            base: "aapcs64",
            llvm_conv: "",
            source_regular: false,
            flatten_input: false,
        },
        "aarch64-unknown-linux-gnu",
        |function, linked| {
            forge_tests::exec::qemu_aarch64::exec_aarch64_code(
                &[(0, linked.into_function(function))],
                0,
                &[],
            )
            .unwrap()
        },
    );
}

#[test]
fn llvm_source_sret_guest_riscv64() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("source sret requires QEMU riscv64");
    verify(
        "llvm_source_sret_riscv64",
        code_forge::backend::riscv64::TargetMachine::new,
        Profile {
            base: "lp64d",
            llvm_conv: "",
            source_regular: true,
            flatten_input: true,
        },
        "riscv64-unknown-linux-gnu",
        |function, linked| {
            forge_tests::exec::qemu::exec_riscv64_code(
                &[(0, linked.into_function(function))],
                0,
                &[],
            )
            .unwrap()
        },
    );
}
