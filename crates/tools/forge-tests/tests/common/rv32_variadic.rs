//! ILP32D 变参独立参照：寄存器对齐空洞、寄存器／栈拆分和间接对象都由 Clang 决定。
//! RISC-V psABI 的整数变参规则按 XLEN=32 执行，double 的对象宽度仍为 64 位。
use code_forge::prelude::*;

// 两个非零半字同时验证 a0:a1 的返回位置；错误输入必须回传零。
const EXACT: u64 = 0x4950_4c32_5641_5247;

fn check_integer(b: &mut FunctionBuilder, ok: Value, got: Value, want: i64, ty: TypeId) -> Value {
    let want = b.const_int(want, ty);
    let equal = b.icmp(IntCC::Eq, got, want);
    b.band(ok, equal)
}

pub fn fixture(gp: usize, receiver: bool) -> (Module, String, u64) {
    let mut module = Module::new();
    let types = module.types.clone();
    let small = types.borrow_mut().struct_anon(vec![TypeId::I32; 2], false);
    let big = types.borrow_mut().struct_anon(vec![TypeId::I32; 3], false);
    let convention = CallConvId::named("ilp32d");
    let params = vec![(TypeId::I32, "fixed"); gp];
    let signature = FunctionSignature::new(&params, &[TypeId::I64])
        .with_variadic(true)
        .with_calling_convention(convention.clone());
    let fixed: Vec<_> = (0..gp).map(|index| (100 + index) as u64).collect();
    if receiver {
        let mut builder = FunctionBuilder::new("forge", types, signature);
        let (_, args) = builder.create_entry_block();
        let mut ok = builder.const_bool(true);
        for (index, arg) in args.into_iter().enumerate() {
            ok = check_integer(&mut builder, ok, arg, 100 + index as i64, TypeId::I32);
        }
        let ap = builder.va_start();
        let small_value = builder.va_arg(ap, small);
        for (index, want) in [3, 7].into_iter().enumerate() {
            let got = builder.extract_value(small_value, index as u32);
            ok = check_integer(&mut builder, ok, got, want, TypeId::I32);
        }
        let word = builder.va_arg(ap, TypeId::I64);
        ok = check_integer(&mut builder, ok, word, 0x1122_3344_5566_7788, TypeId::I64);
        let float = builder.va_arg(ap, TypeId::F64);
        let seven = builder.const_int(7, TypeId::I32);
        let want_float = builder.sitofp(seven, TypeId::F64);
        let equal = builder.fcmp(FloatCC::Oeq, float, want_float);
        ok = builder.band(ok, equal);
        let big_value = builder.va_arg(ap, big);
        for (index, want) in [3, 7, 11].into_iter().enumerate() {
            let got = builder.extract_value(big_value, index as u32);
            ok = check_integer(&mut builder, ok, got, want, TypeId::I32);
        }
        let tail = builder.va_arg(ap, TypeId::I32);
        ok = check_integer(&mut builder, ok, tail, 9, TypeId::I32);
        let exact = builder.const_int(i128::from(EXACT), TypeId::I64);
        let zero = builder.const_int(0, TypeId::I64);
        let status = builder.select(ok, exact, zero);
        builder.ret(&[status]);
        module.add_function(builder.finish().unwrap());
    } else {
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
        let mut args: Vec<_> = fixed
            .iter()
            .map(|value| builder.const_int(i128::from(*value), TypeId::I32))
            .collect();
        let mut object = builder.undef(small);
        for (index, number) in [3, 7].into_iter().enumerate() {
            let field = builder.const_int(number, TypeId::I32);
            object = builder.insert_value(object, field, index as u32);
        }
        args.push(object);
        args.push(builder.const_int(0x1122_3344_5566_7788i64, TypeId::I64));
        // 用真正的目标数值转换构造 double，避免需要 RV64 的 fmv.d.x 常量捷径。
        let seven = builder.const_int(7, TypeId::I32);
        args.push(builder.sitofp(seven, TypeId::F64));
        let mut object = builder.undef(big);
        for (index, number) in [3, 7, 11].into_iter().enumerate() {
            let field = builder.const_int(number, TypeId::I32);
            object = builder.insert_value(object, field, index as u32);
        }
        args.push(object);
        args.push(builder.const_int(9, TypeId::I32));
        let good = builder.call(callee, &args, &[TypeId::I64])[0];
        // 第二次调用只对调小聚合字段与 64 位字的两半。旧求和不变，按位置读取必须拒绝。
        let mut swapped = builder.undef(small);
        for (index, number) in [7, 3].into_iter().enumerate() {
            let field = builder.const_int(number, TypeId::I32);
            swapped = builder.insert_value(swapped, field, index as u32);
        }
        args[gp] = swapped;
        args[gp + 1] = builder.const_int(0x5566_7788_1122_3344i64, TypeId::I64);
        let bad = builder.call(callee, &args, &[TypeId::I64])[0];
        let zero = builder.const_int(0, TypeId::I64);
        let rejected = builder.icmp(IntCC::Eq, bad, zero);
        let status = builder.select(rejected, good, zero);
        builder.ret(&[status]);
        module.add_function(builder.finish().unwrap());
    }
    let declarations = (0..gp)
        .map(|index| format!("int g{index}"))
        .collect::<Vec<_>>()
        .join(",");
    let mut arguments = fixed.iter().map(u64::to_string).collect::<Vec<_>>();
    arguments.extend(
        [
            "(Small){3,7}",
            "0x1122334455667788ULL",
            "7.0",
            "(Big){3,7,11}",
            "9",
        ]
        .map(str::to_owned),
    );
    let definitions = "typedef unsigned long long U; typedef struct {int a,b;} Small; typedef struct {int a,b,c;} Big;";
    let entry = "__attribute__((section(\".text.entry\")))";
    let c = if receiver {
        let mut swapped = arguments.clone();
        swapped[gp] = "(Small){7,3}".into();
        swapped[gp + 1] = "0x5566778811223344ULL".into();
        format!(
            "{definitions} extern U forge({declarations},...); {entry} U entry(void) {{ U good=forge({}); U bad=forge({}); return bad==0 ? good : 0; }}",
            arguments.join(","),
            swapped.join(",")
        )
    } else {
        let mut body = String::from("int ok=1;");
        for index in 0..gp {
            body.push_str(&format!("ok &= g{index}=={};", 100 + index));
        }
        body.push_str(&format!(
            "__builtin_va_list ap; __builtin_va_start(ap,g{});",
            gp - 1
        ));
        body.push_str("Small s=__builtin_va_arg(ap,Small); U w=__builtin_va_arg(ap,U); double f=__builtin_va_arg(ap,double); Big b=__builtin_va_arg(ap,Big); int tail=__builtin_va_arg(ap,int); __builtin_va_end(ap); ok &= s.a==3 && s.b==7 && w==0x1122334455667788ULL && f==7.0 && b.a==3 && b.b==7 && b.c==11 && tail==9; return ok ? 0x49504c3256415247ULL : 0;");
        format!(
            "{definitions} U native({declarations},...) {{ {body} }} extern U forge(void); {entry} U entry(void) {{ return forge(); }}"
        )
    };
    (module, c, EXACT)
}
