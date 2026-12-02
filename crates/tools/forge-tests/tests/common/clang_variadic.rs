//! 两侧独立构造变参调用；C 侧由 Clang 的内建 va_list 消费实际参数。
use code_forge::prelude::*;

fn score(builder: &mut FunctionBuilder, value: Value, ty: TypeId, fields: &[TypeId]) -> Value {
    if ty == TypeId::I64 {
        value
    } else if ty == TypeId::F64 {
        builder.fptosi(value, TypeId::I64)
    } else if ty == TypeId::I128 {
        let shift = builder.const_int(64, TypeId::I128);
        let high = builder.ushr(value, shift);
        let high = builder.ireduce(high, TypeId::I64);
        let low = builder.ireduce(value, TypeId::I64);
        builder.iadd(high, low)
    } else if fields.iter().all(|field| *field == TypeId::F64) {
        let mut sum = builder.extract_value(value, 0);
        for index in 1..fields.len() {
            let field = builder.extract_value(value, index as u32);
            sum = builder.fadd(sum, field);
        }
        builder.fptosi(sum, TypeId::I64)
    } else {
        let mut sum = builder.constant(0i64);
        for (index, field_ty) in fields.iter().enumerate() {
            let field = builder.extract_value(value, index as u32);
            let field = score(builder, field, *field_ty, &[]);
            sum = builder.iadd(sum, field);
        }
        sum
    }
}

pub fn fixture(
    gp: usize,
    fp: usize,
    objects: bool,
    receiver: bool,
    abi: &str,
) -> (Module, String, u64) {
    let params: Vec<_> = (0..gp)
        .map(|_| (TypeId::I64, "gp"))
        .chain((0..fp).map(|_| (TypeId::F64, "fp")))
        .collect();
    let c_params: Vec<_> = (0..gp)
        .map(|index| format!("I g{index}"))
        .chain((0..fp).map(|index| format!("double f{index}")))
        .collect();
    let fixed_values: Vec<_> = (0..gp)
        .map(|index| (100 + index) as u64)
        .chain((0..fp).map(|index| (200 + index) as u64))
        .collect();
    let mut c_values: Vec<_> = fixed_values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            if index < gp {
                format!("{value}LL")
            } else {
                format!("{value}.0")
            }
        })
        .collect();
    let mut module = Module::new();
    let types = module.types.clone();
    let mixed_fields = vec![TypeId::I64, TypeId::F64];
    let hfa_fields = vec![TypeId::F64; 3];
    let big_fields = vec![TypeId::I64; 3];
    let mixed = types.borrow_mut().struct_anon(mixed_fields.clone(), false);
    let hfa = types.borrow_mut().struct_anon(hfa_fields.clone(), false);
    let big = types.borrow_mut().struct_anon(big_fields.clone(), false);
    let payload = if objects {
        vec![
            (mixed, mixed_fields),
            (hfa, hfa_fields),
            (TypeId::I128, vec![]),
            (big, big_fields),
            (TypeId::I64, vec![]),
            (TypeId::F64, vec![]),
        ]
    } else {
        (0..10)
            .flat_map(|_| [(TypeId::I64, vec![]), (TypeId::F64, vec![])])
            .collect()
    };
    let convention = CallConvId::named(abi);
    let signature = FunctionSignature::new(&params, &[TypeId::I64])
        .with_variadic(true)
        .with_calling_convention(convention.clone());
    let mut c_body = String::from("I sum=0;");
    for index in 0..gp {
        c_body.push_str(&format!("sum+=g{index};"));
    }
    for index in 0..fp {
        c_body.push_str(&format!("sum+=(I)f{index};"));
    }
    let last = if fp == 0 {
        format!("g{}", gp - 1)
    } else {
        format!("f{}", fp - 1)
    };
    c_body.push_str(&format!("VA_LIST ap; VA_START(ap,{last});"));
    if objects {
        c_values.extend(
            [
                "(Mixed){17,2.5}",
                "(Hfa){1.25,2.5,4.75}",
                "((W)13<<64)|7",
                "(Big){3,7,11}",
                "9LL",
                "3.5",
            ]
            .map(str::to_owned),
        );
        c_body.push_str("Mixed m=VA_ARG(ap,Mixed); Hfa h=VA_ARG(ap,Hfa); W w=VA_ARG(ap,W); Big b=VA_ARG(ap,Big); sum+=m.a+(I)m.b+(I)(h.a+h.b+h.c)+(I)(w>>64)+(I)w+b.a+b.b+b.c; sum+=VA_ARG(ap,I); sum+=(I)VA_ARG(ap,double);");
    } else {
        for index in 0..10 {
            c_values.push(format!("{}LL", index * 2 + 1));
            c_values.push(format!("{}.0", index * 2 + 2));
            c_body.push_str("sum+=VA_ARG(ap,I); sum+=(I)VA_ARG(ap,double);");
        }
    }
    c_body.push_str("VA_END(ap); return sum;");
    let expected = fixed_values.iter().sum::<u64>() + if objects { 80 } else { 210 };
    if receiver {
        let mut builder = FunctionBuilder::new("forge", types, signature);
        let (_, args) = builder.create_entry_block();
        let mut sum = builder.constant(0i64);
        for (value, (ty, _)) in args.iter().zip(&params) {
            let value = score(&mut builder, *value, *ty, &[]);
            sum = builder.iadd(sum, value);
        }
        let ap = builder.va_start();
        for (ty, fields) in &payload {
            let value = builder.va_arg(ap, *ty);
            let value = score(&mut builder, value, *ty, fields);
            sum = builder.iadd(sum, value);
        }
        builder.ret(&[sum]);
        module.add_function(builder.finish().unwrap());
    } else {
        // 声明只记录固定前缀；调用处的额外类型必须经过真正的变参分类。
        let declaration = FunctionBuilder::new("native", types.clone(), signature)
            .finish()
            .unwrap();
        let callee = module.add_function(declaration);
        let mut builder = FunctionBuilder::new(
            "forge",
            types,
            FunctionSignature::new(&[], &[TypeId::I64]).with_calling_convention(convention),
        );
        builder.create_entry_block();
        let mut args: Vec<_> = params
            .iter()
            .zip(&fixed_values)
            .map(|((ty, _), value)| {
                if *ty == TypeId::I64 {
                    builder.const_int(*value as i128, *ty)
                } else {
                    builder.const_float((*value as f64).to_bits(), *ty)
                }
            })
            .collect();
        if objects {
            for (ty, fields, values) in [
                (mixed, &[TypeId::I64, TypeId::F64][..], &[17.0f64, 2.5][..]),
                (hfa, &[TypeId::F64; 3][..], &[1.25f64, 2.5, 4.75][..]),
            ] {
                let mut value = builder.undef(ty);
                for (index, (field, number)) in fields.iter().zip(values).enumerate() {
                    let field = if *field == TypeId::I64 {
                        builder.const_int(*number as i128, *field)
                    } else {
                        builder.const_float(number.to_bits(), *field)
                    };
                    value = builder.insert_value(value, field, index as u32);
                }
                args.push(value);
            }
            args.push(builder.const_int((13i128 << 64) | 7, TypeId::I128));
            let mut value = builder.undef(big);
            for (index, number) in [3i64, 7, 11].into_iter().enumerate() {
                let field = builder.constant(number);
                value = builder.insert_value(value, field, index as u32);
            }
            args.push(value);
            args.push(builder.constant(9i64));
            args.push(builder.constant(3.5f64));
        } else {
            for index in 0..10 {
                args.push(builder.constant((index * 2 + 1) as i64));
                args.push(builder.constant((index * 2 + 2) as f64));
            }
        }
        let result = builder.call(callee, &args, &[TypeId::I64]);
        builder.ret(&result);
        module.add_function(builder.finish().unwrap());
    }
    let macros = if abi == "win64" {
        "#define API __attribute__((ms_abi))\n#define VA_LIST __builtin_ms_va_list\n#define VA_START __builtin_ms_va_start\n#define VA_END __builtin_ms_va_end\n"
    } else {
        "#define API\n#define VA_LIST __builtin_va_list\n#define VA_START __builtin_va_start\n#define VA_END __builtin_va_end\n"
    };
    let c_params = c_params.join(",");
    let c_values = c_values.join(",");
    let c = if receiver {
        format!(
            "{}\n{macros}extern API I forge({c_params},...); I entry(void) {{ return forge({c_values}); }}",
            super::C_TYPES
        )
    } else {
        format!(
            "{}\n{macros}#define VA_ARG __builtin_va_arg\nAPI I native({c_params},...) {{ {c_body} }} extern API I forge(void); I entry(void) {{ return forge(); }}",
            super::C_TYPES
        )
    };
    (module, c, expected)
}
