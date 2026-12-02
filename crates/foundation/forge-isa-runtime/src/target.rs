//! 编译产物的目标事实；布局只存一份，指针宽度和端序均由它投影。
use crate::TargetFeatures;
use forge_ir::{DataLayout, Endianness, IrError, TargetTriple};

/// 不可变目标描述。ISA 名是开放的后端身份，不据名字推断系统、布局或扩展。
/// 一个目标可混用多个调用约定，各函数的物理计划和 ABI 修订由函数契约保留。
/// 不在此处复制某个默认约定的版本；进程内能力仍由机器实例提供。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetSpec {
    isa: String,
    triple: Option<TargetTriple>,
    data_layout: DataLayout,
    int_widths: Vec<u16>,
    features: TargetFeatures,
    relocation_model: crate::RelocationModel,
    object: Option<std::sync::Arc<crate::object::TargetConfig>>,
}

impl TargetSpec {
    /// 由显式目标数据构造；不提供宿主默认值，也不补充隐含的 64 位能力。
    pub fn new(
        isa: String,
        triple: Option<TargetTriple>,
        data_layout: DataLayout,
        int_widths: Vec<u16>,
        features: TargetFeatures,
    ) -> Result<Self, IrError> {
        data_layout.validate()?;
        if !data_layout.pointer_layout.contains_key(&0) {
            return Err(IrError::Semantic(
                "目标缺少默认地址空间的显式指针布局".into(),
            ));
        }
        if isa.trim().is_empty() {
            return Err(IrError::Semantic("目标 ISA 身份为空".into()));
        }
        if int_widths.is_empty()
            || int_widths[0] == 0
            || int_widths.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(IrError::Semantic("目标整数能力必须非空且严格递增".into()));
        }
        Ok(Self {
            isa,
            triple,
            data_layout,
            int_widths,
            features,
            relocation_model: crate::RelocationModel::Static,
            object: None,
        })
    }

    pub fn isa(&self) -> &str {
        &self.isa
    }

    /// 保留发射时使用的重定位契约，消费者不能用自己的默认模式覆盖。
    pub fn with_relocation_model(mut self, model: crate::RelocationModel) -> Self {
        self.relocation_model = model;
        self
    }

    pub fn relocation_model(&self) -> crate::RelocationModel {
        self.relocation_model
    }

    /// 对象目标来自编译请求，必须在发射前绑定；仅核对独立的数据端序事实。
    /// ISA 编码、指针宽度和对象容器宽度不互相推导。
    pub fn with_object_target(
        mut self,
        object: Option<std::sync::Arc<crate::object::TargetConfig>>,
    ) -> Result<Self, IrError> {
        if let Some(target) = &object {
            let endian = match target.endianness() {
                crate::object::Endianness::Little => Endianness::Little,
                crate::object::Endianness::Big => Endianness::Big,
            };
            if endian != self.endian() {
                return Err(IrError::Semantic(
                    "object target and data layout endianness differ".into(),
                ));
            }
        }
        self.object = object;
        Ok(self)
    }

    pub fn object_target(&self) -> Option<&std::sync::Arc<crate::object::TargetConfig>> {
        self.object.as_ref()
    }
    pub fn triple(&self) -> Option<&TargetTriple> {
        self.triple.as_ref()
    }
    pub fn data_layout(&self) -> &DataLayout {
        &self.data_layout
    }
    pub fn pointer_bits(&self) -> u32 {
        self.data_layout.pointer_size(0) * 8
    }
    pub fn endian(&self) -> Endianness {
        self.data_layout.endianness
    }
    pub fn int_widths(&self) -> &[u16] {
        &self.int_widths
    }
    pub fn features(&self) -> &TargetFeatures {
        &self.features
    }

    /// 名称相同不意味着环境相同；未声明的环境也不能代替另一侧的显式环境。
    /// 不比较 CPU 扩展或计算肢，它们不是调用接口；已使用类型的布局另行精确比较。
    pub fn same_environment(&self, other: &Self) -> bool {
        self.isa == other.isa && self.triple == other.triple
    }

    pub fn same_call_domain(&self, other: &Self) -> bool {
        self.same_environment(other)
            && self.pointer_bits() == other.pointer_bits()
            && self.endian() == other.endian()
    }
}
