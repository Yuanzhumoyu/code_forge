use super::ir;
use forge_abi::{AbiRegistry, PoolSlot, SretRule, binding::RegSelector};

pub const CONVENTION: &str = "declared_result";

pub fn registry(isa: &str, base: &str, input: &str, echo: &str) -> AbiRegistry {
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules(base).unwrap().clone();
    rules.name = CONVENTION.into();
    rules.aliases.clear();
    rules.hidden.sret.push(SretRule {
        inreg: true,
        when: Default::default(),
        input: forge_abi::SretInput::Fixed(PoolSlot {
            pool: "declared_address".into(),
            slot: 0,
        }),
        echo: Some(PoolSlot {
            pool: "declared_echo".into(),
            slot: 0,
        }),
    });
    registry.insert_rules(rules).unwrap();
    let mut binding = registry.binding(isa, base).unwrap().clone();
    binding.conv = CONVENTION.into();
    binding.frontend.clear();
    binding.pools.insert(
        "declared_address".into(),
        vec![RegSelector::Name(input.into())],
    );
    binding
        .pools
        .insert("declared_echo".into(), vec![RegSelector::Name(echo.into())]);
    registry.insert_binding(binding).unwrap();
    AbiRegistry::decode_snapshot(&registry.encode_snapshot().unwrap()).unwrap()
}

pub fn module(base: &str, position: usize, marked: bool) -> ir::Module {
    let attribute = if marked { "inreg" } else { "" };
    let mut params = vec!["i64 %a".to_owned(), "i64 %b".to_owned()];
    params.insert(position, format!("ptr sret([2 x i64]) {attribute} %out"));
    let args = params.join(", ");
    let mut source = format!(
        r#"
@target = private constant ptr @write_result
define {CONVENTION} void @write_result({args}) {{
entry:
    %sum = add i64 %a, %b
    %bits = xor i64 %a, %b
    store i64 %sum, ptr %out
    %tail = getelementptr i64, ptr %out, i64 1
    store i64 %bits, ptr %tail
    ret void
}}
"#
    );
    for indirect in [false, true] {
        let name = if indirect { "indirect" } else { "direct" };
        let (load, callee) = if indirect {
            ("%callee = load ptr, ptr @target", "%callee")
        } else {
            ("", "@write_result")
        };
        source.push_str(&format!(
            r#"
define {base} i64 @{name}(i64 %a, i64 %b) {{
entry:
    %buffer = alloca [4 x i64], align 8
    %out = getelementptr i64, ptr %buffer, i64 1
    %tail = getelementptr i64, ptr %buffer, i64 2
    %guard = getelementptr i64, ptr %buffer, i64 3
    store i64 12345, ptr %buffer
    store i64 12345, ptr %guard
    store i64 54321, ptr %out
    store i64 54321, ptr %tail
    {load}
    call {CONVENTION} void {callee}({args})
    %first = load i64, ptr %out
    %second = load i64, ptr %tail
    %before = load i64, ptr %buffer
    %after = load i64, ptr %guard
    %sum = add i64 %a, %b
    %bits = xor i64 %a, %b
    %c0 = icmp eq i64 %first, %sum
    %c1 = icmp eq i64 %second, %bits
    %c2 = icmp eq i64 %before, 12345
    %c3 = icmp eq i64 %after, 12345
    %c01 = and i1 %c0, %c1
    %c23 = and i1 %c2, %c3
    %valid = and i1 %c01, %c23
    %result = zext i1 %valid to i64
    ret i64 %result
}}
"#
        ));
    }
    forge_ir_llvm_parser::parse_module(&source).unwrap()
}
