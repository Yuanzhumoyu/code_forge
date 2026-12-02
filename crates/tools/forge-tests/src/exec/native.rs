//! 原生产物先链接，再通过真实编译的适配函数调用。Rust 边界只有指针和 u64；
//! 窄整数、指针和浮点转换在 IR 中表达，被调函数的原始契约不被改写。
use super::channel::{self, Arguments, ResultChannel};
use code_forge::backend::{
    CompileContext, CompileSession, CompiledArtifact, CompiledModule, CompiledUnit, TargetMachine,
};
use code_forge::prelude::*;
use std::sync::Arc;

mod prepared;
pub use prepared::{PreparedNativeCall, PreparedNativeModule};

/// 手写机器码的整数寄存器参照。它没有源码签名，调用契约由汇编测试明确承担。
/// 地址、布局和重定位仍用共同镜像链接器；运行时名字不会隐式查宿主目录。
pub(super) fn execute_code(
    code: &code_forge::CompiledFunction,
    args: &[u64],
) -> Result<u64, String> {
    let machine = code_forge::backend::x86::TargetMachine::new();
    let host = machine
        .host_abi()
        .ok_or("native assembly has no host ABI reference")?;
    if !host.supports(&code.target)
        || !host.supports_features(code.target.features())
        || args.len() > 4
    {
        return Err("native assembly target or register argument count is unsupported".into());
    }
    let size = code
        .code
        .len()
        .checked_add(code.alignment as usize)
        .ok_or("native code size overflow")?;
    let mut memory =
        code_forge::mem::ExecutableMemory::new(&vec![0; size]).map_err(|e| e.to_string())?;
    let functions = [(0, code.clone())];
    let input = super::image::ImageInput::code(&functions, None)?;
    let image = input.link(&[], memory.as_ptr() as u64, 1, size)?;
    let offset = image.code_offset(0)?;
    // SAFETY: 私有映射尚未调用，链接已全部成功；长度受分配预算限制。
    unsafe { memory.modify(|bytes| bytes[..image.bytes.len()].copy_from_slice(&image.bytes)) }
        .map_err(|e| e.to_string())?;
    // SAFETY: 调用方交付的是整数参数/返回寄存器的独立汇编参照，映射在调用期间存活。
    unsafe {
        Ok(match args {
            [] => memory
                .get_fn::<extern "C" fn() -> u64>(offset)
                .map_err(|e| e.to_string())?(),
            [a] => memory
                .get_fn::<extern "C" fn(u64) -> u64>(offset)
                .map_err(|e| e.to_string())?(*a),
            [a, b] => memory
                .get_fn::<extern "C" fn(u64, u64) -> u64>(offset)
                .map_err(|e| e.to_string())?(*a, *b),
            [a, b, c] => memory
                .get_fn::<extern "C" fn(u64, u64, u64) -> u64>(offset)
                .map_err(|e| e.to_string())?(*a, *b, *c),
            [a, b, c, d] => memory
                .get_fn::<extern "C" fn(u64, u64, u64, u64) -> u64>(offset)
                .map_err(|e| e.to_string())?(*a, *b, *c, *d),
            _ => unreachable!(),
        })
    }
}

pub(super) fn execute<M: TargetMachine>(
    context: Arc<CompileContext<M>>,
    artifact: &CompiledArtifact,
    args: &[u64],
    arguments: Arguments,
    result: ResultChannel,
) -> Result<u64, String> {
    channel::validate(artifact, args, arguments, result)?;
    let module = CompiledModule::single(CompiledUnit {
        id: FuncRef::new(0),
        name: "entry".into(),
        artifact: artifact.clone(),
        symbol: Default::default(),
    });
    execute_modules(context, &[&module], 0, "entry", args, arguments, result)
}

/// 按实际链接地址选择所属定义；声明可跨模块解析，私有同名函数不会混淆契约。
pub(super) fn execute_modules<M: TargetMachine>(
    context: Arc<CompileContext<M>>,
    modules: &[&CompiledModule],
    main_module: usize,
    main: &str,
    args: &[u64],
    arguments: Arguments,
    result: ResultChannel,
) -> Result<u64, String> {
    if main_module >= modules.len() {
        return Err("unknown native module".into());
    }
    let prepared = PreparedNativeModule::new(context, modules)?;
    let call = prepared.prepare(main_module, main, arguments, result)?;
    // SAFETY: 测试执行入口的调用方负责函数语义及外部数据地址有效；
    // 准备对象保活代码、数据、适配器与实例资源，每次调用仍核对实参数量。
    unsafe { call.call(args) }
}

fn compile_adapter<M: TargetMachine>(
    context: Arc<CompileContext<M>>,
    artifact: &CompiledArtifact,
    declaration: Function,
) -> Result<CompiledModule, String> {
    let host = context
        .machine()
        .host_abi()
        .ok_or("native execution needs an independent host ABI reference")?;
    let types = declaration.types.clone();
    let sig = declaration
        .types
        .borrow()
        .get_signature(declaration.signature)
        .clone();
    let mut module = Module::new();
    module.types = types.clone();
    module.target_triple = artifact.signature.target.triple().cloned();
    let wrapper_sig = FunctionSignature::new(
        &[(TypeId::PTR, "callee"), (TypeId::PTR, "bits")],
        &[TypeId::I64],
    )
    .with_calling_convention(CallConvId::named(host.convention()));
    let mut b = FunctionBuilder::new("__forge_test_entry", types, wrapper_sig);
    let (_, p) = b.create_block_here_with([(TypeId::PTR, "callee"), (TypeId::PTR, "bits")]);
    let mut values = Vec::new();
    for (index, (ty, _)) in sig.params.iter().enumerate() {
        let index = b.constant(index as i64);
        let address = b.gep(p[1], &[index], TypeId::I64);
        // 64 位槽是测试输入协议；窄类型截断低位，浮点采用存储语义而非数值转换。
        let value = if *ty == TypeId::F32 {
            // f32 取槽的低 32 位，再按目标端序写入临时对象；大端宿主也不读错半槽。
            let bits = b.load(address, TypeId::I64);
            let bits = b.ireduce(bits, TypeId::I32);
            let slot = b.alloca_aligned(TypeId::I32, 1, 4);
            b.store(bits, slot);
            b.fload(slot, *ty)
        } else if ty.is_float() {
            b.fload(address, *ty)
        } else {
            let bits = b.load(address, TypeId::I64);
            if declaration.types.is_ptr(*ty) {
                b.inttoptr(bits, *ty)
            } else if *ty == TypeId::I64 {
                bits
            } else {
                b.ireduce(bits, *ty)
            }
        };
        values.push(value);
    }
    let value = b.call_indirect_with_site(
        p[0],
        &values,
        &sig.returns,
        &declaration.param_attrs,
        code_forge::ir::CallSite {
            convention: Some(declaration.calling_convention.clone()),
            signature: Some(code_forge::ir::CallSignature {
                params: sig.params.iter().map(|(ty, _)| *ty).collect(),
                variadic: false,
            }),
            ret_attrs: declaration.ret_attrs.clone(),
            ..Default::default()
        },
    )[0];
    let ty = sig.returns[0];
    let bits = if ty == TypeId::F32 {
        let slot = b.alloca_aligned(TypeId::I32, 1, 4);
        b.fstore(value, slot);
        let bits = b.load(slot, TypeId::I32);
        b.uextend(bits, TypeId::I64)
    } else if ty.is_float() {
        let slot = b.alloca_aligned(TypeId::I64, 1, 8);
        let zero = b.constant(0i64);
        b.store(zero, slot);
        b.fstore(value, slot);
        b.load(slot, TypeId::I64)
    } else if declaration.types.is_ptr(ty) {
        b.ptrtoint(value, TypeId::I64)
    } else if ty == TypeId::I64 {
        value
    } else {
        b.uextend(value, TypeId::I64)
    };
    b.ret(&[bits]);
    let mut wrapper = b.finish().map_err(|e| e.to_string())?;
    // 适配器以模块身份绑定，不发布名字，因此用户的同名导出无须改写。
    wrapper.symbol.linkage = code_forge::ir::ir::symbol::Linkage::Private;
    module.add_function(wrapper);
    CompileSession::from_context(context)
        .compile_module(&module)
        .map_err(|e| e.to_string())
}
