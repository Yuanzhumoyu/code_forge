# forge-ir backlog（活跃待办速览）

> forge-ir LLVM 文本层工作流的历轮计划/记录文档已于 2026-09 归档至
> [`docs/archive/forge-ir/`](../archive/forge-ir/)（各档均带 ARCHIVED 头）。
> 下表为归档时（2026-08 基线：LLVM Assembler 452 全收敛、roundtrip 0 缺口、
> workspace 全绿）**仍未关闭的待办**摘录，每项标注出处档供开工前回读全文。
> ⚠️ 开工前请以代码现状复核（文档停更于 2026-08，仓库已继续演进）。
>
> **2026-12-24 台账收口说明**：下表中 #1、`agg_expand` 迁移、#3 嵌套常量折叠、
> #4 fuzz/负向守卫/执行对照、#5 criterion 基准、#6 win64/sysv64 大聚合按值传参及返回、
> #8 `register_external` 错误透传均已落地；#2 中的巨型文件拆解（`isa/arm64`、`isa/x86`、
> `dsl/model`、`dsl/validate`、`forge-rustc/src/backend`）亦已完成。当前仅保留设计/长期项
> （`isel_strategy` 语义、SjLj/SEH 异常、semantic 层产品决策）。

| # | 待办 | 状态提示 | 出处（archive/forge-ir/） |
| --- | --- | --- | --- |
| 1 | `agg_expand` 第三批（rewrite 族 4 函数 ~400 行）迁移 | **已完成（2026-10-08）**：`memoryize_from_segs` / `memoryize_from_addr` / `rewrite_agg_value_uses` / `move_to_front` 已从 `pipeline/compiler.rs` 迁入 `pipeline/agg_expand.rs`（含文档注释块，逐行切片搬移而非人工转写）；`compiler.rs` 2940 → 2544 行、`agg_expand.rs` 177 → 574 行；四个函数改 `pub(crate)`，调用点经 `use crate::pipeline::agg_expand::{…}` 引入；`agg_expand.rs` 里那条占位注释改成实况（仍留 `compiler.rs` 的是 `expand_*` 执行族，与 `CompileState` 时序耦合更紧）。**连带按纪律更新了读路径预算**：`read_path_budget` 的 `compiler.rs` 21 → 17，并新增 `agg_expand.rs` 的 13 条目（4 处 `.borrow()` 随搬移转移）。验收：整仓门禁 exit 0 | code-quality-audit.md（第 47 轮"剩余状态"） |
| 2 | 结构性重构：`make_inst` 三层包装收敛、egraph 改名、巨型文件拆分、forge-dsl 双语法统一、`isel_strategy` 标签接通、HexLit 超 64 位折叠对齐 | **2026-10-08 逐项复核（结论：只剩一项需决策）**：`HexLit 超 64 位折叠对齐` **已落地**（归档档第 217 行列在"本轮落地"表：lexer 现为 `HexLit(Big)`，不再静默折 0）；`make_inst` 层次是**有意设计**（`Dfg::make_inst` 为"不要直接用"的裸层，`Function::make_inst*` 是 S6 定的唯一入口，另加 `use_lists.record_inst`）；`巨型文件拆分`、`forge-dsl 双语法统一` 均是**用户已决定远期**（归档第 195/207 行）；`egraph 改名` 为命名清理（egraph 不在现行管线）。**仍需决策**：`isel_strategy` 标签只做了存取 + 二进制往返（`funcs.rs:332/333/744`），后端无消费者——"接通"要什么语义（选指策略？pass 开关？）属设计口径 | code-quality-audit.md 历轮"遗留/记录"节、remaining-tasks.md §3 |
| 3 | extractvalue/insertvalue 常量**深层**折叠的 builder API 缺口（`fb.extract_value` 仅单层、AggConst 递归 child 缺深层索引） | **折叠侧已修（2026-10-08）；builder 侧判定"不加"**：`const_fold.rs` 现沿 `extractvalue` 链上溯出（根部常量聚合 × 索引路径）并深层下钻 `AggConst` 树（新增 `agg_child_at` / `resolve_agg_chain`），嵌套链一次折到标量；复现/回归用例 `fold_nested_extractvalue_chain`（修前实测 `changed=false, removed=0`）。**builder 不加路径版**：这套 IR 里没有"独立聚合常量值"——聚合常量只作为 `extractvalue` 的 immediate 出现（`semantics.rs:2480`），路径助手没有根可起步，加了是投机 API。`insertvalue` 的常量折叠仍不折（要新造聚合常量，且无实测用例；与 emit 表化同类，需要时再评估） | remaining-tasks.md §1.2 |
| 4 | P2 长期：4.1 round-trip fuzz、4.2 负向全覆盖、4.4 端到端执行对照 | **三项均已落地（2026-10-08 复核）**：4.1 `forge-ir/tests/roundtrip_fuzz.rs`（`fuzz_roundtrip` + 默认/替换种子两条用例）与 `forge-codegen` 的 `encoder_fuzz_tests.rs::fuzz_roundtrip_decode_encode_decode`；4.2 `forge-ir/tests/verify_negative.rs:959` 的「错误码 × 回归测试对账守卫」（`VerifyError` 每个变体都必须有测试，否则点名）；4.4 `crates/tools/forge-tests/asm/exec` 的 20 个真语法小程序（x86 原生、riscv64/aarch64 走 QEMU，缺通道则显式 SKIP 不假绿）+ `src/exec/fuzz.rs` 的 37 条性质测试 | iteration-roadmap.md §4 |
| 5 | 性能候选：grammar 拆分、criterion 基准接入 | **criterion 已接入**（2026-10-08 复核：`crates/*/benches/` 下 `ir_binary.rs`/`ir_parse.rs` 等用 `criterion_group!`+`criterion_main!`，`docs/performance/BENCHMARKS.md` 是其入口）；`grammar 拆分`与"巨型文件拆分"同属**用户已决定远期**的口径 | iteration-roadmap.md §5 |
| 6 | P1 残余：SjLj 异常 codegen（长期）、va_arg ABI 布局语义、>16B 聚合栈传参 | **2026-10-08：win64 按值聚合传参（形参 + 实参）已落地（A1′）；按值返回 >8B 聚合的**被调方**一侧也已落地（A1′-ret 前半）**；`va_arg` 已随变参 V0–V5 落地；`SjLj` 仍长期。**A1′ 实现形态（与最初设想不同，以代码为准）**：**不改 IR、不改格式、不改 ABI/生成器**——`agg_expand` 里加只读**落点探针**（`compiler.rs::agg_arg_place`，用 `plan_for_shapes` 单参探针问"这份约定把 `size` 字节聚合放哪"；聚合规则是纯尺寸判据，与寄存器耗尽无关），据此分流：**win64 `>8B` ⇒ 两端统一变换成"调用方 Alloca 副本 + 传 `ptr`"**（被调方形参改 `ptr`、登记 `agg_slots` 后按地址读；调用方逐段 store 进副本再传指针），**sysv64 `>16B`（整块进传出参数区）仍 fail-closed**。**A1′-ret（按值返回）**：`compiler.rs::agg_ret_is_sret` 探针 + `expand_sret_return` **追加**一个普通 `ptr` 形参承载调用方缓冲、签名返回清空 + `expand_large_agg_ret` 把段值写进 `[buf]`——**直调可用**（`test_jit_agg_by_value_ret_win64`：Rust 侧 `extern "C" fn(*mut u64)` 拿回 24 字节 ✓）；**按值返回 >8B 聚合已两端落地（A1′-ret）**：被调方一侧 `compiler.rs::agg_ret_is_sret` 探针 + `expand_sret_return` 追加普通 `ptr` 形参承载调用方缓冲 + `expand_large_agg_ret` 把段值写进 `[buf]`；调用方一侧在 `expand_large_agg_call_results` 里 `Alloca` 缓冲 + 作为实参 0 传 + 结果清空 + 结果值登记进 `agg_slots`（后续 `extractvalue` 变 load）。**踩到并修掉一个既有隐患**：Stage 0.5 建的 `Alloca` 之前写 `Immediate::Const(池 id)`，而帧槽预扫描（`frame_slots.rs`）只认 `Type + Uint` ⇒ 槽不进表 ⇒ 没帧偏移 ⇒ 取址落到帧基址一带、写 24 字节毁帧崩溃（`0xC0000005`）；改成规范形态后调用方一侧真跑通过（`test_jit_agg_by_value_ret_call_win64`），`memoryize_from_segs` 的同款隐患一并修掉。**剩余只有 A2′**（sysv64 "整块进传出参数区"，需发射侧新形态）。**A2′ 的两侧机制调查（2026-10-08）**：调用点的栈实参发射是"一个寄存器值一格"（`lowering.rs:2535-2549`，`caller_offset(k) = shadow + k*slot_bytes`），聚合没有寄存器值 ⇒ 必须新增"以指针+字节数把 N 段写进传出区"的形态；被调方标量栈参数走"`load [fp+off] → scratch → spill 槽`"（`frame.rs:1200+`），缺的是"聚合住在 `[fp+off]`"的**IR 侧传入区地址**——`[[lower.StackAddr]]` 是 `LEA [RBP+off]`（`isa/x86.toml:2925`），但它的 immediate 走**前端局部槽**约定（`frame_slots.rs` 顶部：`-v + slot_bytes`，含保存区调整）⇒ 不能直接塞 ABI 偏移。建议落法：扩展 `StackAddr` 语义（**正立即数 = ABI 相对传入区**、负 = 局部槽；`frame_slots` 已天然忽略正值）。**A2′ 进展（2026-10-08）**：**机制已全部就位**——`StackByVal` 落点变体（`forge-abi` 的 `Placement` + 运行时 `ArgPlace`，引擎对聚合的 `stack` 动作返回它；`sysv64.plan.txt` 黄金随之改一行）、**被调方**按 `[fp + offset]` 读（`StackAddr(+offset)` + `agg_slots`；DSL `move_args` 对这类形参跳过收参）、**调用方的指令能力**（x86 在现成指令上声明 `arg_bytes_load`=`MOV_R_MEM`（寄存器地址 load）/`arg_bytes_imm`=`MOV_REG_IMM64`/`arg_bytes_add`=`ADD_RM_R`；`LowerCtx::current_param_attrs` 把逐实参属性透给生成物，生成物按 `byval(聚合类型)` 取聚合形状并生成"游标 ← 指针 / 逐步长 load → `stack_arg_store`"的拷贝；缺角色 ⇒ 生成期 fail-closed）、以及顺带修掉"所有形参被重写成 i64"的旧行为（现只拆真正要拆的聚合段）。**A2′ 已完成（2026-10-08）**：两端都通——自洽真跑 `test_jit_agg_by_value_stack_sysv64` 返回 22；坐标问题**不是** ABI 数据错，而是 `[[lower.StackAddr]]` 的 lea 位移 = `立即数 − callee-saved 区平移`（`lowering.rs::current_offset`），宿主改发 `offset + shift`（`shift` 取自同源的 `frame_layout_info(machine, Some(&call_layout(&plan, machine)))`）即落在 `[fp + offset]`；**没动**管线换算（`va_arg` 一族靠"正立即数也参与平移"工作，改它会红）。**独立裁判已就位待 Linux CI 跑**：`test_jit_agg_by_value_stack_sysv64_extern_c_referee`（`#[cfg(all(target_arch = "x86_64", target_os = "linux"))]`，Linux 上 `extern "C"` = sysv64，平台 C ABI 按值传 24 字节结构体）。**顺带记一笔口径隐患**：sysv64 约定数据的 `first_offset_slots = 0` 与引擎文档"`Placement::Stack.offset` 已含 `first_offset_slots`"字面不一致（实测标量/聚合两条路径都正常，说明有别的机制补上了这一槽），将来有人核对这段时别只改一处。旧的调查记录如下（保留作参照）：**两个候选**：**(a) 修约定数据**（sysv64 补上返回地址槽——会一并改变**标量**栈参数偏移，本机没有 sysv64 标量栈参数真跑覆盖，须先补用例）；**(b) 在 `expand_large_agg_params` 的 `StackAddr` 上补这一槽**（局部、不碰数据，但要在代码里写清与引擎口径的差异）。定论前调用方**明确 fail-closed**（消息点名 `StackByVal` + "坐标口径待定"），自洽用例 `test_jit_agg_by_value_stack_sysv64` 标 `#[ignore]` 待启用。旧的"两个卡点"叙述如下（已解决，保留作记录）：① **形状**：它要求调用点形状按**聚合**算，而生成的 `lower_inst` 只看得到 `(op, args, results, ctx)`，读不到指令的 `param_attrs` ⇒ 需把 `param_attrs` 经 `LowerCtx` 透出来（本轮已试通这条：`ctx.current_param_attrs` + 生成物按 `byval` 取聚合形状，改动小）可接；② **下游拷贝的地址建模**（真正的拦路虎）：调用方要做的"内存→内存"拷贝，store 那半用 `stack_arg_store`（MemRef 基址 = `sp`，物理寄存器 ✓）没问题，**load 那半不行**——`stack_arg_load` 的地址同样建模成 `MemRef { base: Option<Reg> }`（**物理**寄存器），而源地址是**虚拟**指针（调用方本地副本），编译器直接报 `expected Reg, found XReg`；通用 `Load`/`Store` 走的是另一套（地址是**寄存器槽**的指令，见谱里 `[[lower.Load]]` 的 `[{0}]`），但生成物的调用点只有**角色**可用，通用 load 没有角色。⇒ 二选一：**(a) 给谱加一个新角色**（如 `arg_load`，地址建模成寄存器槽，与 `stack_arg_load` 分工）；**(b) 让生成物按 `[[lower.Load]]` 取到那条指令**（按名字查，脆）。定下来之后，调用方一侧的其余部分（建副本 + 传指针 + 写 `byval` 属性）现成可接。当前调用方**明确 fail-closed**（消息点名 `StackByVal`），不发可能静默错值的代码。**两条实测教训（同一条规律）**：**不给**被调方的 by-ref/ sret 形参写 `byval`/`sret` 属性——引擎对这两种落点给 `Indirect`，而生成物 `move_args` 的 `Indirect` 收参是"从指针 **load** 出值"（要求值有寄存器表示）；聚合要的是**指针本身**进参数寄存器。另修掉一个会**静默丢数据**的坑：`rewrite_agg_value_uses` 的 Store/Call 支只认段值列表，by-ref 档（值在内存）必须走地址拷贝/传地址；Return 支则交给 `expand_large_agg_ret`。**剩余**：A1′-ret 调用方一侧、A2′（sysv64 整块进传出区，需发射侧新形态） | iteration-roadmap.md §3.2/§2.5、next-iterations.md L2/L7 |
| 7 | Windows SEH/ARM EH codegen（随 ABI 选择）、statepoint（无近期计划）、M1 拆分监控（>15s 触发） | 长期/条件性；**2026-09-12 未复核** | next-iterations.md §0/§3 |
| 8 | forge-grammar semantic 层接入（产品决策）、forge-tests fuzz 归并、jit `register_external` 吞错改 Result 透传 | **2026-09-12 复核**：fuzz 归并 ✅ 已落地（`forge-tests/src/exec/fuzz.rs`，16 条性质测试）；`register_external` ✅ 已是 `Result<(), IrError>` 且透传 patch 错误；**仍开放**：semantic 层零外部调用（`forge-grammar/src/lib.rs` 注明"第二十九轮起 NameResolver/SymbolTable/TypeChecker 零外部调用，mini_c 用自研"） | remaining-tasks.md §3 |

## 2026-10-18 记录（v28 新常量池落地）

**已完成**：常量层重设计（不兼容旧池）——整数与浮点合并为**比特值** `BitValue { bits, width }`；
`ConstId` 改为四元枚举 `Bits/Big/Vector/Agg`（2 bit tag 铺满 ⇒ `raw`/`from_raw` 全域、
永不 panic）；`AggId`/`AggChild` 删除，聚合并入同一句柄空间；池无预置槽、四条通道统一走
interner（端序进向量去重键）；跨池 `import` 四通道全覆盖；IR 二进制升到 **v6**（CONSTS 带
tag 单流，无兼容读取，见 `reference/binary-format.md`）；构造糖统一为 `AsConst`
（`fb.constant(x)`），原语精简为 `const_int`/`const_float`/`const_bool`/`const_big`。

**顺带修掉的真缺陷**：`as_i64`/`as_big` 原先对"符号扩展后的位图"直接试转 ⇒ `i32::MIN`
这类值越界返回 `None`，isel 静默回落成 0（JIT `boundary_constants` 实测）。现在按**原位宽**
截断再符号扩展解释，两处入口共用 `signed_of`。

**顺带完成**：向量常量构造器统一到 `const_vector*` 家族（`const_vector` /
`const_vector_endian` / `const_vector_array` / `const_vector_bytes` /
`const_vector_bytes_endian`，旧 `vconst*` 全删）；新增现行参考文档
`docs/reference/constants.md`（常量层单一事实源）。

**遗留（有意）**：`import` 遇到悬空句柄直接 panic（旧实现静默返回源池句柄，会让跨池句柄
泄漏）；`usize/isize` 不提供 `AsConst`（宽度随目标）。

**顺带修掉的既有冲突（2026-10-18）**：`cargo forge run --file … --alloc` 的 file 模式会把
`-Zshare-generics=yes` 传给 rustc（`cargo-forge/src/env.rs` 的 `FlagSpec.alloc` 无条件注入），
而 `forge-rustc` 按 v27 M4 **明确拒绝**该 flag（`[cap:SHARE_GENERICS]`）⇒ 本机（backend dll
存在、用例不 SKIP）上 `cli_tests.rs::cli_file_mode_alloc` 必然失败。修法：file 模式构造
`FlagSpec` 后把 `alloc` 清掉（该 flag 只在 cargo 模式配 `-Zbuild-std` 才有意义，file 模式走
sysroot rlib 直链）——与 `file_mode` 里既有的 verbose 提示一致。用例现已通过。

**仍开放（环境性，非代码）**：`cli_cargo_mode_run_mini_project` / `cli_init_then_bare_cargo_build`
在本机沙箱下无法跑（`~/.cargo/registry` 不可写 ⇒ `getopts` 下载失败）；需要可联网/可写 registry
的环境验证。

## 2026-09-14 复核记录（forge-ir v3 方案 S0）

新增待办（S0 实测发现的 pass 不变量欠账，归属 v3 方案 **S6**）：

- `inline` / `gvn_pre` / `mem2reg` 等 pass 运行后会留下 use-list 不一致或返回类型
  不匹配的 IR——此前 pass 后校验只 `log::warn`，欠账被掩盖；S0 把校验策略化
  （`forge_opt::PassVerify`，默认 `Warn`、严格模式 `Error`）并用
  `strict_verification_reports_known_debt` 钉住。
  **✅ 同日已清偿**：三处 pass 欠账修掉（`inline` 补终结符 RAUW、`gvn_pre` 补登记 +
  支配守卫、`mem2reg`/`pgo`/`lto`/`func_specialize` 同批），`Function::make_inst*`
  成为建指令唯一入口（配套 `UseLists::forget_inst` + `Function::refresh_inst_uses`），
  `PassVerify::Error` 转为 `#[default]`，守卫测试换成
  `strict_verification_passes_for_all_pipelines`；详见
  [`docs/archive/forge-ir-v3-plan.md`](../archive/forge-ir-v3-plan.md) §5/§6。
- 覆盖矩阵（`forge-tests/src/coverage.rs`）此前用 `match op { ... _ => ... }` 兜底，
  34 个 opcode 静默无覆盖；S0 改为显式 `UNCOVERED_OPS`（逐条原因）+ 完整性守卫断言
  `COVERAGE_OPS ∪ UNCOVERED_OPS == Opcode::ALL`。
- 方案与全部已落地项见 [`docs/archive/forge-ir-v3-plan.md`](../archive/forge-ir-v3-plan.md)。

**仍开放（S6 相关的类型模型欠账，归 S4/S5）**：`expand_geps` 会生成类型自洽性不足的
IR（`%p = add i64 %prev, %t` 却声明 PTR 结果，源码原注释即"verify 不跑"）——根因是
ISA-DSL 尚无 `Ptrtoint`/`Inttoptr` 降级；codegen 侧的 use-list 断言因此**刻意不跑完整
`Verifier`**（范围已在 `compiler.rs` 注释写明，不是静默容忍）。

## 2026-09-12 复核记录

本表停更于 2026-08，仓库此后经历 v14/v15 大改；本轮以**当前代码**（`rg` + 阅读源码）复核，
只改有证据的状态列，未复核项如实标注"未复核"（不臆断）：

- 复核命令：`rg` 全 crate 搜索（`agg_expand`/`rewrite` → 0 命中；`extract_value`、
  `NameResolver`/`SymbolTable`、`fuzz` 的命中位置见上表）；
- 结论：**#3、#6（聚合部分）、#8（semantic 层）仍开放**；**#1 前提失效**；
  **#8 的 fuzz 归并与 `register_external` 已落地**；#2/#4/#5/#7 未复核；
- 纪律：本表只作入口索引——开工前**必须**按上表逐项回读源码，勿据表内旧陈述直接动手。

## 工作流约定（源自归档档，仍适用）

- 新开工一轮：从本表挑项 → 完成后成果回写（建议新开轮次记录，勿回写已归档档）→
  更新本表状态列；
- 验收纪律与命令速查见 archive/forge-ir/ 各档（iteration-checklist/remaining-* §4）与
  `docs/archive/forge-ir/README.md` 组说明。

## 2026-11-01 复核记录（v31）

- **GEP 类型债关闭**：`Iadd` 已于 2026-10-19 迁到 `type_rule = "binop_ptr_off"`
  （`add ptr, i64` 是正式形状），`expand_geps` 的产物现在能通过完整 `Verifier`。
  `compiler` 里"本阶段 verify 不跑"的注释已随 v31 删除；合法化后的完整校验由
  `CompileOptions::verify`（`VerifyLevel::{Auto,Off,On}`）控制。
- 首次开启完整校验暴露的 25 条 IR 不变量违例（宽值墓碑形态、va 聚合档墓碑后仍改
  Copy、win64 va cursor 的 i64 直接当 Load 地址、va `Icmp` 结果为 I8、同宽
  `sext/uext`、清空 call results 后的死残值）已全部修复；riscv64 的
  `Ptrtoint`/`Inttoptr` lowering 规则同时补齐。
- 守卫：`crates/backend/forge-codegen/tests/verify_after_legalize.rs` 与
  `verify_matrix.rs`（x86/arm64/riscv64 × 标量/GEP/i128，全部 `VerifyLevel::On`）。
