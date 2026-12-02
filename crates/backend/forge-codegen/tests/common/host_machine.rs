//! 模拟外部后端：复用已验证的编码器，使用发行清单不存在的 ISA 注册名。
//! 测试目标是接入协议，不是新增一份 x86 指令实现。
use forge_codegen::TargetMachine;
use forge_codegen::machine::{
    abi::TargetABI,
    encoder::TargetEncoder,
    frame::TargetFrameLowering,
    isa_info::{IsaCapabilities, IsaInfo},
    lowering::TargetLowering,
    reg_info::TargetRegInfo,
    reloc_patcher::RelocPatcher,
};
use std::sync::Arc;

pub const NAME: &str = "external-test-backend";
pub const CONVENTION: &str = "external-test-c";
type Base = forge_codegen::x86::TargetMachine;
#[path = "reordered_registers.rs"]
mod reordered_registers;

pub struct ExternalMachine {
    base: Base,
    registers: Option<Arc<dyn TargetRegInfo<Reg = <Base as TargetMachine>::Reg>>>,
    info: Arc<dyn IsaInfo>,
    host_enabled: bool,
    default_target: Option<forge_ir::TargetTriple>,
    default_target_queries: Arc<std::sync::atomic::AtomicUsize>,
    features: forge_isa_runtime::TargetFeatures,
    environment: forge_isa_runtime::machine::host::HostEnvironment,
    // 故意只持有弱引用，避免机器自身的保活掩盖 loader 忘记捕获能力的缺陷。
    runtime: Option<std::sync::Weak<forge_isa_runtime::machine::runtime_symbols::RuntimeSymbols>>,
    patcher: Option<std::sync::Weak<dyn RelocPatcher>>,
    patcher_queries: Arc<std::sync::atomic::AtomicUsize>,
}

struct Info(Arc<dyn IsaInfo>, u32);
impl IsaInfo for Info {
    fn name(&self) -> &'static str {
        NAME
    }
    fn address_size(&self) -> u8 {
        self.0.address_size()
    }
    fn endianness(&self) -> forge_ir::Endianness {
        self.0.endianness()
    }
    fn code_alignment(&self) -> u32 {
        self.1
    }
    fn capabilities(&self) -> IsaCapabilities {
        self.0.capabilities()
    }
}

impl ExternalMachine {
    pub fn new() -> Self {
        let base = Base::new();
        let alignment = base.isa_info().code_alignment();
        Self {
            info: Arc::new(Info(base.isa_info().clone(), alignment)),
            base,
            registers: None,
            host_enabled: true,
            default_target: None,
            default_target_queries: Arc::default(),
            features: forge_isa_runtime::TargetFeatures::new(),
            environment: forge_isa_runtime::machine::host::HostEnvironment::native(),
            runtime: None,
            patcher: None,
            patcher_queries: Arc::default(),
        }
    }

    #[allow(dead_code)] // 其他共用该后端的集成测试不修改入口要求。
    pub fn with_code_alignment(alignment: u32) -> Self {
        let base = Base::new();
        Self {
            info: Arc::new(Info(base.isa_info().clone(), alignment)),
            base,
            registers: None,
            host_enabled: true,
            default_target: None,
            default_target_queries: Arc::default(),
            features: forge_isa_runtime::TargetFeatures::new(),
            environment: forge_isa_runtime::machine::host::HostEnvironment::native(),
            runtime: None,
            patcher: None,
            patcher_queries: Arc::default(),
        }
    }

    #[allow(dead_code)] // 仅宿主能力测试需要创建只检查产物的机器。
    pub fn without_host(mut self) -> Self {
        self.host_enabled = false;
        self
    }

    #[allow(dead_code)] // 默认 ABI 测试注入独立环境并观察请求的捕获次数。
    pub fn with_default_abi_target(
        mut self,
        target: forge_ir::TargetTriple,
        queries: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Self {
        self.default_target = Some(target);
        self.default_target_queries = queries;
        self
    }

    #[allow(dead_code)] // 目录独立性测试；其他共用此夹具的测试沿用原目录。
    pub fn with_reordered_views(mut self) -> Self {
        self.registers = Some(Arc::new(reordered_registers::Reordered(
            self.base.reg_info().clone(),
        )));
        self
    }

    #[allow(dead_code)] // 仅宿主扩展测试注入独立的能力集合。
    pub fn with_features(mut self, features: forge_isa_runtime::TargetFeatures) -> Self {
        self.features = features;
        self
    }

    #[allow(dead_code)] // 环境测试注入后端自有策略，不修改全局目录。
    pub fn with_environment(
        mut self,
        environment: forge_isa_runtime::machine::host::HostEnvironment,
    ) -> Self {
        self.environment = environment;
        self
    }

    #[allow(dead_code)] // 仅运行时能力测试需要提供实例私有的地址与所有者。
    pub fn with_runtime(
        mut self,
        runtime: &Arc<forge_isa_runtime::machine::runtime_symbols::RuntimeSymbols>,
    ) -> Self {
        self.runtime = Some(Arc::downgrade(runtime));
        self
    }

    #[allow(dead_code)] // 仅重定位能力测试观察工厂捕获次数及能力保活。
    pub fn with_patcher(
        mut self,
        patcher: &Arc<dyn RelocPatcher>,
        queries: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Self {
        self.patcher = Some(Arc::downgrade(patcher));
        self.patcher_queries = queries;
        self
    }
}

impl TargetMachine for ExternalMachine {
    type Inst = <Base as TargetMachine>::Inst;
    type Reg = <Base as TargetMachine>::Reg;
    fn isa_info(&self) -> &Arc<dyn IsaInfo> {
        &self.info
    }
    fn reg_info(&self) -> &Arc<dyn TargetRegInfo<Reg = Self::Reg>> {
        self.registers
            .as_ref()
            .unwrap_or_else(|| self.base.reg_info())
    }
    fn abi(&self) -> &Arc<dyn TargetABI<Reg = Self::Reg>> {
        self.base.abi()
    }
    fn lowering(&self) -> &Arc<dyn TargetLowering<Inst = Self::Inst>> {
        self.base.lowering()
    }
    fn encoder(&self) -> &Arc<dyn TargetEncoder<Inst = Self::Inst>> {
        self.base.encoder()
    }
    fn frame_lowering(&self) -> &Arc<dyn TargetFrameLowering<Inst = Self::Inst>> {
        self.base.frame_lowering()
    }
    fn int_widths(&self) -> &[u16] {
        self.base.int_widths()
    }
    fn multiword_carry(&self) -> bool {
        self.base.multiword_carry()
    }
    fn reloc_patcher(&self) -> Option<Arc<dyn RelocPatcher>> {
        self.patcher_queries
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match &self.patcher {
            Some(patcher) => Some(
                patcher
                    .upgrade()
                    .expect("capability must be captured while owner lives"),
            ),
            None => self.base.reloc_patcher(),
        }
    }
    fn default_abi_target(&self) -> Option<forge_ir::TargetTriple> {
        self.default_target_queries
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.default_target.clone()
    }
    fn host_abi(&self) -> Option<Arc<forge_isa_runtime::machine::host::HostAbi>> {
        // 后端自行判断平台；不要求应用初始化另一张目录。参照使用独立机器和
        // ABI 数据，不能复制 CompileContext 中可能被调用者覆盖的规则。
        if !self.host_enabled {
            return None;
        }
        self.base.host_abi()?;
        let planner = forge_codegen::pipeline::abi_target::call_planner(
            Arc::new(Self::new().without_host()),
            Arc::new(abi_registry()),
        );
        Some(Arc::new(forge_isa_runtime::machine::host::HostAbi::new(
            NAME,
            CONVENTION,
            planner,
            self.features.clone(),
            self.environment.clone(),
        )))
    }
    fn runtime_symbols(
        &self,
    ) -> Option<Arc<forge_isa_runtime::machine::runtime_symbols::RuntimeSymbols>> {
        self.runtime.as_ref()?.upgrade()
    }
}

pub fn abi_registry() -> forge_abi::AbiRegistry {
    let mut registry = forge_abi::builtin::registry().unwrap();
    let platform = if cfg!(target_os = "windows") {
        "win64"
    } else {
        "sysv64"
    };
    let mut rules = registry.rules(platform).unwrap().clone();
    rules.name = CONVENTION.into();
    rules.aliases.clear();
    registry.insert_rules(rules).unwrap();
    let mut binding = registry.binding("x86_64", platform).unwrap().clone();
    binding.isa = NAME.into();
    binding.conv = CONVENTION.into();
    registry.insert_binding(binding).unwrap();
    registry
}
