//! 后端提供的进程内执行契约。这里只承载参照，不依赖 JIT、ABI 引擎或全局目录。

use super::call_plan::CallPlanner;
use forge_ir::{DataLayout, Endianness};
use std::sync::Arc;
mod environment;
pub use environment::HostEnvironment;

/// 独立的宿主 C ABI 参照；与编译请求中的可覆盖 ABI 数据分开持有。
pub struct HostAbi {
    isa: String,
    convention: String,
    layout: DataLayout,
    planner: Arc<dyn CallPlanner>,
    features: crate::TargetFeatures,
    wide_vector_limit: Option<fn() -> u16>,
    environment: HostEnvironment,
}

impl HostAbi {
    /// 后端只应在匹配当前构建平台时提供参照。ISA 名不必等于 Rust target_arch；
    /// planner 必须来自独立的平台契约，其 Arc 必须保活使用的数据与代码。
    /// 布局从当前 Rust 编译器查询，不能接受待校验产物的自报布局。
    /// features 必须由后端独立探测当前进程可用的扩展（包括 OS 保存状态支持），
    /// 不能复制编译请求。空集合只允许基线；公共层不解释扩展名或隐含关系。
    /// environment 必须独立声明哪些目标可在当前进程执行；未识别的显式环境不能放行。
    pub fn new(
        isa: impl Into<String>,
        convention: impl Into<String>,
        planner: Arc<dyn CallPlanner>,
        features: crate::TargetFeatures,
        environment: HostEnvironment,
    ) -> Self {
        Self {
            isa: isa.into(),
            convention: convention.into(),
            layout: native_layout(),
            planner,
            features,
            wide_vector_limit: None,
            environment,
        }
    }

    /// 绑定当前后端在宿主上允许的宽向量字节上界探针（完全由后端声明，公共层不感知具体特性名）。
    pub fn with_wide_vector_limit(mut self, probe: fn() -> u16) -> Self {
        self.wide_vector_limit = Some(probe);
        self
    }

    /// 查询当前宿主对本后端允许的宽向量字节上界；未配置则返回 `None`。
    pub fn wide_vector_limit(&self) -> Option<u16> {
        self.wide_vector_limit.map(|probe| probe())
    }

    pub fn convention(&self) -> &str {
        &self.convention
    }
    pub fn layout(&self) -> &DataLayout {
        &self.layout
    }
    pub fn planner(&self) -> &Arc<dyn CallPlanner> {
        &self.planner
    }
    pub fn environment(&self) -> &HostEnvironment {
        &self.environment
    }

    pub fn supports_features(&self, required: &crate::TargetFeatures) -> bool {
        self.missing_features(required).next().is_none()
    }

    /// 返回稳定排序的缺失名称；诊断与准入共用同一集合比较。
    pub fn missing_features<'a>(
        &'a self,
        required: &'a crate::TargetFeatures,
    ) -> impl Iterator<Item = &'a str> {
        required
            .names()
            .filter(|name| !self.features.contains(name))
    }

    /// 仅比较基础目标事实；具体参数布局与物理调用计划仍须另行验证。
    pub fn supports(&self, target: &crate::TargetSpec) -> bool {
        !self.isa.trim().is_empty()
            && !self.convention.trim().is_empty()
            && target.isa() == self.isa
            && target.pointer_bits() == self.layout.pointer_layout[&0].0 * 8
            && target.endian() == self.layout.endianness
            && self.environment.supports(target.triple())
    }
}

/// 标量对齐不能用大小或寄存器宽度推导；例如部分 32 位 ABI 的 i64 只对齐到 4。
fn native_layout() -> DataLayout {
    let mut layout = DataLayout {
        endianness: if cfg!(target_endian = "little") {
            Endianness::Little
        } else {
            Endianness::Big
        },
        mangling: Default::default(),
        pointer_layout: [(
            0,
            (
                std::mem::size_of::<*const ()>() as u32,
                std::mem::align_of::<*const ()>() as u32,
            ),
        )]
        .into(),
        integer_alignments: Default::default(),
        float_alignments: Default::default(),
        vector_alignments: Default::default(),
        aggregate_align: 0,
        native_integer_widths: vec![],
        stack_align: 0,
    };
    macro_rules! integer {
        ($bits:expr, $ty:ty) => {
            layout
                .integer_alignments
                .insert($bits, std::mem::align_of::<$ty>() as u32);
        };
    }
    integer!(1, bool);
    integer!(8, u8);
    integer!(16, u16);
    integer!(32, u32);
    integer!(64, u64);
    integer!(128, u128);
    layout
        .float_alignments
        .insert(32, std::mem::align_of::<f32>() as u32);
    layout
        .float_alignments
        .insert(64, std::mem::align_of::<f64>() as u32);
    layout
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::call_plan::{CallPlanError, CallRequest};

    fn target(isa: &str, bits: u32, endian: Endianness) -> crate::TargetSpec {
        let mut layout = native_layout();
        layout.endianness = endian;
        layout.pointer_layout.insert(0, (bits / 8, 1));
        crate::TargetSpec::new(isa.into(), None, layout, vec![8], Default::default()).unwrap()
    }

    #[test]
    fn feature_contract_is_instance_owned_and_independent_of_width() {
        let features =
            |names: &[&str]| crate::TargetFeatures::from_names(names.iter().copied()).unwrap();
        let reference = |available| {
            HostAbi::new(
                "external16",
                "external-c",
                Arc::new(|_: &CallRequest| Err(CallPlanError::NoPlanner)),
                available,
                HostEnvironment::native(),
            )
        };
        let narrow = features(&["ext16", "data24"]);
        let baseline = reference(crate::TargetFeatures::new());
        let extended = reference(narrow.clone());
        assert!(!baseline.supports_features(&narrow));
        assert!(extended.supports_features(&narrow));
        assert!(extended.supports_features(&features(&[])));
        assert_eq!(
            extended
                .missing_features(&features(&["ext16", "ext32", "other8"]))
                .collect::<Vec<_>>(),
            ["ext32", "other8"]
        );
        for bits in [8, 16, 32, 64, 128] {
            // 名称里出现数字不表示地址宽度，也不授予任何跨目标执行能力。
            assert_eq!(
                extended.supports(&target("external16", bits, extended.layout().endianness)),
                bits == usize::BITS
            );
        }
    }

    #[test]
    fn native_layout_and_matching_do_not_depend_on_backend_names_or_word_size() {
        let reference = HostAbi::new(
            "external-backend",
            "external-c",
            Arc::new(|_: &CallRequest| Err(CallPlanError::NoPlanner)),
            crate::TargetFeatures::new(),
            HostEnvironment::native(),
        );
        let layout = reference.layout();
        assert_eq!(
            layout.pointer_layout[&0],
            (
                std::mem::size_of::<*const ()>() as u32,
                std::mem::align_of::<*const ()>() as u32
            )
        );
        assert_eq!(
            layout.integer_alignments[&64],
            std::mem::align_of::<u64>() as u32
        );
        assert_eq!(
            layout.integer_alignments[&128],
            std::mem::align_of::<u128>() as u32
        );
        assert_eq!(
            layout.float_alignments[&64],
            std::mem::align_of::<f64>() as u32
        );
        for bits in [8, 16, 32, 64, 128] {
            for endian in [Endianness::Little, Endianness::Big] {
                assert_eq!(
                    reference.supports(&target("external-backend", bits, endian)),
                    bits == usize::BITS && endian == layout.endianness
                );
                assert!(!reference.supports(&target("other-backend", bits, endian)));
            }
        }
    }
}
