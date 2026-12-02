//! 前端无关的对象内容与消费式构建事务，不需要 JIT 签名或后端注册表。
use std::collections::HashSet;

use forge_codegen::{CompiledFunction, CompiledGlobal, DataAccess, DataInitializer};
use forge_ir::ir::symbol::SymbolInfo;
use forge_ir::{DataRelocation, IrError};

/// 名字已经解析的函数；None 表示声明，未被引用的声明也保留在对象目录。
pub struct ObjectFunction<'a> {
    pub name: &'a str,
    pub body: Option<&'a CompiledFunction>,
    pub symbol: &'a SymbolInfo,
}

/// 初值字节采用目标端序，Zero 与 Declaration 不能互相替代。
/// 可写、无重定位的零内容使用稀疏 BSS；只读或含重定位时仍保留实际初始化段。
pub enum ObjectInitializer<'a> {
    Declaration,
    Zero,
    Bytes(&'a [u8]),
}

/// 数据大小与对齐均以目标字节计；宿主 usize 只用于访问实际缓冲区。
pub struct ObjectData<'a> {
    pub name: &'a str,
    pub addr_space: u32,
    pub size: u64,
    /// 分配跨度包含尾填充，不能用初值长度代替。
    pub allocation_size: u64,
    pub alignment: u64,
    pub access: DataAccess,
    pub initializer: ObjectInitializer<'a>,
    pub symbol: &'a SymbolInfo,
    pub relocations: &'a [DataRelocation],
    pub is_ifunc: bool,
}

impl<'a> From<&'a CompiledGlobal> for ObjectData<'a> {
    /// 仅投影存储内容；模块适配器另外核对源存储契约的端序。
    fn from(global: &'a CompiledGlobal) -> Self {
        Self {
            name: &global.name,
            addr_space: global.addr_space,
            size: global.size,
            allocation_size: global.allocation_size,
            alignment: global.alignment.into(),
            access: global.access,
            initializer: match &global.initializer {
                DataInitializer::Declaration => ObjectInitializer::Declaration,
                DataInitializer::Zero => ObjectInitializer::Zero,
                DataInitializer::Bytes(bytes) => ObjectInitializer::Bytes(bytes),
            },
            symbol: &global.symbol,
            relocations: &global.relocations,
            is_ifunc: global.is_ifunc,
        }
    }
}

/// 一个对象的完整内容。调用方负责提供已解析的符号名和目标字节。
/// 不携带调用签名、宿主地址或 ISA 名称；编译目标身份另由 TargetConfig 提供。
pub struct ObjectInput<'a> {
    pub endianness: forge_ir::Endianness,
    pub functions: Vec<ObjectFunction<'a>>,
    pub data: Vec<ObjectData<'a>>,
    /// 与 SymbolInfo.comdat 的模块内编号配套，函数和数据共享同一组目录。
    pub comdats: &'a [forge_ir::ir::symbol::Comdat],
}

/// 所有定义已经布局、尚未应用重定位的私有对象事务。
/// 仅暴露只读布局查询；finish 消费自身，失败后不能继续使用半成品。
/// 布局结果拥有输入的副本，不借用前端，也不允许取出可变 writer。
pub struct ObjectLayout {
    writer: crate::ObjectWriter<'static>,
    frames: Vec<(Option<usize>, crate::DebugSection)>,
}

impl ObjectLayout {
    pub fn new(
        target: &crate::TargetConfig,
        input: &ObjectInput<'_>,
        link: &crate::LinkRelocTable,
    ) -> Result<Self, IrError> {
        link.validate()?;
        let endian = match target.endianness() {
            object::Endianness::Little => forge_ir::Endianness::Little,
            object::Endianness::Big => forge_ir::Endianness::Big,
        };
        if input.endianness != endian {
            return Err(IrError::Emit(
                "object input and target endianness differ".into(),
            ));
        }
        let mut names = HashSet::new();
        for name in input
            .functions
            .iter()
            .map(|f| f.name)
            .chain(input.data.iter().map(|d| d.name))
        {
            if name.is_empty() || !names.insert(name) {
                return Err(IrError::Emit(format!(
                    "empty or duplicate object identity: {name}"
                )));
            }
        }
        // 帧信息来自本次真正交付的函数定义，包括合成入口；不依赖前端是否开启变量调试。
        // 先完成CFI校验与编码，非法PC、状态栈或地址宽度不能留下可交付的对象事务。
        let mut writer = crate::ObjectWriter::new(target)?.with_link_table(link.clone());
        writer.defer_relocations();
        writer.prepare_comdats(input)?;
        let frames = crate::cfi::frame_sections(input, |name| writer.debug_group(name))?;
        // 先验证属性并登记全部函数身份及数据种类；COFF COMDAT 的段辅助符号
        // 必须先于组签名。正式发射再填写函数字节与尺寸，前向引用始终复用同一身份。
        for function in &input.functions {
            writer.prepare_object_function(
                function.name,
                function.symbol,
                function.body.is_none(),
            )?;
        }
        for data in &input.data {
            writer.declare(data.name, crate::symbol::data_kind(data.symbol));
        }
        for function in &input.functions {
            if let Some(body) = function.body {
                writer.add_object_function(function.name, body, function.symbol)?;
            }
        }
        for data in &input.data {
            writer.add_object_data(data)?;
        }
        Ok(Self { writer, frames })
    }

    /// 从指定函数入口到 text 段末尾的真实跨度，包含各函数之间的对齐填充。
    /// 调试生成器必须查询完成后的布局，不能累加机器码长度猜测 CU 地址范围。
    pub fn text_span_from(&self, name: &str) -> Result<u64, IrError> {
        self.writer.text_span_from(name)
    }

    /// 应用全部重定位和调试段后序列化；任一步失败均不返回对象字节。
    /// 文件系统交付由调用方负责，此处不承诺文件原子替换。
    pub fn finish(mut self, debug: &[crate::DebugSection]) -> Result<Vec<u8>, IrError> {
        // 帧段只有一个事实源；调用者不能再提交一份独立、可能过期的展开描述。
        if debug.iter().any(|section| section.name == ".debug_frame") {
            return Err(IrError::Emit(
                "object frame section is generated from function CFI".into(),
            ));
        }
        self.writer.finish_relocations()?;
        self.writer.add_dwarf(
            debug.iter().chain(
                self.frames
                    .iter()
                    .filter_map(|(owner, section)| owner.is_none().then_some(section)),
            ),
        )?;
        for (owner, section) in &self.frames {
            if let Some(owner) = owner {
                self.writer.add_group_dwarf(*owner, section)?;
            }
        }
        self.writer.finish_comdats()?;
        self.writer.write_to_vec()
    }
}
