//! 对象目标由调用方提供；此层不解释 triple、后端名字或宿主平台。

use forge_ir::IrError;
use object::Object as _;
pub use object::{Architecture, BinaryFormat, Endianness, FileFlags, SubArchitecture};
mod macho;
pub use macho::{MachOAttributes, MachOBuildVersion};

/// 已由对象编码器验证的目标事实。
///
/// Architecture 包含 x32、ILP32 等对象地址模型，但不代表 IR 的指针布局；
/// 例如小型 MCU 使用 ELF32 容器，并不因此拥有 32 位指针。类型布局仍由
/// DataLayout 提供。支持范围由 object 编码器决定，Forge 不再维护 ISA 白名单。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetConfig {
    format: BinaryFormat,
    architecture: Architecture,
    sub_architecture: Option<SubArchitecture>,
    endian: Endianness,
    flags: FileFlags,
    macho: Option<MachOAttributes>,
}

impl TargetConfig {
    /// 使用显式目标及该格式的默认文件标志创建配置。
    pub fn new(
        format: BinaryFormat,
        architecture: Architecture,
        endian: Endianness,
    ) -> Result<Self, IrError> {
        Self::with_attributes(format, architecture, None, endian, FileFlags::None)
    }

    /// 子架构和 ABI 文件标志同样属于目标身份；不能从第一个输入对象借用。
    pub fn with_attributes(
        format: BinaryFormat,
        architecture: Architecture,
        sub_architecture: Option<SubArchitecture>,
        endian: Endianness,
        flags: FileFlags,
    ) -> Result<Self, IrError> {
        // object 对统一 writer 尚未实现的格式会 panic，必须在边界拒绝。
        // 这是对象编码器的格式能力检查，不是后端/ISA 名字列表。
        if !matches!(
            format,
            BinaryFormat::Coff | BinaryFormat::Elf | BinaryFormat::MachO | BinaryFormat::Xcoff
        ) {
            return Err(IrError::Unsupported(format!(
                "unsupported object writer format: {format:?}"
            )));
        }
        // 某些 object writer 内部会 unwrap 地址模型；未知值应成为诊断。
        if architecture.address_size().is_none() {
            return Err(IrError::Unsupported(
                "object architecture has no address model".into(),
            ));
        }
        let mut target = Self {
            format,
            architecture,
            sub_architecture,
            endian,
            flags,
            macho: None,
        };
        target.validate()?;
        Ok(target)
    }

    /// 显式设置 Mach-O 平台与 CPU 能力位；格式不匹配或编码器无法保留时拒绝。
    pub fn with_macho_attributes(mut self, attributes: MachOAttributes) -> Result<Self, IrError> {
        if self.format != BinaryFormat::MachO {
            return Err(IrError::Unsupported(
                "Mach-O attributes require Mach-O format".into(),
            ));
        }
        self.macho = Some(attributes);
        self.validate()?;
        Ok(self)
    }

    fn validate(&mut self) -> Result<(), IrError> {
        // 实际编码、独立读取头部能同时检测未知架构、不支持的格式组合，
        // 以及编码器静默忽略端序/子架构等事实。只建立一个空对象，无代码生成。
        let bytes = self
            .object()
            .write()
            .map_err(|e| IrError::Unsupported(e.to_string()))?;
        let file = object::File::parse(bytes.as_slice())
            .map_err(|e| IrError::Unsupported(e.to_string()))?;
        let macho = macho::read(&file)?;
        if file.format() != self.format
            || file.architecture() != self.architecture
            || file.sub_architecture() != self.sub_architecture
            || file.endianness() != self.endian
            || (self.flags != FileFlags::None && file.flags() != self.flags)
            || (self.macho.is_some() && self.macho != macho)
        {
            return Err(IrError::Unsupported(format!(
                "object encoder cannot preserve target attributes: {self:?}"
            )));
        }
        // None 只表示采用编码器的默认标志。存储实际头部值，使后续合成可
        // 与所有输入精确比较；不能把未知标志当通配符接纳另一套 ABI。
        self.flags = file.flags();
        self.macho = macho;
        Ok(())
    }

    /// 从已有可重定位对象导入目标事实，不导入段、符号或代码。
    ///
    /// 标准对象字节也可用作不同编译器/object crate 版本之间的稳定边界，
    /// 无需假定 Rust 私有枚举布局一致或维护第二份架构转换表。
    pub fn from_object(bytes: &[u8]) -> Result<Self, IrError> {
        let file = object::File::parse(bytes).map_err(|e| IrError::Unsupported(e.to_string()))?;
        if file.kind() != object::ObjectKind::Relocatable {
            return Err(IrError::Unsupported(
                "object target requires a relocatable object".into(),
            ));
        }
        let target = Self::with_attributes(
            file.format(),
            file.architecture(),
            file.sub_architecture(),
            file.endianness(),
            file.flags(),
        )?;
        match macho::read(&file)? {
            Some(attributes) => target.with_macho_attributes(attributes),
            None => Ok(target),
        }
    }

    pub fn format(&self) -> BinaryFormat {
        self.format
    }
    pub fn architecture(&self) -> Architecture {
        self.architecture
    }
    pub fn sub_architecture(&self) -> Option<SubArchitecture> {
        self.sub_architecture
    }
    pub fn endianness(&self) -> Endianness {
        self.endian
    }
    pub fn flags(&self) -> FileFlags {
        self.flags
    }

    pub fn macho_attributes(&self) -> Option<MachOAttributes> {
        self.macho
    }

    /// 规范化的无载荷对象，用于同版协议的请求和产物传输，不含宿主地址。
    pub fn to_object(&self) -> Result<Vec<u8>, IrError> {
        self.object()
            .write()
            .map_err(|error| IrError::Unsupported(error.to_string()))
    }

    /// 按已验证契约创建编码器；调用方只应添加内容，不得修改目标头部。
    pub fn object(&self) -> object::write::Object<'static> {
        let mut obj = object::write::Object::new(self.format, self.architecture, self.endian);
        obj.set_sub_architecture(self.sub_architecture);
        obj.flags = self.flags;
        if let Some(attributes) = self.macho {
            attributes.apply(&mut obj);
        }
        obj
    }
}
