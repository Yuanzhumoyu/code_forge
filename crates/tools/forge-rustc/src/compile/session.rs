//! 一次 codegen_crate 的实例与请求契约；不依赖 MIR 查询或诊断环境。
use crate::error::ForgeError;
use code_forge::backend::{
    CompileInput, CompileOptions, CompileResources, CompiledArtifact, ErasedCompiler,
    FunctionRequest,
};
use code_forge::ir::{Function, TargetTriple};
use std::sync::Arc;

/// 入口、普通函数、补编及运行时共用此值；函数特性只派生选项，不重新发现后端。
pub(crate) struct Compilation {
    compiler: Arc<dyn ErasedCompiler>,
    abi: forge_abi::AbiRegistry,
    object_link: code_forge::forge_object::LinkRelocTable,
    resources: CompileResources,
    target: TargetTriple,
    traces: crate::trace::TraceSnapshot,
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

    pub(crate) fn lane_capacity(&self) -> usize {
        self.resources.executor().limits().capacity()
    }

    /// 对象阶段只使用捕获的规则；每份响应交付前必须与之相同。
    pub(crate) fn object_link(&self) -> &code_forge::forge_object::LinkRelocTable {
        &self.object_link
    }

    pub(super) fn compile_artifact(
        &self,
        function: &Function,
        options: &CompileOptions,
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
        let artifact = self.compiler.compile(&request)?;
        // 静态外部后端和插件采用同一校验，不因没有传输字节帧而放过错误目标或签名。
        request.validate_artifact(self.isa(), &self.object_link, &artifact)?;
        Ok(artifact)
    }
}

#[cfg(test)]
mod tests;
