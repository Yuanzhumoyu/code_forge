# forge-isa-dsl 改进方案（ISA-DSL v19：可独立接入 + 数据化验证 + 规范体检）

> ⚠️ **ARCHIVED（2026-10-08）** —— 本方案的**招牌切片已按代码事实核对落地**：V1 独立 runtime
> （`pub use forge_ir as ir`）、V3 谱内向量（`SPEC_VECTORS`）、V4 lint（`lint_source`）、
> V5 参数化变体（`only_variants`）。**现行面**见
> [`../reference/isa-dsl.md`](../reference/isa-dsl.md) 与 `CLAUDE.md` 的「v21 现行面速查」；
> 本文只记**设计取舍与切片史**（内容以其记录时点为准）。
>
> 原状态行：`[progress]（2026-09-23 撰写）`。
>
> 状态：[progress]（2026-09-23 撰写）。用户 2026-09-19 起的口径延续：**允许破坏性更新、无需兼容
> 旧版本、可参考网络上的设计方案、需兼顾用户体验、需足够通用而非服务于个别指令集**。
>
> 上一轮（v18）执行方案已退役归档：`docs/archive/forge-dsl-v18-plan.md`（S0–S10 全部落地或经
> 度量判定不做，其数字仍是本文 §2 的证据来源）。v18 之后的临时插曲 S10a–S10d 见该档 §7.2。
>
> 一切数字为本机实测（命令、日期随行标注），**以代码与测试为准**。

## 目录

- [1. 目标与成功判据](#1-目标与成功判据)
- [2. 现状证据（本仓实测）](#2-现状证据本仓实测)
- [3. 外部设计参考（借什么、不借什么）](#3-外部设计参考借什么不借什么)
- [4. v19 设计总览与破坏性清单](#4-v19-设计总览与破坏性清单)
- [5. 切片计划](#5-切片计划)
- [6. 迁移与文档落地](#6-迁移与文档落地)
- [7. 边缘情况与失败模式](#7-边缘情况与失败模式)
- [8. 显式假设](#8-显式假设)
- [9. 验收门禁](#9-验收门禁)
- [10. 附录：v19 S0 基线](#10-附录v19-s0-基线)

## 1. 目标与成功判据

| # | 目标 | 硬判据（可实测） |
| --- | --- | --- |
| G1 | **任意普通 crate 都能承载一份 ISA 谱**：生成物只依赖一个"运行时"crate，不需要 forge-codegen | 新增最小宿主 crate 只依赖 `forge-isa-runtime`（+ build-dep `forge-isa-dsl`）即编译并跑通 encode/decode/asm + `__spec_tests`；`cargo tree` 里无 forge-codegen；`isa_from_file!` 的 `krate` 参数被删除 |
| G2 | **测试向量数据化**：黄金字节/负向用例写进谱，随谱走 | 发行 ISA 的黄金向量迁进 `[[vectors]]`；手写 Rust 黄金测试行数下降 ≥50%（给出前后数字）；`forge-isa test <谱>` 能独立跑 |
| G3 | **规范体检工具**：写谱的人能自己发现问题 | `forge-isa lint` 在三个发行 ISA 上零误报（清单快照钉住），输出含"能力缺口/未用声明/可合并族/未指定位"，支持 `--json` |
| G4 | **一份源谱 → 多个位宽变体** | 从 `isa/riscv64.toml` 生成 RV32 变体（只读投影 MVP）；`forge-isa explain` 显示参数生效点；变体纳入生成物命名与覆盖登记 |
| G5 | **单一事实源**：旧计划退役、文档不漂移 | `docs/plans/` 不再有 v18 计划；`git grep -n forge-dsl-v18-plan` 全量指向 `docs/archive/`；本方案是唯一现行入口 |

## 2. 现状证据（本仓实测）

| 事实 | 数值/位置 | 说明 |
| --- | --- | --- |
| 生成物运行面 = **约 20 个宿主路径** | `docs/reference/isa-dsl.md`「生成代码依赖的运行面」；`machine/*` 共 2,387 行 | 生成物引用 `crate::machine::{abi,assembler,decoder,disasm,encoder,frame,inst,isa_info,lowering,pattern,reg_info,reloc_patcher,target}` + 顶层 `AllocResult/CodeSink/CompiledFunction/EncodeError/IrError/RelocKind/Registry/impl_erased_target_machine!` |
| **运行面 ↔ 管线互相引用** | `machine/encoder.rs:3,37` 用 `crate::AllocResult`；`machine/frame.rs:43` 用 `crate::pipeline::emit::LabelRef`；`machine/target.rs:139` 宏里 new `$crate::pipeline::compiler::FunctionCompiler` | CLAUDE.md「Assembler↔JIT 环」的真实形态；拆 runtime 必须先解这三处 |
| 各部分代码量 | `pipeline` 6,849 / `runtime` 3,429 / `machine` 2,387 行 | 生成物只需要 machine + 少数数据型 + 注册表 ≈ 3.5k 行（整机 12.7k 的 28%） |
| **谱里 0 个测试向量** | `isa/*.toml` 里 `bytes`/`expect`/`vectors` 键出现 **0** 次 | 黄金字节全在手写 Rust：`arm64_tests.rs` 284 行/109 断言、`x86_tests.rs` 1,159 行、`riscv64_tests.rs` 389 行 |
| 生成物大头仍是**每条规则的发射体** | x86 lowering impl 611,642 B 中 C 段 334,020 B（54.6%，944 臂）；riscv 202,324 B；arm64 12,165 B | S8b-2 判定"要通用解释器，未做"（`docs/performance/bench_baseline.md`） |
| 规则/指令规模 | x86 197 lowering / 142 指令 / 3,518 行；riscv64 106/48/1,816；arm64 19/24/936 | arm64 lowering 只有 19 条 → 矩阵大量 skip |
| JIT 覆盖 | x86 195 pass/3 skip；riscv64 131/67；**arm64 23/175** | 本机 2026-09-23 实测（`MATRIX-SUMMARY` 事件）；skip 原因 = capability（op 未覆盖）/ value-range |
| 生成器已无 ISA 字面量 | `crates/frontend/forge-isa-dsl/tests/generality_guard.rs` 的 `ALLOWED = &[]` | 剩下的"不通用"是**宿主耦合**，不是硬编码 |
| CLI 现状 | `validate`/`insts`/`explain`/`diff`/`schema`/`fmt` 6 个子命令 | 无 `test`、无 `lint`、无严格档 |
| 新键的三方针守卫 | `tests/schema_guard.rs`：schema 表 ↔ `dsl/model.rs` ↔ 文档键速查表 ↔ 签入的 `isa-dsl.schema.json` | 任何新键（`[[vectors]]`/`params`/`only_variants`）四处同改 |
| 工作区成员是显式列表 | 根 `Cargo.toml` `members` | 新增 crate 要显式登记 |

## 3. 外部设计参考（借什么、不借什么）

| 设计 | 关键机制（已核证） | 本方案借用 |
| --- | --- | --- |
| **QEMU decodetree**（[规范](https://www.qemu.org/docs/master/devel/decodetree.html)、[decodetree.py](https://gitlab.com/qemu-project/qemu/-/raw/master/scripts/decodetree.py)） | `%field`/`&args`/`@fmt` 打包复用、format/args **自动推断**、`{ }` 允许重叠 vs `[ ]` 禁止重叠、`--test-for-error` + `tests/decode/*.decode` 做**诊断回归**、连续位掩码优化成 `switch ((insn>>sh)&k)`、变长是"每位宽一份 decoder" | V3 的负向向量与诊断快照；V4 的"未指定位/位域重叠"检查；V5 的 per-变体生成物 |
| **LLVM TableGen**（[ProgRef](https://llvm.org/docs/TableGen/ProgRef.html)、[DecoderEmitter.cpp](https://github.com/llvm/llvm-project/blob/main/llvm/utils/TableGen/DecoderEmitter.cpp)） | `class→multiclass→defm + let`；`!locs` 给"实例 + 参与定义的 multiclass"多级位置；`-dump-json`；`-warn-on-unused-template-args`；解码表 = 字节码 + 解释器 | V4 的"模板未使用键"告警；`explain` 的完整 provenance 链；`--json` 面向外部工具 |
| **Cranelift ISLE**（[设计回顾](https://cfallin.org/blog/2023/01-20/cranelift-isle/)、[语言参考](https://raw.githubusercontent.com/bytecodealliance/wasmtime/refs/heads/main/cranelift/isle/docs/language-reference.md)） | **重叠必须显式 priority**（PR #4906/#5011/#5322 真抓出被完全遮蔽的规则）；`stablemapset` 避免迭代序污染生成物 | V6 的 `--strict-overlap`/`--warn-unreachable`；生成物**确定性守卫** |
| **Ghidra SLEIGH**（[手册](https://ghidra.re/ghidra_docs/languages/html/sleigh.html)、[p-code](https://ghidra.re/ghidra_docs/languages/html/pcoderef.html)、[#9576](https://github.com/NationalSecurityAgency/ghidra/issues/9576)、[InSPECtor](https://arxiv.org/html/2608.13042v2)） | p-code = **数据 + 通用解释器**（为了让分析器 retarget）；歧义检查 **opt-in** ⇒ 学界差分实测出 125 个唯一 bug | 反面教训：检查默认关会真出 bug → V6 档位**先量化再定**；V3 的"全字节空间健壮性/扰动"测试 |
| **GCC .md**（[Mode Iterators](https://gcc.gnu.org/onlinedocs/gccint/Mode-Iterators.html)、[Parameterized Names](https://gcc.gnu.org/onlinedocs/gccint/Parameterized-Names.html)、[genrecog 重写说明](https://gcc.gnu.org/pipermail/gcc-patches/2015-April/417287.html)） | 迭代器**逐值带条件**：`[SI (DI "TARGET_64BIT")]`；`@name<...>` 生成 `code_for_/gen_` helper；**没有编码往返校验** | V5 的"带条件变体列"，并把 `vary` 从 lowering 下沉到 `[[templates]]`；保住我们已有的 encode∘decode 往返优势 |
| **Sail / ASL**（[Sail POPL'19](https://doi.org/10.1145/3290384)、[asl-interpreter](https://github.com/alastairreid/asl-interpreter/blob/master/README.md)、[IntelLabs isa-tools](https://github.com/IntelLabs/isa-tools)） | 一份规范配置化出 RV32/RV64；golden model + RISCOF 差分 | V5 的参数化（xlen 式）；差分沿用现有 QEMU 通道；**不做形式化** |

**明确不借**：ISLE 的术语重写语言本身（会逼 `[[lowering]]`+`insts`+`vary` 全量重写）；纯"数据表 +
解释器"式 lowering（研究结论：表+解释器只在"数据被多消费者复用"或"解释器本来就存在"时划算，
与本仓 S8b-2 实测一致）；Sail/ASL 形式化；LSP（单独立项）。

## 4. v19 设计总览与破坏性清单

```text
                    ┌──────────────────────────────┐
   谱（TOML）        │ formats/slots/instructions/   │  ← 数据：编码 + 指令 + 谓词 + 变体参数
   isa/*.toml        │ templates(+vary)/vectors      │
                    └───────────────┬──────────────┘
                                    │ forge-isa-dsl（build script 预生成，v18 S10d）
                                    ▼
                    ┌──────────────────────────────┐
   生成物（$OUT_DIR）│ forge_gen_<模块>_<参数哈希>.rs │
                    └───────────────┬──────────────┘
                                    │ include!
      ┌─────────────────────────────┼──────────────────────────────┐
      ▼                             ▼                              ▼
 forge-isa-runtime          （宿主自己的管线）              任意第三方 crate
 = 生成物唯一依赖面            通过 Pipeline trait 注入         只需 runtime + 谱
   （machine/* + 数据型）      （forge-codegen 注册自己的）      （V2 的实证对象）
```

四层职责：**编码层**（forms/位域名/操作数槽，含 v18 宽度三态）→ **指令层**（`[[instructions]]` +
`[[templates]]` 唯一复用机制）→ **语义层**（`[[lowering]]`/`[[pattern]]`）→ **验证层**
（`__spec_tests` + 新增 `[[vectors]]`）。

### 破坏性清单（明确删除，不设兼容层）

| 删除/变更 | 影响面 | 替代 |
| --- | --- | --- |
| `isa_from_file!(…, krate = <宿主>)` 与 `krate` 语义 | `ExpandOptions.krate`、`rewrite_path_roots`、14 处调用点（3 发行后端 + `tests/common/mod.rs` 8 + `tests/spec_tests.rs` 3）、`parts_selection.rs`/`tutorial_spec.rs` 等测试 | 生成物一律写绝对路径 `forge_isa_runtime::…`（宿主只需依赖 runtime） |
| `forge-codegen` 作为"生成物运行面"的提供者 | `docs/reference/isa-dsl.md` 运行面一节、`tests/library_surface.rs` | 新 crate `forge-isa-runtime` |
| `machine/*` 位于 `forge-codegen` 下 | `crate::machine::…` → `forge_isa_runtime::…`；`spec_coverage_guard`/`no_hardcoded_widths` 的路径假设 | `forge-codegen` 保留内部转发（不承诺给第三方） |
| 手写 Rust 黄金字节测试（发行 ISA 部分） | `*_tests.rs` 的黄金表 | 谱内 `[[vectors]]` + `forge-isa test` |
| `[[lowering]]` 的隐式裁决（同优先级重叠靠声明序） | 400+ 条规则 | 默认保留，CI 开严格档 |

## 5. 切片计划

> 每片沿用固定门禁（见 §9）。**MVP = V0–V4 + V6 的确定性部分**；V5/V7 为按度量/可选。

| 片 | 范围 | 关键产出 | 证据/验收 | 叫停价值 |
| --- | --- | --- | --- | --- |
| **V0** 基线取证 | 生成耗时/规模、编译时间分档、覆盖缺口、运行面清单、黄金测试规模 | 本文 §10 基线表；机器可读"生成物运行面表"（V1 的迁移清单）；`ops.toml` 有而谱里无 lowering 的**缺口清单** | 数字可复现（命令写进文档）；缺口清单与矩阵 skip 对得上 | 立刻可用（给 V1/V4 定范围） |
| **V1** 拆 `forge-isa-runtime`（**破坏性**） | 新 crate：`machine/*` + `runtime/{output_types,registry}` + `AllocResult`/`CodeSink`/`LabelRef`；解三处 `machine→pipeline` 引用：数据型上移，管线走 runtime 的 `Pipeline` trait，`impl_erased_target_machine!` 移入 runtime | 生成物只依赖 runtime；`forge-codegen` 变成 runtime 下游（保留 JIT/regalloc/emission/arch） | `cargo tree -p forge-isa-runtime` 只含 forge-ir；新守卫 `runtime_has_no_pipeline_dep.rs`；三后端 930 条规格用例 + 黄金 + 矩阵 195/3/0、131/67/0、23/175/0 逐数字不变 | 通用性的**前置条件** |
| ✅ **V2** 外部宿主实证 | 新 crate `examples/isa-host-demo`：仅 `forge-isa-runtime` + build-dep `forge-isa-dsl` + 自带玩具谱（`parts = ["encode","decode","asm"]`，且**不用 proc-macro**） | `krate` 参数删除；教程"新 ISA 从这里开始"已改指本 crate；`spec_tests` 放宽到不要求 `tm` | 该 crate `cargo test` 通过（9 条 `__spec_tests` + 5 条宿主守卫）；`cargo tree` 无 forge-codegen；参数表只剩 `spec_tests`/`name`/`parts` | G1 的**硬证据**（2026-09-23 落地） |
| ✅ **V3** `[[vectors]]` 数据化测试 | 五种形态（`{asm, bytes}` / `{asm, error}` / `{bytes, error="DECODE"[,partial]}` / `{bytes}` / `{asm}` 闭环）；生成进 `__spec_tests`；新增 `forge-isa test <谱> [--json]`；V3d 追加**谱内派生枚举器** `all_insts()` | 三 ISA 迁移黄金字节 + 往返清单；Rust 侧只留集成/ABI/JIT 断言；宿主侧"全指令往返"从派生枚举器驱动 | 迁移前后**逐字节等价** ✅；负向向量钉错误码 ✅；手写测试行数 **1832 → 557（−69.6%）**（V3d 后，超过 −≥50% 目标）✅；`.text`/编解码闭环由 `isa_roundtrip_guard` 守 602/327/332 条 ✅ | G2；作者体验立刻变好 |
| ✅ **V4** `forge-isa lint` | 未用 `[[operand_slots]]`/`[[forms]]`/位域/`ref`；模板行键未被 `body` 或 `{…}` 引用；可合并为 `vary` 的族（只建议）；位域重叠/未指定位；能力缺口；死规则 | `lint` 子命令 + 错误码 + 三 ISA 清单快照 | 零误报（人工核对后钉快照）；`--json`；退出码与 `validate` 一致（0/1/2） | G3；写谱门槛下降。**V4a–V4d 已落地（八个码）**：默认档 4 条（未用槽/form/位域、位域重叠——真阳性已修谱）、`--ops` 能力缺口（§10.3 逐数字一致）、`--refs`/`--bits`/`--suggest` 三条 opt-in 评审清单（清单快照 + 默认零结论）。剩：模板行键"未被引用"一项**不做**（行键即指令字段，解析期已由 `deny_unknown_fields` 兜住） |
| 🚧 **V5** 参数化变体（**破坏性**，MVP 只做只读投影） | `[meta].variants = { xlen = [32,64] }` + `params = { xlen = 32 }` + 逐指令/模板 `only_variants`（**六处声明统一**：指令/模板行/emit 块/spill/pseudo/pattern） + 值条件列 `vary` 下沉到 `[[templates]]`（**未做**，见下） | RV32 从同一 riscv64 谱投影（不注册后端）；`insts --params` 打印投影账目 | 实测账目：116 → 104 条指令 / 110 → 96 条 lowering / 逐节丢弃 4 项；守卫 `tests/variants.rs`（6 条） | G4；臂/扩展式复用的验证。**投影已落地（2026-09-24）**：`explain` 显示参数生效点**未做**；与独立 RV32 表对拍**未做**（投影不产可运行后端，见 §5 注） |
| 🚧 **V6** 诊断严格度 + 确定性 | `validate --strict-overlap` / `--warn-unreachable`；生成物确定性守卫 | 默认档 = 现状（先量化噪音），CI 开严格档；同谱重复生成逐字节相同 | 严格档在三 ISA 上的新诊断清单 + 误报评估（含 `or`/`not` 的 Opaque 边界），数字入库 | 借 ISLE 抓"被完全遮蔽的规则"；借 SLEIGH 教训避免"默认关"。**V6a（确定性）+ V6b（strict-overlap，实测 61 条全合法 ⇒ CI 不开）已落地**；`--warn-unreachable` 与死规则检测重叠，已在 V6b 说明不做 |
| ❌ **V7** 语义层表化（**度量后决定不做**） | 只借"属性视图 + 生成期可分析性"；把 S8b-2 的通用解释器当候选 | 先量：C 段是否仍是编译时间主因、表化净收益是否 ≥15% token 且不增编译时间 | **实测（2026-09-24，`docs/performance/generated_compile_profile.md`）**：C 段（x86 315 KB / 20.3%）确实占生成物全量重检的 **87%**（43.3 s / 49.7 s）；但表化 net 收益在**全件口径只有 11–17%**（中位 ~14%，未过 15%），只在"不含 spec_tests"口径过线；日常增量路径（改谱 9.05 s）不受影响 ⇒ **不做**，触发条件与低风险替代写在文档 §6 | 与 S8b-2 一致：以度量决定（已定论） |
| ✅ **V8** 搬运族**全派生**（**破坏性**；2026-10-01 用户口径：「指令的字段类型已经标了立即数/寄存器类型、也标了进出，DSL 应该能自动处理，而不是手动标注」） | 新增指令键 **`data_width = <位>`**（指令的**数据宽度**，与 `width` = 指令字长无关）；**九个搬运角色整条删除**（含 `RoleDecl.bits` 与 `FpMovWidths`/`BankMovWidths`/`inst_by_role_for`）；生成器按 **(目的形状 × 来源形状 × 位宽)** 派生选指令（`dsl/codegen/moves.rs::MoveTable` 唯一实现） | 三谱搬运标注 **28 条 → 1 个键**（`data_width`）；同形状同宽度多条候选 ⇒ 生成期**报错并列出候选**（**不设 pin**——那就是第二套机制）；无候选 ⇒ 生成物 fail-closed；`abi check` 能力视图与生成物 `role_bits` 改按派生表报 | ✅ 三谱 `validate`/`lint` 零结论；`forge-codegen --lib` 1285、矩阵 x86 **197/3/0**、riscv **136/64/0**（QEMU）**逐数字不变**；新守卫 `tests/move_derive.rs`（6 条）；旧三守卫（`role_widths`/`fpr_mov_widths`/`bank_mov_roles`）删除——它们的口径已被新守卫覆盖 | 通用性的**作者面**：新 ISA 的搬运只需把指令的宽度写对 |

**顺序与理由**：V0（定范围）→ V1/V2（通用性地基）→ V3/V4（作者可见收益，可独立交付）→
V6（低风险、抓真问题）→ V5（参数化）→ V7（按度量）→ **V8（搬运族去手写）**。

**V8 落地记录（2026-10-03）**：原设计（2026-10-01）打算"`width` 键 + `roles` 退化为歧义消解 pin"，
实施时按「**不要设计冗余**」再推了一步——**pin 也是第二套机制**，于是改成：

- **搬运族九个角色全删**（`gpr_mov`/`gpr_mov_imm`/`ret_mov`/`fpr_mov`/`vec_mov`/
  `fpr_to_gpr_mov`/`gpr_to_fpr_mov`/`wide_vec_load`/`wide_vec_store`），连同 `RoleDecl.bits`、
  `FpMovWidths`、`BankMovWidths`、`inst_by_role_for` 与三个旧守卫。留在 `roles` 里的只剩
  **操作数结构说不出来**的语义（`call`/`ret`/`jump`/`branch`/`test`/`push`/`pop`/`frame_*`/
  `callee_save|load`/`stack_arg_*`/`epilogue_jump`/`frame_addr`）。
  **判据**：`stack_arg_store` 与 `callee_save` 的形状**一模一样**（都是"寄存器写内存"），
  只有用途不同 ⇒ 必须人写；一条 `mov` 就是一条 `mov` ⇒ 不必人写。
- **键名是 `data_width` 不是 `width`**：`width` 早已是**指令字长**（`[encoding].bits` 的逐指令覆盖，
  v18 S4），两者是不同的事实，不能共用一个名字。`data_width` 是**搬运族唯一的人写数据**，
  它同时是"这条指令是搬运"的入场券（没写就不参与派生——否则 `ADDPS`/`CMOVcc` 这些同形状的
  指令会被卷进来）。
- **选指令 = (目的形状 × 来源形状 × 位宽)**（`moves::MoveTable`）：形状 = `Reg(族)`/`Imm`/`Mem`，
  族取自槽的 `class`/`classes`（`RegClass` 自带 `GPR`/`FPR`/`VEC`/`KReg`）。
  **寄存器/立即数来源取最窄覆盖者**（整寄存器搬移对更窄的值同样正确：x86 的 `mov rax, rcx`
  搬 i32 实参不丢低位；riscv 只有 `fsgnj.d` 时也能服务更窄的请求）；
  **涉及内存取精确宽度**（512 位的 load 会越过 256 位的槽界）。
- **歧义与坏形状都在生成期报错**：同形状同宽度多条候选 ⇒ 报错并**列全候选**；`data_width`
  写在非纯搬运形状上（多个目的槽 / 寄存器+立即数混用 / 标签槽 / 无目的槽）⇒ 报错。
  该形状一条都没有 ⇒ 生成物里 `Unsupported`（fail-closed，不退化）。
- **顺带清掉两处硬编码宽度**：① by-ref/sret 的宽向量栈拷贝原来按 `wide_vec_load_32/64`
  固定取 256/512 位，现在按**运行期字节宽**在派生表上分派（`has_byref_insts` 也改成
  "两侧内存搬运 + `frame_addr` 角色齐了"这个与宽度无关的判据）；② `f32/f64` 的 32/64
  不再出现在生成器里（`unwrap_or(#addr_bits)` 之类按元数据折算）。
- **迁移账**：三谱共 28 条角色声明 → 三谱 13 个 `data_width` 键（x86 13 条指令、
  riscv 7、arm64 3；夹具 3）。`MOVD`/`MOVQ` 与 `MOVSS`/`MOVSD` 各按自己的宽度申报，
  不再需要方向/类别词。
- **验收**：`forge-codegen --lib` 1285、矩阵 x86 **197/3/0**、riscv **136/64/0**（QEMU 真执行）、
  `forge-abi` 51、`forge-tests --lib`、`forge-isa-dsl` 全绿（含新守卫 `tests/move_derive.rs` 6 条）
  ——**逐数字不变**说明"选哪条"没变，而选择机制从九个手写角色换成了一张派生表。

**V7 已定论（2026-09-24，度量后决定不做）**：完整数字、口径、可复现命令与"将来重启的触发条件"
见 **`docs/performance/generated_compile_profile.md`**。要点：

- **C 段（lowering 发射序列）确实是生成物编译时间的主因**：x86 的 C 段 315 KB（占全件 20.3%）
  换来全量重检 49.70 s 里的 **43.30 s（87.1%）**——这修正了 V0 期"冷启动由 rustc 解析 1.3 MB
  生成物主导"的粗判断（解析只占零头，贵在 197 条规则的 typecheck/borrowck）；riscv64 53.5%、
  arm64 19.0%。
- **但表化的 net token 收益不够**：任何表示都要存 TOML 里那 42.7 KB 规则数据，而生成物 C 段
  是它的 7.4 倍；换成"数据表 + 通用解释器"乐观净省 265 KB / 悲观 170 KB ⇒ **全件口径
  11.0%–17.1%（中位 ~14%，未过 15%）**，只有"不含 spec_tests 件"口径（16.8%–26.1%）过线。
- **日常路径不受影响**：改一个谱的 mtime（build script 重跑、生成物内容不变）只需 **9.05 s**
  ——rustc 按内容指纹跳过重检；87% 只在生成物内容真变或冷构建时兑现。
- **重启触发条件**（文档 §6）：冷构建超预算 / 需要按扩展分包生成 lowering / 新 ISA 的 C 段
  占比 ≥35%。**若只压冷构建时间**，先试低风险中间方案（规则体去重抽 helper、`parts` 不含
  `tm`、`spec_tests` 只在 test 展开），不必上解释器。

**进度**：

- ✅ **V0 已落地（2026-09-23）**：数字与口径见 §10。三条影响后续设计的关键发现：
  ① 生成不是瓶颈（三谱 687 ms；改被扫描源文件后整个 `cargo check` 2.82 s，随后 fresh）；
  ② **终结指令不走 `[[lowering]].op`**（生成的 `lower_terminator` 按 `TermKind` 分派，
  谱里根本没有 `op = "Jmp"/"Br"/"Ret"`）⇒ V4 的 lint 必须把"终结指令/宿主管线处理/真缺口"
  分三类报，否则一上手就是上百条误报；③ runtime 迁移清单已锁定（10 个 `machine` 子模块 +
  9 个顶层项），两处硬耦合是 `pipeline::emit::LabelRef` 与 `prelude`。
- ✅ **V1a 已落地（2026-09-23）**：生成物运行面拆成 **`crates/foundation/forge-isa-runtime`**
  （3,669 行：`machine/*` 的 trait 与数据型、`LowerCtx`/`MemRef`、`AllocResult`/`CodeSink`/
  `LabelRef`/`CompiledFunction`/`RelocKind`、`Registry`、`VCode` 数据型、CPU 能力探测、生成物
  `prelude`）。`forge-codegen` 降到 10,037 行并保留同名 re-export（内部路径不变）。新守卫
  `runtime_surface.rs`（依赖面只允许 forge-ir/smallvec/thiserror；源码不得出现
  `forge_codegen`/`crate::pipeline`），「反宽度写死」守卫按归属一分为二（runtime 12 条 /
  codegen 4 条，失效条目仍强制删除）。证据：`cargo tree -p forge-isa-runtime` 不含
  forge-codegen；`cargo test -p forge-codegen` **27/27 二进制全绿**；clippy `-D warnings` 干净。
  （当时 **V1b 未做**：生成物改指绝对路径 `forge_isa_runtime::…` 并删
  `krate`/`rewrite_path_roots`；同一日已落地，见下一段。）

**V1b 已落地（2026-09-23，runtime 注册管线方案）**：

- 生成物不再含宿主路径（恒发 `forge_isa_runtime::impl_erased_target_machine!(TargetMachine);`）；
- `krate`/`rewrite_path_roots` 的宿主改写删除，生成物一律绝对路径；
- runtime 新增 `pipeline` 注册表（`FunctionPipeline`/`register_pipeline`/`compile_via_pipeline`，未注册 fail-closed）；
- forge-codegen 的 `pipeline_hooks::ensure_registered()` 在 JIT 入口注册三个后端。

设计要点（原方案记录）：

- 生成物**不再包含任何宿主路径**：生成器恒发
  `forge_isa_runtime::impl_erased_target_machine!(TargetMachine);`（宏签名回到单参数）。
- `forge-isa-runtime` 新增管线注册表：`FunctionPipeline` trait（方法 `compile_raw`）加
  `register_pipeline(isa, factory)`；按 ISA 名查表，未注册就返回 `IrError::Unsupported`（fail-closed）。
  工厂签名是「任意机器引用 → 可选管线对象」，因此运行面不需要知道具体机器类型。
- 宏里的 `compile` 走 `forge_isa_runtime::compile_via_pipeline(name, self, func)`（内部查注册表）。
- **宿主**（forge-codegen）在自己那侧为每个发行后端注册一次：`register_pipeline(ISA 名 + 工厂闭包)`，
  闭包里把传入的机器引用 downcast 成该后端的 `TargetMachine` 再交给 `FunctionCompiler`；
  夹具与测试侧注册同一份闭包。

- 于是生成物与宿主彻底解耦：`krate`、`pipeline` 参数、占位路径替换**都不需要**。

**V2 已落地（2026-09-23，外部宿主实证）**：

- 新增 `examples/isa-host-demo`（放 **examples/**，不是 `crates/tools/`——它是示例，不是产品
  crate）：自带玩具谱 `isa/toy16.toml`（教程 §0 的 16 位 ISA，4 条指令），
  `parts = ["encode", "decode", "asm"]`、`spec_tests = true`。
- 依赖面（`tests/host_surface.rs` 钉住，改 `Cargo.toml` 不同步就红）：`[dependencies]` 只有
  `forge-isa-runtime`、`[build-dependencies]` 只有 `forge-isa-dsl`、无 dev-dependencies；
  `cargo tree -p isa-host-demo --edges normal,build` 里**没有** forge-codegen/forge-opt/forge-dsl。
- 该 crate **不用 proc-macro**：`build.rs` 直接调 `forge_isa_dsl::gen_file::{pregenerate,
  generated_file_name}`（并断言与宏侧同名），`src/lib.rs` 写一句
  `include!(concat!(env!("OUT_DIR"), "/", env!("ISA_HOST_DEMO_GEN")))`——证明生成物就是
  **纯 Rust 文件 + 单一运行时依赖**，与宏只是同一份生成物的两种入口。
- 顺带修掉一条过时约束：`__spec_tests` 只要求 encode/decode/asm
  （新增 `Parts::supports_spec_tests()`），`tm` **不是**前提——此前"parts 受限必须
  `spec_tests = false`"挡住了"只做编解码 + 汇编的外部宿主"，而自测本来就不碰
  TargetMachine 集成层。
- 顺手修掉一条**守卫假阳性**（本轮由**全量 workspace 测试**抓到）：
  `crates/foundation/forge-isa-runtime/tests/runtime_surface.rs` 的"源码面"判据把宏体里的
  `$crate::pipeline`（`#[macro_export]` 指定义宏的 crate 自己 = runtime 的**正确写法**，
  V1b 把 `impl_erased_target_machine!` 搬进 runtime 时引入）当成"反向依赖宿主管线"判红。
  判据改为"`crate::pipeline` **且前面不是 `$`**"，并加匹配器单测
  （`pipeline_matcher_ignores_dollar_crate_only`）防止反向修成"永远不报"。
- 证据（2026-09-23 本机）：`cargo test -p isa-host-demo` = 生成期自测 **9 passed** +
  宿主用例 **5 passed**；生成物文本级断言（0 处 `crate::`、0 处 `forge_codegen`、带
  lint 门闩与 `__spec_tests`）；`fmt --check`、`clippy -D warnings`、`forge-isa-dsl`
  全套测试、`forge-codegen` 27 个测试二进制、三架构 JIT 矩阵、release check、`cargo doc`
  与全量 workspace 测试全绿；改谱后 build script 重跑（生成物 mtime 变化、文件名与内容哈希
  稳定）也已实测。
- **CI 实测（2026-09-23）**：`d16421d` 的 GitHub Actions run **179** = **11 项检查 10 绿**。
  唯一红的是 `forge-rustc (e2e, Windows)`——它与上一提交 `a1113c5` 的 run 178 是**同一个
  job、同一个失败步骤**（`Run e2e (stage A + M4 parallel)`），属本仓已记录的环境性 flaky 面
  （`docs/archive/forge-rustc-vec_push-plan.md` §9.5 的 vec 族 CI AV），与本轮改动无关。
  **上面那条守卫假阳性由此得到反向印证**：run 178 里 `Test (Linux)`（"Test remaining
  workspace"）、`Test (macOS)`、`Test (Windows)`、`Coverage` **四项红的都是
  `forge-isa-runtime` 的这条测试**（V1b 把宏搬进 runtime 时引入），V2 修掉后 run 179 四项全绿。

- **V3c 已落地（2026-09-23，第 5 种向量形态 + 往返清单迁移）**：

- 新形态 **`{asm}` 闭环向量**：只断言 `assemble → encode → decode → encode` 字节稳定 +
  `disassemble` 幂等（不比黄金字节）。发射在 `spec::gen_vector_tests` 的新分支；
  `validate_vectors` 无需改动（"至少给 `asm` 或 `bytes`"已覆盖）。文本歧义的指令也安全。
- 迁移（脚本 `target/migrate_roundtrip_v3c*.py`，严格匹配"纯 asm 清单"才动）：
  riscv64 67 条（`decode_roundtrip_all` 54 + `assemble_disassemble_roundtrip` 13）、
  x86 36 条（`assemble_disassemble_roundtrip`）、arm64 11 条（`decode_roundtrip_bytes` 9 +
  一条单行内联清单 2）。x86 的 `decode_encode_byte_roundtrip_all` 遍历的是**程序化构造**的
  `all_insts()`（不是数据清单）⇒ 按口径留在 Rust。
- **账目**：三份发行谱共 **361 条向量**（x86 138 / riscv64 134 / arm64 89）；
  `cargo test -p forge-codegen --lib` **1150 → 1264 passed**（+114 = 67+36+11，逐条对上）；
  三个测试文件 **1832 → 1225 行（−607，−33.1%）**：x86 1159→881、riscv64 389→192、
  arm64 284→152。三谱 `lint` 仍全部零结论。
- **未达 −≥50% 的原因（如实）**：剩下的是别名等价断言、`disassemble_known_texts` 这类
  "文本 → 期望文本"断言（需要新形态）、以及集成/ABI/JIT 断言。要再往下压需要
  `{bytes, text = "期望文本"}` 形态（V3d，按度量决定是否值得）。

**V3d 已落地（2026-09-24，谱内派生枚举器：`−33.1% → −69.6%`）**：

- **度量先行**（这是选它的理由）：三个 ISA 测试文件剩下的 1225 行里，x86 `x86_tests.rs`
  的 **650 行是手抄的 `all_insts()`**（全指令 `Inst` 构造清单，供 `decode → encode` 往返），
  另 70 行是"规范指令"小清单；而"文本 → 期望文本"类断言全加起来只有 ~50 行。⇒ **`{bytes,
  text}` 形态的收益上限 ≈ 50 行**，派生枚举器的收益是它的 10 倍以上，因此先做后者；文本形态
  降级为"将来确实需要时再说"（本计划不再把它当 V3 的收尾项）。
- **实现**：`gen_spec_tests` 里新抽 `sample_operands`（操作数取值 + 字段原样断言 + imm 槽 +
  内存槽的类），生成期自测与**新枚举器**共用同一份取值规则——两处各写一遍必然漂移。
  新 `gen_all_insts` 按谱发射 `pub(crate) fn all_insts() -> Vec<(&'static str, Inst)>`
  （`#[cfg(test)]` 下，宿主成品零成本）+ `SPEC_INSTS`（指令名清单，覆盖清点用）：
  每条指令 × 宽度视图一条 + 每个 imm 槽 `lo`/`hi` + 每个 mem 槽 `disp=8`/`disp=-8`/
  `index+scale=4`（自测基线只用 `disp=0`，手抄清单里那些 `[RAX+8]`/`[RAX+RBX*4]` 由这三条替代）。
- **实测**（2026-09-24）：枚举器条目 **x86 602 / riscv64 327 / arm64 332**（远超指令总数
  197/116/104）；新守卫 `src/isa_roundtrip_guard.rs` 让**全部**条目跑
  `encode → decode → encode` 字节闭环 + 解码吃满 + 覆盖清点（`SPEC_INSTS` 每条都要出现）。
  `cargo test -p forge-codegen --lib` **1264 → 1265 passed**。
- **删掉的**：`tests/x86_tests.rs` 的 `all_insts()` + `decode_encode_byte_roundtrip_all`
  （650 行 → 6 行指针注释）；**保留**各 ISA 的"规范指令 `decode(encode(x)) == x`"小清单
  （别名撞车按声明序首匹配，该断言在派生列表上本就不成立）与类表/ABI 断言。
- **行数账目**：x86 880 → 216、riscv64 190 → 190、arm64 151 → 151（后两者本轮不变）；
  三文件合计 **1225 → 557 行**，相对 V3 前的 1832 行 = **−69.6%**（原目标 −≥50% 达成）。
  剩余 557 行的构成：别名/规范实例小清单（`decode_identity_canonical` 等）、ISA 数据查询
  （类表）、ABI/JIT 集成断言——**都不是"手抄可生成的数据"**。

**V6b 已落地（2026-09-23，`validate --strict-overlap`：先量化、后定档）**：

- 新判定 `pred::overlaps(a, b)`（与 `subsumes` 同一套判定域机器）：`Any` 与任何域相交；
  `Conj` 只在**共有属性**的区间交集为空时判"不相交"；任一侧 `Opaque`（含 `or`/`not`）⇒ 不报。
  语义自检在 `pred::tests::overlaps_relates_to_subsumes`（包含 ⇒ 相交、互斥区间不相交、
  只约束不同属性 ⇒ 相交）。
- 新校验档 `ValidateOpts { strict_overlap }`（**默认 false**，历史行为逐字节不变）+
  新诊断码 **`DSL-OVERLAP`**（独立码，不与 `DSL-LOWER` 混）+ CLI `validate --strict-overlap`；
  报的是"同 op 两条规则取值域相交、互不包含 ⇒ 裁决序里前者先命中"。
- **量化结论（判据原文就是"先量化噪音"）**：三份发行谱 **61 条**（x86 32 / arm64 8 / riscv64 21），
  抽查**全部是故意的"特化 + 兜底"**（例：riscv `Iadd` 的 `{rs1_width=32}` + 无 `when` 通用规则；
  x86 `Load` 的 32 位特化 + 通用）。⇒ **CI 不开这个档**（开了等于把 61 条合法写法变错误），
  它作为**评审清单**保留：想加 whitelist 机制的成本 > 收益，除非将来出现"when 写窄"的真事故。
- **清单快照**：`crates/frontend/forge-isa-dsl/tests/strict_overlap.rs` 钉死三谱的条数
  （32/8/21）并断言**默认档零结论**——数字一变就是有人改了 lowering 的取值域形状，必须人工复核
  后同步快照与本节结论。

**V6a 已落地（2026-09-23，生成物确定性守卫）**：

- 新集成测试 `crates/frontend/forge-isa-dsl/tests/determinism.rs`：同参数展开**两次**断言
  **token 文本逐字节相同**，并断言文件名恒定（同参数同名、`spec_tests` 变体不同名——
  S10d 的不变量）；覆盖三份发行谱、7 个可独立展开的夹具（含 `include` 多文件谱）与
  `parts = ["encode"]` 变体。实测 **3 条用例全绿**（1.6 s）。
- 动机：生成器里"按名字查表"的路径很多（位域、模板展开、`vary` 行、寄存器组），一旦某张表
  换成 `HashMap` 的迭代序、或引入时间戳/指针地址，生成物就会在两次构建之间抖动——后果是
  缓存失效（每轮重编）、"我这边能编过、CI 编不过"，而 `cargo test` 仍可能全绿。
- **V6b（下一步）**：`validate --strict-overlap` / `--warn-unreachable`——默认档先量化噪音再定
  （含 `or`/`not` 的 Opaque 边界），借 SLEIGH/InSPECtor 的"检查默认关会真出 bug"教训，
  把新诊断清单与误报评估入库。

**V5 已落地（2026-09-24，参数化变体：只读投影 MVP）**：

- **唯一判定**：`dsl::model::variants_keep(gate, params)`（六处声明共用——`[[instructions]]`、
  `[[templates]].body`/`rows`、`[spill.*]`、`[[pseudo]]`、
  `[[pattern]]` 都能标 `only_variants`；`gate` 里没提到的参数不构成排除）。
- **投影顺序**（`validate::apply_variants`，跑在 `validate_all` **之前**）：校验参数
  （未声明/越界 ⇒ `DSL-META`）→ 过滤六处声明 → **连带丢 lowering**（规则行首点了"投影前
  存在、投影后消失"的指令/`ref`；这条依赖可推断，不算作者负担）→ `{参数名}` 文本替换。
  报告结构 `Projection { params, dropped_insts, dropped_decls, inst_count, lowering_count }`
  投影成公开的 `report::Projection`，CLI 在 `insts --params` 第一行打印、`--json` 里给 `projection`。
- **fail-closed 的三条边界**（都不给静默通道）：① 其余节（spill/emit/pseudo/pattern）引用了被
  投影掉的声明却**没标** `only_variants` ⇒ 报"未知指令引用"，点名补 `only_variants` 或自己写一份；
  ② 模板里留着参数占位符却没传值 ⇒ 报错并给两种传法（默认档不许留占位符——否则生成的汇编里
  会打印字面 `{width}`）；③ 裸文本入口带 `include`/`[[override]]` 照旧报错（V5 不改这条）。
- **riscv64 实测账目**：`--params xlen=32` ⇒ **116 → 104** 条指令（丢 `LD`/`SD` + 10 条 W 族：
  `ADDW`/`SUBW`/`MULW`/`DIVW`/`DIVUW`/`REMW`/`REMUW`/`SLLW`/`SRLW`/`SRAW`）、**110 → 96** 条
  lowering（连带 14 条）、逐节 `[spill.GPR]` 1 项（v20 A4 起序/尾声不再由谱写，投影账目少 2 项）；
  默认档仍是 116/110（**投影纯 opt-in**）。守卫 `crates/frontend/forge-isa-dsl/tests/variants.rs`
  6 条（默认档零投影 / 未声明与越界报错 / 账目快照 / 级联不多丢 / 只对传了的参数生效 / 替换语义）。
- **生成期**：宏参数 `params = { xlen = 32 }` + 参数进 `generated_file_name` 哈希（同谱两变体
  落不同文件，`gen_file.rs` 单测钉住）；`forge-isa` CLI `validate`/`insts` 支持 `--params`。
- **没做的（如实，别当已做）**：`explain` 显示参数生效点；`vary` 从 lowering 下沉到
  `[[templates]]`；**与独立 RV32 表或 QEMU 32 位用例对拍**——因此 G4 只算"投影机制 + 依赖面
  可视化"这一半，另一半（变体后端可运行）不在 MVP 内：投影**不注册**后端，且本谱没写 LW/SW
  版帧件，RV32 投影的 `[spill]`/`[emit]` 是空的。
- **顺带说明（含一处自我更正）**：本轮把 `report::validate_file_opts` / `validate_opts` 的第二
  参数从 `bool` 换成 `&RunOpts`（`strict_overlap` 成为它的一位，与新的 `params` 同处），
  `tests/strict_overlap.rs` 的调用点随之同步。**更正**：一度把这里的编译错误当作"V6b 遗留的
  坏测试"，核对 `68e3a92` 后确认当时签名是 `(path, strict_overlap: bool)`、那个测试是可编译的
  ——错误由本轮重构引入并当场修掉，V6b 的清单快照此前确实在跑（66 行的守卫）。

**V4b 已落地（2026-09-23，第三条规则：未用位域）**：`LINT-UNUSED-BITFIELD`——位域名在整份谱里
  **只出现在声明处**即报。判据故意用**文本标识符计数**（按标识符边界，`imm1` 不会命中 `imm12`）
  而不是"遍历模型找引用点"：引用形态太多（form 的 `operand_fields`、指令/模板 `fields`、
  编码键 `imm = "imm12"`、asm 占位符…），枚举必然漏、漏了就成误报；代价只是"注释里提到也算
  引用"（漏报，可接受）。
  **实测真阳性**：arm64 的 `p6 = { offset = 26, width = 6 }`（LDP/STP 顶层常量）只出现在声明处
  → 删掉（`cargo test -p forge-codegen --lib` 仍 **1150 passed**）。删后三谱再次全部干净。
  已知近似：位域的行锚定走 `DeclIndex::anchor` 按名字找行，`p6` 是 `op6` 的子串，报出的行会落在
  同一节的邻近行上（消息里始终带位域名，不影响可操作性）。

- **V4c（余下）**：可合并为 `vary` 的族（只建议）、**未指定位**（"字里没有任何位域覆盖的位"——
  x86 的 prefix/REX/ModRM 本就不走位域表，按表判必成误报；定宽 ISA 里 reserved 位也常常故意不声明，
  因此这条**先不做**，等有"忘了声明某个位域"的真事故再说）。

**V4d 已落地（2026-09-24，lint 收尾两条 opt-in 评审清单）**：

- **`LINT-UNASSIGNED-BITS`（`lint --bits`）**：逐指令算"生效字段视图"覆盖不到的位段
  （`used_bit_ranges` 与重叠规则共用同一份视图判定）。**只对 `kind = "fixed"` 判**——
  变长 ISA 的前缀/REX/ModRM/VEX 由编码器发射、不在位域表里建模，按表判必成误报；
  全字常量（`opcode_field = "word"`）自动无缺口。
  **实测 + 逐条核对**：x86 **0**（整条规则跳过）、riscv64 **3**、arm64 **67**。
  arm64 的 67 条全是保留位（抽查 `B.cond` 的固定 0 位 `[4,5)`、`BR`/`RET` 的
  `[0,5)`+`[10,16)`、`LDUR` 族的 `[10,12)`+`[21,24)`，都对得上参考编码）；riscv 的 3 条是
  `NOP`/`ECALL`/`EBREAK` 的固定位型（故意只声明 `opcode`，语义上是固定字而非带保留位的指令字）。
  ⇒ **不是谱缺陷** ⇒ 保持 opt-in 评审清单（清单快照 `unassigned_bits_inventory`）。
- **真阳性（已修谱，逐字节不变）**：riscv64 的 AMO/LR/SC 四条模板体把 RV64A 的 `aq`/`rl`
  两位留在"未指定位"里（谱注释提过、谱里没声明）⇒ 显式声明 `aq`/`rl` 两个位域并在四条模板体
  写 0：`--bits` 的 riscv 条目 **11 → 3**，`cargo test -p forge-codegen --lib` 仍 **1265 passed**。
  价值：把"这两位固定为 0"从注释变成谱里的数据，将来支持 acquire/release 只改 lowering 取值。
- **`LINT-VARY-CANDIDATE`（`lint --suggest`，只建议）**：同一 op 的多条规则**发射形状相同**
  （逐行归一：助记符 → `_`，数字/寄存器/`{占位符}` → 通配；形状 = 换行拼起来的文本）⇒ 可用一条
  `vary = { attr = [...], name = [...] }` 合并。实测同形状组：x86 **55** / riscv64 **22** /
  arm64 **7**。**默认关**：合并是风格取舍（有的谱故意写开、便于各自演进），建议不进门槛
  （清单快照 `vary_candidate_inventory`）。
- **V4 至此收口**（八码）：默认档 4 条 + `--ops` 1 条 + opt-in 3 条；`--warn-unreachable` 与
  死规则重叠、不做；模板行键"未被引用"不做（行键就是指令字段，笔误已被 `deny_unknown_fields`
  在解析期拦住）。

**V4c 已落地（2026-09-24，三条规则：位域重叠 / 能力缺口 / 未引用 `ref`）**：

- `LINT-BITFIELD-OVERLAP`（默认档）：**逐指令视图**判重叠——视图 = form 预设 ⊕ 指令级覆盖
  （`EncKeys::over`，与生成器同一份判定）+ 指令 `fields` 的键 + `[conventions.modrm]` 的两个
  字段（仅当该指令真的用 ModRM）。按整张表判是错的：riscv 的 `shamt5`/`shamt6`、
  `funct5`/`funct6`/`funct7`、arm64 的 `op6`+`imm26`、两边的 `word`（全字常量）都是"同一批位的
  多种解释"，只要不在同一条指令里共存就合法。消息给出双方区间，便于直接改 TOML。
  **实测真阳性 4 条**：arm64 `STPX`/`LDPX`/`STPW`/`LDPW` 的 `idx3 = { offset = 22, width = 3 }`
  与 `op8 = { offset = 24, width = 8 }` 在 bit24 上重叠——`idx3` 的 bit24 与 `op8` 常量重复写
  同一位，两者取值恰好一致（4/5 的 bit24 都是 1，0xA9/0x29 的 bit24 也是 1）所以黄金字节没暴露。
  修法（**行为逐字节不变**）：声明改成 `idx2 = { offset = 22, width = 2 }`，四条指令的
  `fields` 由 4/5 改成 0/1（bit24 交给 `op8` 常量）。证据：`cargo test -p forge-codegen --lib`
  仍 **1264 passed**（含 89 条 arm64 向量）。
- `LINT-OP-GAP` + 覆盖率口径（`lint --ops <宿主 op 表.toml>`）：口径 = §10.3 的三类分开，
  **实测与 §10.3 逐数字一致**（x86 `100/6/8/3`、riscv64 `61/6/8/42`、arm64 `8/6/8/95`，
  x86 的三条真缺口 = `AddrSpaceCast`/`Resume`/`VaArg`）。宿主 op 表是**宿主自己的数据**
  （`crates/foundation/forge-ir/ops.toml`，116 条 `[[op]]`），DSL 侧不留第二份会漂移的清单；
  `host_ops_from_toml` 只读 `name`。`--ops` 下**只把真缺口报成结论**，另打印一行覆盖率。
  守卫 `tests/lint_shipped.rs::op_gap_matches_section_10_3`。
  **2026-10-01 更新**：宿主管线一列由 7 变 8——`VaStart`（变参 V2 的被调方取值 op，2026-09-30
  进 `ops.toml`）与 `Bitcast`/`Call`/… 同属"谱里没有 `[[lowering]]` 但不是缺口"，只是成因不同：
  它由**生成器按能力角色**发（`roles = ["frame_addr"]`），不是宿主管线直查。三谱的覆盖数与
  真缺口数**不变**（`VaStart` 原先落在"真缺口"里，现在换个桶）。
- `LINT-REF-UNUSED`（**opt-in** `lint --refs`）：`ref` 声明了却没有**任何**
  lowering/pattern/emit/pseudo/spill 模板行首引用它（`validate::inst_head_ref` 与校验同一取法，
  含 `@名字` 形态）。**默认关**：实测三谱 28 条（arm64 27 条 = 该谱只有 8 条 lowering，这些
  短名是给还没写的整数 lowering 预留的多态名；x86 1 条 `vmovups` 疑似残留），"预留 vs 残留"
  只有作者能判 ⇒ 只钉数字（`unreferenced_ref_inventory`），不进零结论门槛。
- 守卫新增两条"守卫本身有效"的变异用例：注入"两个字段抢同一批位"的指令必须报重叠；
  未引用槽的旧用例保留。默认档三谱仍**零结论**（新规则没有制造误报）。

**V4a 已落地（2026-09-23，两条零误报规则 + CLI）**：

- 新模块 `forge-isa-dsl::lint`（入口 `lint_source(&str) -> Result<Vec<DiagLine>, Vec<DiagLine>>`，
  校验不过时直接返回诊断）+ CLI `forge-isa lint <谱>... [--json]`（退出码与 `validate` 一致：
  0 干净 / 1 有结论或诊断 / 2 用法错误；多文件谱先按 `validate` 口径报诊断，体检跑在**合并文稿**上）。
- 规则（只报"写了却用不上"，锚到 TOML 行列）：
  `LINT-UNUSED-SLOT`（槽没被任何 `ops` 引用）、`LINT-UNUSED-FORM`（form 没被任何指令/模板
  `body.form` 引用）。
- **不重复解析期已经拦住的**：模板行键笔误（`typo_key = 1`）在 `TemplateRow` 的
  `deny_unknown_fields` 下就是硬错误——原本设计的第三条规则写完即删（教训留在模块头注释里）。
- **零误报实测（这是 V4 的硬判据）**：三份发行谱初跑 ⇒ arm64/riscv64 **干净**，
  x86 报 1 条 `[[operand_slots]] #1 ('gpr32')`；人工核对（`grep gpr32` 只有声明与一处注释）
  判为**真阳性** → 删掉该死槽（`cargo test -p forge-codegen --lib` 仍 **1150 passed**，
  零行为变化；顺带把那句被错放的 8 位 REX 注释移回 `gpr1` 槽上）。删后三谱全部干净。
  守卫 `crates/frontend/forge-isa-dsl/tests/lint_shipped.rs`：三谱必须**零结论** +
  "给 arm64 追加一个死槽必须报出来"（证明守卫本身有效）。
- **V4b（下一步）**：位域未使用 / 重叠（要按 form+指令视图判定，否则 riscv 的
  `shamt5`/`shamt6`、`funct5`/`funct7`、`word` 这类"同一字位的多种解释"全是误报）、
  `ref` 未被引用、可合并为 `vary` 的族（只建议）、**能力缺口三类分开报**
  （终结指令 / 宿主管线 / 真缺口，口径见 §10.3）。

**V3a 已落地（2026-09-23，riscv64 试点 + CLI）**：

- **谱内 `[[vectors]]`（四种形态）**：`{asm, bytes}` 正向（`assemble → encode` 逐字节相等，
  `decode` 必须吃满且再编码一致）、`{asm, error = "<子串>"}` 汇编/编码负向、
  `{bytes, error = "DECODE"[, partial]}` 解码负向（`partial` 钉 `decode_partial` 的消费量、
  允许**截断输入**）、`{bytes}` 解码正向。形态校验在 `validate_vectors`（缺 asm/bytes、
  正负同给、定宽字长不符、字节越界、`partial` 用错、重复、空子串都报错）；用例发射在
  `spec::gen_vector_tests`，名字 `spec_vector_<下标>`（与谱里顺序一一对应），条数进
  `SPEC_VECTORS`。
- **riscv64 全量迁移**：三张 Rust oracle 表（`golden_gpr_spec_bytes` /
  `f_inst_spec_bytes`（`r_type(...)` 期望值按同一 R 型布局落成字面量）/ `s_type_spec_bytes`）
  **62 条**进 `isa/riscv64.toml`，另加 5 条负向/解码向量（共 67）。迁移前后规范化
  （`asm|b0,b1,…` 排序）**sha256 相同**：`fffd0549ca3cfe6c5b4705fa49d949e25c042a8ca67511b4ecad9d2b4bc53a94`
  （脚本 `target/migrate_riscv_vectors.py`：从 `git show HEAD:` 抽 + 写 TOML + 回读逐条比对）。
- **实测**：`cargo test -p forge-codegen --lib` **903 → 970 passed**（riscv 单谱 295，其中 67 向量）。
  手写测试行数：`riscv64_tests.rs` **389 → 287 行**（−102）。三 ISA 的总账在 V3b。
- **新 CLI `forge-isa test <谱> [--json]`**：给任意谱现搭一个**零宿主** crate
  （`[dependencies] forge-isa-runtime` + `[build-dependencies] forge-isa-dsl`，
  `parts = ["encode","decode","asm"]`、`spec_tests = true`），`cargo test --offline` 直接跑
  生成物里的 `__spec_tests`。实现细节：独立 `CARGO_TARGET_DIR`（`target/isa-test-target`，
  避免与正在跑的 cargo 抢锁）、cargo 输出落文件再回读（不接管道）、谱路径走
  `FORGE_ISA_SPEC` 环境变量、`canonicalize` 的 `\\?\` 前缀必须**剥掉**（否则 TOML 路径依赖
  报 `invalid path url`）。实测：riscv64 `--json` ⇒ `{"vectors":67,…,"passed":295,"failed":0,"ok":true}`；
  x86 ⇒ 447 passed（尚无向量）。端到端用例默认跳过，`FORGE_ISA_TEST_E2E=1` 打开（本机 31 s）。
- **顺手抓到并修掉一个真缺陷**（V2 的 demo 谱没有伪指令，所以没暴露）：
  `parts` 只开 `asm`、不开 `tm` 时，`assemble` 引用的 `__pseudo_expand`（`[[pseudo]]` 展开）
  只在 `tm` 部件的 `gen_assembler` 里发射 ⇒ 带 `[[pseudo]]` 的谱（riscv 的 `li`）
  在 asm-only 宿主上**编译不过**（`E0425: cannot find function __pseudo_expand`）。
  修法：`asm && !tm` 时在 `codegen/mod.rs` 补发 `gen_pseudo_helpers`（`tm` 在时不发，避免重复定义）。
- **守卫**：`crates/frontend/forge-isa-dsl/tests/vectors.rs`（4 条：四形态生成形状 +
  10 个形态反例 + 合法形态 + 无向量谱照常）；schema 三方针同步
  （`src/schema.rs` ↔ `dsl/model.rs::Vector` ↔ `docs/reference/isa-dsl.md` 键表 +
  `isa-dsl.schema.json` 重新生成）。
- **V3b 已落地（2026-09-23，x86/arm64 迁移）**：
  - x86：7 张 oracle 表（`golden_gpr_spec_bytes` / `r_forms_spec_bytes` /
    `control_flow_spec_bytes` / `sse_spec_bytes` / `mem_spec_bytes` /
    `family_sse_spec_bytes` / `vex_spec_bytes`）**102 条**迁入 `isa/x86.toml`
    （含 4 条多行写法条目），7 个函数整体删除（避免"空表跑 0 次"的假测试）；
    sha256 `f971c06fb3c673a4694c583e26a1a50810f4284b7250084dd813d4d84b737e79`（前后相同）；
  - arm64：**78 条** `assert_eq!(enc("…"), word_le(0x…))` 迁入 `isa/arm64.toml`
    （字节按小端从 u32 还原），别名等价断言（`csel … hs` = `cs`、`b.hs` = `b.cs`）留在 Rust；
    sha256 `c32e562ba12a9590126b051f4efcf0e801245fad9d2d368ae43fdc8072054491`（前后相同）；
  - **校验账目**：`cargo test -p forge-codegen --lib` **903 → 1150 passed**
    = 903 基线 + 67(riscv) + 102(x86) + 78(arm64) —— 逐条对得上；
    三份谱 `forge-isa validate` 全 OK；`forge-isa test`：x86 `{vectors:102, passed:549}`
    / arm64 `{vectors:78, passed:267}` / riscv64 `{vectors:67, passed:295}`，均 `failed:0`。
  - **行数账目**（三个测试文件，`(Get-Content <file>).Count` 口径）：`x86_tests.rs`
    1159 → 933（−226）、`arm64_tests.rs` 284 → 184（−100）、`riscv64_tests.rs`
    389 → 287（−102）：合计 **1832 → 1404（−428 行，−23.4%）**。
  - ⚠️ **未达"−≥50%"**（判据原话）：迁走的是"黄金字节表"，剩下的行数是
    **别名等价断言 + decode/往返断言 + 集成/ABI/JIT 断言**——向量四形态表达不了
    （需要"只给 asm 的闭环向量"与"字节→文本"形态）。下一步（V3c，按度量决定）：
    给向量加 `{asm}`（只断言闭环）与 `{bytes, asm = "期望文本"}`（解码→文本）两种形态，
    再迁 `encoder_fuzz_tests.rs` 的 30 行种子字节（直接是 `{bytes}` 解码正向向量）与
    `decoder_smoke.rs` 的 20 条 `assert_eq!(b, vec![…])`。
- **顺带修掉 V3a 的一条过严规则**（由 x86 原表触发）：原先"完全相同的向量重复出现即报错"，
  但 x86 谱里有一条**故意的**重复（`mov RAX, RBX` 两种编码合并后逐字节相同，原表注明"真重复"）。
  判据改为**冲突才算错**：同一条 `asm` 给出两种期望字节 → 报错；完全相同的重复允许。

**V1b 早期方案（`pipeline = <路径>` 宏参数——已放弃，保留反例）**：原计划让宿主在生成期把
管线类型路径交给生成物。落地失败：宿主给的路径会先被**固定根改写**
（`crate::…` → `forge_isa_runtime::…`）改掉，占位替换不生效、报 E0433；三次尝试均失败后
改为**运行时注册表**方案（即上面落地的形态）——生成物里不留任何宿主路径，该参数自然不需要。
下面这份清单是当时的记录，**不要照着做**：

1. `gen_file.rs`：`RawArgs.krate` → `pipeline: Option<syn::Path>`（键名 `pipeline`，错误消息与
   `generated_file_name` 的参数哈希同步改；`krate` 从支持列表里删掉=破坏性）。
2. `lib.rs`：`ExpandOptions.krate` → `pipeline: Option<String>`；`expand_file`/`expand_source`/
   `expand_loaded` 的 `krate` 形参换成 `pipeline: Option<&TokenStream>`；
   **`rewrite_path_roots(ts, krate)` 换成固定根改写 `rewrite_runtime_roots(ts)`**：
   `crate` → `forge_isa_runtime`、`forge_ir` → `forge_isa_runtime::ir`；两条单测随之改名
   （`rewrite_*_rewrites_only_path_roots` / `rewrites_forge_ir`）。
3. `dsl/codegen/mod.rs`：`generate_with_parts(model, spec_tests, parts)` 增第三个参数
   `pipeline: Option<&TokenStream>`，透传给 integration。
4. `dsl/codegen/integration.rs:867`：`crate::impl_erased_target_machine!(TargetMachine);` →
   `forge_isa_runtime::impl_erased_target_machine!(TargetMachine, #pipeline);`
   （`parts` 含 `tm` 而 `pipeline` 缺失 ⇒ **生成期报错**，消息给出 `pipeline = <宿主管线路径>` 的写法；
   `parts` 不含 `tm` 时该参数不需要）。
5. 宏搬到 runtime：`crates/backend/forge-codegen/src/erased_macro.rs` →
   `crates/foundation/forge-isa-runtime/src/erased.rs`，宏签名改成
   `($tm:ty, $pipeline:path)`，体内 `<$pipeline>::new(self.clone()).compile_raw(func)`；
   codegen 侧如需保留旧名可 `pub use forge_isa_runtime::impl_erased_target_machine;`。
6. 14 处调用点加参数：3 个发行后端用 `pipeline = crate::pipeline::compiler::FunctionCompiler`；
   `tests/common/mod.rs`(8) 与 `tests/spec_tests.rs`(3) 用
   `pipeline = forge_codegen::pipeline::compiler::FunctionCompiler`（`krate` 一律删除）；
   只生成 `encode/decode/asm` 的调用点（如 `include_tests` 的编码器变体）不写该参数。
7. 文档：`docs/reference/isa-dsl.md`（参数表 + 「宿主接入」+「生成代码依赖的运行面」改指
   `forge_isa_runtime`）、`docs/guides/isa-dsl-tutorial.md`、`CLAUDE.md`（Architecture Rules 1/3/4
   与 Testing Notes）、`CHANGELOG.md`（破坏性：`krate` 删除、运行面迁移）、本计划进度。
8. 门禁：`cargo test -p forge-isa-dsl -p forge-isa -p forge-dsl`、`cargo test -p forge-codegen`
   （27 二进制）、三架构 JIT 矩阵、`clippy -D warnings`、`fmt`、`cargo doc`、workspace 测试。

## 6. 迁移与文档落地

**v18 退役（已完成于 2026-09-23，D0）**：`docs/plans/forge-dsl-v18-plan.md` →
`docs/archive/forge-dsl-v18-plan.md`（加 ARCHIVED 头 + 指向本文）；`git grep -n forge-dsl-v18-plan`
全量更新为归档路径（9 个文件 14 处）；`docs/README.md` 的 plans 表行移入 archive 表并新增本文行。

**每片必做的文档动作**：

1. **三方针守卫**（新增/改动键时）：`src/schema.rs` ↔ `dsl/model.rs` ↔ `docs/reference/isa-dsl.md`
   键速查表（`TABLE_BEGIN/END` 区段）↔ 签入的 `isa-dsl.schema.json`
   （`cargo run -p forge-isa -- schema --out isa-dsl.schema.json`）。
2. `docs/reference/isa-dsl.md`：新键小节 + 与 v18 的差异；`docs/reference/isa-dsl-errors.md`：新错误码。
3. `CLAUDE.md`：**只写已落地的事实**——文档地图随本文移动；Architecture Rules 与 Testing Notes
   在对应切片真正落地后才改（避免文档领先于代码）。
4. `CHANGELOG.md`：用户可见/破坏性变更（`krate` 删除、runtime crate、向量迁移）写成
   `[Unreleased]` 条目，含迁移三步。
5. `docs/performance/bench_baseline.md`：V0 基线与每片 A/B 数字（含"未做/不做"的判定与理由）。

## 7. 边缘情况与失败模式

| 风险 | 处置 |
| --- | --- |
| 拆 runtime 漏项（生成物引用到未迁类型）→ 三后端同时炸 | 用 V0 的"运行面清单"驱动迁移；先把 `machine→pipeline` 三处改完再搬文件；每步跑全套门禁 |
| 守卫路径假设失效：`spec_coverage_guard`（钉总数 + 按 `lib.rs` 首个 `#[cfg(test)]` 截断）、`no_hardcoded_widths`、`library_surface` | 逐条重指；`library_surface` 改为钉"runtime crate 不含 demo 谱/不含 arch"；验证"条目必须被命中"仍有效 |
| 生成物改名/迁移留下 OUT_DIR 孤儿文件、RA 需重载一次（S10d 已知） | 写进 `docs/guides/rust-analyzer-notes.md`；不自动清理（无害） |
| `[[vectors]]` 迁移悄悄改语义 | 迁移脚本 dump 迁移前 Rust 黄金表 → 与谱内向量逐条 sha256 比对；负向向量必须带错误码 |
| V5 变体放大构建/守卫乘数（×2 变体 = 生成物/注册表/矩阵/覆盖登记翻倍） | MVP 只做"只读投影（不注册 tm）"；`params` 纳入生成物命名哈希；覆盖登记显式列期望值，禁止静默 skip |
| `--strict-overlap` 误报（判定域为闭区间近似，`or`/`not` 记 Opaque） | 先只统计不阻断；误报数字入库后再决定默认档 |
| 删除 `krate` 的影响面被低估 | 落地前 `git grep -n krate` 全量列清单逐处迁移；参数表同步 |
| 宿主环境抖动（`link.exe` 0xC0000409、RA 读到中间态） | 门禁串行 `-j 1`；失败单点重试并如实记录，不当作代码缺陷 |

## 8. 显式假设

1. **允许破坏性更新、不做兼容层**：`krate`、`rewrite_path_roots`、`forge-codegen` 作为生成物运行面
   的角色都可删。
2. **不引入新第三方依赖**：`lint`/`test` 续用手写参数解析与手写 JSON；LSP 单独立项。
3. **不做形式化**：只借"权威语义 + 差分对拍"；riscv 侧继续用 QEMU 真执行当 oracle，x86/arm64 只测
   不变量（不假装有 oracle）。
4. **`forge-codegen` 继续是整机管线**（JIT/regalloc/emission/三后端），只把生成物运行面拆出去；
   Assembler↔JIT 的环通过 runtime 的 `Pipeline` trait 钩子解开。
5. **发行 ISA + 6 个夹具是验收载体**：任何改动都要在 x86/riscv64/arm64 上全绿（含 930 条生成期规格
   用例与全部黄金字节）。
6. **只借机制、不借语言**（ISLE 术语重写、Sail/ASL 形式化、纯表解释式 lowering 均不做或按度量决定）。

## 9. 验收门禁

```bash
cargo fmt --all -- --check
cargo clippy --workspace --exclude forge-rustc --all-targets --all-features -- -D warnings
cargo test -p forge-isa-dsl -p forge-isa -p forge-dsl
cargo test -p forge-codegen -j 1 -- --test-threads=1
cargo test -p forge-tests --lib jit_matrix_x86
cargo test -p forge-tests --lib jit_matrix_riscv64 -- --test-threads=1 --nocapture
cargo test -p forge-tests --lib jit_matrix_arm64 -- --test-threads=1 --nocapture
cargo check --workspace --exclude forge-rustc --release --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
cargo test --workspace --exclude forge-rustc -j 1 -- --test-threads=1
npx markdownlint-cli2 <改动文档>
```

每片结束：提交（中文 conventional commit，写清实测数字）→ `git push origin-ssh HEAD` →
用 `/commits/<sha>/check-runs?filter=latest` 核验 CI；未跑完不当成功报。

## 10. 附录：v19 S0 基线

> 采集日期 **2026-09-23**，本机（Windows x86_64，nightly-2026-09-05）。脚本：`target/v0_metrics.py`
> （op 覆盖 + 测试规模 + 运行面）、`target/v0_op_gap.py`（缺口原始清单）、临时用例
> `cargo test -p forge-isa-dsl --test zz_v0_metrics -- --nocapture`（规模/耗时，跑完已删）。
> 口径：字节数 = `expand_file` 产出的 token 文本长度（= build script 落盘件正文，v18 S10d 起的紧凑打印）。

### 10.1 生成物规模与生成耗时

| ISA | 全部件 + `spec_tests` | 全部件 | 无 `tm`（enc+dec+asm） | enc+dec | 生成耗时（全部件+spec_tests） |
| --- | ---: | ---: | ---: | ---: | ---: |
| x86 | 1,336,624 | 1,009,125 | 576,413 | 423,292 | 371 ms |
| riscv64 | 722,311 | 508,202 | 237,771 | 127,905 | 184 ms |
| arm64 | 523,816 | 310,437 | 206,101 | 107,080 | 132 ms |

三个发行谱合计 **687 ms**；`forge-codegen` 全量预生成（14 处调用点含夹具变体）在 build script 里
完成，实测改一个被扫描源文件后整个 `cargo check` 只用 2.82 s（见 10.2）。

### 10.2 编译时间分档（`cargo check -p forge-codegen`）

| 场景 | 耗时 |
| --- | ---: |
| 冷（`cargo clean -p forge-codegen` 之后） | **57.0 s** |
| 增量、无改动 | 23.8 s |
| 改一个**被扫描的源文件**（build script 重跑 + 14 份重新生成 + 编 lib） | **2.82 s** |
| 紧随其后（应 fresh） | 0.45 s |

⇒ 生成（含落盘）不是瓶颈（<1 s），冷启动时间由 rustc 解析 1.3 MB 生成物 + 编译 crate 主导；
**无重编循环**（第 4 次 0.45 s 证明）。

### 10.3 能力缺口（116 个 op 分四类 —— 这是 V4 lint 的口径基础）

| ISA | 谱 `[[lowering]]`/`[[pattern]]` 覆盖 | 终结指令（生成的 `lower_terminator` 按 `TermKind` 分派） | 宿主管线处理 | 真缺口 |
| --- | ---: | ---: | ---: | ---: |
| x86 | 100 | 6 | 8 | **3**（`AddrSpaceCast` `Resume` `VaArg`） |
| riscv64 | 61 | 6 | 8 | **42**（浮点/向量/指针转换一整套） |
| arm64 | 8 | 6 | 8 | **95**（几乎全部整数/浮点/内存 op） |

> 上表是 **v19 立项时**的快照（归档值）。**现行口径**以
> `crates/tools/forge-tests/asm/ratchet/pins.txt` 的 `lint.op_gap.*` 为准：
> arm64 在 v27 M6-98（补 `StackAddr`/`Load`/`Store`/`Inttoptr`/`Ptrtoint`）后为
> `13, 6, 9, 90`，M6-99（补 `Icmp`/`Select`/`Sextend`/`Uextend`/`Ireduce`）后为
> `18, 6, 9, 85`，M6-100（补 `Ishl`/`Ushr`/`Sshr`/`Sdiv`/`Udiv`/`Srem`/`Urem`）后为
> `25, 6, 9, 78`，M6-101（补标量浮点：算术/比较/转换/访存）后为 `42, 6, 9, 61`；
> M6-104..M6-115（补窄宽度访存/掩码/陷阱/溢出规则/`GlobalAddr`/`UmulOverflow`/`SmulOverflow`/原子/`Clz`）后为
> `59, 6, 9, 44`；riscv64 为 `67, 6, 9, 36`，x86 为 `100, 6, 9, 3`。
> 2026-11-25：Call／CallIndirect 改为目标声明序列，现行覆盖／终结／宿主管线／真缺口
> 为 x86 `65,7,51,3`、RV32／RV64 `50,7,51,18`、AArch64 `62,7,51,6`。
> 以下 V0 调用归类保留当时的历史含义，不代表现行宿主可替任意目标生成调用。

**V0 的关键发现（纠正了"全体都缺 16 个 op"的粗口径）**：

1. **终结指令不走 `[[lowering]].op`**：生成器为每个 ISA 生成 `lower_terminator`，按 IR 的
   `TermKind`（Return/Jump/Branch/Switch/Invoke）分派；谱里因此根本**没有** `op = "Jmp"`/`"Br"`/
   `"Ret"`，`forge-codegen/src` 里也没有 `Opcode::Jmp`/`Opcode::Br`（零出现）。把
   `Br/Jmp/Ret/Switch/Unreachable/Invoke` 算成"缺口"是**误报**。
2. **7 个 op 由宿主管线直接处理**（`Bitcast`/`Call`/`CallIndirect`/`ExtractValue`/`InsertValue`/
   `GetElementPtr`/`LandingPad`，宿主里有 `Opcode::X` 直查）——也不是谱侧缺口。
3. 真正的缺口只有 **`AddrSpaceCast`/`Resume`/`VaArg`**（宿主与谱都没有）+ 各 ISA 自己没做的
   lowering（riscv 42 / arm64 95，属**谱侧工作量**而非 DSL 缺陷）。
4. 因此 **V4 的 lint 必须把三类分开报**（终结指令 / 宿主管线 / 真缺口），否则一上手就是
   上百条误报。

> **本表已机读化（2026-09-24，V4c）**：`forge-isa lint --ops crates/foundation/forge-ir/ops.toml
> <谱>` 的覆盖率口径就是上面四列，守卫 `crates/frontend/forge-isa-dsl/tests/lint_shipped.rs::
> op_gap_matches_section_10_3` 把 `100/6/8/3`、`61/6/8/42`、`8/6/8/95` 钉成快照——
> 改宿主 op 表或补谱侧 lowering 都会让这个守卫红，必须人工复核后同步本表。
> （宿主管线 7 → 8 的经过见上面 `LINT-OP-GAP` 那条的 2026-10-01 更新。）

### 10.4 生成物的宿主依赖面（V1 的迁移清单）

从最大生成物（`forge_gen_x86_28fd384c3571d4ee.rs`，1,336,872 B）机械抽取：**183 条**不同的
`crate::…` 路径，归约为

- **`machine` 子模块 10 个**（29 条具体路径）：`abi`（`FrameLayout`/`FrameLayoutKind`/`TargetABI`）、
  `assembler`（`AsmError`/`TargetAssembler`）、`decoder`（`DecodeError`/`TargetDecoder`）、
  `disasm`、`encoder`、`frame`、`inst`（`OperandConstraint`）、`isa_info`
  （`IsaCapabilities`/`IsaInfo`/`RegisterClassInfo`）、`lowering`、`pattern`
  （`PatPred`/`PatTerm`/`PatCmp`/`PatternSpec`）、`reg_info`（`TargetRegInfo`/`class_for_type_in_pool`）、
  `reloc_patcher`、`target`（`TargetMachine`）。
- **顶层 9 项**：`AllocResult`、`CodeSink`、`EncodeError`、`IrError`、`Registry`、`RelocKind`、
  `impl_erased_target_machine!`、`pipeline`、`prelude`。

**两处硬耦合（V1 必须先解）**：① 编码器里的重定位写回直接用
`crate::pipeline::emit::LabelRef`；② 大量类型经 `crate::prelude::…` 引用（`EffectKind` 等），
说明 runtime 必须自带 `prelude` 与 `LabelRef`/`CodeSink`/`AllocResult` 这几个数据型。

### 10.5 手写测试规模（V3 迁移对象）

`crates/backend/forge-codegen/tests/*.rs` 合计 **5,683 行 / 626 条断言**；承载黄金字节的主要是
`x86_tests.rs`（1,160 行/22 断言，黄金表是数据）、`arm64_tests.rs`（285/109）、
`riscv64_tests.rs`（390/27）、`integration_tests.rs`（353/49），以及 6 个夹具文件
（`demo*`/`include_tests.rs`，合计 ≈1,120 行）。V3 的目标是"发行 ISA 的黄金字节进谱"，
夹具与集成/ABI/JIT 断言留在 Rust。
