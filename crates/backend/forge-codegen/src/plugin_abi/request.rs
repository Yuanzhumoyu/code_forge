//! 请求帧带完整模块及入口索引，TypeId/FuncRef 只在反序列化后的模块内解释。
use super::MAX_REQUEST_BYTES;
use super::codec::{Reader, Writer};
use crate::pipeline::options::{
    CompileOptions, OptimizerOptions, Parallelism, PassVerify, VerifyLevel,
};
use forge_ir::{FuncRef, Function, Module};
use forge_opt::OptimizationLevel;

/// 插件本地拥有的请求，任何字段都不再借用宿主内存。
pub struct CompileRequest {
    pub module: Module,
    pub function: FuncRef,
    pub options: CompileOptions,
    /// 请求自己的规则与绑定；解码不读取或扩展接收进程的 ABI 目录。
    pub abi: forge_abi::AbiRegistry,
    /// 独立函数没有模块级 FuncRef→签名上下文，不能用包装容器伪造它。
    pub module_signatures: bool,
}

/// 编码完整模块上下文和待编译入口；其他函数只用于签名与符号上下文。
pub fn encode_request(
    module: &Module,
    function: FuncRef,
    options: &CompileOptions,
    abi: &forge_abi::AbiRegistry,
) -> Result<Vec<u8>, String> {
    encode(module, function, options, abi, true)
}

/// 编码独立函数。附带模块 metadata 的函数必须使用 encode_request，不能
/// 静默丢弃附件或虚构其元数据存储。独立 FuncRef 仍作为外部重定位引用。
pub fn encode_function_request(
    function: &Function,
    target: Option<&forge_ir::TargetTriple>,
    options: &CompileOptions,
    abi: &forge_abi::AbiRegistry,
) -> Result<Vec<u8>, String> {
    // TLS 引用绑定模块全局表；包装单个函数不能虚构定义者或丢失 TLS 符号属性。
    if function
        .dfg
        .insts()
        .any(|(_, inst)| inst.opcode == forge_ir::Opcode::TlsAddr)
    {
        return Err("插件独立函数含 TLS 地址；请提供完整模块请求以保留符号身份".into());
    }
    if !function.metadata().is_empty()
        || function.dfg.blocks().any(|(_, block)| {
            block
                .inst_order
                .iter()
                .any(|&inst| !function.dfg.inst_data(inst).metadata().is_empty())
        })
    {
        return Err("插件独立函数含模块 metadata；请提供完整模块请求".into());
    }
    let mut module = Module::new();
    module.types = function.types.clone();
    // 容器只负责传输布局和环境，module_signatures=false 仍禁止从它生成签名表。
    module.target_triple = target.cloned();
    let entry = module.add_function(function.clone());
    encode(&module, entry, options, abi, false)
}

fn encode(
    module: &Module,
    function: FuncRef,
    options: &CompileOptions,
    abi: &forge_abi::AbiRegistry,
    signatures: bool,
) -> Result<Vec<u8>, String> {
    if function.index() as usize >= module.function_count() {
        return Err("插件请求入口超出函数表".into());
    }
    // IR 字节容器只有模块布局；先拒绝异构函数，不能让序列化将其悄悄同化。
    // 独立函数包装使用该函数自己的类型库，同样通过这一检查。
    module.signature_table().map_err(|e| e.to_string())?;
    module.validate_tls_addresses().map_err(|e| e.to_string())?;
    // 在进入插件前验证可传输性；Rust 回调不能丢弃后继续用插件同名钩子代替。
    let abi = abi.encode_snapshot().map_err(|e| e.to_string())?;
    // 编码器对宿主构造的不一致 IR 可能 panic；此边界转为显式诊断，不能让
    // 编译请求在库边界外展开。panic payload 也可能有自定义析构，直接遗忘。
    let ir = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| module.to_binary())) {
        Ok(bytes) => bytes,
        Err(payload) => {
            std::mem::forget(payload);
            return Err("插件请求 IR 编码失败".into());
        }
    };
    if ir.len() > MAX_REQUEST_BYTES {
        return Err("插件 IR 请求超过资源上限".into());
    }
    let mut w = Writer::new(b"FGREQ021");
    w.u32(u32::from(forge_ir::IR_FORMAT_VERSION));
    w.u32(function.index());
    w.u32(u32::from(signatures));
    w.u32(match options.opt_level() {
        None => 0,
        Some(OptimizationLevel::O0) => 1,
        Some(OptimizationLevel::O1) => 2,
        Some(OptimizationLevel::O2) => 3,
        Some(OptimizationLevel::O3) => 4,
    });
    // Auto 在发送端解析，插件的 debug/release 配置不应改变请求行为。
    w.u32(u32::from(options.verify().enabled()));
    // 优化行为与诊断由请求唯一决定。Auto 在宿主解析，禁止插件按自身构建模式改写。
    let optimizer = options.optimizer();
    w.u32(match optimizer.verify().resolved() {
        PassVerify::Off => 0,
        PassVerify::Warn => 1,
        PassVerify::Error => 2,
        PassVerify::Auto => unreachable!("Auto 已解析"),
    });
    w.u32(u32::from(optimizer.dump_each()));
    w.u32(u32::from(optimizer.dump_on_error()));
    w.count(optimizer.disabled_passes().len())?;
    for name in optimizer.disabled_passes() {
        w.text(name)?;
    }
    super::diagnostics::encode(&mut w, options.diagnostics())?;
    w.count(options.target_features().names().len())?;
    for feature in options.target_features().names() {
        w.text(feature)?;
    }
    w.u32(options.relocation_model() as u32);
    super::object_target::encode(&mut w, options.object_target())?;
    w.text(&abi)?;
    w.blob(&ir)?;
    let bytes = w.finish()?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err("插件请求超过资源上限".into());
    }
    Ok(bytes)
}

/// 解码并校验请求；格式版本精确匹配，未知标签/尾随数据/无效入口均拒绝。
/// 请求只编译一个入口，调度策略固定串行；宿主控制跨请求并发。
pub fn decode_request(bytes: &[u8]) -> Result<CompileRequest, String> {
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err("插件请求超过资源上限".into());
    }
    let mut r = Reader::new(bytes, b"FGREQ021")?;
    if r.u32()? != u32::from(forge_ir::IR_FORMAT_VERSION) {
        return Err("插件 IR 格式版本不匹配".into());
    }
    let function = FuncRef::from_raw(r.u32()?);
    let module_signatures = match r.u32()? {
        0 => false,
        1 => true,
        _ => return Err("未知签名上下文标志".into()),
    };
    let mut options = match r.u32()? {
        0 => CompileOptions::off(),
        1 => CompileOptions::speed(OptimizationLevel::O0),
        2 => CompileOptions::speed(OptimizationLevel::O1),
        3 => CompileOptions::speed(OptimizationLevel::O2),
        4 => CompileOptions::speed(OptimizationLevel::O3),
        _ => return Err("未知优化选项".into()),
    };
    options = options
        .with_parallel(Parallelism::Serial)
        .with_verify(match r.u32()? {
            0 => VerifyLevel::Off,
            1 => VerifyLevel::On,
            _ => return Err("未知校验选项".into()),
        });
    let verify = match r.u32()? {
        0 => PassVerify::Off,
        1 => PassVerify::Warn,
        2 => PassVerify::Error,
        _ => return Err("未知优化器校验选项".into()),
    };
    fn boolean(r: &mut Reader<'_>) -> Result<bool, String> {
        match r.u32()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("未知优化器布尔选项".into()),
        }
    }
    let dump_each = boolean(&mut r)?;
    let dump_on_error = boolean(&mut r)?;
    let count = r.count(4)?;
    let mut disabled = Vec::with_capacity(count);
    for _ in 0..count {
        disabled.push(r.text()?);
    }
    options = options.with_optimizer(
        OptimizerOptions::new()
            .with_verify(verify)
            .with_dump_each(dump_each)
            .with_dump_on_error(dump_on_error)
            .with_disabled_passes(disabled),
    );
    options = options.with_diagnostics(super::diagnostics::decode(&mut r)?);
    let count = r.count(4)?;
    let mut features = Vec::with_capacity(count);
    for _ in 0..count {
        features.push(r.text()?);
    }
    options = options.with_target_features(crate::TargetFeatures::from_names(features)?);
    options = options.with_relocation_model(
        crate::RelocationModel::from_tag(r.u32()?).ok_or("invalid requested relocation model")?,
    );
    options = options.with_object_target(super::object_target::decode(&mut r)?);
    let abi = forge_abi::AbiRegistry::decode_snapshot(&r.text()?).map_err(|e| e.to_string())?;
    let ir = r.blob()?;
    r.finish()?;
    let module = Module::from_binary(ir).map_err(|e| e.to_string())?;
    if function.index() as usize >= module.function_count() {
        return Err("插件请求入口超出函数表".into());
    }
    if !module_signatures && module.function_count() != 1 {
        return Err("独立函数请求必须恰好包含一个函数".into());
    }
    Ok(CompileRequest {
        module,
        function,
        options,
        abi,
        module_signatures,
    })
}
