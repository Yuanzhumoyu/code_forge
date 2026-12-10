# forge-ir 文本解析器拆分（S1.1）设计

> [progress] 2026-12-09 · 对应 [性能优化计划](perf-optimization-plan.md) §7。
> **目标**：把 `logos`/`lalrpop` 移出 `forge-codegen` 的**普通依赖图**，让冷
> `cargo check -p forge-codegen --lib` 的中位墙钟改善 **≥8%**；允许破坏性 API
> 迁移（无兼容层）。
>
> **架构决策（2026-12-09，作者确认）**：
>
> 1. **IR 只有一份内存表示；文本分离成两套方言**：`text::llvm` 严格对齐 LLVM
>    （互操作/语料/对比），`text::forge` 为 Forge 自有的人体工学语法。
> 2. **默认 `Display` 用 Forge 方言**；LLVM 严格输出走显式
>    `text::llvm::*` API。为避免半套状态，本轮（S1.1）先只拆 LLVM parser 并
>    固定 `text::llvm::print` 入口；**默认 `Display` 已于 2026-12-10 切到
>    Forge**（`Display for Module` 与 `text::function_to_string`），严格 LLVM
>    文本统一走 `text::llvm::print`。
> 3. **Forge 方言的解析器复用 logos/lalrpop**，放**独立 crate**（只作
>    dev-dependency，S1.1c 落地），与 LLVM 解析器一样不进入普通依赖图。
>
> 背景与已回滚的实验见 [perf-optimization-plan.md §7](perf-optimization-plan.md#7-s11--拆-ir-文本解析器未开工)。

## 1. 验收判据

| 判据 | 方法 |
| --- | --- |
| 冷 `cargo check -p forge-codegen --lib` 中位改善 **≥8%** | 见 §7 的测量协议；改前/改后各 3 次冷构建取中位数 |
| 普通依赖图确实不再含 `logos`/`lalrpop` | `cargo tree -p forge-codegen --edges normal` 与静态守卫（§6）双向钉住 |
| 功能不回退 | 受影响 crate 的全量测试；`cargo forge gate`（或对应子集） |
| 破坏性变更已记录 | `CHANGELOG.md`（记住这是无兼容层的 API 迁移） |

**不达标就回滚并记录 no-go**（与 S1 的纪律一致）。

## 2. 现状审查（2026-12-09 实测）

- `forge-ir` 的 `text` feature **默认开启**，把 parser 与 display 一起门控：
  `text = ["dep:logos", "dep:lalrpop-util"]`；`build.rs` 在
  `CARGO_FEATURE_TEXT` 下跑 `lalrpop::process_root()`，`lalrpop` 是
  **build-dependency（不可 optional）**。
- `forge-codegen` 以默认 feature 依赖 `forge-ir` ⇒ parser 进入其普通依赖图；
  即使 `forge-codegen` **库本体**并不解析文本（见下一条），冷构建也要编
  `logos`/`lalrpop-util` 与整套生成的语法表。
- `forge-codegen` **库本体**只使用 display：
  `pipeline/legalize/schedule.rs` 的 `FORGE_TRACE_IR` 诊断调用
  `forge_ir::text::display::function_to_string`。
- `forge-codegen` 里所有 `parse_module` 调用都在 `#[cfg(test)]` 或
  `tests/`（含 `abi_setup.rs`、`lowering/symbols.rs` 内嵌测试、36 个文件）。
- 消费者清单（`forge_ir::text::{parse_module, parser::*}`）：
  `forge-ir` 自身 28 个文件（测试/bench 与 `display.rs` 的内嵌测试）、
  `forge-codegen` 36、`forge-object` 6、`forge-opt` 1、根 `benches/compile_bench.rs` 1。
  符号出现次数：`parse_module` 89、`parser::parse_module` 38、
  `parser::parse_function` 9、`llvm_mapping::opcode` 2、`lexer::lexer` 2。
- `display.rs` 依赖 `crate::text::parser::llvm_mapping::llvm_mnemonic`
  ⇒ **display 目前不独立**，这是只能拆 feature 就失败的直接原因。
- 2026-12-07 的 feature-only 实验（dev-dep + `features = ["text"]`）已回滚：
  Cargo 的 feature 合并会把 dev-dep 的 `text` 也算进普通解析图。

## 3. 目标结构

**方言分工（S1.1 目标态的最终形态）**：

```text
forge-ir（核心 IR + 两套纯格式化打印机；无 logos/lalrpop）
├── text::llvm::print   严格 LLVM canonical 打印（本轮固定该显式入口）
├── text::forge::print  人体工学打印（S1.1b；之后成为默认 Display）
└── text::forge::parse  人体工学解析（S1.1c，独立 crate，logos/lalrpop）
```

```text
forge-ir                 （核心 IR + 打印机；无 logos/lalrpop）
   ↑                      普通依赖
forge-ir-llvm-parser     （LLVM 方言：lexer + grammar.lalrpop + semantics）
forge-ir-forge-parser    （Forge 方言解析器；S1.1c，同样只作 dev-dependency）
   ↑                      仅 dev-dependency（测试/bench）
forge-codegen / forge-object / forge-opt / 根 benches
```

- `forge-ir`：`src/text/` 只留**打印机**；本轮先把 LLVM 打印逻辑收敛到
  `text::llvm::print`（当前 `display` 逻辑原样搬入，`Display` 暂时仍指向它，
  见 §5 的分阶段说明）；`llvm_mnemonic` 移到
  `src/text/names.rs`（打印专用）。删除 `logos`/`lalrpop-util` 依赖与
  `lalrpop` build-dependency；`build.rs` 只保留 `ops.toml` 生成。`text`
  feature **整体删除**（打印机无额外依赖，恒编译）。
- `forge-ir-llvm-parser`（`crates/foundation/forge-ir-llvm-parser`）：
  - 源码 = 现 `src/text/parser/` 整目录迁入（`git mv`）；
  - 依赖：`forge-ir`（普通，打印机已在其内）、`logos`、`lalrpop-util`；
    build-dependency `lalrpop`（`process_root` + `rerun-if-changed` 指令随迁）；
  - 重导出：`parse_module`/`parse_function`、`pub mod lexer`、`pub mod llvm_mapping`
    （`opcode`/`int_cc`/`float_cc`/`vector_op`）——即现有消费者用到的全部符号。
  - `llvm_mnemonic` **不进**本 crate（避免打印机反向依赖解析器）。
- `forge-ir-forge-parser`（S1.1c，`crates/foundation/forge-ir-forge-parser`）：
  Forge 方言语法用 logos+lalrpop 实现，**只作 dev-dependency**；普通依赖图同样
  不含它。语法设计（块标签/块头参数/类型一次/命名立即数/注释等）见 §11。

`llvm_mapping.rs` 的职责拆分：

| 符号 | 去向 | 理由 |
| --- | --- | --- |
| `llvm_mnemonic`（Opcode→文本） | `forge-ir` `text/names.rs` | display 专用；只需 `ops.toml` 元数据 |
| `opcode`/`int_cc`/`float_cc`/`vector_op` | `forge-ir-llvm-parser::llvm_mapping` | 解析期名称/条件映射 |

**为什么这次 dev-dependency 不会再把 parser 拉进普通图**：parser 已不在
`forge-ir` 里，`forge-ir-llvm-parser → forge-ir` 的依赖不会开启任何"parser feature"；
普通图里根本不存在的单元无法被 feature 合并带回来。§6 的守卫会静态钉住
"`forge-codegen` 的 `[dependencies]` 不得出现 `forge-ir-llvm-parser`"。

## 4. 消费者迁移

| 消费者 | 迁移方式 | 文件数 |
| --- | --- | --- |
| `forge-ir`（自身测试/bench/display 内嵌测试） | `[dev-dependencies] forge-ir-llvm-parser`（**dev 环**：parser 依赖 forge-ir，Cargo 允许） | 28 |
| `forge-codegen` | `[dev-dependencies]` + 导入改写（库本体只留 display） | 36 |
| `forge-object` | `[dev-dependencies]`（现有 6 处均在测试） | 6 |
| `forge-opt` | `[dev-dependencies]` | 1 |
| 根 `benches/compile_bench.rs` | 根包的 `[dev-dependencies]` | 1 |

机械改写规则（字面量、全仓断言命中数后执行）：

```text
forge_ir::text::parse_module        → forge_ir_llvm_parser::parse_module
forge_ir::text::parse_function      → forge_ir_llvm_parser::parse_function
forge_ir::text::parser::parse_module    → forge_ir_llvm_parser::parse_module
forge_ir::text::parser::parse_function  → forge_ir_llvm_parser::parse_function
forge_ir::text::parser::llvm_mapping    → forge_ir_llvm_parser::llvm_mapping
forge_ir::text::parser::lexer           → forge_ir_llvm_parser::lexer
```

`forge_ir::text::display::*` / `forge_ir::text::function_to_string` **本轮不改**
（它们继续指向 LLVM 打印；S1.1b 切换默认 Display 后，需要严格 LLVM 文本的
调用点统一迁到 `text::llvm::print`）。

## 5. 实施步骤

1. **P0 拆 `llvm_mapping`**：把 `llvm_mnemonic` 移到 `forge-ir` 的
   `text/names.rs` 并让 LLVM 打印机改用它；parser 保留其余映射。
   验证：`cargo test -p forge-ir` 全绿（此时尚未拆 crate）。
   **✅ 2026-12-10 已完成**：`text::names::llvm_mnemonic`；display 的非测试
   代码不再引用 `text::parser`；forge-ir 全量测试与
   `--no-default-features --lib` 均绿。
2. **P0.5 固定显式打印入口**：把现有 LLVM 打印实现收敛到
   `text::llvm::print`（`function_to_string`/模块打印），原
   `display`/`function_to_string` 暂时转发到它——**本轮 `Display` 行为不变**，
   只把稳定入口先立起来，供 S1.1b 切换默认方言时无歧义引用。
3. **P1 建 crate 并搬源码**：`cargo new --lib crates/foundation/forge-ir-llvm-parser`
   （edition 2024、publish false）；`git mv` parser 目录；`lalrpop_mod!` 路径改为
   本 crate 相对路径；build.rs 迁入 lalrpop 生成与 `rerun-if-changed`。
4. **P2 重写内部路径**：parser 内 317 处 `crate::`（`crate::ir` 80、
   `crate::util` 36、`crate::entity` 9、`crate::error` 3、`crate::text` 141、
   `crate::` 余项）改为 `forge_ir::…` / 本 crate 内路径；逐个编译修复可见性
   （宁可给 `forge-ir` 增 `pub` 重导出，也不要 `pub(crate)` 盲目放宽）。
5. **P3 `forge-ir` 瘦身**：删除 parser 目录与 `text` feature、两个运行时依赖、
   lalrpop build-dep；`text/mod.rs` 只留打印机；自身测试/bench 改用
   dev-dep（dev 环）并改写导入。
6. **P4 消费者迁移**：按 §4 表加 dev-dep、执行 §4 的机械改写；`forge-codegen`
   库本体确认不再出现 `parse_*`。
7. **P5 守卫/文档**：重写 `tests/text_feature_gate.rs`（§6）、更新
   `verification/gates.json` 中相关步骤、`docs/forge-ir/README.md`、
   `CLAUDE.md` 依赖图与 features 描述、`CHANGELOG.md`（破坏性）。
8. **P6 验收**：按 §7 测量；跑受影响 crate 测试与 `cargo forge gate`。
   不达标 ⇒ 回滚 + no-go 记录。

**执行记录（2026-12-10）**：P1–P5 已落地——新建 `forge-ir-llvm-parser`
（logos+lalrpop，仅 dev-dependency，`forge-tests` 测试框架源码除外），
`forge-ir` 删除 parser 与 `logos`/`lalrpop-util`/`lalrpop` 依赖及 `text`
feature；72 个消费文件完成导入迁移；`text_feature_gate` 重写为拆分守卫。
P6 冷构建中位改善 **58.2%**（见 §7 实测）。

### 后续阶段（不在本轮）

- **S1.1b（Forge 打印机）**：核心已落地（2026-12-10）——
  `text::forge::print::{module_to_string, function_to_string}` 覆盖模块头/全局/
  函数/块参数/常量/算术/比较/转换/内存/调用与 ret/jmp/br/switch/unreachable；
  形态测试在 `tests/forge_display.rs`。**默认 `Display` 暂不切换**，留给 S1.1c
  与解析器同批完成（否则往返测试无可解析文本）。
- **S1.1c（Forge 方言解析）**：新建 `forge-ir-forge-parser`（logos+lalrpop，
  只作 dev-dependency），自定义语法的 round-trip 测试与版本声明。
  实施草案：
  - **crate 结构**：`src/lexer.rs`（logos）、`src/grammar.lalrpop`、
    `src/ast.rs`（语法树）、`src/build.rs`（AST→IR 语义）、
    `tests/roundtrip.rs`；build.rs 只做 lalrpop 生成。
  - **v1 语法范围**：`forge-text 1`、`target triple/layout`、`source`、
    `module_asm`、`global/constant`（基础）、`fn`/`decl`、块与块参数、
    指令行（`[结果 =] 助记符 参数...`，参数是类型/常量/名字）、
    `ret/jmp/br/switch/unreachable`；类型支持 `iN`、浮点名与
    `f<exp>_<mant>`、`ptr`、数组/向量/结构体/命名类型。
  - **语义**：两遍——先按块头建好全部块（前向引用），再按 layout 发射；
    值名→`Value` 映射、常量用 `FunctionBuilder` 的 `const_int`/
    `const_float`，指令按助记符分派到 builder 方法；类型经 `TypeContext`
    解析。
  - **验收**：`printer → parser → printer` 逐字节幂等（先覆盖
    `tests/forge_display.rs` 的三个夹具），随后扩展指令覆盖；解析器
    覆盖全部打印机输出后，才把默认 `Display` 切到 Forge，并把断言 LLVM
    文本的测试改指向 `text::llvm::print`。
  - **打印器已补 metadata（2026-12-10）**：复用 `text::display` 的附件/定义
    格式化，Forge 文本输出指令/终结符/全局/函数的 metadata 附件与模块定义段；
    **解析器仍不解析 metadata**（切换 `Display` 前需决定是否补 metadata 文法，
    或在 Forge 解析侧明确拒绝）。
  - **v1 已落地（2026-12-10）**：`forge-ir-forge-parser` 覆盖模块头、
    函数/声明、块与块参数、const、二元算术/位运算、icmp/fcmp、select、
    copy、load/store/alloca/gep 与 ret/jmp/br/unreachable；三组往返
    （简单函数、控制流块参数、内存）、`call`、`switch` 与转换指令
    （`sextend %x to i64`）、globals（标量 / `[N x i8]` c 字符串初值）
    与 `vconst`、函数/参数/返回属性、全局符号属性（linkage/visibility/
    dll/TLS/unnamed_addr/addrspace）、内存标志（`mem(...)`）、变参与
    alloca count/align 共 13 组逐字节幂等。**尚未覆盖**：复杂全局初值、
    section/comdat、metadata 解析、尾调用/personality、命名/聚合类型
    细节、多返回值；这些补齐前不切换默认 `Display`。

## 6. 守卫与门禁改动

`forge-ir/tests/text_feature_gate.rs` 的四条门控守卫整体重写为
`split_gate.rs`（同一个文件改名亦可）：

1. 核心源码不得引用 `text::parser`/`crate::text::parser`（原守卫 1 保留，目标改为
   "parser 必须不在本 crate"）；
2. `Cargo.toml`：普通依赖与 build-dependencies **不得**出现 `logos`/
   `lalrpop-util`/`lalrpop`；不得再有 `text` feature；
3. `src/text/` 下不得存在 `parser` 目录或 `grammar.lalrpop`；
4. `forge-ir-llvm-parser/Cargo.toml` 必须存在且普通依赖 `forge-ir`；其
   build-dependencies 含 `lalrpop`。
5. **普通图隔离守卫**（放 `forge-codegen/tests/` 或 split_gate 读取兄弟
   manifest）：`forge-codegen` 的 `[dependencies]` 段不得出现
   `forge-ir-llvm-parser`（只允许在 `[dev-dependencies]`）。

门禁命令：原 `cargo check -p forge-ir --no-default-features --lib` 的
"文本层门"语义由 split_gate 的静态断言取代；`verification/gates.json` 对应条目
改指向新守卫，并保留 `cargo check -p forge-ir --lib` 作为核心编译证据。

## 7. 冷构建测量协议（验收用）

同一台机器、安静环境（暂停 IDE 后台 `cargo check`）、同一工具链：

1. 每次测量使用**全新的** target 与 build-dir，避免共享缓存：

   ```bash
   CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1 \
   CARGO_TARGET_DIR=target/cold-$SIDE \
   TEMP=D:\...\target\tmp\linktemp TMP=... \
   cargo check --config 'build.build-dir="target/cold-$SIDE-build"' \
     -p forge-codegen --lib
   ```

2. 改前（当前 HEAD）与改后各跑 3 次，取中位墙钟（`/usr/bin/time` 或 PowerShell
   `Measure-Command`）；同时记录 `cargo tree -p forge-codegen --edges normal`
   中 `logos`/`lalrpop` 是否消失。
3. 报告必须带：日期、提交号、命令、3 次原始值、中位数与变化百分比。
4. **只接受 ≥8% 的中位改善**；同时确认测试/门禁全绿，二者缺一不可。

### 实测（2026-12-10）

- 基线提交：`05b25e77`（S1.1 P0 之后、拆分之前）；拆分后：工作树（同一机器）。
- 命令：`cargo check -p forge-codegen --lib`，`CARGO_INCREMENTAL=0
  CARGO_BUILD_JOBS=1`，每次全新 `--target-dir` 与 `build.build-dir`。
- 基线：**364 / 362 / 365 s**（中位 364 s）；拆分后：**154 / 152 / 152 s**
  （中位 152 s）⇒ **改善 58.2%**，超过 8% 验收线。
- 依赖图证据：拆分后 `cargo tree -p forge-codegen --edges normal` 无
  `lalrpop-util`、无 `forge-ir-llvm-parser`；`logos` 仅剩 `forge-isa-dsl`
  （ISA 规格词法器，与 IR 文本解析无关）。

## 8. 风险与回滚

| 风险 | 应对 |
| --- | --- |
| parser 内部 `crate::` 路径大量且可能触及未公开项 | P2 逐个编译修复；优先在 `forge-ir` 增加公开重导出，不改语义 |
| `forge-ir` 自身测试形成 dev 环 | 集成测试/bench 的 dev 环可用；**单元测试不得引用解析器**（cfg(test) 会拿到第二份 `forge_ir`）——两个解析相关单元测试已迁到 `forge-ir-llvm-parser/tests/display_roundtrip.rs` |
| feature 合并把 parser 重新拉进普通图 | §6 守卫 5 静态钉住；`cargo tree` 作行为证据 |
| `lalrpop` 生成路径/`rerun-if-changed` 漏迁 | P1 同步迁移并在生成物变更时验证重生成（现 build.rs 的注释记录过该坑） |
| 冷构建测量受并发/满盘污染 | §7 的安静环境与全新目录；记录 3 次原始值 |
| 回滚成本 | 每阶段独立可编译；最终验收前不删旧代码路径，失败可整体 revert |

## 9. 已定决策与剩余问题

**已定（2026-12-09，作者确认）**：

1. **默认 `Display` 用 Forge 方言**，LLVM 严格输出走显式 `text::llvm::*`；
   切换本身安排在 S1.1b（本轮先立显式入口，避免半套状态）。
2. **本轮只拆 LLVM parser**；Forge 方言的 printer/parser 分 S1.1b/S1.1c。
3. **Forge 方言解析器复用 logos/lalrpop**，放独立 `forge-ir-forge-parser`，
   只作 dev-dependency。
4. **不保留** `forge_ir::text::parse_*` 的 deprecated 转发（无 shim）。
5. `forge-ir` 自身 parser 测试/bench 先用 **dev 环**保留；若工具链/CI 不接受，
   再迁到 `forge-ir-llvm-parser`。

**剩余问题**：

1. Forge 方言的具体语法（块标签/块头参数/类型一次/命名立即数/注释）需在
   S1.1b 起草并与解析器/S1.1c 一并评审；是否给方言单独一个文本版本号。
2. 原 `ir_parse` 基准迁移后的归属（`forge-ir-llvm-parser` 的长期吞吐回归网）。
3. clang/llc 验证与语料工具切换到 `text::llvm::print` 的具体清单（S1.1b 时梳理）。

## 10. 参考索引

- [性能优化计划 §7（S1.1）](perf-optimization-plan.md)
- [LLVM IR 文本方言（严格）](../reference/llvm-ir-text.md)
- [Forge IR 文本方言（人体工学）](forge-ir-text-syntax.md)
- [forge-ir README](../forge-ir/README.md)、[forge-ir backlog](../forge-ir/backlog.md)
- [testing-notes.md](../guides/testing-notes.md)（生成物落盘、门禁口径）
- 代码：`crates/foundation/forge-ir/Cargo.toml`、`build.rs`、
  `src/text/{mod,display}.rs`、`tests/text_feature_gate.rs`
