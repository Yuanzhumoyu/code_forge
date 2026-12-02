//! 合法化 pass 之间的**共享件**（v23 M6 批次 4）。
//!
//! 这些原本住在 `compiler.rs`、由迁出的 pass 反向 `use` 回来——方向是反的：它们只服务
//! 合法化，与编译管线的其余部分无关。搬到这里之后 `compiler.rs` 不再被 legalize 依赖。

use forge_ir::*;

// 旧的手抄落点枚举与两个单类型探针已随 v25 M1 **退场**：落点分类现在只有一处——
// `legalize/classify.rs` 的 `Classifier`（返回 `forge-abi-model` 的规范类型
// `Placement`/`RetLoc`，每个边界规划完整签名）。

// sret 由 `Function::prepend_param` 前插；声明属性决定隐藏寄存器，索引不代表物理位置。

/// **栈缓冲取址的唯一出口**（v23 M6 去重）。
///
/// `Alloca(Type(I8), Uint(n), Uint(align), Uint(0))` 是帧槽预扫描识别的规范 immediate
/// 形态；缺字段或把数量写成 `Const(池 id)` 会被拒绝。
/// 字节槽不能从 I8 推导对象对齐，调用方必须传入目标对象/ABI 要求的 align。
/// 最终由 stack_objects 预留填充并落实真实地址对齐，不要求 FP 已满足该对齐。
///
/// 返回 `(alloca_inst, addr_value)`。**调用方负责把它移到正确的块位置**（SSA 支配：
/// 缓冲的取址必须先于用它的那条指令——由物化相在构造块内指令序时保证）。
pub(crate) fn place_addr_of_slot(
    func: &mut Function,
    block: Block,
    size: usize,
    align: u32,
) -> (Inst, Value) {
    let alloca = func.make_inst(
        Opcode::Alloca,
        block,
        smallvec::smallvec![],
        smallvec::SmallVec::from_slice(
            &AllocaInfo {
                element: TypeId::I8,
                count: size as u64,
                align,
                address_space: 0,
            }
            .immediates(),
        ),
        &[TypeId::PTR],
        InstFlags::NONE,
    );
    let addr = func.dfg.inst_data(alloca).results[0];
    (alloca, addr)
}
