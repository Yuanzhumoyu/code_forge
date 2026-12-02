//! 对象文件写入器 — 将编译结果写入 ELF / PE / Mach-O 格式。
//!
//! # 示例
//! 目标格式、架构和端序显式声明；只读数据示例不依赖宿主指令集或全局输出路径。
//! ```
//! use forge_object::{ObjectWriter, TargetConfig};
//! use forge_object::target::{Architecture, BinaryFormat, Endianness};
//! use object::{Object, ObjectSection};
//!
//! let config = TargetConfig::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little)?;
//! let mut writer = ObjectWriter::new(&config)?;
//! writer.add_rodata("message", b"hello", 1)?;
//! let bytes = writer.write_to_vec()?;
//! let file = object::File::parse(bytes.as_slice())?;
//! assert_eq!(file.architecture(), Architecture::I386);
//! assert_eq!(file.section_by_name(".rodata").expect("只读段").data()?, b"hello");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use forge_codegen::{CompiledFunction, RelocKind};
use forge_ir::ImmStr;
use forge_ir::IrError;
use object::write::{Relocation, SectionId, StandardSegment, Symbol, SymbolId, SymbolSection};
use object::{
    BinaryFormat, Endianness, RelocationEncoding, RelocationFlags, RelocationKind as ObjRelocKind,
    SectionKind, SymbolFlags, SymbolKind, SymbolScope,
};
use std::path::Path;

mod anchor;
mod builder;
mod comdat;
mod tls;

/// 将编译完成的函数写入标准对象文件。
pub struct ObjectWriter<'a> {
    comdats: comdat::Plan,
    // 整模块出口先完成所有定义，再应用重定位；普通逐项 API 保留立即诊断。
    pending: Option<Vec<PendingRelocation>>,
    target: crate::TargetConfig,
    obj: builder::Builder<'a>,
    text_section: SectionId,
    data_section: Option<SectionId>,
    rodata_section: Option<SectionId>,
    relro_section: Option<SectionId>,
    bss_section: Option<SectionId>,
    tls_section: Option<SectionId>,
    tbss_section: Option<SectionId>,
    /// 编码器不公开 BSS size，且 append 使用非受检加法；在统一跨度目录中先规划。
    /// 顺序对应段创建次序，也供 Mach-O 最终统一虚拟地址范围检查。
    storage: Vec<(SectionId, crate::storage::Layout)>,
    /// 目标文件格式。
    format: BinaryFormat,
    endian: Endianness,
    /// **链接层重定位表**（目标约定数据，v27 M6-98）：`(格式, ISA 语义名)` →
    /// 字段编码契约。显式 Integer 与未命名的完整整数字段走
    /// [`map_reloc_flags`]；缺少命名条目不能抹除指令的编码语义。
    link: forge_abi_model::LinkRelocTable,
    /// 已声明的外部符号名 -> SymbolId 映射（避免重复创建 UNDEF 条目）。
    declared_externs: std::collections::HashMap<ImmStr, SymbolId>,
    /// 已定义的符号名 -> SymbolId（本文件内 add_function/add_data 定义；
    /// reloc 引用同文件符号时复用定义而非重复声明 UNDEF——否则 COFF
    /// 符号表同名定义+UNDEF 重复，链接器不解析内部 reloc → call/jmp
    /// rel32 留 0 → 死循环。跨函数 call（monomorphized core 函数）触发）。
    defined_symbols: std::collections::HashMap<ImmStr, SymbolId>,
}

/// 已解析符号身份的代码重定位。立即写入与模块延迟写入消费同一份字段契约，
/// 避免排队时丢失端序、再由对象目标或宿主补猜。
struct CodeRelocation {
    section: SectionId,
    offset: u64,
    kind: RelocKind,
    endian: forge_ir::Endianness,
    name: ImmStr,
    target: SymbolId,
    addend: i64,
}

enum PendingRelocation {
    Code(CodeRelocation),
    Data {
        section: SectionId,
        base: u64,
        record: crate::data_emission::Record,
    },
}

impl<'a> ObjectWriter<'a> {
    /// 创建新的对象文件写入器。
    ///
    /// 使用调用方的显式对象目标，禁止根据宿主或后端名称推断属性。
    pub fn new(config: &crate::target::TargetConfig) -> Result<Self, IrError> {
        let format = config.format();
        let endianness = config.endianness();
        let mut obj = builder::Builder::new(config)?;

        // 委托对象格式选择整组标准段的段名、段组和属性。写死 .text/.data 会令
        // Mach-O 的定义脱离 Clang 和 ld64 使用的 __TEXT,__text 与 __DATA,__data。
        use object::write::StandardSection;
        let text_section = obj.section_id(StandardSection::Text);
        let data_section = obj.section_id(StandardSection::Data);
        let rodata_section = obj.section_id(StandardSection::ReadOnlyData);

        Ok(Self {
            comdats: Default::default(),
            pending: None,
            target: config.clone(),
            obj,
            text_section,
            data_section: Some(data_section),
            rodata_section: Some(rodata_section),
            relro_section: None,
            bss_section: None,
            tls_section: None,
            tbss_section: None,
            storage: [text_section, data_section, rodata_section]
                .into_iter()
                .map(|id| (id, Default::default()))
                .collect(),
            format,
            endian: endianness,
            link: forge_abi_model::LinkRelocTable::default(),
            declared_externs: std::collections::HashMap::new(),
            defined_symbols: std::collections::HashMap::new(),
        })
    }

    /// 挂上**链接层重定位表**（目标约定数据；v27 M6-98）。
    ///
    /// 表来自 `conventions/*.toml` 的 `[link.<format>]`，由宿主解析后传入。
    /// 未命名或显式 Integer 的完整整数 fixup 交给 object 映射目标类型。
    /// 命名 fixup 必须提供对应格式的表项，不能靠字段宽度推断指令位域编码。
    pub fn with_link_table(mut self, link: forge_abi_model::LinkRelocTable) -> Self {
        self.link = link;
        self
    }

    pub(crate) fn defer_relocations(&mut self) {
        self.pending = Some(Vec::new());
    }

    fn target_data_endian(&self) -> forge_ir::Endianness {
        match self.endian {
            Endianness::Little => forge_ir::Endianness::Little,
            Endianness::Big => forge_ir::Endianness::Big,
        }
    }

    fn plan_storage(
        &self,
        section: SectionId,
        size: u64,
        alignment: u64,
    ) -> Result<crate::storage::Layout, IrError> {
        self.storage
            .iter()
            .find(|(id, _)| *id == section)
            .map(|(_, l)| *l)
            .unwrap_or_default()
            .append(size, alignment)
    }

    fn record_storage(&mut self, section: SectionId, layout: crate::storage::Layout) {
        if let Some((_, old)) = self.storage.iter_mut().find(|(id, _)| *id == section) {
            *old = layout;
        } else {
            self.storage.push((section, layout));
        }
    }

    /// 仅整模块私有 writer 调用，失败由调用者丢弃整个 writer。
    pub(crate) fn finish_relocations(&mut self) -> Result<(), IrError> {
        for relocation in self.pending.take().unwrap_or_default() {
            match relocation {
                PendingRelocation::Code(record) => {
                    self.add_relocation_to_section(record)?;
                }
                PendingRelocation::Data {
                    section,
                    base,
                    record,
                } => {
                    self.add_data_relocation(section, base, record)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn declare(&mut self, name: &str, kind: SymbolKind) -> SymbolId {
        let id = self.find_or_declare_symbol(name);
        let symbol = self.obj.symbol_mut(id);
        symbol.kind = kind;
        // 完整属性统一由 apply_symbol 设置；这里只登记种类，不复制格式映射。
        id
    }

    pub(crate) fn apply_symbol(
        &mut self,
        name: &str,
        info: &forge_ir::ir::symbol::SymbolInfo,
        declaration: bool,
    ) -> Result<(), IrError> {
        let id = self.find_or_declare_symbol(name);
        let attrs =
            crate::symbol::attributes(self.format, info, self.obj.symbol(id).kind, declaration)?;
        let symbol = self.obj.symbol_mut(id);
        symbol.scope = attrs.scope;
        symbol.flags = attrs.flags;
        // COFF 组成员通过 COMDAT 表达；没有组的 WeakAny 保留原生弱回退定义。
        symbol.weak = attrs.weak
            && (self.format != BinaryFormat::Coff
                || declaration
                || (info.linkage == forge_ir::ir::symbol::Linkage::WeakAny
                    && !self.comdats.sections.contains_key(&ImmStr::from(name))));
        Ok(())
    }

    /// 创建或升级符号为定义（Text/Data）：
    /// - 已定义（defined_symbols）→ 复用（防御；全部公开定义入口已检查 duplicate）；
    /// - 已声明 UNDEF（declared_externs，reloc 先引用）→ **升级复用**（改
    ///   section/kind/size），避免 COFF 同名定义+UNDEF 重复；
    /// - 否则新建定义符号。
    fn define_symbol(
        &mut self,
        name: &str,
        section: SectionId,
        kind: SymbolKind,
        size: u64,
    ) -> SymbolId {
        let key = ImmStr::from(name);
        if let Some(&id) = self.defined_symbols.get(&key) {
            return id;
        }
        let id = match self.declared_externs.remove(&key) {
            Some(id) => {
                let s = self.obj.symbol_mut(id);
                s.section = SymbolSection::Section(section);
                s.kind = kind;
                s.size = size;
                s.value = 0;
                s.scope = SymbolScope::Dynamic;
                s.flags = SymbolFlags::None;
                id
            }
            None => self.obj.add_symbol(Symbol {
                name: name.as_bytes().to_vec(),
                value: 0,
                size,
                kind,
                scope: SymbolScope::Dynamic,
                section: SymbolSection::Section(section),
                flags: SymbolFlags::None,
                weak: false,
            }),
        };
        self.defined_symbols.insert(key, id);
        id
    }

    /// 添加一个已编译函数到对象文件的 `.text` 段。
    ///
    /// 函数名将成为对象文件中的全局符号；入口对齐取自机器码产物。
    /// 返回错误不改变代码、符号或已有引用，修正输入后可用同名重试。
    pub fn add_function(&mut self, name: &str, func: &CompiledFunction) -> Result<(), IrError> {
        self.check_definition(name, u64::from(func.alignment))?;
        if self.pending.is_none() && !func.relocations.is_empty() {
            // 使用同一目标编码器与发射路径预检晚期错误。保留已有 text 的实际
            // 长度，局部锚点、对齐及格式对 P 的修正都必须包含真实段偏移。
            // 只复制这一段，不复制整对象；整模块事务由 finish 消费并丢弃失败状态，
            // 不需要为每个函数再复制前缀。对象能力始终由编码器判断，不列举 ISA。
            let mut probe = Self::new(&self.target)?.with_link_table(self.link.clone());
            probe.obj.append_section_data(
                probe.text_section,
                self.obj.section(self.text_section).data(),
                1,
            );
            if let Some((_, layout)) = self.storage.iter().find(|(id, _)| *id == self.text_section)
            {
                probe.record_storage(probe.text_section, *layout);
            }
            probe.add_function_inner(name, func)?;
        }
        self.add_function_inner(name, func)
    }

    pub(crate) fn prepare_object_function(
        &mut self,
        name: &str,
        info: &forge_ir::ir::symbol::SymbolInfo,
        declaration: bool,
    ) -> Result<(), IrError> {
        crate::symbol::attributes(self.format, info, SymbolKind::Text, declaration)?;
        if let Some(&section) = self.comdats.sections.get(&ImmStr::from(name)) {
            // 段已由完整组布局统一登记，字节与已定义状态由正式发射填写。
            let id = self.declare(name, SymbolKind::Text);
            self.obj.symbol_mut(id).section = SymbolSection::Section(section);
        } else {
            self.declare(name, SymbolKind::Text);
        }
        self.apply_symbol(name, info, declaration)
    }

    pub(crate) fn add_object_function(
        &mut self,
        name: &str,
        func: &CompiledFunction,
        info: &forge_ir::ir::symbol::SymbolInfo,
    ) -> Result<(), IrError> {
        crate::symbol::attributes(self.format, info, SymbolKind::Text, false)?;
        if let Some(&section) = self.comdats.sections.get(&ImmStr::from(name)) {
            // COMDAT 选择以整个段为单位，不能把弱函数与其他强定义放在共享 text 段。
            // 临时切换仅用于当前事务；失败的 ObjectLayout 会整体丢弃 writer。
            let text = self.text_section;
            self.text_section = section;
            let result = self.add_function(name, func);
            self.text_section = text;
            result?;
        } else {
            self.add_function(name, func)?;
        }
        self.apply_symbol(name, info, false)
    }

    fn add_function_inner(&mut self, name: &str, func: &CompiledFunction) -> Result<(), IrError> {
        func.validate_relocation_model()?;
        self.link.validate()?;
        if func.target.object_target().map(AsRef::as_ref) != Some(&self.target) {
            return Err(IrError::Emit(
                "function has no matching captured object target".into(),
            ));
        }
        // 数据端序属于产物，字段编码端序仍由各重定位单独提供。
        // 不拿对象容器位宽推导 IR 指针，也不按 ISA 名猜对象架构。
        if func.target.endian() != self.target_data_endian() {
            return Err(IrError::Emit(
                "function and object data endianness differ".into(),
            ));
        }
        let alignment = u64::from(func.alignment);
        self.check_definition(name, alignment)?;
        let mut anchors = Vec::with_capacity(func.relocations.len());
        for reloc in &func.relocations {
            check_reloc_range(reloc.offset, reloc.kind, func.code.len())?;
            let encoding = self.link_entry(&reloc.reloc)?;
            crate::relocation_bits::validate(&encoding, reloc.kind.width_bytes())?;
            anchors.push(
                if let forge_abi_model::LinkEncoding::Anchored { anchor, offset, .. } = &encoding {
                    Some(anchor::source(func, reloc, anchor, *offset)?)
                } else {
                    None
                },
            );
            let integer = matches!(encoding, forge_abi_model::LinkEncoding::Integer {});
            if integer {
                map_reloc_flags(&reloc.kind)?;
            }
            // 通用整数由 object 按文件端序写隐式 addend，不能表达相反端序。
            // 原生重定位的字段编码由目标表和系统链接器负责，允许指令与数据异序。
            if integer && reloc.endian != self.target_data_endian() {
                return Err(IrError::Emit(
                    "generic object relocation endianness differs from target".into(),
                ));
            }
            let local = reloc.symbol.code_address(0, func.code.len())?;
            if let Some(offset) = local {
                i64::try_from(offset)
                    .ok()
                    .and_then(|offset| reloc.addend.checked_add(offset))
                    .ok_or_else(|| IrError::Emit("local code relocation addend overflow".into()))?;
            } else if reloc.symbol.name().is_none() {
                return Err(IrError::Emit(format!(
                    "object export requires resolved symbol identity: {}",
                    reloc.symbol
                )));
            }
        }

        // 创建符号（value/size 占位，后续由 add_symbol_data 更新）——
        // 已声明 UNDEF（reloc 先引用）则升级复用，避免同名定义+UNDEF 重复
        let layout = self.plan_storage(self.text_section, func.code.len() as u64, alignment)?;
        let sym_id = self.define_symbol(
            name,
            self.text_section,
            SymbolKind::Text,
            func.code.len() as u64,
        );

        // add_symbol_data 追加数据到 section，返回数据在 section 内的偏移量，
        // 同时自动更新符号的 value/size/section 字段
        let actual_offset =
            self.obj
                .add_symbol_data(sym_id, self.text_section, &func.code, alignment);
        self.record_storage(self.text_section, layout);

        // 处理重定位条目（偏移基于 actual_offset）
        for (reloc, anchor) in func.relocations.iter().zip(anchors) {
            // CodeOffset 是本函数内部地址，不能引用可被 DSO 抢占的公开函数符号。
            // 用局部段符号 + 实际函数偏移锚定；命名引用仍保留其正常抢占语义。
            // 消费预检解析的局部位置，写入阶段不重新扫描或重配对。
            let (target, addend) = if let Some(position) = anchor {
                let value = actual_offset
                    .checked_add(u64::try_from(position).map_err(|_| {
                        IrError::Emit("anchor position exceeds address capacity".into())
                    })?)
                    .ok_or_else(|| IrError::Emit("anchor address overflow".into()))?;
                let target = self.obj.add_symbol(Symbol {
                    name: Vec::new(),
                    value,
                    size: 0,
                    kind: SymbolKind::Label,
                    scope: SymbolScope::Compilation,
                    weak: false,
                    section: SymbolSection::Section(self.text_section),
                    flags: SymbolFlags::None,
                });
                (target, 0)
            } else {
                match reloc.symbol.code_address(0, func.code.len())? {
                    Some(offset) => {
                        let addend = actual_offset
                            .checked_add(offset)
                            .and_then(|offset| i64::try_from(offset).ok())
                            .and_then(|offset| reloc.addend.checked_add(offset))
                            .ok_or_else(|| {
                                IrError::Emit("local code relocation addend overflow".into())
                            })?;
                        (self.obj.section_symbol(self.text_section), addend)
                    }
                    None => (
                        self.find_or_declare_symbol(
                            reloc.symbol.name().expect("validated named symbol"),
                        ),
                        reloc.addend,
                    ),
                }
            };
            if matches!(reloc.symbol, forge_codegen::SymbolRef::Runtime(_))
                && reloc.kind.tls_kind().is_some()
            {
                // 目标声明的运行时 TLS 身份可以由链接器定义；类型由 TLS 位置契约提供，
                // 不按架构、名字或指针宽度猜测。已有普通符号不能被这种引用改写成 TLS。
                let symbol = self.obj.symbol_mut(target);
                if symbol.kind == SymbolKind::Unknown && symbol.section == SymbolSection::Undefined
                {
                    symbol.kind = SymbolKind::Tls;
                    self.apply_symbol(
                        reloc.symbol.name().expect("validated runtime symbol"),
                        &forge_ir::ir::symbol::SymbolInfo::default(),
                        true,
                    )?;
                }
            }
            let record = CodeRelocation {
                section: self.text_section,
                offset: actual_offset + reloc.offset as u64,
                kind: reloc.kind,
                endian: reloc.endian,
                name: reloc.reloc.clone(),
                target,
                addend,
            };
            if let Some(pending) = &mut self.pending {
                pending.push(PendingRelocation::Code(record));
                continue;
            }
            self.add_relocation_to_section(record)?;
        }

        Ok(())
    }

    fn check_definition(&self, name: &str, alignment: u64) -> Result<(), IrError> {
        if name.is_empty() {
            return Err(IrError::Emit("empty object symbol name".into()));
        }
        if self.defined_symbols.contains_key(name) {
            return Err(IrError::Emit(format!(
                "duplicate symbol: '{name}' already exists in this object file"
            )));
        }
        if !alignment.is_power_of_two() {
            return Err(IrError::Emit(format!(
                "invalid alignment {alignment} for '{name}'"
            )));
        }
        Ok(())
    }

    /// 添加只读数据到目标格式的标准只读段。
    pub fn add_rodata(&mut self, name: &str, data: &[u8], alignment: u64) -> Result<(), IrError> {
        self.add_rodata_with_relocs(name, data, &[], alignment)
    }

    /// 链接器在发布只读映射之前应用重定位；可变性与是否含指针互相独立。
    pub fn add_rodata_with_relocs(
        &mut self,
        name: &str,
        data: &[u8],
        relocs: &[forge_ir::DataRelocation],
        alignment: u64,
    ) -> Result<(), IrError> {
        self.check_definition(name, alignment)?;
        let prepared = crate::data_emission::prepare(&self.target, name, data, relocs)?;
        // 含实际链接字段的只读对象需要先可重定位、后只读的标准段。对象编码器
        // 决定 ELF .data.rel.ro、Mach-O __const 和 COFF .rdata，不硬编码架构或段名。
        // 常量折叠后没有重定位的对象仍使用普通只读段，避免无意义的可写映射。
        let section = if prepared.relocations.is_empty() {
            self.rodata_section
                .ok_or_else(|| IrError::Emit("rodata section not available".into()))?
        } else {
            match self.relro_section {
                Some(section) => section,
                None => {
                    let section = self
                        .obj
                        .section_id(object::write::StandardSection::ReadOnlyDataWithRel);
                    self.relro_section = Some(section);
                    section
                }
            }
        };
        self.add_prepared_data(section, name, prepared, alignment, SymbolKind::Data)
    }

    /// 添加可读写数据到 `.data` 段。
    pub fn add_data(&mut self, name: &str, data: &[u8], alignment: u64) -> Result<(), IrError> {
        self.add_data_with_relocs(name, data, &[], alignment)
    }

    /// 导出模块编译得到的单个全局对象，保留访问大小之外的尾填充和局部可见性。
    /// 一个 writer 对应一个源模块作用域；跨模块对象应通过 compose_objects 合成，
    /// 不能把两个模块的同名 private 定义直接塞进同一个名字目录。
    pub fn add_global(&mut self, global: &forge_codegen::CompiledGlobal) -> Result<(), IrError> {
        let endian = match self.endian {
            Endianness::Little => forge_ir::Endianness::Little,
            Endianness::Big => forge_ir::Endianness::Big,
        };
        if global.contract.endianness() != endian {
            return Err(IrError::Emit(
                "global layout and object endianness differ".into(),
            ));
        }
        self.add_object_data(&global.into())
    }

    /// 所有前端共用存储验证和发射，避免各适配器自行填充或弱化符号属性。
    pub(crate) fn add_object_data(
        &mut self,
        global: &crate::ObjectData<'_>,
    ) -> Result<(), IrError> {
        use crate::ObjectInitializer;
        use forge_codegen::DataAccess;
        use forge_ir::ir::symbol::Linkage;
        if global.name.is_empty() {
            return Err(IrError::Emit("empty global object symbol".into()));
        }
        let kind = crate::symbol::data_kind(global.symbol);
        if global.symbol.comdat.is_some()
            && !self
                .comdats
                .sections
                .contains_key(&ImmStr::from(global.name))
        {
            return Err(IrError::Emit(
                "global group requires complete ObjectInput directory".into(),
            ));
        }
        crate::symbol::attributes(
            self.format,
            global.symbol,
            kind,
            matches!(global.initializer, ObjectInitializer::Declaration),
        )?;
        if global.addr_space != 0 || global.is_ifunc {
            return Err(IrError::Unsupported(
                "global requires a specialized object symbol model".into(),
            ));
        }
        if global.size > global.allocation_size || !global.alignment.is_power_of_two() {
            return Err(IrError::Emit("invalid global storage layout".into()));
        }
        forge_ir::DataRelocation::validate_all(global.relocations, global.size)?;
        let initial = match &global.initializer {
            ObjectInitializer::Declaration => {
                if !global.relocations.is_empty() || global.symbol.linkage != Linkage::External {
                    return Err(IrError::Emit("invalid global declaration".into()));
                }
                self.declare(global.name, kind);
                return self.apply_symbol(global.name, global.symbol, true);
            }
            ObjectInitializer::Zero => &[][..],
            ObjectInitializer::Bytes(bytes) => {
                if bytes.len() as u64 != global.size {
                    return Err(IrError::Emit("global initializer size mismatch".into()));
                }
                *bytes
            }
        };
        if let Some(&section) = self.comdats.sections.get(&ImmStr::from(global.name)) {
            return self.add_group_data(global, initial, section);
        }
        if kind == SymbolKind::Tls {
            return self.add_tls(global, initial);
        }
        // 只有无待应用字段的可写零定义能放 BSS。全零字节中的指针占位仍需链接，
        // 只读零定义也不能悄悄变成可写段。allocation_size 包含不可省略的尾填充。
        if global.access == DataAccess::ReadWrite
            && global.relocations.is_empty()
            && initial.iter().all(|&b| b == 0)
        {
            self.add_bss(global.name, global.allocation_size, global.alignment)?;
            return self.apply_symbol(global.name, global.symbol, false);
        }
        let len = usize::try_from(global.allocation_size)
            .map_err(|_| IrError::Emit("global exceeds host storage capacity".into()))?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|e| IrError::Emit(e.to_string()))?;
        bytes.extend_from_slice(initial);
        bytes.resize(len, 0);
        match global.access {
            DataAccess::ReadOnly => self.add_rodata_with_relocs(
                global.name,
                &bytes,
                global.relocations,
                global.alignment,
            )?,
            DataAccess::ReadWrite => self.add_data_with_relocs(
                global.name,
                &bytes,
                global.relocations,
                global.alignment,
            )?,
        }
        self.apply_symbol(global.name, global.symbol, false)
    }

    /// 添加可读写数据到 `.data` 段，并附加数据内符号引用重定位。
    pub fn add_data_with_relocs(
        &mut self,
        name: &str,
        data: &[u8],
        relocs: &[forge_ir::DataRelocation],
        alignment: u64,
    ) -> Result<(), IrError> {
        let section = self.data_section.ok_or_else(|| {
            IrError::Emit("data section not available (use new() not new_text_only())".into())
        })?;

        self.add_data_to_section(section, name, data, relocs, alignment)
    }

    /// 添加可写零定义，无宿主零缓冲区。标准段名与容量由实际对象编码器决定。
    pub fn add_bss(&mut self, name: &str, size: u64, alignment: u64) -> Result<(), IrError> {
        self.check_definition(name, alignment)?;
        let layout = match self.bss_section {
            Some(id) => self.plan_storage(id, size, alignment)?,
            None => crate::storage::Layout::default().append(size, alignment)?,
        };
        crate::storage::validate_bss(&self.target, layout)?;
        let section = match self.bss_section {
            Some(id) => id,
            None => {
                let id = self
                    .obj
                    .section_id(object::write::StandardSection::UninitializedData);
                self.bss_section = Some(id);
                id
            }
        };
        let symbol = self.define_symbol(name, section, SymbolKind::Data, size);
        self.obj.add_symbol_bss(symbol, section, size, alignment);
        self.record_storage(section, layout);
        Ok(())
    }

    fn add_data_to_section(
        &mut self,
        section: SectionId,
        name: &str,
        data: &[u8],
        relocs: &[forge_ir::DataRelocation],
        alignment: u64,
    ) -> Result<(), IrError> {
        self.check_definition(name, alignment)?;
        // 先归约所有字段并用独立对象检查编码能力，失败不发布定义或外部名字。
        let prepared = crate::data_emission::prepare(&self.target, name, data, relocs)?;
        self.add_prepared_data(section, name, prepared, alignment, SymbolKind::Data)
    }

    /// 预检后的字段与段一起发布，所有调用面共用同一存储规划和重定位提交路径。
    fn add_prepared_data(
        &mut self,
        section: SectionId,
        name: &str,
        prepared: crate::data_emission::Prepared,
        alignment: u64,
        kind: SymbolKind,
    ) -> Result<(), IrError> {
        let layout = self.plan_storage(section, prepared.bytes.len() as u64, alignment)?;
        let sym_id = self.define_symbol(name, section, kind, prepared.bytes.len() as u64);

        let actual_offset = self
            .obj
            .add_symbol_data(sym_id, section, &prepared.bytes, alignment);
        self.record_storage(section, layout);

        for reloc in prepared.relocations {
            if let Some(pending) = &mut self.pending {
                pending.push(PendingRelocation::Data {
                    section,
                    base: actual_offset,
                    record: reloc,
                });
            } else {
                self.add_data_relocation(section, actual_offset, reloc)?;
            }
        }
        Ok(())
    }

    fn add_data_relocation(
        &mut self,
        section: SectionId,
        base: u64,
        reloc: crate::data_emission::Record,
    ) -> Result<(), IrError> {
        let target = self.find_or_declare_symbol(&reloc.symbol);
        let subtractor = reloc
            .subtractor
            .as_ref()
            .map(|s| self.find_or_declare_symbol(s));
        self.obj
            .add_relocation_with_subtractor(
                section,
                Relocation {
                    offset: base + reloc.offset,
                    symbol: target,
                    addend: reloc.addend,
                    flags: reloc.flags,
                },
                subtractor,
            )
            .map_err(|e| IrError::Emit(e.to_string()))
    }

    /// 将对象文件写入字节缓冲区。
    pub fn write(&self, writer: impl std::io::Write) -> Result<(), IrError> {
        if self.pending.is_some() {
            return Err(IrError::Emit(
                "module object has unapplied relocations".into(),
            ));
        }
        if self.format == BinaryFormat::MachO {
            // Mach-O 把所有普通段和 BSS 排进一个虚拟地址空间，不能仅核验各段大小。
            // 编码器按普通段在前、BSS 在后排列，先检查其 u64 加法避免编码时溢出。
            let mut span = crate::storage::Layout::default();
            for bss in [false, true] {
                for &(id, layout) in &self.storage {
                    if self.obj.section(id).is_bss() == bss {
                        span = span.append(layout.size, layout.alignment)?;
                    }
                }
            }
        }
        self.obj
            .write_stream(writer, &self.storage)
            .map_err(|e| IrError::Emit(format!("failed to write object file: {e}")))
    }

    /// 从已定义函数到代码段末尾的实际跨度，包含函数间对齐与别名副本。
    /// 调试信息不能用代码长度之和加固定余量猜测范围，窄地址目标尤其如此。
    pub fn text_span_from(&self, name: &str) -> Result<u64, IrError> {
        let id = self
            .defined_symbols
            .get(&ImmStr::from(name))
            .ok_or_else(|| IrError::Emit(format!("unknown text symbol {name}")))?;
        let symbol = self.obj.symbol(*id);
        let SymbolSection::Section(section) = symbol.section else {
            return Err(IrError::Emit(format!("not a text symbol: {name}")));
        };
        if symbol.kind != SymbolKind::Text {
            return Err(IrError::Emit(format!("not a text symbol: {name}")));
        }
        (self.obj.section(section).data().len() as u64)
            .checked_sub(symbol.value)
            .ok_or_else(|| IrError::Emit("text symbol outside section".into()))
    }

    /// 一批 CU 调试段先声明后链接，段间引用只指向本批局部段符号。
    /// 字段宽度由每条引用携带；COFF 段偏移用 SECREL，ELF 用调试段绝对重定位。
    /// 包括目标编码器拒绝在内，任何返回错误均不改变已有对象，可修正后重试。
    pub fn add_dwarf<'section>(
        &mut self,
        sections: impl IntoIterator<Item = &'section crate::DebugSection>,
    ) -> Result<(), IrError> {
        // 只收集借用引用；对象自己的帧段与前端调试段可组成一次原子批次，不复制段字节。
        let sections: Vec<_> = sections.into_iter().collect();
        self.add_dwarf_batch(&sections, None)
    }

    /// 组内帧贡献通过原生组目录关联，选择失败或丢弃组不会留下失去定义者的调试引用。
    pub(crate) fn add_group_dwarf(
        &mut self,
        owner: usize,
        section: &crate::DebugSection,
    ) -> Result<(), IrError> {
        self.validate_debug_group(owner)?;
        self.add_dwarf_batch(&[section], Some(owner))
    }

    fn add_dwarf_batch(
        &mut self,
        sections: &[&crate::DebugSection],
        owner: Option<usize>,
    ) -> Result<(), IrError> {
        if sections.is_empty() {
            return Ok(());
        }
        // 字段/格式能力先在私有批次走同一发射路径；引用保留声明或定义身份，
        // 这里不解析地址或序列化，编码器的 add_relocation 不消费其值与属性。
        let mut probe = Self::new(&self.target)?;
        for section in sections {
            for relocation in &section.relocations {
                if let crate::DebugTarget::Symbol(name) = &relocation.target {
                    if self.defined_symbols.contains_key(name.as_str()) {
                        probe.define_symbol(name, probe.text_section, SymbolKind::Text, 0);
                    } else if let Some(&id) = self.declared_externs.get(name.as_str()) {
                        probe.declare(name, self.obj.symbol(id).kind);
                    }
                }
            }
        }
        probe.add_dwarf_inner(sections)?;
        let ids = self.add_dwarf_inner(sections)?;
        if let Some(owner) = owner {
            self.attach_debug_sections(owner, ids);
        }
        Ok(())
    }

    fn add_dwarf_inner(
        &mut self,
        sections: &[&crate::DebugSection],
    ) -> Result<Vec<SectionId>, IrError> {
        use crate::DebugTarget;
        let mut names = std::collections::HashSet::new();
        for section in sections {
            if section.name.is_empty() || !names.insert(section.name.as_str()) {
                return Err(IrError::Emit(
                    "empty or duplicate debug section name".into(),
                ));
            }
        }
        // 整批预检下面列出的输入错误，检查失败不改变已有对象。字段必须为零，
        // 不允许从目标字节再猜一份 addend，也不允许两个引用覆盖同一字段。
        for section in sections {
            let mut ranges = Vec::new();
            for reloc in &section.relocations {
                if !matches!(reloc.width, 1 | 2 | 4 | 8) {
                    return Err(IrError::Emit("invalid debug relocation width".into()));
                }
                let end = reloc
                    .offset
                    .checked_add(usize::from(reloc.width))
                    .filter(|end| *end <= section.data.len())
                    .ok_or_else(|| IrError::Emit("debug relocation outside section".into()))?;
                if section.data[reloc.offset..end].iter().any(|b| *b != 0) {
                    return Err(IrError::Emit(
                        "debug relocation placeholder must be zero".into(),
                    ));
                }
                if reloc.addend < 0
                    || (reloc.width < 8 && reloc.addend as u64 >= 1u64 << (reloc.width * 8))
                {
                    return Err(IrError::Emit(
                        "debug relocation addend exceeds field".into(),
                    ));
                }
                // DWARF 可跨对象引用数据或函数；显式声明与本对象定义都持有
                // 正式 SymbolId。未登记名字仍拒绝，不凭调试文本创建未知导入。
                match &reloc.target {
                    DebugTarget::Symbol(name)
                        if !self
                            .defined_symbols
                            .contains_key(&ImmStr::from(name.as_str()))
                            && !self
                                .declared_externs
                                .contains_key(&ImmStr::from(name.as_str())) =>
                    {
                        return Err(IrError::Emit(format!(
                            "undefined debug address symbol '{name}'"
                        )));
                    }
                    DebugTarget::Section(name) if !names.contains(name.as_str()) => {
                        return Err(IrError::Emit(format!("missing debug section '{name}'")));
                    }
                    _ => {}
                }
                ranges.push((reloc.offset, end));
            }
            ranges.sort_unstable();
            if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
                return Err(IrError::Emit("overlapping debug relocations".into()));
            }
        }
        let mut ids = std::collections::HashMap::new();
        for section in sections {
            let seg = self.obj.segment_name(StandardSegment::Debug).to_vec();
            let name = if self.format == BinaryFormat::MachO {
                section.name.replacen('.', "__", 1)
            } else {
                section.name.clone()
            };
            let id = self
                .obj
                .add_section(seg, name.into_bytes(), SectionKind::Debug);
            self.obj.append_section_data(id, &section.data, 1);
            self.record_storage(
                id,
                crate::storage::Layout {
                    size: section.data.len() as u64,
                    alignment: 1,
                },
            );
            let symbol = self.obj.section_symbol(id);
            ids.insert(section.name.as_str(), (id, symbol));
        }
        for section in sections {
            let id = ids[section.name.as_str()].0;
            for reloc in &section.relocations {
                let (symbol, kind) = match &reloc.target {
                    DebugTarget::Symbol(name) => (
                        *self
                            .defined_symbols
                            .get(&ImmStr::from(name.as_str()))
                            .or_else(|| self.declared_externs.get(&ImmStr::from(name.as_str())))
                            .expect("debug relocation target was prevalidated"),
                        ObjRelocKind::Absolute,
                    ),
                    DebugTarget::Section(name) => (
                        ids[name.as_str()].1,
                        if self.format == BinaryFormat::Coff {
                            ObjRelocKind::SectionOffset
                        } else {
                            ObjRelocKind::Absolute
                        },
                    ),
                };
                self.obj
                    .add_relocation(
                        id,
                        Relocation {
                            offset: reloc.offset as u64,
                            symbol,
                            addend: reloc.addend,
                            flags: RelocationFlags::Generic {
                                kind,
                                encoding: RelocationEncoding::Generic,
                                size: reloc.width * 8,
                            },
                        },
                    )
                    .map_err(|e| {
                        IrError::Emit(format!("debug relocation in '{}': {e}", section.name))
                    })?;
            }
        }
        Ok(sections
            .iter()
            .map(|section| ids[section.name.as_str()].0)
            .collect())
    }

    /// 将对象文件写入磁盘。
    pub fn write_to_file(&self, path: impl AsRef<Path>) -> Result<(), IrError> {
        let mut file = std::fs::File::create(path.as_ref())
            .map_err(|e| IrError::Emit(format!("failed to create object file: {e}")))?;
        self.write(&mut file)
    }

    /// 写入到 Vec<u8>。
    pub fn write_to_vec(&self) -> Result<Vec<u8>, IrError> {
        let mut buf = Vec::new();
        self.write(&mut buf)?;
        Ok(buf)
    }

    // ---- 内部方法 ----

    /// 本对象格式对应的**链接层表键**（与 `[link.<format>]` 段名一致）。
    fn link_format(&self) -> Option<forge_abi_model::LinkFormat> {
        crate::target::link_format(self.format)
    }

    fn link_entry(&self, name: &str) -> Result<forge_abi_model::LinkEncoding, IrError> {
        if name.is_empty() {
            return Ok(forge_abi_model::LinkEncoding::Integer {});
        }
        self.link_format()
            .and_then(|format| self.link.lookup(format, name))
            .map(|entry| entry.encoding.clone())
            .ok_or_else(|| {
                IrError::Emit(format!(
                    "missing {:?} object relocation mapping for '{name}'",
                    self.format
                ))
            })
    }

    fn add_relocation_to_section(&mut self, record: CodeRelocation) -> Result<(), IrError> {
        let CodeRelocation {
            section,
            offset,
            kind,
            endian,
            name: reloc_name,
            target: target_sym,
            addend,
        } = record;
        kind.validate()?;
        // TLS 符号只能消费 TLS 位置，反向也须检查；普通地址重定位会丢失线程身份。
        let tls_symbol = self.obj.symbol(target_sym).kind == SymbolKind::Tls;
        if kind.tls_kind().is_some() {
            if self.format != BinaryFormat::Elf {
                return Err(IrError::Emit(
                    "native TLS relocation requires an ELF TLS linker".into(),
                ));
            }
            if !tls_symbol {
                return Err(IrError::Emit(
                    "TLS code relocation must reference a declared TLS symbol".into(),
                ));
            }
        } else if tls_symbol {
            return Err(IrError::Emit(
                "ordinary code relocation cannot reference a TLS symbol".into(),
            ));
        }
        // 命名字段只能消费显式表项；名称未知不能退化为完整整数并覆盖 opcode。
        let link_entry = self.link_entry(&reloc_name)?;
        crate::relocation_bits::validate(&link_entry, kind.width_bytes())?;
        let flags = match &link_entry {
            forge_abi_model::LinkEncoding::Native { rtype, .. }
            | forge_abi_model::LinkEncoding::Anchored { rtype, .. } => {
                map_link_flags(*rtype, self.format, &kind)?
            }
            forge_abi_model::LinkEncoding::Integer {} => map_reloc_flags(&kind)?,
        };
        // 完整整数 fixup 由 object 按实际架构编码；清除原占位值，避免 ELF REL/COFF
        // 将它当作第二份 addend。位域 fixup 只清除目标表明确声明的逻辑位段。
        let generic = matches!(flags, RelocationFlags::Generic { .. });
        if generic {
            let data = self.obj.section_mut(section).data_mut();
            let start = usize::try_from(offset)
                .map_err(|_| IrError::Emit("relocation offset overflow".into()))?;
            check_reloc_range(start, kind, data.len())?;
            data[start..start + kind.width_bytes() as usize].fill(0);
        }

        // 逻辑位号由字段最低有效位起算，不能把对象头端序或 u32/u64 当作指令布局。
        // 清除重定位占位位后保留 opcode；不把原占位内容叠加成第二份 addend。
        if let forge_abi_model::LinkEncoding::Native { clear_bits, .. }
        | forge_abi_model::LinkEncoding::Anchored { clear_bits, .. } = &link_entry
        {
            let section = self.obj.section_mut(section);
            let data = section.data_mut();
            let start = usize::try_from(offset)
                .map_err(|_| IrError::Emit("relocation offset overflow".into()))?;
            check_reloc_range(start, kind, data.len())?;
            crate::relocation_bits::clear(
                &mut data[start..start + kind.width_bytes() as usize],
                clear_bits,
                endian,
            );
        }
        // 与内存链接一致：A 和 PC 基准修正只合并一次，格式自身偏置由 object 处理。
        let addend = if matches!(link_entry, forge_abi_model::LinkEncoding::Anchored { .. }) {
            0
        } else {
            addend
                .checked_add(i64::from(kind.adjustment()))
                .ok_or_else(|| IrError::Emit("relocation addend overflow".into()))?
        };

        // object 的部分格式会把 addend 写回字段。原生指令允许与文件头异序，
        // 但这种回写仍按文件端序；观察编码器实际行为，不能维护另一份架构名单。
        // 显式 addend 或零回写不修改字段，可正常保留目标已声明的指令端序。
        let before = if endian != self.target_data_endian() {
            let data = self.obj.section(section).data();
            let start = usize::try_from(offset)
                .map_err(|_| IrError::Emit("relocation offset overflow".into()))?;
            check_reloc_range(start, kind, data.len())?;
            Some((
                start,
                data[start..start + kind.width_bytes() as usize].to_vec(),
            ))
        } else {
            None
        };
        // 添加重定位到 section
        self.obj
            .add_relocation(
                section,
                Relocation {
                    offset,
                    symbol: target_sym,
                    addend,
                    flags,
                },
            )
            .map_err(|e| IrError::Emit(format!("failed to add relocation: {e}")))?;
        if let Some((start, before)) = before
            && self.obj.section(section).data()[start..start + before.len()] != before
        {
            return Err(IrError::Emit(
                "object encoder cannot preserve opposite-endian implicit addend".into(),
            ));
        }
        Ok(())
    }

    fn find_or_declare_symbol(&mut self, name: &str) -> SymbolId {
        use std::collections::hash_map::Entry;
        let key = ImmStr::from(name);
        // 本文件已定义的符号（add_function/add_data）→ 复用定义，
        // 不重复声明 UNDEF（否则 COFF 同名定义+UNDEF → 链接器不解析内部 reloc）
        if let Some(&id) = self.defined_symbols.get(&key) {
            return id;
        }
        match self.declared_externs.entry(key) {
            Entry::Occupied(entry) => *entry.get(), // 已存在，复用 SymbolId
            Entry::Vacant(entry) => {
                // object 只为已知 Text/Data/Tls 种类添加全局前缀。未定义引用
                // 尚不知道种类，但必须与之后定义同名；前缀来自编码器，不按 ISA 猜。
                let mut object_name = name.as_bytes().to_vec();
                if let Some(prefix) = self.obj.mangling().global_prefix() {
                    object_name.insert(0, prefix);
                }
                let sym_id = self.obj.add_symbol(Symbol {
                    name: object_name,
                    value: 0,
                    size: 0,
                    kind: SymbolKind::Unknown,
                    scope: SymbolScope::Dynamic,
                    weak: false,
                    section: SymbolSection::Undefined,
                    flags: SymbolFlags::None,
                });
                entry.insert(sym_id);
                sym_id
            }
        }
    }
}

fn check_reloc_range(offset: usize, kind: RelocKind, len: usize) -> Result<(), IrError> {
    let width = usize::try_from(kind.width_bytes())
        .map_err(|_| IrError::Emit("object relocation width exceeds host capacity".into()))?;
    if width == 0 {
        return Err(IrError::Emit(format!(
            "unsupported object relocation width: {width}"
        )));
    }
    if offset.checked_add(width).is_none_or(|end| end > len) {
        return Err(IrError::Emit(format!(
            "relocation outside definition: {offset}+{width} exceeds {len}"
        )));
    }
    Ok(())
}

// ============================================================
// 辅助函数
// ============================================================

/// 将 codegen-lib 的 RelocKind 映射到 object crate 的 RelocationFlags。
///
/// 整数重定位交给 object 按格式和架构映射；不再给 i386/ARM 套 AMD64 类型号。
/// 指令位域由目标链接表提供，调用者已验证宽度，禁止静默回退到 64 位。
fn map_reloc_flags(kind: &RelocKind) -> Result<RelocationFlags, IrError> {
    if kind.tls_kind().is_some() {
        return Err(IrError::Emit(
            "TLS relocation requires a target native relocation mapping".into(),
        ));
    }
    if kind.page_bits() != 0 {
        return Err(IrError::Emit(
            "page address relocation requires a target native relocation mapping".into(),
        ));
    }
    // Generic 的位数载体是 u8；原生格式记录没有这个共同限制，应各自验证。
    let size = kind
        .width_bytes()
        .checked_mul(8)
        .filter(|&bits| bits != 0)
        .and_then(|bits| u8::try_from(bits).ok())
        .ok_or_else(|| {
            IrError::Emit("generic object relocation width exceeds record carrier".into())
        })?;
    Ok(RelocationFlags::Generic {
        kind: match (kind.needs_got(), kind.is_relative()) {
            (false, false) => ObjRelocKind::Absolute,
            (false, true) => ObjRelocKind::Relative,
            (true, false) => ObjRelocKind::Got,
            (true, true) => ObjRelocKind::GotRelative,
        },
        encoding: RelocationEncoding::Generic,
        size,
    })
}

/// **目标约定数据 → object crate flags**（v27 M6-98）。
///
/// `rtype` 是 `conventions/*.toml` 的 `[link.<format>]` 里声明的**链接器重定位
/// 类型号**；本函数只做"按格式包一层"——不判断任何架构。
fn map_link_flags(
    rtype: u32,
    format: BinaryFormat,
    kind: &RelocKind,
) -> Result<RelocationFlags, IrError> {
    match format {
        BinaryFormat::Coff => {
            let typ = u16::try_from(rtype).map_err(|_| {
                IrError::Emit(format!(
                    "COFF 重定位类型 {rtype} 超出 u16（约定数据写错？）"
                ))
            })?;
            Ok(RelocationFlags::Coff {
                typ: object::pe::RelocationType(typ),
            })
        }
        BinaryFormat::MachO => {
            if rtype > 0xf {
                return Err(IrError::Emit(
                    "MachO relocation type exceeds its four-bit field".into(),
                ));
            }
            let r_type = u8::try_from(rtype).map_err(|_| {
                IrError::Emit(format!(
                    "MachO 重定位类型 {rtype} 超出 u8（约定数据写错？）"
                ))
            })?;
            let width = kind.width_bytes();
            if !width.is_power_of_two() || width.trailing_zeros() > 3 {
                return Err(IrError::Emit(
                    "MachO relocation length exceeds its two-bit exponent".into(),
                ));
            }
            Ok(RelocationFlags::MachO {
                r_type: object::macho::RelocationType(r_type),
                r_pcrel: kind.is_relative(),
                r_length: width.trailing_zeros() as u8,
            })
        }
        BinaryFormat::Elf => Ok(RelocationFlags::Elf {
            r_type: object::elf::RelocationType(rtype),
        }),
        _ => Err(IrError::Unsupported(format!(
            "named relocation table is not modeled for {format:?}"
        ))),
    }
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use forge_codegen::CompiledFunction;

    fn make_test_func(config: &crate::TargetConfig, code: Vec<u8>) -> CompiledFunction {
        CompiledFunction {
            target: std::sync::Arc::new(
                forge_codegen::TargetSpec::new(
                    "object-test".into(),
                    None,
                    forge_ir::DataLayout::x86_64_linux(),
                    vec![64],
                    forge_codegen::TargetFeatures::new(),
                )
                .unwrap()
                .with_object_target(Some(std::sync::Arc::new(config.clone())))
                .unwrap(),
            ),
            alignment: 1,
            code,
            relocations: Vec::new(),
            code_size: 0,
            line_entries: Vec::new(),
            cfi: None,
            stack_objects: Vec::new(),
        }
    }

    #[test]
    fn emitted_symbols_live_in_format_native_text_and_data_sections() {
        use object::{Architecture, Object, ObjectSection, ObjectSymbol};
        for (format, architecture, code, data) in [
            (
                BinaryFormat::MachO,
                Architecture::Aarch64,
                "__text",
                "__data",
            ),
            (BinaryFormat::Coff, Architecture::X86_64, ".text", ".data"),
            (BinaryFormat::Elf, Architecture::X86_64, ".text", ".data"),
        ] {
            let config =
                crate::TargetConfig::new(format, architecture, Endianness::Little).unwrap();
            let mut writer = ObjectWriter::new(&config).unwrap();
            writer
                .add_function("work", &make_test_func(&config, vec![1, 2, 3, 4]))
                .unwrap();
            writer.add_data("value", &[5, 6], 2).unwrap();
            let raw = writer.write_to_vec().unwrap();
            let obj = object::File::parse(raw.as_slice()).unwrap();
            for (symbol, section, contents) in [
                ("work", code, &[1, 2, 3, 4][..]),
                ("value", data, &[5, 6][..]),
            ] {
                // 通过真实符号找段，不让 object 对 .text 的便捷别名掩盖 Mach-O 段名错误。
                let name = if format == BinaryFormat::MachO {
                    format!("_{symbol}")
                } else {
                    symbol.to_owned()
                };
                let sym = obj
                    .symbols()
                    .find(|s| s.name() == Ok(name.as_str()))
                    .unwrap();
                let actual = obj.section_by_index(sym.section_index().unwrap()).unwrap();
                assert_eq!(actual.name().unwrap(), section);
                assert_eq!(actual.data().unwrap(), contents);
            }
        }
    }

    /// 显式表项只包装格式，不重新推断 ISA；未挂表的整数相对重定位走 Generic，
    /// 随后由 object 的目标 writer 选择真正的重定位类型。
    #[test]
    fn link_table_drives_object_reloc_types() {
        let elf = super::map_link_flags(283, BinaryFormat::Elf, &RelocKind::relative(4, 0))
            .expect("ELF flags");
        assert!(matches!(
            elf,
            RelocationFlags::Elf { r_type } if r_type == object::elf::R_AARCH64_CALL26
        ));
        let coff = super::map_link_flags(
            u32::from(object::pe::IMAGE_REL_ARM64_BRANCH26.0),
            BinaryFormat::Coff,
            &RelocKind::relative(4, 0),
        )
        .expect("COFF flags");
        assert!(matches!(
            coff,
            RelocationFlags::Coff { typ } if typ == object::pe::IMAGE_REL_ARM64_BRANCH26
        ));
        assert!(matches!(
            super::map_reloc_flags(&RelocKind::relative(4, 0)).unwrap(),
            RelocationFlags::Generic { size: 32, .. }
        ));
    }

    #[test]
    fn macho_record_length_preserves_small_fields_and_rejects_unrepresentable_widths() {
        for (width, exponent) in [(1, 0), (2, 1), (4, 2), (8, 3)] {
            assert!(matches!(
                map_link_flags(0, BinaryFormat::MachO, &RelocKind::absolute(width)).unwrap(),
                RelocationFlags::MachO { r_length, .. } if r_length == exponent
            ));
        }
        for width in [0, 3, 16] {
            assert!(map_link_flags(0, BinaryFormat::MachO, &RelocKind::absolute(width)).is_err());
        }
        assert!(map_link_flags(16, BinaryFormat::MachO, &RelocKind::absolute(4)).is_err());
    }

    #[test]
    fn test_create_elf_object() {
        let config = crate::target::TargetConfig::new(
            object::BinaryFormat::Elf,
            object::Architecture::X86_64,
            object::Endianness::Little,
        )
        .expect("valid target");

        let mut writer = ObjectWriter::new(&config).expect("create writer");

        let func = make_test_func(&config, vec![0x90, 0xc3]); // nop; ret
        writer
            .add_function("test_func", &func)
            .expect("add function");

        let data = writer.write_to_vec().expect("write to vec");
        // ELF 文件以 0x7F 'E' 'L' 'F' 魔数开头
        assert_eq!(&data[0..4], &[0x7f, b'E', b'L', b'F']);
        assert!(data.len() > 64); // 至少包含 ELF header
    }

    #[test]
    fn test_create_macho_object() {
        let config = crate::target::TargetConfig::new(
            object::BinaryFormat::MachO,
            object::Architecture::X86_64,
            object::Endianness::Little,
        )
        .expect("valid target");

        let mut writer = ObjectWriter::new(&config).expect("create writer");

        let func = make_test_func(&config, vec![0x90, 0xc3]);
        writer
            .add_function("test_func", &func)
            .expect("add function");

        let data = writer.write_to_vec().expect("write to vec");
        // Mach-O 64-bit LE 魔数: 0xFEEDFACF
        // Mach-O 64-bit BE 魔数: 0xCFFAEDFE
        assert!(
            data[0..4] == [0xcf, 0xfa, 0xed, 0xfe]   // MH_MAGIC_64 LE
                || data[0..4] == [0xfe, 0xed, 0xfa, 0xcf] // MH_MAGIC_64 BE
        );
        assert!(data.len() > 64);
    }

    #[test]
    fn test_create_pe_object() {
        let config = crate::target::TargetConfig::new(
            object::BinaryFormat::Coff,
            object::Architecture::X86_64,
            object::Endianness::Little,
        )
        .expect("valid target");

        let mut writer = ObjectWriter::new(&config).expect("create writer");

        let func = make_test_func(&config, vec![0x90, 0xc3]);
        writer
            .add_function("test_func", &func)
            .expect("add function");

        let data = writer.write_to_vec().expect("write to vec");
        // PE/COFF 对象文件以 machine type 开头（x86_64 = 0x8664 = [0x64, 0x86] LE）
        assert_eq!(&data[0..2], &[0x64, 0x86]);
    }

    #[test]
    fn test_duplicate_symbol() {
        let config = crate::target::TargetConfig::new(
            object::BinaryFormat::Elf,
            object::Architecture::X86_64,
            object::Endianness::Little,
        )
        .expect("valid target");

        let mut writer = ObjectWriter::new(&config).expect("create writer");

        let func = make_test_func(&config, vec![0x90, 0xc3]);
        writer.add_function("dup_func", &func).expect("first add");
        let err = writer.add_function("dup_func", &func).unwrap_err();
        assert!(format!("{err}").contains("duplicate symbol"));
    }

    #[test]
    fn test_add_rodata() {
        let config = crate::target::TargetConfig::new(
            object::BinaryFormat::Elf,
            object::Architecture::X86_64,
            object::Endianness::Little,
        )
        .expect("valid target");

        let mut writer = ObjectWriter::new(&config).expect("create writer");

        writer
            .add_rodata("my_const", b"hello\0", 1)
            .expect("add rodata");

        let data = writer.write_to_vec().expect("write to vec");
        // ELF 字符串表中应包含符号名
        let data_str = String::from_utf8_lossy(&data);
        assert!(data_str.contains("my_const"));
    }

    #[test]
    fn test_map_reloc_flags() {
        // ELF: Generic flags
        let flags = map_reloc_flags(&RelocKind::ABS4).unwrap();
        assert!(matches!(flags, RelocationFlags::Generic { .. }));

        let flags = map_reloc_flags(&RelocKind::REL4).unwrap();
        assert!(matches!(flags, RelocationFlags::Generic { .. }));
    }

    #[test]
    fn test_map_reloc_flags_coff() {
        // 格式适配由 object 完成，输入契约保持 Generic。
        let flags = map_reloc_flags(&RelocKind::ABS8).unwrap();
        assert!(matches!(flags, RelocationFlags::Generic { size: 64, .. }));

        let flags = map_reloc_flags(&RelocKind::REL4).unwrap();
        assert!(matches!(flags, RelocationFlags::Generic { size: 32, .. }));
    }

    /// 构造一个模拟 x86 call 的函数：`e8 ?? ?? ?? ??`（rel32 槽占位 -1，
    /// 即编码器对函数符号写入的 -(f+1)）+ 一条 reloc（offset 1，REL4，
    /// 指向 callee 符号，addend 0）。
    fn make_call_func(
        config: &crate::TargetConfig,
        callee: &str,
    ) -> forge_codegen::CompiledFunction {
        forge_codegen::CompiledFunction {
            target: std::sync::Arc::new(
                forge_codegen::TargetSpec::new(
                    "x86_64".into(),
                    None,
                    forge_ir::DataLayout::x86_64_linux(),
                    vec![64],
                    forge_codegen::TargetFeatures::new(),
                )
                .unwrap()
                .with_object_target(Some(std::sync::Arc::new(config.clone())))
                .unwrap(),
            ),
            alignment: 1,
            code: vec![0xe8, 0xff, 0xff, 0xff, 0xff, 0xc3],
            relocations: vec![forge_codegen::Relocation {
                endian: forge_ir::Endianness::Little,
                offset: 1,
                kind: RelocKind::REL4,
                reloc: ImmStr::default(),
                symbol: forge_codegen::SymbolRef::named(callee),
                addend: 0,
            }],
            code_size: 0,
            line_entries: vec![],
            cfi: None,
            stack_objects: Vec::new(),
        }
    }

    #[test]
    fn unresolved_local_references_do_not_define_partial_functions() {
        use forge_codegen::SymbolRef;
        use forge_ir::{FuncRef, GlobalId};
        // 写对象无需执行目标代码；同时覆盖 32/64 位容器。
        for target in [
            (
                object::BinaryFormat::Elf,
                object::Architecture::I386,
                object::Endianness::Little,
            ),
            (
                object::BinaryFormat::Elf,
                object::Architecture::X86_64,
                object::Endianness::Little,
            ),
        ] {
            for symbol in [
                SymbolRef::Function(FuncRef::new(0)),
                SymbolRef::Global(GlobalId::new(0)),
            ] {
                let config =
                    crate::target::TargetConfig::new(target.0, target.1, target.2).unwrap();
                let mut writer = ObjectWriter::new(&config).unwrap();
                let mut function = make_call_func(&config, "G0");
                function.relocations[0].symbol = symbol;
                assert!(writer.add_function("caller", &function).is_err());
                assert!(writer.obj.section(writer.text_section).data().is_empty());
                // 同名函数仍可重试；真正的 G0/@0 保持精确名字。
                writer
                    .add_function("caller", &make_call_func(&config, "G0"))
                    .unwrap();
                writer
                    .add_function("caller2", &make_call_func(&config, "@0"))
                    .unwrap();
                let bytes = writer.write_to_vec().unwrap();
                use object::{Object, ObjectSymbol};
                let parsed = object::read::File::parse(bytes.as_slice()).unwrap();
                for name in ["G0", "@0"] {
                    assert!(
                        parsed
                            .symbols()
                            .any(|s| s.is_undefined() && s.name() == Ok(name))
                    );
                }
            }
        }
    }

    #[test]
    fn test_coff_rel32_clears_placeholder_addend() {
        // 回归测试（2026-09 e2e i64_wrapping_add 值错）：COFF REL32 的 addend
        // 是**隐式**的——存在被重定位字段（rel32 槽）的原始数据里。编码器在
        // rel32 槽写入占位 -(f+1)（本测试 -1），若不显式清零，该占位作为隐式
        // addend 残留，链接后 call 目标偏 -1（实测 0x10d0 vs wrapping_add 实际
        // 0x10d1）。修复：add_relocation_to_section 对 COFF REL32 显式清零槽。
        let config = crate::target::TargetConfig::new(
            object::BinaryFormat::Coff,
            object::Architecture::X86_64,
            object::Endianness::Little,
        )
        .expect("valid target");

        let mut writer = ObjectWriter::new(&config).expect("create writer");
        // callee 先定义（作为 .text 第一个函数），caller 后添加（其 rel32 槽
        // 相对 callee 偏移固定，便于断言）
        writer
            .add_function("callee", &make_test_func(&config, vec![0x90, 0xc3]))
            .expect("add callee");
        writer
            .add_function("caller", &make_call_func(&config, "callee"))
            .expect("add caller");

        // 读取 .text 段数据 + 重定位表，验证 rel32 槽被清零
        let text = writer.obj.section(writer.text_section);
        let data = text.data();
        let caller_start = data.len() - 6; // caller 是最后一个函数：6 字节
        // caller: e8 ?? ?? ?? ?? c3 —— rel32 槽（caller_start+1..+5）必须为 0
        assert_eq!(
            &data[caller_start + 1..caller_start + 5],
            &[0, 0, 0, 0],
            "COFF REL32 槽应被清零（隐式 addend = 0），而非编码器占位 -1"
        );

        // 序列化后解析回读，验证 rel32 槽仍为 0 且 reloc 类型为 REL32
        let data = writer.write_to_vec().expect("write to vec");
        use object::Object;
        use object::ObjectSection;
        let parsed = object::read::File::parse(&*data).expect("parse COFF");
        let text = parsed.section_by_name(".text").expect(".text section");
        assert_eq!(
            &text.data().unwrap()[caller_start + 1..caller_start + 5],
            &[0, 0, 0, 0],
            "序列化后 rel32 槽仍为 0（补偿 -4 未被 object crate 覆盖）"
        );
        let rel32_count = text
            .relocations()
            .filter(|(_off, r)| {
                matches!(
                    r.flags(),
                    RelocationFlags::Coff { typ } if typ == object::pe::IMAGE_REL_AMD64_REL32
                )
            })
            .count();
        assert_eq!(rel32_count, 1, "应恰好一条 REL32 重定位");
    }

    #[test]
    fn test_coff_rel32_addend_compensation_passes_neg4() {
        // 补偿验证：COFF REL32 必须传 addend-4 给 object crate（其 coff_adjust
        // +4 抵消后净 0，避免 write_relocation_addend 覆盖已清零的槽）。
        let config = crate::target::TargetConfig::new(
            object::BinaryFormat::Coff,
            object::Architecture::X86_64,
            object::Endianness::Little,
        )
        .expect("valid target");
        let mut writer = ObjectWriter::new(&config).expect("create writer");
        writer
            .add_function("callee", &make_test_func(&config, vec![0x90, 0xc3]))
            .expect("add callee");
        writer
            .add_function("caller", &make_call_func(&config, "callee"))
            .expect("add caller");
        let data = writer.write_to_vec().expect("write to vec");
        // 序列化后解析回来，rel32 槽仍应为 0（addend 净 0 → 不覆盖）
        use object::Object;
        use object::ObjectSection;
        let parsed = object::read::File::parse(&*data).expect("parse COFF");
        let text = parsed
            .section_by_name(".text")
            .expect(".text section")
            .data()
            .unwrap_or(&[]);
        let caller_start = text.len() - 6;
        assert_eq!(
            &text[caller_start + 1..caller_start + 5],
            &[0, 0, 0, 0],
            "序列化后 rel32 槽仍为 0（补偿 -4 未被 object crate 覆盖）"
        );
    }

    #[test]
    fn test_map_reloc_flags_macho() {
        // Mach-O 也由 object 消费通用重定位。
        let flags = map_reloc_flags(&RelocKind::ABS8).unwrap();
        assert!(matches!(flags, RelocationFlags::Generic { size: 64, .. }));
    }
}
