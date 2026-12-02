//! 测试接口的位模式通道。源类型决定可接受的通道，不能用寄存器同宽替代签名。
use code_forge::backend::{CompiledArtifact, pipeline::signature::JitType};
use code_forge::ir::ir::types::FloatFmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arguments {
    Integer,
    F64,
    F32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResultChannel {
    Integer,
    F64,
    F32,
}

pub(super) fn validate(
    artifact: &CompiledArtifact,
    args: &[u64],
    arguments: Arguments,
    result: ResultChannel,
) -> Result<code_forge::ir::Function, String> {
    artifact.validate().map_err(|e| e.to_string())?;
    if artifact.function.relocations.iter().any(|r| {
        matches!(
            r.symbol,
            code_forge::SymbolRef::Function(_) | code_forge::SymbolRef::Global(_)
        )
    }) {
        return Err("single artifact needs its complete module for module-local references".into());
    }
    validate_scalar(artifact, args, arguments, result)
}

/// 源码通道检查与是否独立交付分开；完整模块合法保留模块局部引用。
pub(super) fn validate_scalar(
    artifact: &CompiledArtifact,
    args: &[u64],
    arguments: Arguments,
    result: ResultChannel,
) -> Result<code_forge::ir::Function, String> {
    let declaration = scalar_signature(artifact, arguments, result)?;
    if artifact.signature.source.params.len() != args.len() {
        return Err("execution channel requires an exact nonvariadic scalar signature".into());
    }
    Ok(declaration)
}

/// 准备阶段只检查固定源码通道；实参数量在每次实际调用前核对。
pub(super) fn scalar_signature(
    artifact: &CompiledArtifact,
    arguments: Arguments,
    result: ResultChannel,
) -> Result<code_forge::ir::Function, String> {
    let types =
        code_forge::ir::TypeContext::from_store(code_forge::ir::TypeStore::with_data_layout(
            artifact.signature.target.data_layout().clone(),
        ));
    let declaration = artifact
        .signature
        .declaration("entry", types)
        .map_err(|e| e.to_string())?;
    if declaration
        .param_attrs
        .iter()
        .any(|a| a.byval.is_some() || a.sret.is_some())
    {
        return Err("scalar execution channel cannot supply hidden object parameters".into());
    }
    let sig = &artifact.signature.source;
    if sig.variadic || sig.returns.len() != 1 {
        return Err("execution channel requires an exact nonvariadic scalar signature".into());
    }
    let integer = |ty: &JitType| {
        matches!(
            ty,
            JitType::Bool | JitType::Int { bits: 1..=64 } | JitType::Ptr { addr_space: 0 }
        )
    };
    for ty in &sig.params {
        let valid = match arguments {
            Arguments::Integer => integer(ty),
            Arguments::F64 => {
                *ty == JitType::Float {
                    format: FloatFmt::F64,
                }
            }
            Arguments::F32 => {
                *ty == JitType::Float {
                    format: FloatFmt::F32,
                }
            }
        };
        if !valid {
            return Err("parameter type does not match execution channel".into());
        }
    }
    let valid = match result {
        ResultChannel::Integer => integer(&sig.returns[0]),
        ResultChannel::F64 => {
            sig.returns[0]
                == JitType::Float {
                    format: FloatFmt::F64,
                }
        }
        ResultChannel::F32 => {
            sig.returns[0]
                == JitType::Float {
                    format: FloatFmt::F32,
                }
        }
    };
    if !valid {
        return Err("return type does not match execution channel".into());
    }
    Ok(declaration)
}

/// 使用本次链接真正选中的入口核对通道与启动壳；裸汇编不补造源码签名。
pub(super) fn guest_call<M: code_forge::backend::TargetMachine>(
    image: &super::image::LinkedImage<'_>,
    entry: &super::image::Entry<'_>,
    args: &[u64],
    arguments: Arguments,
    result: ResultChannel,
    machine: M,
) -> Result<Vec<u64>, String> {
    let Some(artifact) = entry.artifact(image)? else {
        return Ok(args.to_vec());
    };
    validate_scalar(artifact, args, arguments, result)?;
    validate_guest(artifact, machine)?;
    Ok(guest_arguments(artifact, args))
}

/// 启动壳的寄存器契约由执行器自己的机器和标准 ABI 数据独立规划；
/// 编译请求的同名约定覆盖不能授予启动壳另一种参数位置。
pub(super) fn validate_guest<M: code_forge::backend::TargetMachine>(
    artifact: &CompiledArtifact,
    machine: M,
) -> Result<(), String> {
    use code_forge::backend::{CompileContext, CompileOptions, FunctionContract};
    use std::sync::Arc;
    let context = CompileContext::new_with_abi(
        Arc::new(machine),
        CompileOptions::off(),
        Arc::new(forge_abi::builtin::registry().map_err(|e| e.to_string())?),
    )
    .with_function_target(artifact.signature.target.triple().cloned());
    let types =
        code_forge::ir::TypeContext::from_store(code_forge::ir::TypeStore::with_data_layout(
            artifact.signature.target.data_layout().clone(),
        ));
    let mut declaration = artifact
        .signature
        .declaration("entry", types)
        .map_err(|e| e.to_string())?;
    let mut sig = declaration
        .types
        .borrow()
        .get_signature(declaration.signature)
        .clone();
    sig.calling_convention = Default::default();
    declaration.signature = declaration.types.borrow_mut().register_signature(sig);
    declaration.calling_convention = Default::default();
    let reference =
        FunctionContract::for_declaration(&declaration, &context).map_err(|e| e.to_string())?;
    if !reference.matches(&artifact.signature.contract) {
        return Err("compiled signature differs from guest startup call contract".into());
    }
    Ok(())
}

/// 只有实际计划声明扩展时才改写槽高位；未定义的高位仍按测试输入原样传递。
pub(super) fn guest_arguments(artifact: &CompiledArtifact, args: &[u64]) -> Vec<u64> {
    let mut args = args.to_vec();
    for loc in &artifact.signature.original_entry_plan.args {
        let Some(index) = loc.index else { continue };
        let bits = match artifact.signature.source.params[index] {
            JitType::Bool => 1,
            JitType::Int { bits } => bits,
            _ => continue,
        };
        if bits >= 64 {
            continue;
        }
        let mask = (1u64 << bits) - 1;
        args[index] = match loc.place {
            forge_abi::Placement::Reg {
                ext: forge_abi::Extension::ZeroExt,
                ..
            } => args[index] & mask,
            forge_abi::Placement::Reg {
                ext: forge_abi::Extension::SignExt,
                ..
            } => {
                let shift = 64 - bits;
                ((args[index] << shift) as i64 >> shift) as u64
            }
            _ => args[index],
        };
    }
    args
}
