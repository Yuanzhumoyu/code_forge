//! 模拟发行清单以外的后端身份，复用任意目标机组件，不复制某种 ISA 的实现。
use forge_codegen::TargetMachine;
use forge_codegen::machine::{
    abi::TargetABI,
    encoder::TargetEncoder,
    frame::TargetFrameLowering,
    isa_info::{FormatInfo, IsaCapabilities, IsaInfo, RegisterClassInfo},
    lowering::TargetLowering,
    reg_info::TargetRegInfo,
    reloc_patcher::RelocPatcher,
};
use std::sync::Arc;

pub const NAME: &str = "link-contract-external-backend";
pub const CONVENTION: &str = "link-contract-external-c";

pub struct RenamedMachine<M> {
    base: Arc<M>,
    info: Arc<dyn IsaInfo>,
}

struct RenamedInfo(Arc<dyn IsaInfo>);
impl IsaInfo for RenamedInfo {
    fn name(&self) -> &'static str {
        NAME
    }
    fn version(&self) -> &'static str {
        self.0.version()
    }
    fn address_size(&self) -> u8 {
        self.0.address_size()
    }
    fn endianness(&self) -> forge_ir::Endianness {
        self.0.endianness()
    }
    fn code_alignment(&self) -> u32 {
        self.0.code_alignment()
    }
    fn capabilities(&self) -> IsaCapabilities {
        self.0.capabilities()
    }
    fn formats(&self) -> &'static [FormatInfo] {
        self.0.formats()
    }
    fn register_classes(&self) -> &'static [RegisterClassInfo] {
        self.0.register_classes()
    }
    fn num_instructions(&self) -> usize {
        self.0.num_instructions()
    }
}

impl<M: TargetMachine> RenamedMachine<M> {
    pub fn new(base: Arc<M>) -> Self {
        Self {
            info: Arc::new(RenamedInfo(base.isa_info().clone())),
            base,
        }
    }
}

impl<M: TargetMachine> TargetMachine for RenamedMachine<M> {
    type Inst = M::Inst;
    type Reg = M::Reg;
    fn isa_info(&self) -> &Arc<dyn IsaInfo> {
        &self.info
    }
    fn reg_info(&self) -> &Arc<dyn TargetRegInfo<Reg = Self::Reg>> {
        self.base.reg_info()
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
        self.base.reloc_patcher()
    }
    // 默认无宿主执行能力和默认环境；调用约定由测试明确提供，不伪造系统身份。
}

pub fn registry<M: TargetMachine>(
    context: &forge_codegen::CompileContext<M>,
) -> forge_abi::AbiRegistry {
    let source = context.abi_registry();
    let isa = context.machine().isa_info().name();
    let convention = source.resolve_conv(isa, "c").unwrap();
    let mut rules = source.rules(&convention).unwrap().clone();
    rules.name = CONVENTION.into();
    rules.aliases.clear();
    let mut binding = source.binding(isa, &convention).unwrap().clone();
    binding.isa = NAME.into();
    binding.conv = CONVENTION.into();
    binding.frontend.clear();
    // 只注册本次测试的完整规则与绑定，不能凭同名后端继承其他平台映射。
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules(rules).unwrap();
    registry.insert_binding(binding).unwrap();
    registry
}
