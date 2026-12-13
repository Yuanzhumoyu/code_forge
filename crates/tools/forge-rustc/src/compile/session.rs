//! 一次 codegen_crate 的实例与请求契约；不依赖 MIR 查询或诊断环境。
use crate::error::ForgeError;
use code_forge::backend::{
    CompileInput, CompileOptions, CompileResources, CompiledArtifact, ErasedCompiler,
    FunctionRequest,
};
use code_forge::ir::{FuncRef, Function, TargetTriple};
use std::collections::HashMap;
use std::sync::Arc;

/// 入口、普通函数、补编及运行时共用此值；函数特性只派生选项，不重新发现后端。
pub(crate) struct Compilation {
    compiler: Arc<dyn ErasedCompiler>,
    abi: forge_abi::AbiRegistry,
    object_link: code_forge::forge_object::LinkRelocTable,
    resources: CompileResources,
    target: TargetTriple,
    traces: crate::trace::TraceSnapshot,
    /// 本 crate 分区计划里函数的“链接是否跨 CGU 可见”（符号名 → external）。
    /// 内联副本的残余函数引用只有指向外部可见符号才允许跨 CGU 搬运。
    fn_symbols: std::sync::RwLock<HashMap<String, bool>>,
}

impl Compilation {
    pub(crate) fn capture(
        compiler: Arc<dyn ErasedCompiler>,
        target: &str,
        traces: crate::trace::TraceSnapshot,
    ) -> Result<Self, ForgeError> {
        let abi = code_forge::backend::pipeline::conv_registry::registry()
            .read()
            .map_err(|_| ForgeError::Message("ABI 目录锁已投毒".into()))?
            .clone();
        let object_link = abi
            .link_tables(compiler.isa())
            .map_err(|error| ForgeError::Message(error.to_string()))?;
        Ok(Self {
            compiler,
            abi,
            object_link,
            resources: CompileResources::default(),
            target: TargetTriple::parse(target),
            traces,
            fn_symbols: std::sync::RwLock::new(HashMap::new()),
        })
    }

    pub(crate) fn isa(&self) -> &str {
        self.compiler.isa()
    }

    pub(crate) fn abi(&self) -> &forge_abi::AbiRegistry {
        &self.abi
    }

    pub(crate) fn traces(&self) -> &crate::trace::TraceSnapshot {
        &self.traces
    }

    /// 在任务启动前发布本 crate 分区计划的函数链接表。
    pub(crate) fn publish_fn_symbols(&self, symbols: HashMap<String, bool>) {
        if let Ok(mut guard) = self.fn_symbols.write() {
            *guard = symbols;
        }
    }

    /// 分区计划里的函数符号是否跨 CGU 可见（未登记 ⇒ None，由调用方按
    /// on-demand/导入符号规则判定）。
    pub(crate) fn symbol_is_external(&self, symbol: &str) -> Option<bool> {
        self.fn_symbols.read().ok()?.get(symbol).copied()
    }

    pub(crate) fn lane_capacity(&self) -> usize {
        self.resources.executor().limits().capacity()
    }

    /// 对象阶段只使用捕获的规则；每份响应交付前必须与之相同。
    pub(crate) fn object_link(&self) -> &code_forge::forge_object::LinkRelocTable {
        &self.object_link
    }

    /// 无内联表的编译入口；生产路径只走带表版本，测试与外部消费方用这里。
    #[cfg(test)]
    pub(super) fn compile_artifact(
        &self,
        function: &Function,
        options: &CompileOptions,
    ) -> Result<CompiledArtifact, ForgeError> {
        self.compile_artifact_with_table(function, options, None)
    }

    /// `table` = 本 CGU 的内联函数表（键与 `function` 的 `FuncRef` 同源）。
    pub(super) fn compile_artifact_with_table(
        &self,
        function: &Function,
        options: &CompileOptions,
        table: Option<&Arc<HashMap<FuncRef, Function>>>,
    ) -> Result<CompiledArtifact, ForgeError> {
        // 独立函数的外部编号不属于包装模块；显式环境仍属于同一请求。
        let request = FunctionRequest {
            input: CompileInput::Function {
                function,
                target: Some(&self.target),
            },
            options,
            abi: &self.abi,
            resources: &self.resources,
        };
        let artifact = match table {
            Some(table) => self.compiler.compile_with_table(&request, table)?,
            None => self.compiler.compile(&request)?,
        };
        // 静态外部后端和插件采用同一校验，不因没有传输字节帧而放过错误目标或签名。
        request.validate_artifact(self.isa(), &self.object_link, &artifact)?;
        Ok(artifact)
    }
}

#[cfg(test)]
mod tests;
