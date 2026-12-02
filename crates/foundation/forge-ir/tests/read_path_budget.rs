//! 读路径预算守卫（v3 S3）：逐文件钉住 `X.borrow()` 的处数。
//!
//! 「读路径纪律」的目标形态是**入口取一次锁、把 `&TypeStore` 显式传下去**：
//! 每多一处 `borrow()` 就多一次 `RwLock` 读锁获取，且在循环/每条指令上的取锁
//! 会让代价随输入规模增长（display/verify 两处已用运行时计数守卫钉死，
//! 见 `type_store_read_path.rs`）。
//!
//! 本文件是**剩下的模块**的静态预算：预算 = 当前实测处数，**必须精确相等**
//! （`==` 而非 `<=`）——这样"又加了一处逐次取锁"会立刻红，而"迁移完一批"
//! 也迫使作者把预算下调（防止预算变成摆设）。
//!
//! 每条的"为什么还剩这些"都必须写清，否则下一个人无法判断能不能继续降：
//!
//! - `display.rs`：2 处是入口（`Module::fmt` / `function_to_string`），其余 12 处在
//!   `#[cfg(test)] mod tests` 的测试辅助函数里（每个测试各取一次，不影响生产路径）。
//! - `verify.rs`：只剩 `verify()` 入口 1 处。
//! - `semantics.rs`：9 处在类型驻留、构建和操作数转换的读写交错阶段；
//!   写入后取快照，避免读取旧快照或逐字段重复查询。初值与 GEP 的预算单独登记。
//! - `types.rs`：13 处是 `TypeContext` 的**一次性查询封装**（`ctx.size_bytes(ty)`
//!   这类），每次调用恰好 1 次读锁；多查询调用方应改用 `&TypeStore`（见
//!   `type_store_read_path.rs` 的 `one_shot_type_context_accessors_take_one_lock`）。
//! - `pipeline/compiler.rs`：16 处在生产路径——各 `expand_*` 入口一次取锁，其余在
//!   `expand_large_aggs`/`expand_large_agg_params`/`compile_with_alloc` 里（**显式 `drop`
//!   守卫**的读写交错段，或会调到唯一 `borrow_mut` 的编排点）；另有 1 处在 `#[cfg(test)]`
//!   测试里（给 `LowerCtx` 取快照）。v3 S3 余项①顺带收掉了宽向量门的"每指令取锁"（3 处
//!   → 1 次入口快照）。v23 把 rewrite 族迁到 `pipeline/agg_expand.rs`，4 处预算随之转移；
//!   **v24 M1 把那一族（按值驱动的就地改写 + "生成后搬到使用点前"）整体删除**，改写改为
//!   `legalize::materialize` 按指令序单遍完成 ⇒ `agg_expand.rs` 的预算从 6 降到 2，
//!   新增两个各"只取一次锁"的相（`materialize.rs` / `plan.rs`）。
//! - `pipeline/agg_expand.rs`：**6** 处——触发判据只剩 `needs_agg_expand` 一处（v23 M3：
//!   原来是 7 个各扫一种模式的 `has_*`，每个各取一次读锁；合并成"含 GEP 或提到过聚合"
//!   的单一**过近似**判据后，读锁随之从 14 降到 6），其余是 rewrite 族的"每入口一次"。
//!   预算按实测下调——**不得**为了放过新取锁而上调。
//! - `forge-dsl/.../lowering.rs`：**0**（v3 S3 余项①已迁移）。这 11 处原本是
//!   `quote! { ... }` 模板文本里的 `tc.borrow()`（生成的 lowering 在 codegen 期逐指令
//!   取锁）；现在 `LowerCtx` 带**快照**（`type_store: Option<TypeStoreRef>`，lowering
//!   入口取一次），模板改读快照。预算留 0 作为**回潮守卫**：模板里再出现逐次取锁即红。
#![cfg(debug_assertions)]

use std::path::PathBuf;

/// `(仓库相对路径, 预算处数, 为什么还剩这些)`
const BUDGETS: &[(&str, usize, &str)] = &[
    (
        "crates/foundation/forge-ir/src/ir/comparison.rs",
        1,
        "比较构造入口一次快照核对类型；标量直接返回 i1，向量在释放快照后驻留谓词类型",
    ),
    (
        "crates/foundation/forge-ir/src/text/display.rs",
        14,
        "2 处入口 + 12 处测试辅助",
    ),
    (
        "crates/foundation/forge-ir/src/verify.rs",
        1,
        "只剩 verify() 入口",
    ),
    (
        "crates/foundation/forge-ir/src/text/parser/semantics.rs",
        9,
        "类型查询、构建与操作数转换分阶段取快照；全局初值编码及常量 GEP 已拆出单列预算",
    ),
    (
        "crates/foundation/forge-ir/src/text/parser/semantics/global_init.rs",
        2,
        "初值入口一个快照，bitcast 在驻留源类型后取一个快照；聚合递归复用快照",
    ),
    (
        "crates/foundation/forge-ir/src/text/parser/semantics/const_gep.rs",
        1,
        "常量 GEP 在表达式和类型驻留完成后一次快照，全部索引复用布局",
    ),
    (
        "crates/foundation/forge-ir/src/ir/type_layout.rs",
        2,
        "TypeContext 可失败的单类型查询与整表校验各一次；求值递归只读同一 TypeStore 快照",
    ),
    (
        "crates/foundation/forge-ir/src/ir/types.rs",
        13,
        "TypeContext 一次性查询封装（每次调用恰好 1 次）",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/compiler/mod.rs",
        0,
        "v30 M2：类型快照外提到 `precheck.rs`；0 = 回潮守卫（v23 M6 批次 2+3+4：20 → 13 → 4 → 3；v25 M4 切分后按文件记账）",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/precheck.rs",
        2,
        "入口能力门与合法化后活值门各一次；内部值池检查与逐值向量判据复用所属阶段快照",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/legalize/vector_scalarize.rs",
        3,
        "needed/expand 各取一次输入快照；shape 在布局驻留阶段读取，required 与逐值分类不取锁",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/compiler/state.rs",
        1,
        "会话状态构造里的短读段（v25 M4 从 compiler.rs 切出）",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/compiler/alloc_integration_tests.rs",
        1,
        "测试辅助（给 `LowerCtx` 取快照；v25 M4 从 compiler.rs 切出）",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/legalize/common.rs",
        0,
        "共享件不再取类型锁（sret 形参改由 Function::prepend_param 前插；append_param 已删除）",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/legalize/agg_call/mod.rs",
        1,
        "sret 形参入口取一次锁（v25 M4 从 agg_call.rs 切出）",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/legalize/agg_call/args.rs",
        1,
        "实参展开入口取一次锁（v25 M4 切出）",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/legalize/agg_call/results.rs",
        2,
        "call 结果拆段 + 宽聚合返回两个入口各一次（v25 M4 切出）",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/legalize/agg_param.rs",
        2,
        "形参签名读取一次；聚合快照位置收集读取一次，类型与大小随作业保存，删除旧使用点分派后由 8 降至 2",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/legalize/agg_store.rs",
        0,
        "对象常量统一经 pack_agg_bytes；固定 I64 的调用实参路径已删除",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/legalize/gep.rs",
        0,
        "GEP 展开：整趟一次写守卫，需 intern 各地址空间对应的整数类型",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/agg_expand.rs",
        1,
        "仅触发判据入口读取；旧 Segs 表示及段值恢复助手已删除",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/legalize/materialize.rs",
        1,
        "物化相：整个 pass **只取一次读锁**（`types` 是 Arc 克隆，与 `func` 的可变借用不冲突），\n\
         逐块按指令序改写不再取锁（v24 M1 新增）",
    ),
    (
        "crates/backend/forge-codegen/src/pipeline/legalize/plan.rs",
        1,
        "计划相：只读地把 ABI 边界计划算出来，**整个 pass 只取一次读锁**（v24 M1 新增）",
    ),
    (
        "crates/frontend/forge-isa-dsl/src/dsl/codegen/lowering.rs",
        0,
        "已迁移到快照（LowerCtx::type_store）；0 = 回潮守卫",
    ),
];

fn repo_root() -> PathBuf {
    // <repo>/crates/foundation/forge-ir → <repo>
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
}

fn count_borrows(path: &std::path::Path) -> usize {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("读不到 {}: {e}", path.display()));
    text.matches(".borrow()").count()
}

/// 每个文件的 `borrow()` 处数必须**恰好等于**预算（多一处逐次取锁即红；
/// 迁移完请下调预算——预算是纪律，不是上限装饰）。
#[test]
fn borrow_site_budget_matches_measured() {
    let root = repo_root();
    assert!(
        root.join("crates").is_dir(),
        "仓库根解析错误：{}",
        root.display()
    );
    let mut checked = 0usize;
    for (rel, budget, why) in BUDGETS {
        let path = root.join(rel);
        let got = count_borrows(&path);
        assert_eq!(
            got, *budget,
            "{rel} 的 `borrow()` 处数变了（实测 {got}，预算 {budget}；{why}）：\n- 新增了逐次取锁？请改成入口取一次、把 `&TypeStore` 传下去；\n- 迁移完成了一批？请把预算下调到 {got}。"
        );
        checked += 1;
    }
    assert_eq!(checked, BUDGETS.len(), "预算表必须逐条被检查到");
}

/// 预算表不得含已不存在的文件（防"表还在、文件走了"的腐烂）。
#[test]
fn budget_entries_point_at_existing_files() {
    let root = repo_root();
    for (rel, _, _) in BUDGETS {
        assert!(
            root.join(rel).is_file(),
            "预算表里的 {rel} 不存在（文件改名/移动后请更新本表）"
        );
    }
}
