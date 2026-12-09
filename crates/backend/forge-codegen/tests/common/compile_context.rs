// 集成测试分别编译成独立二进制，各自只使用共享夹具的一部分。
// 此处允许未使用的夹具入口；生产代码与各测试本身仍接受完整的警告检查。
#![allow(dead_code)]

use forge_codegen::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, TargetMachine,
};
use std::sync::Arc;

/// 夹具声明内存布局；地址宽度和端序来自后端，宿主能力提供独立的原生 ABI 布局。
/// 客体夹具显式采用自然指针对齐及 i64:64，不据此声明该 ISA 的所有环境布局。
pub fn target_layout<M: TargetMachine>(machine: &M) -> forge_ir::DataLayout {
    if let Some(host) = machine.host_abi() {
        return host.layout().clone();
    }
    let bits = machine.isa_info().address_size();
    let endian = match machine.isa_info().endianness() {
        forge_ir::Endianness::Little => "e",
        forge_ir::Endianness::Big => "E",
    };
    forge_ir::DataLayout::parse(&format!("{endian}-p:{bits}:{bits}-i64:64")).unwrap()
}

pub fn with_layout<M: TargetMachine>(context: CompileContext<M>) -> CompileContext<M> {
    let signatures =
        forge_ir::ModuleSigs::new(target_layout(context.machine()), None, vec![]).unwrap();
    context.with_module_sigs(signatures)
}

pub fn context<M: TargetMachine>(machine: M) -> Arc<CompileContext<M>> {
    Arc::new(with_layout(CompileContext::new(
        Arc::new(machine),
        CompileOptions::off(),
    )))
}

pub fn module_in<M: TargetMachine>(source: &str, context: &CompileContext<M>) -> forge_ir::Module {
    // 源码中的显式布局属于被测契约，必须保留，例如数据端序冲突负例。
    if source
        .lines()
        .any(|line| line.trim_start().starts_with("target datalayout"))
    {
        return forge_ir_llvm_parser::parse_module(source).unwrap();
    }
    // 初值在解析时已按布局物化；解析之后再设置布局会留下 LP64 大小的字节初值。
    // 先交付完整目标声明，指针结构、零初值和字段偏移从一开始就采用同一布局。
    let layout = context.module_sigs().map_or_else(
        || target_layout(context.machine()),
        |signatures| signatures.data_layout().clone(),
    );
    forge_ir_llvm_parser::parse_module(&format!("target datalayout = \"{layout}\"\n{source}"))
        .unwrap()
}

pub fn compiled_in<M: TargetMachine>(
    source: &str,
    context: Arc<CompileContext<M>>,
) -> CompiledModule {
    // 默认 C ABI 与布局共用请求的目标快照；交叉编译也不按宿主系统猜测约定。
    let module = module_in(source, &context);
    CompileSession::from_context(context)
        .compile_module(&module)
        .unwrap()
}
