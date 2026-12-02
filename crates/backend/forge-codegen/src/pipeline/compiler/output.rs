//! 函数管线的交付边界：分配明细可选，实际调用契约与实例能力始终随结果返回。
use super::{CompileError, CompileSession, Function, TargetMachine};
use crate::{CompiledArtifact, RelocationCapability};

impl<M: TargetMachine> CompileSession<M> {
    /// 编译函数并交付完整契约与实例能力；签名不是仅供 JIT 选取的附加信息。
    pub fn compile(&self, func: &Function) -> Result<CompiledArtifact, CompileError> {
        self.compile_with_alloc(func).map(|(artifact, _)| artifact)
    }

    /// 编译函数，另返回寄存器分配明细，用于检查参数落点、溢出和破坏集。
    /// 两个入口都保留签名与能力，不能因消费者只需要分配结果就先丢弃契约。
    pub fn compile_with_alloc(
        &self,
        func: &Function,
    ) -> Result<(CompiledArtifact, crate::AllocResult), CompileError> {
        let object_link = self.context.object_link().map_err(CompileError::module)?;
        self.compile_checked(func)
            .and_then(|(function, alloc, signature)| {
                let result = (
                    CompiledArtifact {
                        function,
                        signature,
                        object_link,
                        relocations: RelocationCapability::captured(self.context.reloc_patcher()),
                        runtime: self
                            .context
                            .runtime_symbols()
                            .map_or_else(Default::default, |symbols| {
                                crate::RuntimeCapability::new(symbols)
                            }),
                        execution: self.context.execution.clone(),
                    },
                    alloc,
                );
                result.0.validate().map_err(CompileError::module)?;
                Ok(result)
            })
    }
}
