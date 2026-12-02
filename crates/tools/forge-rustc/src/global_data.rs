//! 一次编译的数据图：先登记身份，再展开字节与指针边，最后按 CGU 所有者发射。
//! AllocId 只作为本次查询的键；可见符号按确定性遍历顺序分配，不泄漏并发查询编号。
//! 静态、promoted 与 rustc 虚表共用分配解码，不能将带 provenance 的字节直接落段。

use crate::error::ForgeError;
use crate::prelude::*;
use code_forge::ir::util::big as forge_ir_big;
use rustc_hir::def_id::DefId;
use rustc_middle::mir::interpret::{AllocId, ConstAllocation, GlobalAlloc};

pub(crate) struct DataRecord {
    pub sym: String,
    storage: DataStorage,
    pub align: u64,
    pub mutable: bool,
    pub relocs: Vec<DataRelocation>,
    pub owner: usize,
    symbol: code_forge::ir::ir::symbol::SymbolInfo,
}

/// rustc allocation 已有自己的 backing storage；全零分配只保留跨度，避免在
/// 数据图里再复制一份。Bytes 保留非零内容和 provenance 槽，不能据占位零删除指针边。
enum DataStorage {
    Declaration(u64),
    Zero(u64),
    Bytes(Vec<u8>),
}

fn read_storage(
    raw: &[u8],
    initialized: impl Fn(usize) -> bool,
    has_provenance: bool,
) -> DataStorage {
    if !has_provenance
        && raw
            .iter()
            .enumerate()
            .all(|(i, &b)| b == 0 || !initialized(i))
    {
        // 前端约定每个 ZST 分配拥有独立地址；此处保留其一个字节的分配跨度。
        return DataStorage::Zero((raw.len() as u64).max(1));
    }
    let mut bytes = raw.to_vec();
    for (i, byte) in bytes.iter_mut().enumerate() {
        if !initialized(i) {
            *byte = 0;
        }
    }
    if bytes.is_empty() {
        bytes.push(0);
    }
    DataStorage::Bytes(bytes)
}

impl DataRecord {
    /// 初值已按目标布局解码；只投影内容，验证、填充和重定位留给公共对象事务。
    pub fn object_data(&self) -> code_forge::forge_object::ObjectData<'_> {
        use code_forge::forge_object::{ObjectData, ObjectInitializer};
        let (size, initializer) = match &self.storage {
            DataStorage::Declaration(size) => (*size, ObjectInitializer::Declaration),
            DataStorage::Zero(size) => (*size, ObjectInitializer::Zero),
            DataStorage::Bytes(bytes) => (bytes.len() as u64, ObjectInitializer::Bytes(bytes)),
        };
        ObjectData {
            name: &self.sym,
            addr_space: 0,
            size,
            allocation_size: size,
            alignment: self.align,
            access: if self.mutable {
                DataAccess::ReadWrite
            } else {
                DataAccess::ReadOnly
            },
            initializer,
            symbol: &self.symbol,
            relocations: &self.relocs,
            is_ifunc: false,
        }
    }
}

pub(crate) struct DataGraph<'tcx> {
    tcx: TyCtxt<'tcx>,
    names: HashMap<AllocId, String>,
    /// 分配身份属于 crate，声明/定义槽属于对象；调试专用引用同样需要声明。
    allocations: HashMap<(AllocId, usize), usize>,
    /// 每个对象分别拥有静态身份；同对象的声明可升级定义，其他 CGU 仍保留声明。
    statics: HashMap<(DefId, usize), usize>,
    pub records: Vec<DataRecord>,
    pub functions: Vec<(String, Instance<'tcx>)>,
    namespace: String,
    next: usize,
    traces: crate::trace::TraceSnapshot,
}

impl<'tcx> DataGraph<'tcx> {
    pub fn new(tcx: TyCtxt<'tcx>, traces: &crate::trace::TraceSnapshot) -> Self {
        Self {
            tcx,
            names: HashMap::new(),
            allocations: HashMap::new(),
            statics: HashMap::new(),
            records: Vec::new(),
            functions: Vec::new(),
            namespace: format!(
                "{:016x}",
                tcx.stable_crate_id(rustc_hir::def_id::LOCAL_CRATE).as_u64()
            ),
            next: 0,
            traces: traces.clone(),
        }
    }

    pub fn add_static(
        &mut self,
        def_id: DefId,
        owner: usize,
        symbol: code_forge::ir::ir::symbol::SymbolInfo,
    ) -> Result<(), ForgeError> {
        let sym = static_symbol(self.tcx, def_id, &self.traces);
        let alloc = self
            .tcx
            .eval_static_initializer(def_id)
            .map_err(|e| ForgeError::Message(format!("failed to eval static '{sym}': {e:?}")))?;
        let mut record = self.decode(alloc, sym, owner)?;
        record.symbol = symbol;
        let ty = self.tcx.type_of(def_id).skip_binder();
        record.mutable = self.tcx.is_mutable_static(def_id)
            || !ty.is_freeze(self.tcx, ty::TypingEnv::fully_monomorphized());
        if self.tcx.is_thread_local_static(def_id) {
            if self.tcx.sess.target.is_like_windows {
                record.sym = crate::tls_runtime::tls_init_sym(&record.sym);
                // Windows 动态实例从模板复制；模板自身不要求 payload 对齐。
                record.align = 1;
                record.mutable = false;
            } else {
                // 原生系统 TLS 保留定义者的真实符号、完整跨度及对齐，不能复用 Windows 模板。
                record.symbol.tls_model = Some(native_tls_model(self.tcx)?);
            }
        }
        let key = (def_id, owner);
        if let Some(&index) = self.statics.get(&key) {
            // 解码初值时可能先遇到对自身的指针；在同一目录槽升级，避免重复身份。
            if !matches!(self.records[index].storage, DataStorage::Declaration(_)) {
                return Err(ForgeError::Message(format!(
                    "duplicate static definition '{}' in object {owner}",
                    record.sym
                )));
            }
            self.records[index] = record;
        } else {
            self.statics.insert(key, self.records.len());
            self.records.push(record);
        }
        Ok(())
    }

    /// 声明只消费类型布局，不求值外部初值或创建第二份存储；线程实例仍由定义者拥有。
    pub fn reference_static(&mut self, def_id: DefId, owner: usize) -> Result<(), ForgeError> {
        let key = (def_id, owner);
        if self.statics.contains_key(&key) {
            return Ok(());
        }
        let ty = self.tcx.type_of(def_id).skip_binder();
        let layout = self
            .tcx
            .layout_of(ty::PseudoCanonicalInput {
                typing_env: ty::TypingEnv::fully_monomorphized(),
                value: ty,
            })
            .map_err(|e| ForgeError::Message(format!("static declaration layout: {e:?}")))?;
        let mut symbol = code_forge::ir::ir::symbol::SymbolInfo::default();
        if self.tcx.is_thread_local_static(def_id) {
            // Windows 引用通过模板或定义者 shim，不直接导入原生 TLS 存储。
            if self.tcx.sess.target.is_like_windows {
                return Err(ForgeError::Message(
                    "Windows TLS reference requires its runtime protocol".into(),
                ));
            }
            symbol.tls_model = Some(native_tls_model(self.tcx)?);
        }
        self.statics.insert(key, self.records.len());
        self.records.push(DataRecord {
            sym: static_symbol(self.tcx, def_id, &self.traces),
            storage: DataStorage::Declaration(layout.size.bytes()),
            align: layout.align.bytes(),
            mutable: self.tcx.is_mutable_static(def_id)
                || !ty.is_freeze(self.tcx, ty::TypingEnv::fully_monomorphized()),
            relocs: Vec::new(),
            owner,
            symbol,
        });
        Ok(())
    }

    pub fn resolve(&mut self, id: AllocId, owner: usize) -> Result<String, ForgeError> {
        if let Some(name) = self.names.get(&id) {
            let name = name.clone();
            // 名字缓存只复用身份，不能省略本对象的声明。虚表别名重新经过
            // 其真实分配，避免别名缓存命中时漏掉具体对象的声明槽。
            match self.tcx.global_alloc(id) {
                GlobalAlloc::Static(def_id) => self.reference_static(def_id, owner)?,
                GlobalAlloc::Memory(alloc) => {
                    self.reference_allocation(id, alloc, &name, owner);
                }
                GlobalAlloc::VTable(ty, predicates) => {
                    let principal = predicates
                        .principal()
                        .map(|p| self.tcx.instantiate_bound_regions_with_erased(p));
                    let concrete = self.tcx.vtable_allocation((ty, principal));
                    return self.resolve(concrete, owner);
                }
                _ => {}
            }
            return Ok(name);
        }
        match self.tcx.global_alloc(id) {
            GlobalAlloc::Static(def_id) => {
                if self.tcx.is_thread_local_static(def_id) {
                    return Err(ForgeError::Message(
                        "a data relocation cannot encode a dynamic TLS address".into(),
                    ));
                }
                self.reference_static(def_id, owner)?;
                let name = static_symbol(self.tcx, def_id, &self.traces);
                self.names.insert(id, name.clone());
                Ok(name)
            }
            GlobalAlloc::Function { instance } => {
                // 静态函数指针与直接调用共用后备身份，数据重定位不能登记 Intrinsic 伪项。
                let instance = crate::abi::body_instance(self.tcx, instance);
                let name =
                    crate::lower::symbol_name_for_instance(self.tcx, &instance, &self.traces);
                self.names.insert(id, name.clone());
                self.functions.push((name.clone(), instance));
                Ok(name)
            }
            GlobalAlloc::VTable(ty, predicates) => {
                let principal = predicates
                    .principal()
                    .map(|p| self.tcx.instantiate_bound_regions_with_erased(p));
                let concrete = self.tcx.vtable_allocation((ty, principal));
                let name = self.resolve(concrete, owner)?;
                self.names.insert(id, name.clone());
                Ok(name)
            }
            GlobalAlloc::Memory(alloc) => {
                // 先登记身份再递归，保留共享边与环；不以字节相等合并地址可观察的分配。
                let name = format!("__forge_data_{}_{}", self.namespace, self.next);
                self.next += 1;
                self.names.insert(id, name.clone());
                // 先保留声明槽再解码 provenance，环和自身引用会命中同一槽。
                // 成功后原位升级定义，其他对象的声明不复制存储或指针边。
                let index = self.reference_allocation(id, alloc, &name, owner);
                let record = self.decode(alloc, name.clone(), owner)?;
                self.records[index] = record;
                Ok(name)
            }
            GlobalAlloc::TypeId { .. } => Err(ForgeError::Message(
                "TypeId provenance requires value materialization, not a pointer relocation".into(),
            )),
        }
    }

    fn reference_allocation(
        &mut self,
        id: AllocId,
        alloc: ConstAllocation<'tcx>,
        name: &str,
        owner: usize,
    ) -> usize {
        let key = (id, owner);
        if let Some(&index) = self.allocations.get(&key) {
            return index;
        }
        let index = self.records.len();
        self.allocations.insert(key, index);
        self.records.push(DataRecord {
            sym: name.into(),
            storage: DataStorage::Declaration(alloc.inner().size().bytes().max(1)),
            align: alloc.inner().align.bytes(),
            mutable: alloc.inner().mutability.is_mut(),
            relocs: Vec::new(),
            owner,
            symbol: Default::default(),
        });
        index
    }

    fn decode(
        &mut self,
        alloc: ConstAllocation<'tcx>,
        sym: String,
        owner: usize,
    ) -> Result<DataRecord, ForgeError> {
        let inner = &*alloc.0;
        let raw =
            inner.inspect_with_uninit_and_ptr_outside_interpreter(0..inner.size().bytes_usize());
        // padding/未初始化字节没有程序值，统一为零使对象内容不受解释器 backing storage 影响。
        let mut storage = read_storage(
            raw,
            |i| inner.init_mask().get(rustc_abi::Size::from_bytes(i)),
            !inner.provenance().ptrs().is_empty(),
        );
        let little = self.tcx.data_layout.endian == rustc_abi::Endian::Little;
        let mut relocs = Vec::new();
        for &(offset, provenance) in inner.provenance().ptrs().iter() {
            let DataStorage::Bytes(bytes) = &mut storage else {
                unreachable!("provenance allocation must retain pointer slots");
            };
            let allocation = self.tcx.global_alloc(provenance.alloc_id());
            if matches!(allocation, GlobalAlloc::TypeId { .. }) {
                // 与固定 rustc 的 alloc_to_backend 一致：TypeId 的哈希分段已经
                // 写在槽的偏移字节中。去掉 provenance 即完成值物化；不能清零、
                // 符号扩展或登记地址重定位。分段数量和端序由 rustc 目标布局决定。
                continue;
            }
            let address_space = allocation.address_space(&self.tcx);
            let width = pointer_relocation_width(&self.tcx.data_layout, address_space)?;
            let offset = offset.bytes_usize();
            let addend = extract_pointer_addend(bytes, offset, width, little)?;
            let target = self.resolve(provenance.alloc_id(), owner)?;
            let bits = u32::try_from(width)
                .ok()
                .and_then(|w| w.checked_mul(8))
                .ok_or_else(|| ForgeError::Message("data pointer width overflow".into()))?;
            relocs.push(DataRelocation {
                offset: offset as u64,
                value: DataExpression {
                    bits,
                    kind: DataExpressionKind::Binary {
                        op: DataBinaryOp::Add,
                        lhs: Box::new(DataExpression {
                            bits,
                            kind: DataExpressionKind::Symbol {
                                name: target.into(),
                                addr_space: address_space.0,
                            },
                        }),
                        rhs: Box::new(DataExpression::integer(bits, addend)),
                    },
                },
            });
        }
        Ok(DataRecord {
            sym,
            storage,
            align: inner.align.bytes(),
            mutable: inner.mutability.is_mut(),
            relocs,
            owner,
            symbol: Default::default(),
        })
    }
}

pub(crate) fn static_symbol(
    tcx: TyCtxt<'_>,
    def_id: DefId,
    traces: &crate::trace::TraceSnapshot,
) -> String {
    crate::lower::symbol_name_for_instance(tcx, &Instance::mono(tcx, def_id), traces)
}

/// 数据定义和取址必须采用同一个 rustc 模型，显式选项优先于目标默认值。
/// 仿真模型需要独立运行时，不能借用原生 TLS 段或普通全局地址冒充线程实例。
pub(crate) fn native_tls_model(
    tcx: TyCtxt<'_>,
) -> Result<code_forge::ir::ir::symbol::TlsModel, ForgeError> {
    use code_forge::ir::ir::symbol::TlsModel;
    use rustc_target::spec::TlsModel as RustcTls;
    Ok(
        match tcx
            .sess
            .opts
            .unstable_opts
            .tls_model
            .unwrap_or(tcx.sess.target.tls_model)
        {
            RustcTls::GeneralDynamic => TlsModel::GeneralDynamic,
            RustcTls::LocalDynamic => TlsModel::LocalDynamic,
            RustcTls::InitialExec => TlsModel::InitialExec,
            RustcTls::LocalExec => TlsModel::LocalExec,
            RustcTls::Emulated => {
                return Err(IrError::Unsupported(
                    "emulated TLS requires a distinct runtime and cannot use native TLS storage"
                        .into(),
                )
                .into());
            }
        },
    )
}

/// rustc 的 allocation provenance 槽按默认指针宽度存储；当前对象层只表达整数地址。
/// 代码/数据地址空间宽度不同或指针表示含额外状态时，不能静默截断或覆盖相邻字段。
fn pointer_relocation_width(
    layout: &rustc_abi::TargetDataLayout,
    address_space: rustc_abi::AddressSpace,
) -> Result<usize, ForgeError> {
    let size = layout.pointer_size_in(address_space);
    if size != layout.pointer_size() || layout.pointer_offset_in(address_space) != size {
        return Err(ForgeError::Message(format!(
            "data relocation cannot represent pointer layout in {address_space:?}: \
             size={} bits, offset={} bits, allocation slot={} bits",
            size.bits(),
            layout.pointer_offset_in(address_space).bits(),
            layout.pointer_size().bits(),
        )));
    }
    Ok(size.bytes_usize())
}

/// provenance 指针的原始字节是目标宽度的偏移；抽出 addend 后清零，禁止链接时重复叠加。
/// 窄指针负偏移按目标补码符号扩展，不能按宿主 usize 读取或固定取 8 字节。
fn extract_pointer_addend(
    bytes: &mut [u8],
    offset: usize,
    width: usize,
    little: bool,
) -> Result<forge_ir_big::Big, ForgeError> {
    if width == 0
        || u32::try_from(width)
            .ok()
            .and_then(|w| w.checked_mul(8))
            .is_none()
    {
        return Err(ForgeError::Message(format!(
            "unsupported data pointer width: {width}"
        )));
    }
    let end = offset
        .checked_add(width)
        .ok_or_else(|| ForgeError::Message("data pointer offset overflow".into()))?;
    let field = bytes
        .get_mut(offset..end)
        .ok_or_else(|| ForgeError::Message("data pointer extends beyond allocation".into()))?;
    let mut raw = field.to_vec();
    if !little {
        raw.reverse();
    }
    let value = raw.iter().rev().fold(forge_ir_big::Big::U_ZERO, |v, b| {
        (v << 8) + forge_ir_big::Big::from(*b)
    });
    field.fill(0);
    Ok(value.truncate_to_bits_signed(width as u32 * 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_storage_retains_span_without_erasing_provenance_or_initialized_bytes() {
        assert!(matches!(
            read_storage(&[0; 1024], |_| true, false),
            DataStorage::Zero(1024)
        ));
        assert!(matches!(
            read_storage(&[17; 1024], |_| false, false),
            DataStorage::Zero(1024)
        ));
        assert!(matches!(
            read_storage(&[], |_| true, false),
            DataStorage::Zero(1)
        ));
        let DataStorage::Bytes(bytes) = read_storage(&[17, 29, 41], |i| i == 1, false) else {
            panic!("nonzero initializer")
        };
        assert_eq!(bytes, [0, 29, 0]);
        assert!(matches!(
            read_storage(&[0; 8], |_| true, true),
            DataStorage::Bytes(_)
        ));
    }

    #[test]
    fn pointer_relocations_check_code_and_data_address_spaces() {
        use rustc_abi::{AddressSpace, TargetDataLayout};
        for bits in [8, 16, 32, 64] {
            let text = format!("e-p:{bits}:{bits}-p1:{bits}:{bits}-P1");
            let layout =
                TargetDataLayout::parse_from_llvm_datalayout_string(&text, AddressSpace::ZERO)
                    .unwrap_or_else(|_| panic!("invalid test layout: {text}"));
            for space in [AddressSpace::ZERO, layout.instruction_address_space] {
                assert_eq!(pointer_relocation_width(&layout, space).unwrap(), bits / 8);
            }
        }
        // 当前 nightly 的布局解析器没有保留 LLVM 指针 index 宽度，不能用字符串
        // 伪造该分支的覆盖；这里实际验证代码指针比数据指针更宽和更窄两种布局。
        for text in ["e-p:16:16-p1:32:32-P1", "e-p:64:64-p1:32:32-P1"] {
            let layout =
                TargetDataLayout::parse_from_llvm_datalayout_string(text, AddressSpace::ZERO)
                    .unwrap_or_else(|_| panic!("invalid test layout: {text}"));
            assert!(pointer_relocation_width(&layout, AddressSpace::ZERO).is_ok());
            assert!(pointer_relocation_width(&layout, layout.instruction_address_space).is_err());
        }
    }

    #[test]
    fn pointer_offsets_follow_target_width_endian_and_boundaries() {
        for width in [1usize, 2, 3, 4, 8, 16, 32] {
            for little in [false, true] {
                for value in [-17i64, 0, 29] {
                    let mut bytes = vec![0xA7; width + 2];
                    DataRelocation::apply_all(
                        &[DataRelocation {
                            offset: 1,
                            value: DataExpression::integer(width as u32 * 8, value),
                        }],
                        &mut bytes,
                        if little {
                            Endianness::Little
                        } else {
                            Endianness::Big
                        },
                        |_, _| unreachable!(),
                    )
                    .unwrap();
                    assert_eq!(
                        extract_pointer_addend(&mut bytes, 1, width, little).unwrap(),
                        forge_ir_big::Big::from(value)
                    );
                    assert_eq!(bytes[0], 0xA7);
                    assert_eq!(bytes[width + 1], 0xA7);
                    assert!(bytes[1..1 + width].iter().all(|b| *b == 0));
                }
            }
        }
        for (offset, width) in [(usize::MAX, 4), (1, 8), (0, 0), (0, 16)] {
            let mut bytes = [0xA7; 8];
            assert!(extract_pointer_addend(&mut bytes, offset, width, true).is_err());
            assert_eq!(bytes, [0xA7; 8]);
        }
        // 高于 i64/i128 的偏移也必须保留；不能只验证窄值的符号扩展。
        for little in [true, false] {
            let expected = (forge_ir_big::Big::U_ONE << 190) + forge_ir_big::Big::from(29);
            let mut bytes = [0u8; 32];
            DataRelocation::apply_all(
                &[DataRelocation {
                    offset: 0,
                    value: DataExpression::integer(256, expected.clone()),
                }],
                &mut bytes,
                if little {
                    Endianness::Little
                } else {
                    Endianness::Big
                },
                |_, _| unreachable!(),
            )
            .unwrap();
            assert_eq!(
                extract_pointer_addend(&mut bytes, 0, 32, little).unwrap(),
                expected
            );
            assert_eq!(bytes, [0; 32]);
        }
    }
}
