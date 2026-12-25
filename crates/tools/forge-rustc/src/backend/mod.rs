//! CodegenBackend 外壳：rustc 入口 → CGU 分区 → 逐 CGU 降级编译 →
//! 每 CGU 独立对象文件写出 → 汇编合成与用户输出交付 → 增量元数据（多 WorkProduct）。
//!
//! # M3/M4/M5 演进（并行 CGU Stage A）→ M6（并行 CGU Stage B）
//!
//! Stage A（M3-M5）：单对象单模块。`collect_instances` 把 **全部 CGU 摊平**
//! 按符号名排序，函数降级任务（M4 起经 `rustc_data_structures::sync::par_map`
//! 提交 rustc 查询池）私有 FuncRefTable 归并后主线程**单 ObjectWriter** 按
//! 全局符号序 emission——产物与 `-C codegen-units` 无关（单 .o，链接器一次
//! 拿一个对象）。现行数据身份与发射由 global_data::DataGraph 管理。
//!
//! Stage B（M6，本版）：**每 CGU 独立对象文件 + 多 CompiledModule/WorkProduct**
//! （rustc 原生多对象形态，CGU 级增量由此可得）。rustc 对 -Zcodegen-backend
//! 只调 codegen_crate 一次、无按 CGU 回调（LLVM 在自己 codegen_crate 内并行，
//! forge 不可复用）→ forge 侧消费 `collect_and_partition_mono_items` 的**真
//! CGU 分区**（rustc 已按 CGU 名排序、跨会话稳定），每 CGU：
//! - 组内实例按符号名排序（确定性，沿用 A1 排序键）；
//! - 组内函数任务沿用 M4 原语（par_map 到 rustc 池，否则串行 map——两条路径
//!   共用同一任务体，产物一致）；任务私有表归并到组表；
//! - 组内收集 ObjectInput，ObjectLayout 布局后生成 DWARF，finish 成功才写
//!   `forge_codegen_output.{cgu}.o`；失败丢弃事务，不复用已失败的 writer；
//! - **数据 owner 归并**：静态、promoted 和虚表在 DataGraph 中保留分配身份，
//!   按确定性根/边遍历分配 crate 内唯一符号；只有 owner CGU 发射数据，
//!   其余 CGU 的函数对同符号走 UNDEF 外部引用 → 链接器解析（COFF 标准，
//!   无 LNK2005）。函数保留 rustc 分区的内部副本和链接属性；局部同名符号
//!   属于各自对象，弱共享定义由系统链接器合并，不扩张为公开强定义。
//! - 跨 CGU 函数引用 = 任务内就地 resolve 成真实符号名（M4 机制）→ 对象间
//!   UNDEF + 链接器解析。
//! - alloc/TLS 运行时由最终链接单元的独立 allocator_module 持有，不进入普通 CGU/rlib。
//! - **B-v2（debuginfo per-CGU CU）**：`-C debuginfo>=1` 不再强制单对象——
//!   每个有函数的 CGU 对象并入**独立 DWARF CU**（.debug_info/.debug_line/
//!   .debug_aranges/.debug_frame 等，CU 内 reloc 只引用本对象已定义函数符号，
//!   满足 add_dwarf 同文件定义约束）；纯数据对象不产 dwarf。
//!
//! 门控：env `FORGE_SINGLE_OBJECT=1` 或单 CGU（`-C codegen-units=1` 回归锚）
//! 回退 **Stage A 单对象路径**（跨 CGU 摊平 + 全局符号序 + 单 writer 尾注
//! 数据/dwarf——cgu=1 行为等价保持）。默认 rustc codegen-units=16，但非增量
//! 下 rustc 会合并过小 CGU（NON_INCR_MIN_CGU_SIZE，见 WA-39）——单模块小
//! crate 通常单 CGU → 单对象路径；显式 codegen-units + 多模块/大 crate 才
//! 产生多分区 → 多对象常态路径。

use crate::compile::backend_for_target;
use crate::func_ref::FuncRefTable;
use crate::prelude::*;
use code_forge::backend::CompileOptions;
use code_forge::forge_object::{ObjectFunction, ObjectInput, ObjectLayout};
use rustc_middle::mono::{CodegenUnit, MonoItemPartitions};

mod driver;
mod options;
mod plan;
mod rustc_impl;

pub use rustc_impl::CodegenLibBackend;
