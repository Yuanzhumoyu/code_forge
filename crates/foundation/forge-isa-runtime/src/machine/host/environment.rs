//! 目标环境的执行准入由后端持有；未知名称不由公共层猜测为本机平台。
use forge_ir::TargetTriple;
use std::sync::Arc;

type Check = dyn Fn(Option<&TargetTriple>) -> bool + Send + Sync;

/// 与请求无关的环境准入能力。后端可实现别名、ABI 修订或平台版本判断，
/// 不要求向公共目录注册名字；闭包须稳定，不能依据待校验请求更改自身规则。
#[derive(Clone)]
pub struct HostEnvironment {
    check: Arc<Check>,
}

impl HostEnvironment {
    pub fn new(check: impl Fn(Option<&TargetTriple>) -> bool + Send + Sync + 'static) -> Self {
        Self {
            check: Arc::new(check),
        }
    }

    /// 仅接受当前运行库的编译目标，或未声明环境的便携 IR。后者仍须通过独立
    /// 布局、指令扩展和物理 ABI 检查；不把 None 写回成一个虚构的产物 triple。
    /// 非完全相同的目标别名需后端显式提供策略，不能按 OS／ISA 名放行。
    pub fn native() -> Self {
        let target = Self::native_target();
        Self::new(move |requested| requested.is_none_or(|requested| *requested == target))
    }

    /// Cargo 的 TARGET 描述被编译运行库的平台；与构建机 HOST、运行时环境变量无关。
    pub fn native_target() -> TargetTriple {
        TargetTriple::parse(env!("FORGE_RUNTIME_TARGET"))
    }

    pub fn supports(&self, target: Option<&TargetTriple>) -> bool {
        (self.check)(target)
    }
}
