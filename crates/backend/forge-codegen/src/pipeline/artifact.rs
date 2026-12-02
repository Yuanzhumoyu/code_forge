//! 编译结果同时拥有代码、实际调用契约和链接能力，离开会话后仍可独立使用。
use std::fmt;
use std::sync::Arc;

use crate::{CompiledFunction, IrError, JitSig, RelocPatcher};

/// 编译实例自己的运行时名字空间。缺失即报错，不回退到装载器或用户同名符号。
/// 地址属于当前进程，所有者必须保活它；不是目标布局中的序列化指针。
/// 同一能力内同名地址须稳定，链接方可缓存；实现不得把资源寿命缩短到一次查询。
pub trait RuntimeResolver: Send + Sync {
    fn resolve(&self, name: &str) -> Result<usize, IrError>;
}

impl RuntimeResolver for forge_isa_runtime::machine::runtime_symbols::RuntimeSymbols {
    fn resolve(&self, name: &str) -> Result<usize, IrError> {
        self.lookup(name)
            .ok_or_else(|| IrError::Emit(format!("missing artifact runtime symbol {name}")))
    }
}

/// 本地表与插件代理遵循相同接口，能力始终属于产物，不发布到全局目录。
#[derive(Clone, Default)]
pub struct RuntimeCapability(Option<Arc<dyn RuntimeResolver>>);

impl RuntimeCapability {
    pub fn new(resolver: Arc<dyn RuntimeResolver>) -> Self {
        Self(Some(resolver))
    }

    pub fn resolve(&self, name: &str) -> Result<usize, IrError> {
        if name.is_empty() || name.as_bytes().contains(&0) {
            return Err(IrError::Emit("invalid artifact runtime symbol name".into()));
        }
        let address = self
            .0
            .as_ref()
            .ok_or_else(|| IrError::Emit("artifact runtime capability was not delivered".into()))?
            .resolve(name)?;
        if address == 0 {
            return Err(IrError::Emit("zero artifact runtime address".into()));
        }
        Ok(address)
    }
}

impl fmt::Debug for RuntimeCapability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() {
            "RuntimeCapability(delivered)"
        } else {
            "RuntimeCapability(unavailable)"
        })
    }
}

/// 机器码运行期间依赖的进程内资源；与只在链接期间使用的编码器分别管理。
/// 所有者可持有动态库、运行时映射或后端实例，不能序列化成地址冒充所有权。
#[derive(Clone, Default)]
pub struct ExecutionResources(Vec<Arc<dyn Send + Sync>>);

impl ExecutionResources {
    pub fn retain(&mut self, owner: Arc<dyn Send + Sync>) {
        self.0.push(owner);
    }
}

impl fmt::Debug for ExecutionResources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ExecutionResources")
            .field(&self.0.len())
            .finish()
    }
}

/// 链接时使用的编码能力；未交付能力与后端明确采用通用编码是不同事实。
/// 名称相同不能证明编码实现相同，消费者不得按 ISA 名补找另一台机器。
#[derive(Clone)]
pub enum RelocationCapability {
    /// 后端明确采用连续整数字段，按重定位记录自己的宽度和端序写入。
    Integer,
    /// 编译请求捕获的实例；Arc 保留编码器及其持有的资源直到链接结束。
    Backend(Arc<dyn RelocPatcher>),
    /// 只有传输数据，编码能力尚未交付；不能回退为 Integer。
    Unavailable,
}

impl fmt::Debug for RelocationCapability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Integer => "Integer",
            Self::Backend(_) => "Backend",
            Self::Unavailable => "Unavailable",
        })
    }
}

impl RelocationCapability {
    /// 此转换只用于实际编译上下文；None 是机器明确提供的通用编码声明。
    pub(crate) fn captured(patcher: Option<&Arc<dyn RelocPatcher>>) -> Self {
        match patcher {
            Some(patcher) => Self::Backend(Arc::clone(patcher)),
            None => Self::Integer,
        }
    }

    /// 在任何字段写入前确认能力。解码器不能通过传 None 获得通用编码许可。
    pub fn patcher(&self) -> Result<Option<&dyn RelocPatcher>, IrError> {
        match self {
            Self::Integer => Ok(None),
            Self::Backend(patcher) => Ok(Some(patcher.as_ref())),
            Self::Unavailable => Err(IrError::Emit(
                "compiled artifact relocation capability was not delivered".into(),
            )),
        }
    }
}

/// 所有函数编译入口的结果。签名来自该次编译，能力来自该请求持有的机器实例。
/// 对象／裸机器码消费者可显式取出 function；此处不提供隐式退化到裸代码的转换。
/// 手写机器码仍使用 CompiledFunction，不为其虚构未经编译的源码签名。
#[derive(Clone, Debug)]
pub struct CompiledArtifact {
    pub function: CompiledFunction,
    pub signature: JitSig,
    /// 编译请求自己的对象重定位契约；空表是明确事实，不能由装载器补查同名目录。
    pub object_link: Arc<forge_abi_model::LinkRelocTable>,
    pub relocations: RelocationCapability,
    pub runtime: RuntimeCapability,
    pub execution: ExecutionResources,
}

impl CompiledArtifact {
    /// 执行消费者共享的结构门禁；产物的目标、签名和实际代码必须一致。
    pub fn validate(&self) -> Result<(), IrError> {
        self.signature.validate()?;
        if self.function.target != self.signature.target
            || self.function.alignment == 0
            || self.function.code.is_empty()
            || self.function.code_size != self.function.code.len()
        {
            return Err(IrError::Semantic(
                "inconsistent compiled artifact contract or code layout".into(),
            ));
        }
        if !self.function.relocations.is_empty() {
            self.relocations.patcher()?;
        }
        self.function.validate_relocation_model()?;
        Ok(())
    }
}
