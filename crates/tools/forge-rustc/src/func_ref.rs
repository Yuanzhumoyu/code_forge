//! 函数任务私有的符号编号表；数据只登记 AllocId 根，不复制或自行构建初始化字节。
//! Function/Global 引用在任务内解析，普通名字不参与编号推断。
//! 匿名数据以任务占位名交给主线程 DataGraph 确定身份及所有者。
//! 并行查询产生的 AllocId 数值不会进入最终符号；调试记录按确定性任务顺序归并。

use crate::prelude::*;
use code_forge::SymbolRef;
use rustc_hir::def_id::DefId;
use rustc_middle::mir::interpret::AllocId;

#[derive(Default)]
pub struct FuncRefTable {
    by_sym: HashMap<String, u32>,
    symbols: Vec<String>,
    global_by_alloc: HashMap<AllocId, u32>,
    global_by_sym: HashMap<String, u32>,
    globals: Vec<String>,
    data_roots: Vec<(AllocId, String)>,
    static_refs: Vec<DefId>,
    function_debug: crate::dwarf::instances::DebugTasks,
    /// 内联副本降级中：只发符号编号，不产生数据根/静态引用（见 set_reference_only）。
    reference_only: bool,
}

impl FuncRefTable {
    pub(crate) fn add_function_debug(
        &mut self,
        function: crate::dwarf::instances::FunctionDebug,
    ) -> Result<(), crate::error::ForgeError> {
        self.function_debug
            .add(function)
            .map_err(crate::error::ForgeError::Message)
    }

    #[cfg(test)]
    fn function_debug(&self) -> &[crate::dwarf::instances::FunctionDebug] {
        self.function_debug.functions()
    }

    pub(crate) fn resolve_debug_frames(
        &mut self,
        symbol: &str,
        slots: &[code_forge::backend::StackObjectLocation],
    ) -> Result<(), crate::error::ForgeError> {
        let objects = slots
            .iter()
            .map(|slot| crate::dwarf::instances::FrameObject {
                id: slot.id,
                offset: i64::from(slot.offset),
                align: u64::from(slot.align),
            })
            .collect::<Vec<_>>();
        self.function_debug
            .resolve_locations(symbol, &objects)
            .map_err(crate::error::ForgeError::Message)
    }
    pub fn intern(&mut self, sym: &str) -> u32 {
        if let Some(&id) = self.by_sym.get(sym) {
            return id;
        }
        let id = self.symbols.len() as u32;
        self.symbols.push(sym.to_string());
        self.by_sym.insert(sym.to_string(), id);
        id
    }

    /// 按任务表编号取符号名（内联副本的残余函数引用检查用）。
    pub(crate) fn symbol(&self, id: u32) -> Option<&str> {
        self.symbols.get(id as usize).map(String::as_str)
    }

    pub fn resolve_relocs(&self, func: &mut CompiledFunction) -> Result<(), String> {
        for reloc in &mut func.relocations {
            if let SymbolRef::Function(id) = &reloc.symbol {
                let sym = self
                    .symbols
                    .get(id.index() as usize)
                    .ok_or_else(|| format!("unknown task function reference {id:?}"))?;
                reloc.symbol = SymbolRef::named(sym.clone());
            }
        }
        Ok(())
    }

    pub fn intern_global(&mut self, alloc: AllocId, sym: &str) -> u32 {
        if let Some(&id) = self.global_by_alloc.get(&alloc) {
            return id;
        }
        let id = self.intern_global_named(sym);
        self.global_by_alloc.insert(alloc, id);
        id
    }

    pub fn intern_global_named(&mut self, sym: &str) -> u32 {
        if let Some(&id) = self.global_by_sym.get(sym) {
            return id;
        }
        let id = self.globals.len() as u32;
        self.globals.push(sym.to_string());
        self.global_by_sym.insert(sym.to_string(), id);
        id
    }

    /// 静态引用保留 rustc 定义身份；单有名字不足以交付外部 TLS 的声明种类。
    /// 按首次引用顺序归并，由数据图决定本对象需要定义还是声明。
    pub fn intern_static(&mut self, def_id: DefId, sym: &str) -> u32 {
        if !self.reference_only && !self.static_refs.contains(&def_id) {
            self.static_refs.push(def_id);
        }
        self.intern_global_named(sym)
    }

    pub fn static_refs(&self) -> &[DefId] {
        &self.static_refs
    }

    pub fn intern_data(&mut self, alloc: AllocId) -> u32 {
        if let Some(&id) = self.global_by_alloc.get(&alloc) {
            return id;
        }
        if self.reference_only {
            // 副本丢弃：不登记数据根，给一个不会与真实任务混淆的占位名。
            let placeholder = format!("$forge_inline_data_{}", self.global_by_sym.len());
            return self.intern_global_named(&placeholder);
        }
        // 占位名只在单个函数任务的机器码里存活；DataGraph 发布对象前逐任务替换。
        let placeholder = format!("$forge_data_root_{}", self.data_roots.len());
        let id = self.intern_global(alloc, &placeholder);
        self.data_roots.push((alloc, placeholder));
        id
    }

    /// 调试地址与程序数据共用函数任务持有的分配表。
    pub(crate) fn debug_data_symbol(&mut self, alloc: AllocId) -> String {
        let id = self.intern_data(alloc);
        self.globals[id as usize].clone()
    }

    pub(crate) fn resolve_debug_data(&mut self, symbols: &HashMap<String, String>) {
        self.function_debug.resolve_data_symbols(symbols);
    }

    pub fn resolve_global_relocs(&self, func: &mut CompiledFunction) -> Result<(), String> {
        for reloc in &mut func.relocations {
            if let SymbolRef::Global(id) = &reloc.symbol {
                let sym = self
                    .globals
                    .get(id.index() as usize)
                    .ok_or_else(|| format!("unknown task global reference {id:?}"))?;
                reloc.symbol = SymbolRef::named(sym.clone());
            }
        }
        Ok(())
    }

    pub fn data_roots(&self) -> &[(AllocId, String)] {
        &self.data_roots
    }

    /// 内联副本降级期间打开：只登记符号编号，**不登记**数据根/静态引用。
    ///
    /// 副本本身不会发射；若把它的数据引用记进本任务，DataGraph 会把同一匿名
    /// 分配/静态判给调用者所在 CGU，生成对别处**本地符号**的外部引用
    /// （2026-12-13 `memchr` 链接期实测）。带数据引用的副本整份丢弃。
    pub(crate) fn set_reference_only(&mut self, value: bool) {
        self.reference_only = value;
    }

    pub fn add_line_entry(&mut self, sym: &str, location: SourceLocation) {
        self.function_debug.add_line_entry(sym, location);
    }
    /// 数据已由 DataGraph 解析；只把已解析的调试记录交给本任务所属对象。
    /// 函数／数据编号表永远不跨任务合并，也不作为模块调试信息的容器。
    pub fn take_debug_tasks(&mut self) -> crate::dwarf::instances::DebugTasks {
        std::mem::take(&mut self.function_debug)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dwarf::collection::{
        Carrier, Layout, Primitive, Representation, ScalarKind, Shape, TypeCollection, TypeId,
        TypeNode,
    };
    use crate::dwarf::instances::{FunctionDebug, StorageView};
    use crate::dwarf::types::StorageLocation;

    fn compiled(symbols: Vec<SymbolRef>) -> CompiledFunction {
        CompiledFunction {
            target: std::sync::Arc::new(
                code_forge::backend::TargetSpec::new(
                    "symbol-fixture".into(),
                    None,
                    code_forge::ir::DataLayout::x86_32_linux(),
                    vec![32],
                    code_forge::backend::TargetFeatures::new(),
                )
                .unwrap(),
            ),
            alignment: 1,
            code: vec![],
            code_size: 0,
            relocations: symbols
                .into_iter()
                .map(|symbol| code_forge::Relocation {
                    endian: code_forge::ir::Endianness::Little,
                    offset: 0,
                    kind: code_forge::RelocKind::absolute(4),
                    reloc: Default::default(),
                    symbol,
                    addend: 0,
                })
                .collect(),
            line_entries: vec![],
            cfi: None,
            stack_objects: vec![],
        }
    }

    #[test]
    fn task_references_resolve_without_reinterpreting_named_symbols() {
        let mut table = FuncRefTable::default();
        table.intern("callee");
        table.intern_global_named("data");
        let mut function = compiled(vec![
            SymbolRef::named("G0"),
            SymbolRef::named("@0"),
            SymbolRef::Function(FuncRef::new(0)),
            SymbolRef::Global(GlobalId::new(0)),
        ]);
        table.resolve_relocs(&mut function).unwrap();
        assert_eq!(
            function.relocations[3].symbol,
            SymbolRef::Global(GlobalId::new(0))
        );
        table.resolve_global_relocs(&mut function).unwrap();
        let names: Vec<_> = function
            .relocations
            .iter()
            .map(|r| r.symbol.name().unwrap())
            .collect();
        assert_eq!(names, ["G0", "@0", "callee", "data"]);
        // 坏的任务编号必须报错，不能留作外部名字进入对象链接器。
        for id in [1, u32::MAX] {
            assert!(
                table
                    .resolve_relocs(&mut compiled(vec![SymbolRef::Function(FuncRef::new(id))]))
                    .is_err()
            );
            assert!(
                table
                    .resolve_global_relocs(&mut compiled(vec![SymbolRef::Global(GlobalId::new(
                        id
                    ))]))
                    .is_err()
            );
        }
    }

    fn debug_function(symbol: &str, indirect: bool) -> FunctionDebug {
        let scalar = Layout {
            bytes: 1,
            align: 1,
            sized: true,
            representation: Representation::Scalar(Carrier {
                primitive: Primitive::Integer { signed: false },
                bytes: 1,
            }),
        };
        let node = TypeNode {
            name: "u8".into(),
            layout: scalar.clone(),
            shape: Shape::Scalar(ScalarKind::Unsigned),
        };
        let collection = if indirect {
            TypeCollection {
                roots: vec![TypeId(1), TypeId(1)],
                nodes: vec![
                    node,
                    TypeNode {
                        name: "[u8]".into(),
                        layout: Layout {
                            bytes: 0,
                            align: 1,
                            sized: false,
                            representation: Representation::Memory,
                        },
                        shape: Shape::Slice {
                            element: TypeId(0),
                            stride: 1,
                        },
                    },
                ],
            }
        } else {
            TypeCollection {
                roots: vec![TypeId(0), TypeId(0)],
                nodes: vec![node],
            }
        };
        let storage = Layout {
            bytes: 16,
            align: 16,
            sized: true,
            representation: Representation::Pair {
                first: Carrier {
                    primitive: Primitive::Pointer { address_space: 0 },
                    bytes: 8,
                },
                second: Carrier {
                    primitive: Primitive::Integer { signed: false },
                    bytes: 8,
                },
                second_offset: 8,
            },
        };
        let drafts = [7, 9]
            .into_iter()
            .map(|object| {
                if indirect {
                    StorageView::Indirect {
                        object,
                        storage: storage.clone(),
                    }
                } else {
                    StorageView::Direct {
                        object,
                        offset: 0,
                        storage: Layout {
                            align: 16,
                            ..scalar.clone()
                        },
                    }
                }
            })
            .collect();
        FunctionDebug::new(
            symbol.into(),
            collection,
            drafts,
            crate::dwarf::collection::FunctionSignature::default(),
        )
        .unwrap()
    }

    #[test]
    fn debug_objects_resolve_per_function_and_deleted_objects_have_no_location() {
        for indirect in [false, true] {
            let mut table = FuncRefTable::default();
            table
                .add_function_debug(debug_function("a", indirect))
                .unwrap();
            table
                .add_function_debug(debug_function("b", indirect))
                .unwrap();
            table
                .resolve_debug_frames(
                    "a",
                    &[code_forge::backend::StackObjectLocation {
                        id: 7,
                        offset: -233,
                        align: 16,
                    }],
                )
                .unwrap();
            let functions = table.function_debug();
            assert_eq!(
                functions[0].roots()[0].position().location().storage,
                StorageLocation::Frame {
                    offset: -233,
                    align: 16
                }
            );
            assert_eq!(
                functions[0].roots()[1].position().location().storage,
                StorageLocation::Unavailable
            );
            assert_eq!(
                functions[1].roots()[0].position().location().storage,
                StorageLocation::Object(7)
            );
        }
    }
}
