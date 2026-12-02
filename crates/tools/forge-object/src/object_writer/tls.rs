//! 原生 TLS 定义按目标标准段发射，模板、零初值和外部声明保持 TLS 身份。
use super::*;

impl ObjectWriter<'_> {
    pub(super) fn add_tls(
        &mut self,
        global: &crate::ObjectData<'_>,
        initial: &[u8],
    ) -> Result<(), IrError> {
        self.check_definition(global.name, global.alignment)?;
        // TLS 段由系统为每个线程复制或清零；源常量也不能落普通只读段。
        // 初值中的符号槽仍须重定位，不能仅凭占位字节为零归入 tbss。
        if global.relocations.is_empty() && initial.iter().all(|&b| b == 0) {
            let layout = match self.tbss_section {
                Some(id) => self.plan_storage(id, global.allocation_size, global.alignment)?,
                None => crate::storage::Layout::default()
                    .append(global.allocation_size, global.alignment)?,
            };
            crate::storage::validate_uninitialized(
                &self.target,
                layout,
                object::write::StandardSection::UninitializedTls,
            )?;
            let section = *self.tbss_section.get_or_insert_with(|| {
                self.obj
                    .section_id(object::write::StandardSection::UninitializedTls)
            });
            let symbol = self.define_symbol(
                global.name,
                section,
                SymbolKind::Tls,
                global.allocation_size,
            );
            self.obj
                .add_symbol_bss(symbol, section, global.allocation_size, global.alignment);
            self.record_storage(section, layout);
        } else {
            let len = usize::try_from(global.allocation_size)
                .map_err(|_| IrError::Emit("TLS exceeds host initializer capacity".into()))?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(len)
                .map_err(|e| IrError::Emit(e.to_string()))?;
            bytes.extend_from_slice(initial);
            bytes.resize(len, 0);
            let prepared = crate::data_emission::prepare(
                &self.target,
                global.name,
                &bytes,
                global.relocations,
            )?;
            let section = *self
                .tls_section
                .get_or_insert_with(|| self.obj.section_id(object::write::StandardSection::Tls));
            self.add_prepared_data(
                section,
                global.name,
                prepared,
                global.alignment,
                SymbolKind::Tls,
            )?;
        }
        self.apply_symbol(global.name, global.symbol, false)
    }
}
