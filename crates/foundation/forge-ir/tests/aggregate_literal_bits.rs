//! Literal bit patterns are checked before code generation or ABI classification.
use forge_ir::ValueDef;
use forge_ir_llvm_parser::parse_function;

#[test]
fn nested_floating_bit_patterns_preserve_high_bits_and_payloads() {
    let function = parse_function(
        "define { [3 x double], float } @literal() {\nentry:\n\
         ret { [3 x double], float } { [3 x double] [double 0x3FF0000000000000, \
         double 0x8000000000000000, double 0x7FF8123456789ABC], float 0x7FC12345 }\n}\n",
    )
    .unwrap();
    let (_, root) = function
        .dfg
        .values()
        .find_map(|(value, data)| match data.def {
            ValueDef::AggConst(id) => Some((value, id)),
            _ => None,
        })
        .unwrap();
    let root = function.constants.agg(root).unwrap();
    let doubles = function.constants.agg(root.children[0]).unwrap();
    for (id, expected) in doubles.children.iter().zip([
        0x3ff0_0000_0000_0000u128,
        0x8000_0000_0000_0000,
        0x7ff8_1234_5678_9abc,
    ]) {
        let actual = function.constants.bits(*id).unwrap();
        assert_eq!(actual.width, 64);
        assert_eq!(actual.bits as u64, expected as u64);
    }
    let single = function.constants.bits(root.children[1]).unwrap();
    assert_eq!(single.width, 32);
    assert_eq!(single.bits as u32, 0x7fc1_2345);
}

#[test]
fn narrow_and_wide_integer_members_use_the_declared_width() {
    for width in [7, 24, 64, 127, 128, 257] {
        let function = parse_function(&format!(
            "define [2 x i{width}] @literal() {{\nentry:\n\
             ret [2 x i{width}] [i{width} -1, i{width} 0x123456789ABCDEF]\n}}\n",
        ))
        .unwrap();
        let id = function
            .dfg
            .values()
            .find_map(|(_, data)| match data.def {
                ValueDef::AggConst(id) => Some(id),
                _ => None,
            })
            .unwrap();
        let aggregate = function.constants.agg(id).unwrap();
        if width <= 128 {
            let negative = function.constants.bits(aggregate.children[0]).unwrap();
            let positive = function.constants.bits(aggregate.children[1]).unwrap();
            let mask = u128::MAX >> (128 - width);
            assert_eq!(negative.width, width);
            assert_eq!(negative.bits & mask, mask);
            assert_eq!(positive.width, width);
            assert_eq!(positive.bits & mask, 0x0123_4567_89ab_cdef & mask);
        } else {
            assert_eq!(
                function.constants.big(aggregate.children[0]).unwrap(),
                &forge_ir::Big::from(-1i64).truncate_to_bits(width)
            );
            assert_eq!(
                function.constants.big(aggregate.children[1]).unwrap(),
                &forge_ir::Big::from(0x0123_4567_89ab_cdefu64).truncate_to_bits(width)
            );
        }
    }
}
