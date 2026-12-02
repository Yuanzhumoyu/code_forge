//! 内存读写提供独立位模式参照；Copy、块参数和前向使用不能省略必要的类间传递。
use crate::ir::{
    CallConvId, Function, FunctionBuilder, FunctionSignature, TypeContext, TypeId, Value,
};

#[derive(Clone, Copy, Debug)]
pub enum Mode {
    IntoFloat,
    FromFloat,
    RoundTrip,
    Double,
}

pub const MODES: [Mode; 4] = [
    Mode::IntoFloat,
    Mode::FromFloat,
    Mode::RoundTrip,
    Mode::Double,
];

fn raw_result(b: &mut FunctionBuilder, value: Value, raw: TypeId) -> Value {
    if raw == TypeId::I64 {
        value
    } else {
        b.uextend(value, TypeId::I64)
    }
}

pub fn build(convention: &str, floating: TypeId, mode: Mode, forward: bool) -> Function {
    let types = TypeContext::new();
    let raw = types.int_ty(types.scalar_bits(floating).unwrap());
    let mut b = FunctionBuilder::new(
        "scalar_bitcast",
        types,
        FunctionSignature::new(&[(TypeId::I64, "bits")], &[TypeId::I64])
            .with_calling_convention(CallConvId::named(convention)),
    );
    let (entry, params) = b.create_entry_block();
    let use_block = b.create_block();
    let definition = b.create_block();
    let carried = matches!(mode, Mode::RoundTrip).then(|| b.create_block_with_tys(&[floating]));
    b.switch_to_block(entry);
    b.jump(definition, &[]);
    b.switch_to_block(definition);
    let bits = if raw == TypeId::I64 {
        params[0]
    } else {
        b.ireduce(params[0], raw)
    };
    let slot = b.alloca(raw, 1);
    let result = match mode {
        Mode::FromFloat => {
            b.store(bits, slot);
            let value = b.fload(slot, floating);
            let value = b.copy(value);
            b.bitcast(value, raw)
        }
        Mode::IntoFloat | Mode::Double => {
            let mut value = b.bitcast(bits, floating);
            if matches!(mode, Mode::Double) {
                value = b.fadd(value, value);
            }
            b.jump(use_block, &[]);
            b.switch_to_block(use_block);
            b.fstore(value, slot);
            let loaded = b.load(slot, raw);
            let result = raw_result(&mut b, loaded, raw);
            b.ret(&[result]);
            let mut function = b.finish().unwrap();
            if forward {
                function.layout.block_order = vec![entry, use_block, definition];
            }
            return function;
        }
        Mode::RoundTrip => {
            let (carried_block, carried) = carried.as_ref().unwrap();
            let value = b.bitcast(bits, floating);
            let value = b.copy(value);
            b.jump(*carried_block, &[value]);
            b.switch_to_block(*carried_block);
            b.bitcast(carried[0], raw)
        }
    };
    b.jump(use_block, &[]);
    b.switch_to_block(use_block);
    let result = raw_result(&mut b, result, raw);
    b.ret(&[result]);
    let mut function = b.finish().unwrap();
    if forward {
        function.layout.block_order = if let Some((carried_block, _)) = carried {
            vec![entry, use_block, carried_block, definition]
        } else {
            vec![entry, use_block, definition]
        };
    }
    function
}

pub fn inputs(floating: TypeId, mode: Mode) -> Vec<u64> {
    if floating == TypeId::F32 {
        let mut bits: Vec<_> = [
            0u32,
            0x8000_0000,
            1,
            0x8000_0001,
            0x007f_ffff,
            0x0080_0000,
            1.25f32.to_bits(),
            (-7.5f32).to_bits(),
            f32::MAX.to_bits(),
            0x7f80_0000,
            0xff80_0000,
        ]
        .into_iter()
        .map(u64::from)
        .collect();
        if !matches!(mode, Mode::Double) {
            bits.extend([0x7fc1_2345u32, 0xffd5_4321, 0x7f81_3579].map(u64::from));
        }
        bits
    } else {
        let mut bits = vec![
            0,
            0x8000_0000_0000_0000,
            1,
            0x8000_0000_0000_0001,
            0x000f_ffff_ffff_ffff,
            0x0010_0000_0000_0000,
            1.25f64.to_bits(),
            (-7.5f64).to_bits(),
            f64::MAX.to_bits(),
            0x7ff0_0000_0000_0000,
            0xfff0_0000_0000_0000,
        ];
        if !matches!(mode, Mode::Double) {
            bits.extend([
                0x7ff8_1234_5678_9abc,
                0xfffc_abcd_9876_5432,
                0x7ff0_1357_9bdf_2468,
            ]);
        }
        bits
    }
}

pub fn expected(floating: TypeId, mode: Mode, bits: u64) -> u64 {
    if !matches!(mode, Mode::Double) {
        return bits;
    }
    if floating == TypeId::F32 {
        let value = f32::from_bits(bits as u32);
        u64::from((value + value).to_bits())
    } else {
        let value = f64::from_bits(bits);
        (value + value).to_bits()
    }
}
