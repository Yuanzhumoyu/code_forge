//! CGU 分区计划、单态化条目过滤、去重与确定性排序。
use super::*;

/// 一个待发射对象的实例分组计划。
pub(super) struct CguPlan<'tcx> {
    /// 多对象模式：rustc CGU 名（= module.name / WorkProductId / 对象文件名
    /// 后缀，跨会话稳定）；单对象模式：None（"forge_codegen_output"）。
    pub(super) cgu_name: Option<String>,
    /// 保留实例（过滤 allocator shim 等）且按符号名排序（A1 确定性）——
    /// Fn/Static/GlobalAsm（GlobalAsm 恒排最后，发射时 dcx 报错终止）。
    pub(super) items: Vec<MonoItem<'tcx>>,
    /// 每个定义继承其 CGU 的链接属性，内部副本不能因同名而变成公开强定义。
    pub(super) symbols: HashMap<MonoItem<'tcx>, code_forge::ir::ir::symbol::SymbolInfo>,
}

/// 是否保留某 MonoItem：Fn 需跳过 alloc crate 的 allocator shim 实例
///（__rust_alloc/dealloc/realloc/alloc_zeroed——extern "C" 声明，C 符号名，
/// 它们是由最终运行时或用户 GlobalAlloc 提供的外部入口，
/// 且其 rustc 版内部依赖 Layout/Alignment 复杂 lowering）。Static/GlobalAsm 全保留。
pub(super) fn keep_item<'tcx>(tcx: TyCtxt<'tcx>, item: MonoItem<'tcx>) -> bool {
    match item {
        MonoItem::Fn(instance) => {
            let def_id = instance.def_id();
            let in_alloc = tcx.crate_name(def_id.krate).as_str() == "alloc";
            if !in_alloc {
                return true;
            }
            let alloc_shims = [
                "__rust_alloc",
                "__rust_dealloc",
                "__rust_realloc",
                "__rust_alloc_zeroed",
            ];
            // 注意：闭包 DefId 无 item_name（ICE），用 def_path_str 兜底——
            // allocator shim 是普通 fn，def_path_str 以 "__rust_alloc" 结尾。
            let name = if let Some(n) = tcx.opt_item_name(def_id) {
                n.as_str().to_string()
            } else {
                crate::trace::def_path(tcx, def_id)
            };
            !alloc_shims.contains(&name.as_str())
        }
        _ => true,
    }
}

/// 消费 rustc 真 CGU 分区，构造实例分组计划。
///
/// - `multi_object = false`（单对象：debuginfo 开 / FORGE_SINGLE_OBJECT=1 /
///   单 CGU）：跨 CGU 摊平 + 全局符号序排序（= Stage A `collect_instances`
///   语义——cgu=1 与 debuginfo 用例产物/行为与旧路径等价），单计划（None 名）。
/// - `multi_object = true`：每 CGU 一个计划，保留分区的内部副本与弱定义属性。
///   局部同名符号属于各自对象；跨 CGU 的共享符号由链接器解析及合并。
/// - 计划序 = CGU 名字符串升序（rustc 已排序；跨会话稳定）。
///
/// E1 说明（WA-04 LNK2019）：裸 rustc 场景下，forge 编译的用户实例（如
/// slice::iter::Iter::next）引用 core 泛型辅助函数（如 unchecked_sub::
/// precondition_check），但 rustc collect 认为 core 由预编译 rlib 提供（rlib
/// 无该符号）→ LNK2019。尝试沿调用图补生成失败：裸 rustc 下 core rlib 只有
/// 优化码，`instance_mir` 查询 core 实例触发 ICE。根治路径：README 已记录的
/// `-Zshare-generics=yes`（cargo build-std 场景 LLVM 生成 core 实例）。slice_iter
/// 类用例标记 known_failure（WA-19）。
pub(super) fn build_plans<'tcx>(
    tcx: TyCtxt<'tcx>,
    codegen_units: &'tcx [CodegenUnit<'tcx>],
    multi_object: bool,
    traces: &crate::trace::TraceSnapshot,
) -> Vec<CguPlan<'tcx>> {
    // 直接匹配 rustc 的格式枚举：`to_object()` 的返回类型来自 rustc_target
    // 的 object 实例，sysroot 两份同名 object 下不可命名（见 object_target.rs）。
    let coff = matches!(
        tcx.sess.target.binary_format,
        rustc_target::spec::BinaryFormat::Coff
    );
    if !multi_object {
        // 单对象（Stage A 语义）：跨 CGU 摊平 + 全局符号序 + 同名去重
        let mut items: Vec<MonoItem<'tcx>> = codegen_units
            .iter()
            .flat_map(|cgu| cgu.items().keys().copied())
            .filter(|item| keep_item(tcx, *item))
            .collect();
        items.sort_by_key(|a| mono_item_sort_key(tcx, *a, traces));
        let items = dedup_by_symbol(tcx, items, traces);
        if items.is_empty() {
            return Vec::new();
        }
        return vec![CguPlan {
            cgu_name: None,
            symbols: items
                .iter()
                .map(|item| {
                    // 合并 CGU 时优先保留共享定义属性；仅有内部副本时保持模块局部。
                    let data = codegen_units
                        .iter()
                        .filter_map(|cgu| cgu.items().get(item))
                        .find(|data| data.linkage != rustc_attr_ir::Linkage::Internal)
                        .or_else(|| codegen_units.iter().find_map(|cgu| cgu.items().get(item)))
                        .expect("planned item must have rustc linkage");
                    (
                        *item,
                        crate::symbols::definition(data.linkage, data.visibility, coff),
                    )
                })
                .collect(),
            items,
        }];
    }

    let mut plans: Vec<CguPlan<'tcx>> = Vec::new();
    for cgu in codegen_units {
        let mut items: Vec<MonoItem<'tcx>> = cgu
            .items()
            .keys()
            .copied()
            .filter(|item| keep_item(tcx, *item))
            .collect();
        items.sort_by_key(|a| mono_item_sort_key(tcx, *a, traces));
        // rustc 的内部副本由各 CGU 独立拥有；局部符号同名合法，弱共享定义由链接器合并。
        // 跨 CGU 去重会让其他对象对内部副本的引用变成无法解析的外部引用。
        if !items.is_empty() {
            plans.push(CguPlan {
                cgu_name: Some(cgu.name().to_string()),
                symbols: items
                    .iter()
                    .map(|item| {
                        let data = &cgu.items()[item];
                        let mut info =
                            crate::symbols::definition(data.linkage, data.visibility, coff);
                        // **链接提升**：函数的分区内部副本改为 LinkOnceODR——内联可能
                        // 把它带入其他 CGU 并留下跨 CGU 引用；相同副本由链接器按 ODR
                        // 合并（与 LLVM linkonce_odr 同义）。静态数据保持原链接（有身份语义）。
                        if matches!(item, MonoItem::Fn(_))
                            && matches!(info.linkage, code_forge::ir::ir::symbol::Linkage::Internal)
                        {
                            info.linkage = code_forge::ir::ir::symbol::Linkage::LinkOnceODR;
                        }
                        (*item, info)
                    })
                    .collect(),
                items,
            });
        }
    }
    plans
}

/// 单对象模式的同名实例去重（首见保留）：排序后相邻同名（=同实例，
/// LocalCopy 在多个 CGU 重复附着）只留一个——与 Stage A「第二次
/// add_function 静默跳过」产物一致，但省一次重复降级。
pub(super) fn dedup_by_symbol<'tcx>(
    tcx: TyCtxt<'tcx>,
    items: Vec<MonoItem<'tcx>>,
    traces: &crate::trace::TraceSnapshot,
) -> Vec<MonoItem<'tcx>> {
    let mut out: Vec<MonoItem<'tcx>> = Vec::with_capacity(items.len());
    let mut seen: HashMap<String, ()> = HashMap::new();
    for item in items {
        match item {
            MonoItem::Fn(_) | MonoItem::Static(_) => {
                let key = mono_item_sort_key(tcx, item, traces);
                if seen.insert(key, ()).is_some() {
                    continue;
                }
                out.push(item);
            }
            MonoItem::GlobalAsm(_) => out.push(item),
        }
    }
    out
}

/// MonoItem 的确定性排序键：mangled 符号名（GlobalAsm 恒排最后）。
pub(super) fn mono_item_sort_key<'tcx>(
    tcx: TyCtxt<'tcx>,
    item: MonoItem<'tcx>,
    traces: &crate::trace::TraceSnapshot,
) -> String {
    match item {
        MonoItem::Fn(instance) => crate::lower::symbol_name_for_instance(tcx, &instance, traces),
        MonoItem::Static(def_id) => {
            let instantiating_crate = if def_id.is_local() {
                rustc_hir::def_id::LOCAL_CRATE
            } else {
                def_id.krate
            };
            rustc_symbol_mangling::symbol_name_for_instance_in_crate(
                tcx,
                ty::Instance::mono(tcx, def_id),
                instantiating_crate,
            )
            .to_string()
        }
        MonoItem::GlobalAsm(_) => "\u{10ffff}".to_string(),
    }
}

// ============================================================
// M3/M4/M6：函数降级任务（提交 rustc 查询池；M6 起按 CGU 分组）
// ============================================================
