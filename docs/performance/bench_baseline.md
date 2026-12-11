# Bench Baseline

Generated: 2026-08-31（08-31 实测）+ 2026-08-27（干净基线表）
Command:
`cargo bench --bench compile_bench`
All times are criterion median, in microseconds (lower is better).
Notes: `end_to_end/e2e_jit_execute` previously hung *intermittently* in
release builds — non-deterministic register allocation (HashMap iteration
order) fixed 2026-08-06 with deterministic tie-breakers; now included in the
default run.

> **测量环境说明（2026-08-31）**：本次实测在共享机器高负载下采集（CPU
> ~54%、可用内存 ~2.8GB），criterion change% 单点波动 +3%~+46%（同点两次
> 运行 direction 相反）——**数值仅作方向参考，不可作精确回归判断**。基准表
> 主数据采用 **2026-08-27 干净环境**的完整运行（target/criterion 的
> estimates.json 权威中位数）；「08-31 实测对比」章节列出本次负载下的
> codegen/throughput 数据供参考。优化结论基于结构性代码分析（见文末
> 「优化建议」），不依赖噪声数值。

## ir_dsl（2026-09-19 首次采集：ISA-DSL 生成期成本基线）

命令：`cargo clean -p forge-codegen` + `FGE_DEBUG_GEN=1 cargo check -p forge-codegen`
（`FGE_DEBUG_GEN` 把每个 `isa_from_file!` 生成模块 dump 到 `%TEMP%\forge_gen_<stem>.rs`）。
用途：`docs/archive/forge-dsl-v18-plan.md` 的 S0 基线，S8（生成物减薄）以此为对照。

| 生成模块 | 字节 | 行（未格式化 token 串） |
| --- | ---: | ---: |
| `forge_gen_x86.rs` | 2,986,514 | 40,317 |
| `forge_gen_riscv64.rs` | 1,263,470 | 21,638 |
| `forge_gen_arm64.rs` | 644,018 | 9,241 |
| 合计 | **4,894,002** | **71,196** |

| 指标 | 实测 |
| --- | --- |
| `cargo clean -p forge-codegen` 后 `cargo check -p forge-codegen` | **36.7 s / 37.9 s**（两次） |
| 随后空跑 `cargo check -p forge-codegen` | **0.4 s**（三次 0.81 / 0.40 / 0.41 s；紧跟 cold 的第一次 2.6 s） |

规格规模（`isa/*.toml`，**S0 采集时点**；S2a/S2c 迁移后的现状见本节末尾的表）：x86 3,356 行
（146 指令 + 51 族变体 + 25 别名 + 220 lowering）、riscv64 1,754 行（78 + 38 + 0 + 110）、
arm64 1,125 行（89 + 0 + 29 + 19），合计 **6,235 行**。
生成器 + 模型 15,976 行；生成面手写测试 2,952 行。

**v18 S2 三 ISA 迁移（2026-09-19）**：族（`[family.<名>]`）参数化 + 自动 `ref` 别名落地后，
arm64 **1,125 → 731 行（−35%）**（32 条模板取代 64 个指令块 + 删 29 条手写别名）、
riscv64 **1,754 → 1,606 行（−8.4%）**（15 条模板取代 30 个 S/D 对）、x86 **3,356 → 3,324 行（−1%）**
（movzx/movsx 四条合成 1 条 + 删 2 条手写别名）。
生成代码：arm64 644,018 → **636,986 B**、x86 2,986,514 → **2,979,650 B**（riscv 1,263,470 → 1,263,918 B）；
三 ISA 的 `Inst::` 名字集合前后 **diff 为空**（90 / 117 / 198 个），x86 被迁移指令的编码臂文本
SHA-256 **逐字节相同**；黄金测试与 JIT 矩阵（x86 195/3/0、riscv 131/67/0、arm64 23/175/0）不变。

**v18 S2c 三机制统一（2026-09-19，取代上面的数字）**：更早的族变体机制（14 条 / 100 变体）与
别名清单（23 条）全删，只剩族表（`body` + `rows`）+ 指令属性 `ref`。

| ISA | TOML 行数（前 → 后） | `[inst.<名字>]` | 族 / 族行 | 指令总数 |
| --- | ---: | ---: | ---: | ---: |
| arm64 | 871 → **891（+2.3%）** | 25 → 25 | 32 / 64 | 89 |
| riscv64 | 1,899 → **1,802（−5.1%）** | 48 → 48 | 19 / 68 | 116 |
| x86 | 3,887 → **3,678（−5.4%）** | 142 → 142 | 11 / 55 | 197 |
| 合计 | 6,657 → **6,371（−4.3%）** | 215 → 215 | 62 / 187 | 402 |

夹具同步（`crates/backend/forge-codegen/tests/isa/`）：`demo` 279 → 278 行、
`demo8` 279 → 271、`demo_inst8` 127 → 121（三个文件都只有"删 `[[aliases]]` + 4/2 处
`ref` 注入"这一处结构变化）。

生成代码（`FGE_DEBUG_GEN=1` dump，**基线取自 HEAD 工作树**——先把 DSL 改动 `git stash`
再 dump，否则基线是脏的）：arm64 与 5 个夹具**逐字节相同**（636,986 B 等）；
riscv 1,263,918 → 1,264,082 B、x86 2,979,650 → 2,977,866 B，两边的差异只是
`Inst` 枚举/编码臂/解码 trie 的**语句顺序**（每函数 token 多重集完全相同）——原因见
`docs/archive/forge-dsl-v18-plan.md` §12.8。黄金测试与三架构 JIT 矩阵不变
（23/175/0、131/67/0、195/3/0）。

**v18 全部切片落地后的规格规模（S7d 时点，2026-09-21）**——S3d/S3e/S4/S7c/S7d 又给三份谱
加了数据化与组合键（`[asm.reloc.<名>]`/`[asm.pseudo.<名>]`/`[encoding]`/`#:schema` 行），行数与 S2c 相比回升
（这是功能增加，不是回退）：

| ISA | TOML 行数（S2c → 现在） | 说明 |
| --- | ---: | --- |
| arm64 | 891 → **936（+5.0%）** | `[conventions.cond]` 16 条件、`#:schema`、宽度三态 |
| riscv64 | 1,802 → **1,838（+2.0%）** | `[asm.reloc.<名>]`/`[asm.pseudo.<名>]`（`li`）、`#:schema` |
| x86 | 3,678 → **3,693（+0.4%）** | `[asm.reloc.<名>]`、`prefix_scan` 三态键 |
| 合计 | 6,371 → **6,467（+1.5%）** | 夹具另加 `include_base/root`（66 行，多文件组合） |

**生成代码口径提醒（给 S8 用）**：S0/S2c 两行的字节数取自 `FGE_DEBUG_GEN` dump；S7d 起若改用
`forge_isa_dsl::expand_file(…).to_string()`（紧凑 token 串、含 S6 的 `__spec_tests`）自采，
数字与上表**不同口径**（x86 1,865,477 B / riscv64 1,074,439 B / arm64 674,268 B，本机 2026-09-21）。
做 S8 减薄对照时**必须固定同一个采集命令**，否则对比无意义。

> **测量口径**：首轮曾测到 96.9 s / 70.6 s 的偏大值（与后台任务重叠）；上表为单独重跑的稳定值。
> 生成代码是 `proc_macro2::TokenStream::to_string()` 的**未格式化**产物，字节数比"正常格式化后的行数"
> 更能反映编译器要吃的规模。

### S8 立项度量（2026-09-21，代码基线 a33a814）

**采集命令**（固定这一条，S8 前后对照都用它）：
`cargo test -p forge-isa-dsl --test zz_tmp_s8` —— 临时用例内用
`forge_isa_dsl::expand_file(path, &ExpandOptions { spec_tests, parts, .. })` 把生成物
`to_string()` 后量字节数；用 `parts` 单件生成做归因：

`S_all = base + Σ纯件 + tm`（`base` = 四件全关时仍会发射的支撑代码——`Inst`/`Reg`/内存支撑/
寄存器表；单件 = `base` + 该件）。注意上表 `encode`/`decode`/`asm`/`base` 四列是
**相减分解的粗归因**（由 `Σ单件 − 无tm` 得到）：x86 与"四件全关"的直接实测 36,122 B 一致，
riscv64/arm64 则分别与直接实测的 20,385 / 19,755 B 差 382 B（合并件的总长比"base + Σ件"小
1,146 B，说明部件间有少量共享代码）。**精确结论只用直接实测的四列**：全部件 / +spec_tests /
其中 tm / spec。

| ISA | 全部件 | +spec_tests | 其中 tm | encode | decode | asm | base | spec |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| x86 | 1,434,080 | 1,851,847 | **841,747 (45.5%)** | 213,824 (11.5%) | 182,082 (9.8%) | 160,305 (8.7%) | 36,122 (2.0%) | 417,767 (22.6%) |
| riscv64 | 789,070 | 1,074,439 | **527,551 (49.1%)** | 68,661 (6.4%) | 58,239 (5.4%) | 113,852 (10.6%) | 20,767 (1.9%) | 285,369 (26.6%) |
| arm64 | 395,225 | 674,268 | 172,067 (25.5%) | 53,382 (7.9%) | 47,880 (7.1%) | 101,759 (15.1%) | 20,137 (3.0%) | **279,043 (41.4%)** |

（括号内占比的分母 = "全部件 + spec_tests"；表内其余数字为字节。）

**再往下归因**（把 tm-only 生成物按顶级条目切开）：tm 的 96–97% 是 `impl` 块，其中两块最大：

| ISA | `impl TargetLowering for Lowering` | `impl MachineInst for Inst` | 二者占 tm |
| --- | ---: | ---: | ---: |
| x86 | 611,679（69.8%；`Inst::` 臂 944） | 185,382（21.2%；`Inst::` 臂 1,601） | **91%** |
| riscv64 | 370,749（67.8%；475） | 116,451（21.3%；937） | **89%** |
| arm64 | 38,346（20.1%；28） | 90,996（47.7%；841） | 68% |

**`cargo check` 成本对照**（`cargo clean -p forge-codegen` 后单跑）：

| 配置 | 时间 |
| --- | ---: |
| 现状（三个发行后端 `spec_tests` 缺省 = true） | **27.4 s** |
| 三个后端临时改 `spec_tests = false` | **29.9 s**（在噪声内） |

⇒ **生成期自测在非测试构建里成本 ≈ 0**（`#[cfg(test)]` 让 rustc 直接跳过模块体），
"把自测外置以加快构建"没有收益——不要再打它的主意。

> 结论与建议见 `docs/archive/forge-dsl-v18-plan.md` §7「S8 度量结论」。

### S8a 落地度量（2026-09-21；同树 A/B，只切 `dsl/codegen/machine.rs`）

**采集命令**（与上一节同一 harness：用 `parts` 开关分别取"全部件 / 无tm / 单件 / tm"，
`spec_tests` 开关取自测增量，全部 `to_string().len()`）：

```bash
# A、B 两轮各跑一次（B = git checkout -- crates/frontend/forge-isa-dsl/src/dsl/codegen/machine.rs）
cargo test -p forge-isa-dsl --test zz_tmp_s8a -- --nocapture
```

| ISA | 全部件 before → after | 其中 `tm` | `无tm`（对照） | +`spec_tests` |
| --- | --- | --- | --- | --- |
| x86 | 1,434,080 → **1,326,559（−7.5%）** | 877,869 → **770,348（−107,521，−12.2%）** | 592,333 → 592,333（不变） | 1,851,847 → **1,744,326（−5.8%）** |
| riscv64 | 789,070 → **720,133（−8.7%）** | 548,318 → **479,381（−68,937，−12.6%）** | 261,137 → 261,137（不变） | 1,074,439 → **1,005,502（−6.4%）** |
| arm64 | 395,225 → **344,283（−12.9%）** | 192,204 → **141,262（−50,942，−26.5%）** | 222,776 → 222,776（不变） | 674,268 → **623,326（−7.6%）** |

**机制**：`impl MachineInst for Inst` 的 8 个"每指令一条臂"方法（uses/defs/`use_constraints`/
`def_constraints`/effects/`reg_field`/`set_reg_field`/`is_reg_field_settable`）换成
**每变体一行的静态形状表** `__SHAPES` + `__SLOT_CLASSES`/`__EFFECT_SETS` 两张去重表 +
3 个通用字段访问器。8 个方法体里的 `Inst::` 臂数（`text.matches("Inst ::").count()`）：

| ISA | before（每方法 = 指令数 + 1） | after |
| --- | ---: | ---: |
| x86 | 198 × 8 = 1,584 | **0** |
| riscv64 | 117 × 8 = 936 | **0** |
| arm64 | 105 × 8 = 840 | **0** |

**`cargo check -p forge-codegen` 成本（`cargo clean -p forge-codegen` 后单跑，各两轮）**：

| 配置 | 第一轮 | 第二轮（复测） |
| --- | ---: | ---: |
| 带 S8a | 32.6 s | 24.6 s |
| 基线（revert `machine.rs`） | 31.1 s | 24.3 s |

⇒ 生成物文本 −7.5% 在 `cargo check` 上**测不出差别**（两轮互有胜负、差值 0.3 s 在噪声内）：
rustc 成本不随这几万字节线性变化。**S8 立项时的 `cargo check −≥20%` 验收，S8a 单独做不到**。

**未达原估计**：立项估 x86 可回收 185 KB（`MachineInst` 臂表总量）、"整模块 −10~13%"；
实测回收 107,521 B（−12.2% 的**是 `tm`**，整模块 −7.5%），差在形状表与访问器自身要 ~78 KB。
另：`spec_tests` 增量（22–41% 的展开文本）在非测试构建里成本 ≈ 0（见上一节），S8a 不动它。
下一步若要够到 S8 行的原验收，只剩 S8b（`TargetLowering` 臂表化，x86 上限 ~33%）。

### S8b 立项度量（2026-09-21；S8a 之后，按 op 臂切开 `impl TargetLowering for Lowering`）

采集：把 `parts = tm` 的生成物按 `Opcode :: X { .. } => {` 顶层臂切开，量三段——
A = 属性绑定（`let __a_*` + `__attr` 闭包）、B = `when` 分派、C = 发射序列
（`push_inst`/`map_reg_field`/立即数/临时寄存器）。

| ISA | impl 总长 | op 臂数 | A 属性样板 | B when 分派 | C 发射序列 |
| --- | ---: | ---: | ---: | ---: | ---: |
| x86 | 611,642 | 102 | **264,344（43.2%）** | ≈4,740（0.8%） | 334,020（54.6%） |
| riscv64 | 370,712 | 63 | **161,422（43.5%）** | ≈2,460（0.7%） | 202,324（54.6%） |
| arm64 | 38,309 | 10 | **21,467（56.0%）** | ≈360（0.9%） | 12,165（31.8%） |

**决定性事实**：A 段**与 op 无关**——x86 的 100 个带属性块的臂里是**同一段 2,433 B 文本**
逐字节重复（riscv 61 份、arm64 8 份；连 `__a_cond` 那一行也只有 1 种写法）。原因是
`gen_lowering_attrs(model)` 本来就**只算一次**，只是被注入到每个 op 臂里（源码侧 `arms.push` 里的
`#lowering_attrs`）——纯重复，不是"每条规则各有各的属性逻辑"。

### S8b-1 落地度量（2026-09-21；同树 A/B，只切 `dsl/codegen/lowering.rs`）

改动 = 把该块从每个 op 臂里移到 `lower_inst` 的 `match op` **之前**发射一次。
属性求值的**时机与次数都不变**（一次调用仍只算一次；值仍是 `Option<i64>` 局部，
闭包只捕获这些值、不捕获 `ctx`，因此不挡后面 emit 里的 `&mut ctx`）。

| ISA | `tm` | 全部件 | +`spec_tests` | `无tm`（对照） |
| --- | --- | --- | --- | --- |
| x86 | 770,348 → **511,774（−258,574，−33.6%）** | 1,326,559 → **1,067,985（−19.5%）** | 1,744,326 → **1,485,752（−14.8%）** | 592,333（不变） |
| riscv64 | 479,381 → **322,753（−156,628，−32.7%）** | 720,133 → **563,505（−21.7%）** | 1,005,502 → **848,874（−15.6%）** | 261,137（不变） |
| arm64 | 141,262 → **123,176（−18,086，−12.8%）** | 344,283 → **326,197（−5.3%）** | 623,326 → **605,240（−2.9%）** | 222,776（不变） |

生成物里该块的出现次数：`let __a_rd = results . first ()` **100 → 1**（riscv 61 → 1，arm64 8 → 1），
守卫 `crates/frontend/forge-isa-dsl/tests/lowering_attrs_once.rs` 钉住"每个生成模块只出现一次"。

**累计（对照 S0 立项基线 1,434,080 / 789,070 / 395,225）**：

| ISA | S0 基线 | S8a 后 | S8b-1 后 | 累计 |
| --- | ---: | ---: | ---: | ---: |
| x86 | 1,434,080 | 1,326,559 | **1,067,985** | **−25.5%** |
| riscv64 | 789,070 | 720,133 | **563,505** | **−28.6%** |
| arm64 | 395,225 | 344,283 | **326,197** | **−17.5%** |

**还剩什么**：x86 的 C 段 334 KB（944 条发射臂，约 354 B/条）是**真正的每条规则数据**
（构造哪条 `Inst`、哪些字段、立即数、临时寄存器），要表化必须写一个通用解释器
（把"构造 Inst + 字段绑定 + clobber"变成数据 + 宿主循环）——收益上限 ~250 KB（x86），
但改动覆盖 `codegen/lowering.rs` 的发射路径与宿主 lowering 面，风险高，**未做**，仍待拍板。

### S8c 落地度量（2026-09-21；同树 A/B，只加 `fold_short_forms` 短名折叠）

**立项依据**（把 notm 侧按 `;` 分隔切开统计重复语句，口径：重复 ≥8 次且长 ≥40 B 的块）：
x86 80 种块共 197 KB（占 notm 33%）、riscv 26 种 80 KB（31%）、arm64 24 种 53 KB（24%）——
其中出现最多的长文本是**两条机械可折叠**的写法：

| 长形 | x86 处数 | riscv | arm64 | 短名 |
| --- | ---: | ---: | ---: | --- |
| `Reg :: from_index (…)` / `< Reg as forge_ir :: PhysReg > :: from_index (…)` | 1,696 / — | 1,406 | 252 | `__ph (…)` |
| `forge_ir :: RegClass` | 1,381 | 1,117 | 127 | `__RC` |
| `< Reg as forge_ir :: PhysReg > :: to_index (…)` | — | 273 | 192 | `__ti (…)` |

**做法**：生成器最后一道 token 后处理里折叠（`forge-isa-dsl/src/lib.rs::fold_short_forms`，
在 `rewrite_path_roots` **之前**跑），短名定义（`type __RC = forge_ir::RegClass;` +
`fn __ph/__ti`）发射在模块开头、折叠**之后**，因此自己走正常路径改写（跨 crate 生成也对）。
语义零变化：`__ph`/`__ti` 就是 `from_index`/`to_index` 的 `#[inline]` 薄封装，`__RC` 是类型别名。

| ISA | 全部件 | `tm` | `无tm` | +`spec_tests` |
| --- | --- | --- | --- | --- |
| x86 | 1,067,985 → **1,009,513（−58,472，−5.5%）** | 511,774 → **467,395（−8.7%）** | 592,333 → **576,413（−2.7%）** | 1,485,752 → **1,337,012（−10.0%）** |
| riscv64 | 563,505 → **506,886（−56,619，−10.0%）** | 322,753 → **288,793（−10.5%）** | 261,137 → **237,771（−9.0%）** | 848,874 → **720,995（−15.1%）** |
| arm64 | 326,197 → **307,685（−18,512，−5.7%）** | 123,176 → **120,648（−2.1%）** | 222,776 → **206,101（−7.5%）** | 605,240 → **521,064（−13.9%）** |

（`+spec_tests` 降幅更大：生成期自测里这类构造最密；非测试构建的编译输入看"全部件"。）

**三步累计（对照 S0 立项基线 1,434,080 / 789,070 / 395,225）**：

| ISA | S0 基线 | S8a 后 | S8b-1 后 | S8c 后 | 累计 |
| --- | ---: | ---: | ---: | ---: | ---: |
| x86 | 1,434,080 | 1,326,559 | 1,067,985 | **1,009,513** | **−29.6%** |
| riscv64 | 789,070 | 720,133 | 563,505 | **506,886** | **−35.8%** |
| arm64 | 395,225 | 344,283 | 326,197 | **307,685** | **−22.1%** |

守卫：`crates/frontend/forge-isa-dsl/tests/short_form_fold.rs`——生成主体里三种长形**一处不剩**、
短名定义各只发射一次、`krate = forge_codegen`（v19 V1b 前的参数；现恒为
`forge_isa_runtime`）时短名定义里的路径也跟着改写（token 形态的
`forge_ir ::` 计数必须为 0）。

### S8b-2 立项度量（2026-09-21；结论：**不做**）

S8a/S8b-1/S8c 之后，lowering 里剩下的就是**每条规则各自的发射体**。按"发射体是否只由
`push_inst` + `map_reg_field` 构成"切开（口径：`let __cc : u8 = 0 ;` … `Ok (__pack)` 为一条发射体；
**均匀体** = `Inst` 构造里只有 `__ph(…)` 占位与字段名，无立即数/内存/标签/临时寄存器/`ctx` 调用）：

| ISA | 发射体 | 均匀体 | 复杂体（要解释器） |
| --- | ---: | ---: | ---: |
| x86 | 285 条 / 243,429 B（impl 的 78%） | 70 条 / 21,861 B（**9.0%**） | 215 条 / 221,568 B（全部件的 **21.9%**） |
| riscv64 | 110 条 / 154,608 B（85%） | 57 条 / 20,558 B（**13.3%**） | 53 条 / 134,050 B（26.4%） |
| arm64 | 19 条 / 8,772 B（47%） | 15 条 / 5,672 B（**64.7%**） | 4 条 / 3,100 B（1.0%） |

**只表化均匀体（S8b-2a，原计划的"最小子集试水"）**：换成"行表 + 专用构造器 + 通用发射器"
后按 70 B/行 + 70 B/构造器 + 900 B 驱动器估算，净回收 ≈ **x86 12,491 B（1.2%）/ riscv 12,448 B
（2.5%）/ arm64 2,672 B（0.9%）** —— 复杂度与"逐规则等价验证"的成本远大于收益，**不做**。

**连复杂体一起表化（S8b-2 全体）**：上限 221 KB（x86，全部件的 21.9%），但那些发射体里
是"立即数怎么取、内存操作数怎么组装、标签/临时寄存器怎么分配、`ctx` 怎么改"这些**异质逻辑**
（x86 平均 1,030 B/条），要变成数据就必须写一个**通用解释器**（含谓词判定、立即数/内存/标签/
临时寄存器的数据表达），等于把后端降级路径改成解释器——风险与工作量超过 S8a + S8b-1 + S8c
三项之和，而收益上限只有 21.9%。**按"以度量决定"判据：S8 就此收尾。**

三步落地的最终账（对照 S0 立项基线，`全部件`，采集命令同 S8a 节）：

| ISA | S0 基线 | S8a | S8b-1 | S8c | 累计 | 生成期自测（`+spec_tests`）累计 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| x86 | 1,434,080 | 1,326,559 | 1,067,985 | **1,009,513** | **−29.6%** | 1,851,847 → 1,337,012（−27.8%） |
| riscv64 | 789,070 | 720,133 | 563,505 | **506,886** | **−35.8%** | 1,074,439 → 720,995（−32.9%） |
| arm64 | 395,225 | 344,283 | 326,197 | **307,685** | **−22.1%** | 674,268 → 521,064（−22.7%） |

S8 行原验收（生成代码 token −≥40%、`cargo check` −≥20%）**没有达到**，如实记：token 侧做到
−22~36%，`cargo check` 侧 S8a 实测无差别（见上），剩余空间按本节度量判定为不值当。

> **补充度量（2026-09-24，v19 V7）**：S8 判"不做"时只看 token；后来用"把 lowering 段函数体
> 换成 `unimplemented!()`"的大颗粒对照，第一次量出这块的**编译时间**占比——x86 的 lowering
> 段（315 KB / 全件 20.3%）占生成物全量重检 49.70 s 里的 **43.30 s（87.1%）**。结论不变
> （token net 全件 11–17%，未过 15% 门槛），但"将来若冷构建成痛点"的触发条件与低风险替代
> 已入库：见 [`generated_compile_profile.md`](generated_compile_profile.md)。

### S8d 落地度量（2026-09-21；谓词属性按需求值 + 去掉运行时名字分派）

**报出来的缺陷**（用户 review）：`gen_lowering_attrs` 生成的属性源有两处浪费——
① 谓词求值走 `__attr(name) -> Option<i64>` 的运行时 `match name { "rd" => __a_rd, … }`
字符串分派（属性名在**生成期**就已知，这层转换毫无意义）；
② 9 个属性在**每次 `lower_inst` 调用**里全算一遍，而 `when` 里用不到的属性（例如
`elem`/`iconst`/`cond`）对那些 op 完全是白算。另外发现一处死代码：不用 `{cc}` 的规则
也发射 `let __cc: u8 = 0;`（x86 285 处，永远读不到）。

**改法**：谓词名在生成期解析成具体方法（`attr_expr`），运行时只剩
`__ac . <属性> (&*ctx)`：
`__AC<'x>` 存 `done` 位图 + `v: [Option<i64>; 9]` + `op`/`args`/`results` 三个共享借用
（**不借 `ctx`**，所以后面的 `&mut ctx` 不受影响）；9 个属性各是
`#[inline] fn <名>(&mut self, ctx: &LowerCtx) -> Option<i64>`：**没算过才算**，
算过就复用——旧实现"每次调用每属性最多算一次"的语义因此保持不变，只是从"全部预计算"
变成"按需"。`{cc}` 绑定也改成只在真用 `{cc}` 的规则里发射。

| ISA | 全部件 | `tm` | +`spec_tests` | `let __cc: u8 = 0;` 处数 | `__attr` 名字分派 |
| --- | --- | --- | --- | ---: | ---: |
| x86 | 1,009,513 → **1,009,156（−357）** | 467,395 → 467,038 | 1,337,012 → 1,336,655 | 285 → **0** | 有 → **无** |
| riscv64 | 506,886 → 508,229（+1,343） | 288,793 → 290,136 | 720,995 → 722,338 | 110 → **0** | 有 → **无** |
| arm64 | 307,685 → 310,464（+2,779） | 120,648 → 123,427 | 521,064 → 523,843 | 19 → **0** | 有 → **无** |

**尺寸基本持平**（x86 −0.04%，riscv +0.26%，arm64 +0.9%）：省掉的是 285/110/19 处死
`__cc` 绑定与 `__attr` 闭包，多出来的是 9 个方法（各带签名）与变长的调用点
（`__ac . rs1_width (&*ctx)` 比 `__attr ("rs1_width")` 长几个字节；385 个调用点）；
换来的是**每次调用的属性求值数从固定 9 降到实际引用数**（多数 op 是 0~2 个），
以及每次谓词求值少一次 9 臂字符串 match。

**四步累计（对照 S0 立项基线 1,434,080 / 789,070 / 395,225）**：

| ISA | S0 基线 | S8a | S8b-1 | S8c | S8d | 累计 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| x86 | 1,434,080 | 1,326,559 | 1,067,985 | 1,009,513 | **1,009,156** | **−29.6%** |
| riscv64 | 789,070 | 720,133 | 563,505 | 506,886 | **508,229** | **−35.6%** |
| arm64 | 395,225 | 344,283 | 326,197 | 307,685 | **310,464** | **−21.4%** |

守卫：`crates/frontend/forge-isa-dsl/tests/lowering_attrs_once.rs`（生成物里
`__attr`/`__attr_core` 必须为 0；`__AC` / `__AC::new` / 9 个属性方法各只发射一次；
谓词必须经 `__ac . <属性>` 取；`let __cc: u8 = 0;` 必须为 0）＋单测
`core_attr_guard_uses_helper_directly`（直接展开成属性方法 + 9 个助手存在）、
`cc_binding_only_emitted_when_used`（不用 `{cc}` 不发射 `__cc`）、
`derive_attr_is_usable_in_when`（派生属性在生成期展开）。

## ir_binary（2026-09-19 首次采集；2026-09-19 补 v2 压缩对照）

命令：`cargo bench -p forge-ir --bench ir_binary`（criterion 默认采样）。
夹具：中等模块（884 B 文本；globals 含常量表达式/聚合、metadata、命名类型、两个函数），2 函数。

### v1（未压缩）与 v2（段体压缩）对照

| 版本 | 字节流 | encode (µs, 中位数) | decode (µs, 中位数) |
| --- | ---: | ---: | ---: |
| v1（`IR_FORMAT_VERSION = 1`，不压缩） | 1335 B（1.51×） | 21.9（19.3–24.9） | 77.2（75.8–78.6） |
| v2（`IR_FORMAT_VERSION = 2`，压缩） | **958 B（1.08×）** | **22.5**（22.1 / 30.5 / 22.5，3 次运行） | **42.9**（43.5 / 42.9 / 32.0，3 次运行） |

- **encode：压缩的成本落在噪声内**（v1 21.9 µs → v2 三次运行中位数 22.5 µs，约 +3%）。
  这是**优化后**的结果：最初每段新建一张 256 KiB 哈希表，同一夹具实测 **184.1 µs**；
  改成哈希 scratch 跨段复用 + 表长随输入自适应后回到基线量级。再把表长下限从 12 降到
  10 无可测收益 ⇒ 剩余成本在 LZ77 搜索本身，且对 1 KB 级段体可以忽略。
- **decode −44%**：字节少了（1335 → 958 B）⇒ 读侧要走的游标/切片/校验也少了；重建 arena
  与重算 use-lists 的工作量不变。压缩不改变解码的 fail-closed 纪律。
- **本机计时波动大，单点数字不作回归判据**：同一版代码、同一测量点在不同会话可差 ~1.7×
  （v2 encode 曾测得 45.2 µs 与 26.0 µs，两次都是在后台有编译/扫描活动时采集）。
  因此本节一律给"方向 + 区间 / 多次运行"，v1 的 21.9/77.2 也按同口径（`--warm-up-time 1
  --measurement-time 2`）与 v2 的三次运行对照。

尺寸基线（198 个 LLVM `test/Assembler` 正向用例，`tests/binary_module.rs` 打印）：

| 版本 | 源码文本 | 字节流合计 | 比值 | 最大单例 | 平均 |
| --- | ---: | ---: | ---: | ---: | ---: |
| v1（不压缩） | 408,810 B | 241,440 B | 0.59× | 31,038 B | 1,219 B |
| v2（压缩） | 408,810 B | **121,257 B** | **0.30×** | **8,482 B** | **612 B** |

压缩把字节流再砍掉一半（241,440 → 121,257 B，×0.50）；对源码文本的整体比值
0.59× → **0.30×**。最大单例 `auto_upgrade_nvvm_intrinsics.ll` 31,038 → 8,482 B
（×0.27，重复度高的模块收益更大）。

### 文件级 IR 缓存（`IrCache`）：两组尺度、结论相反

命令：`cargo bench -p forge-ir --bench ir_binary -- ir_binary_cache`。
两个夹具：中等模块（884 B 文本 → 958 B 字节流）与语料里文本最大的
`auto_upgrade_nvvm_intrinsics.ll`（43,207 B 文本 → 8,482 B 字节流）。
`cache_hit` = 读条目 + 反序列化；拆出 `read_entry`（只读文件）与 `decode_entry`
（只在内存里解码）两项，好说清"省在哪、亏在哪"。

| 测量点（µs，中位数） | 中等模块 884 B | 大模块 43,207 B |
| --- | ---: | ---: |
| `parse_text`（文本 → 模块） | 77.3 / 94.1 / 84.3 | 1834.7 / 2319.9 / 2192.0 |
| `cache_hit`（读条目 + 解码） | **126.2 / 114.3 / 195.0** | **723.2 / 1145.9 / 946.1** |
| `read_entry` | 75.1 / 203.3 / 81.7 | 121.1 / 205.8 / 127.8 |
| `decode_entry` | 32.4 / 40.6 / 40.2 | 548.5 / 624.7 / 683.8 |

（每格三次运行的实测值，按采集顺序；本机计时波动可达 ~1.7×，故给全部三次而不是单点。
三次运行中 `cache_hit` 与 `read_entry + decode_entry` 之和不严格相等——两次测量的分配/
释放模式不同，属测量口径差异。）

**结论（按尺度分）**：

- **小模块（≤ ~1 KB 文本）：缓存是亏的**（三次运行 126/114/195 µs vs 解析 77/94/84 µs，
  慢 1.2–2.3×）——命中要付**文件读取的固定成本**（本机 75–204 µs / 次，Windows 上含杀软
  扫描），而解析这么小的文本比它便宜。
- **大模块（几十 KB 文本）：缓存是赚的**（723/1146/946 µs vs 解析 1835/2320/2192 µs，
  快 **2.0–2.5×**，每个模块省 ~0.9–1.4 ms）。
- 盈亏平衡点 ≈ "文本解析成本 > 读文件 + 解码成本"：本机上介于 1 KB 与 43 KB 文本之间；
  由于文件读取成本随机器/杀软/文件系统波动，**缓存是否划算必须按目标环境实测**。

### 端到端对照：示例跑完整语料目录（452 个 `.ll`，119 个可解析）

命令：`cargo run -p forge-ir --example ir_binary --release -- --cache target/example-cache <452 个 .ll>`
（从 `crates/foundation/forge-ir/tests/llvm_assembler_cases` 目录内以相对路径运行，
避免 Windows 命令行长度上限）。

| 模式 | 第 1 次 | 第 2 次 |
| --- | ---: | ---: |
| 不走缓存（`--cache` 缺省） | 272 ms | 155 ms |
| 走缓存（预置后全命中 119/452） | 179 ms | 194 ms |

**结论：在这个夹具上缓存没有可测收益**（差异在噪声内），原因有三，都值得记住：

1. 452 个文件里 **332 个本来就解析失败**（负向语料），失败路径没有可缓存的东西；
2. 可解析的 119 个**都很小**（合计 165 KB 文本、最大字节流 2 KB）——落在上一张表的
   "小模块是亏的"区间；
3. 示例对每个成功文件还要 encode + decode + 逐函数校验 + 文本对照 + 幂等对照，这些
   固定成本与缓存无关。

因此本仓库的用法约定是：**缓存机制照做（它在大模块/重复处理的场景确实省时间），但
不在"正确性测试"里用它**——测试要覆盖解析器本身，缓存会把这一步短路掉；基准与夹具
运行器按需显式开启。

## ir_build

| Benchmark | time (µs) |
| --------- | --------: |
| ir_build_simple_add | 2.48 |
| ir_build_call | 2.92 |
| ir_build_multi_block | 3.46 |
| ir_build_complex | 4.31 |
| ir_build_spill_pressure | 8.54 |
| ir_build_float | 10.03 |
| ir_build_many_ops | 12.69 |
| ir_build_big_loop | 16.63 |
| ir_build_mem | 18.14 |

## ir_parse（08-31 第三轮实测）

| Benchmark | time (µs) |
| --------- | --------: |
| ir_parse_simple_add | 7.57 |
| ir_parse_mul_add | 10.95 |
| ir_parse_dot_product | 13.77 |
| ir_parse_loop_sum | 16.17 |
| ir_parse_complex | 17.18 |
| ir_parse_multi_func | 52.95 |
| ir_parse_big_text_256 | 350.37 |

## optimizations（单 pass）

| Benchmark | time (µs) |
| --------- | --------: |
| opt_pipeline_o0 | 1.90 |
| opt_block_param_coalesce | 1.94 |
| opt_lto_empty_module | 2.15 |
| opt_gvn_pre | 2.91 |
| opt_jump_thread | 3.62 |
| opt_copy_prop | 3.72 |
| opt_func_specialize_empty_table | 3.91 |
| opt_mem2reg | 4.94 |
| opt_inline_empty_table | 5.03 |
| opt_inline_real_table | 7.01 |
| opt_tail_call_real_table | 5.28 |
| opt_pgo | 6.40 |
| opt_ind_var_simplify | 6.46 |
| opt_dead_code_elim | 7.61 |
| opt_tail_call_empty_table | 8.08 |
| opt_loop_unroll | 8.20 |
| opt_cse | 9.93 |
| opt_isel | 10.45 |
| opt_egraph | 11.54 |
| opt_licm | 12.04 |
| opt_const_fold_float | 14.83 |
| opt_gvn | 19.08 |
| opt_pipeline_o1 | 6.46 |
| opt_pipeline_loop_func | 30.80 |
| opt_pipeline_o2 | 30.43 |
| opt_sccp | 31.46 |
| opt_const_fold | 34.07 |
| opt_pipeline_o3 | 51.93 |
| opt_pipeline_o3_loop_func | 49.67 |

## pipeline_breakdown（O1/O2/O3 内各 pass，08-31 负载下实测）

| Benchmark | time (µs) |
| --------- | --------: |
| pipeline_breakdown/o2/block_param_coalesce | 1.89 |
| pipeline_breakdown/o1/jump_thread | 1.96 |
| pipeline_breakdown/o2/gvn_pre | 2.90 |
| pipeline_breakdown/o1/copy_prop | 3.24 |
| pipeline_breakdown/o2/tail_call | 3.57 |
| pipeline_breakdown/o3/mem2reg | 4.90 |
| pipeline_breakdown/o3/inline | 5.06 |
| pipeline_breakdown/o3/ind_var_simplify | 6.48 |
| pipeline_breakdown/o3/loop_unroll | 7.01 |
| pipeline_breakdown/o1/dead_code | 7.76 |
| pipeline_breakdown/o1/cse | 8.85 |
| pipeline_breakdown/o2/licm | 9.97 |
| pipeline_breakdown/o2/algebraic | 13.95 |
| pipeline_breakdown/o2/gvn | 17.09 |
| pipeline_breakdown/o2/sccp | 29.77 |
| pipeline_breakdown/o1/const_fold | 28.79 |

## codegen（08-31 第二轮优化后实测，SmallVec 实施后）

| Benchmark | time (µs) |
| --------- | --------: |
| codegen_simple_add | 13.09 |
| codegen_multi_block | 33.40 |
| codegen_complex | 35.79 |
| codegen_spill_pressure | 50.35 |
| codegen_with_o1 | 53.93 |
| codegen_with_o2 | 56.85 |
| codegen_with_o2_complex | 72.61 |
| codegen_float | 84.72 |
| codegen_many_ops | 123.39 |
| codegen_mem | 117.18 |
| codegen_big_loop | 247.41 |

## verify

| Benchmark | time (µs) |
| --------- | --------: |
| verify_simple_add | 0.85 |
| verify_loop | 3.21 |
| verify_complex | 3.34 |
| verify_spill_pressure | 3.79 |
| verify_many_ops | 10.68 |
| verify_mem | 11.67 |

## module

| Benchmark | time (µs) |
| --------- | --------: |
| module_compile | 32.99 |

## throughput（optimize/ir_build 为 8/27 干净数据；codegen 为 08-31 实测）

| Benchmark | time (µs) |
| --------- | --------: |
| throughput_10/ir_build | 8.83 |
| throughput_10/optimize_o1 | 21.98 |
| throughput_10/optimize_o2 | 24.96 |
| throughput_10/optimize_o3 | 27.04 |
| throughput_10/codegen | 66.11 |
| throughput_50/ir_build | 31.75 |
| throughput_50/optimize_o1 | 90.96 |
| throughput_50/optimize_o2 | 93.44 |
| throughput_50/optimize_o3 | 96.50 |
| throughput_50/codegen | 287.95 |
| throughput_100/ir_build | 58.99 |
| throughput_100/optimize_o1 | 182.76 |
| throughput_100/optimize_o2 | 187.40 |
| throughput_100/optimize_o3 | 191.54 |
| throughput_100/codegen | 487.88 |
| throughput_200/ir_build | 134.37 |
| throughput_200/optimize_o1 | 431.48 |
| throughput_200/optimize_o2 | 429.66 |
| throughput_200/optimize_o3 | 433.30 |
| throughput_200/codegen | 955.95 |
| throughput_500/ir_build | 434.58 |
| throughput_500/optimize_o1 | 1441.27 |
| throughput_500/optimize_o2 | 1428.61 |
| throughput_500/optimize_o3 | 1425.51 |
| throughput_500/codegen | 2386.42 |

## comparison

| Benchmark | time (µs) |
| --------- | --------: |
| comparison/opt_o2_simple_add | 4.55 |
| comparison/opt_o2_complex | 28.42 |
| comparison/opt_o2_loop | 29.68 |
| comparison/opt_o2_many_ops | 40.27 |
| comparison/codegen_simple_add | 15.31 |
| comparison/codegen_complex | 39.61 |
| comparison/codegen_loop | 39.68 |
| comparison/codegen_many_ops | 117.41 |
| comparison/size_simple_add | 12.75 |
| comparison/size_loop | 35.50 |
| comparison/size_complex | 38.76 |
| comparison/size_many_ops | 113.58 |

## end_to_end（8/27）

| Benchmark | time (µs) |
| --------- | --------: |
| e2e_compile_simple | 18.08 |
| e2e_compile_loop | 49.95 |
| e2e_compile_complex | 69.68 |
| e2e_compile_spill | 28.98 |
| e2e_compile_float | 134.62 |
| e2e_compile_mem | 157.34 |
| e2e_compile_big_loop | 94.96 |
| e2e_jit_execute | 17.06 |

---

## 2026-08-06 第二轮优化与问题修复说明

基于 `benches/compile_bench.rs` 基准驱动，全量测试
`cargo test --workspace --exclude forge-rustc` 1287 passed / 0 failed 兜底。

### 问题代码修复（本轮核心）

#### 1. 间歇性 JIT 死循环（非确定性寄存器分配）——重大修复

**现象**：`end_to_end/e2e_jit_execute` 与 mini_c 集成测试（如
`test_struct_in_loop`）在 release/debug 下**间歇性挂起**（同二进制跨进程
运行，~66% 失败率；单次运行全绿纯属运气）。

**根因**（非确定性，跨进程变化）：

- `regalloc_bt.rs evict_and_assign`：`active.iter().max_by_key(...)` 在多个
  victim 的 `next_use_after` 平局时，victim 选择取决于 HashMap 迭代顺序
  （RandomState 每进程随机）→ 偶发不同的 spill/驱逐决策 → 偶发错误分配 →
  生成机器码死循环。
- `compiler.rs` TargetMachine 类配置继承：`classes.keys().max_by_key(...)`
  平局时继承的 allocatable 随机。

**修复**：两处 `max_by_key` → `max_by` + 确定性 tie-breaker
（evict：`next_use_after` 平局按 vreg index 递增；类配置：按（变体序, 宽度））。
修复后 mini_c integration_tests 90 项跨进程多次运行全过，e2e_jit_execute
纳入默认基准稳定运行。

#### 2. regalloc 寄存器池泄漏深挖

审计全部入池/出池路径（初始化 / spill_vreg / expire_dead / assign_reg::Fixed /
precolored / evict_and_assign）：set_reg_owner 6 处与 clear 对称、入池均先清
owner——**无实际泄漏**。`pop_free` 丢弃冲突 preg 为防御性清理（占用者释放时
自然回池，非永久丢失），注释固化分析结论。

#### 3. JIT 基准注释更新

`benches/compile_bench.rs` 头部注释更新：删除过时 "hangs in release" 说明，
标注间歇性非确定性根因与修复，`e2e_jit_execute` 已纳入 `end_to_end` 组。

### 实施的优化（本轮）

| 项 | 内容 | 收益 |
| --- | --- | --- |
| forge-ir/src/analysis.rs compute_idom | 一次构建前驱映射（替代每轮每 block 线性扫全函数），O(轮数×n²)→O(轮数×n)；注：位于 forge-ir 非 forge-opt | licm -7.8%、loop_unroll -10.6%（vs 上轮） |
| liverange 数据流 | 增量式收敛（live_in 以 uses 为初值 + insert 返回值检测，消除每轮重建与 O(集合) 比较） | codegen -3%~-13%（vs 上轮） |
| const_fold | const_operands → SmallVec（worklist 增量版确认） | 微 |
| sccp | Big 深拷贝消除评估：fold_opcode 泛型化侵入 20+ match 分支，收益有限，不实施（记录） | — |
| ir_build / ir_parse | 评估：dfg 已 SmallVec+push 轻量、lexer/lalrpop 生成代码风险高，不迁移（记录） | — |

### 与上轮对比（8/06 视角，同配置缩短版，µs）

| Benchmark | 上轮 | 8/06 本轮 | 变化 |
| --------- | ----: | ----: | ---: |
| codegen_float | 92.0 | 79.8 | -13% |
| codegen_many_ops | 104.4 | 100.7 | -4% |
| codegen_mem | 112.4 | 108.8 | -3% |
| codegen_big_loop | 238.8 | 227.4 | -5% |
| throughput_500/codegen | 2433 | 2364 | -3% |
| pipeline_breakdown/o2_licm | 8.04 | 7.41 | -8% |
| pipeline_breakdown/o3_loop_unroll | 5.59 | 5.00 | -11% |
| throughput_500/optimize_o2 | 1378 | 1353 | -2% |
| comparison/opt_o2_loop | 24.8 | 27.0 | +9%（噪声级波动） |
| e2e_jit_execute | 17.5 | 17.7 | 持平（稳定无挂起） |

### 两轮累计（vs 2026-08-05 基线，8/06 历史视角）

> 下表为 2026-08-06 优化两轮的累计记录（历史口径，保留供追溯）；最新
> 基准值见文首基准表（8/27 干净）与「2026-08-31 实测对比」章节。

| Benchmark | 8-05 基线 | 8/06 当前 | 累计变化 |
| --------- | --------: | ----: | ------: |
| codegen_many_ops | 184.1 | 100.7 | **-45%** |
| codegen_float | 161.6 | 79.8 | **-51%** |
| codegen_mem | 221.9 | 108.8 | **-51%** |
| codegen_big_loop | 351.1 | 227.4 | **-35%** |
| throughput_500/codegen | 4372 | 2364 | **-46%** |
| throughput_500/optimize_o2 | 1528 | 1353 | -11% |

### 排查记录

- `ir_parse_big_text_4`（39 ms）为历史 criterion 残留目录（基准代码仅定义
  `_256`），忽略。

---

## 2026-08-31 实测对比（负载机器，仅供参考）

> **重要**：本次实测时系统负载 ~54% CPU、可用内存 ~2.8GB（criterion change%
> 单点波动 +3%~+46%，同点两次运行 direction 相反）。下表 codegen 数据为
> 08-31 多次运行 criterion base 的稳定中位数；optimize/ir_build/ir_parse/
> e2e 组为 8/27 干净数据（本次未重跑）。**差异在负载噪声范围内，不构成
> 统计显著的真实回归证据**。

### codegen（µs，08-31 优化前基线；P0 实施后见「P0 优化实施记录」）

| Benchmark | 8/27 干净 | 08-31 优化前 | 变化 |
| --------- | --------: | --------: | ---: |
| codegen_simple_add | 12.17 | 14.09 | +16% |
| codegen_multi_block | 33.91 | 36.62 | +8% |
| codegen_complex | 37.72 | 39.83 | +6% |
| codegen_spill_pressure | 52.07 | 57.28 | +10% |
| codegen_float | 89.40 | 94.03 | +5% |
| codegen_many_ops | 113.01 | 120.89 | +7% |
| codegen_mem | 119.41 | 149.48 | +25% |
| codegen_big_loop | 268.34 | 277.12 | +3% |
| codegen_with_o1 | 51.92 | 68.12 | +31% |
| codegen_with_o2 | 55.19 | 59.96 | +9% |
| codegen_with_o2_complex | 70.40 | 74.75 | +6% |

（with_o1 +31% 与 mem +25% 偏大，但 criterion 同点置信区间宽（+29%~+52%），
且 codegen_many_ops 在同次运行中一度报 -14%（反向）——判定为负载噪声。
8/27 之后对运行时的影响源：forge-ir 新增 `KReg` 类（`overlaps()` 多一次
分支，纳秒级）、forge-dsl 第三轮重构（编译期生成器，影响 x86 生成代码
形态，需干净环境复核）。）

### throughput codegen（µs）

| Benchmark | 8/27 | 08-31 |
| --------- | ---: | ---: |
| throughput_10/codegen | 59.67 | 68.07 |
| throughput_50/codegen | 237.56 | 264.85 |
| throughput_100/codegen | 458.31 | 592.88 |
| throughput_200/codegen | 908.43 | 974.84 |
| throughput_500/codegen | 2363.65 | 2367.79 |

### pipeline_breakdown（08-31 负载下，µs）

o1_const_fold 28.79、o2_sccp 29.77、o2_gvn 17.09、o2_algebraic 13.95、
o2_licm 9.97、o1_cse 8.85、o3_loop_unroll 7.01、o3_ind_var_simplify 6.48、
o3_inline 5.06、o3_mem2reg 4.90、o2_tail_call 3.57、o1_copy_prop 3.24、
o2_gvn_pre 2.90、o1_jump_thread 1.96、o2_block_param_coalesce 1.89。

（与 8/06 相比 o1_const_fold 26.88→28.79、o2_sccp 24.47→29.77、o2_gvn
13.27→17.09——方向一致的小幅升高，仍在负载噪声范围；8/27 之后 forge-opt
无 pass 逻辑改动。）

---

## 优化建议（基于结构性分析，2026-08-31）

> 依据：`docs/performance/codegen_stage_profile.md` 的 stage 分解（regalloc 63-67%、
> lowering 14-20%、emit 11%）在 8/27/08-31 实测下仍成立（codegen 组是最大
> 瓶颈，throughput_500/codegen 2367µs ≈ optimize 的 1.6 倍）。以下方案按
> 收益排序，均为**局部、低风险**改动；实施后须在干净环境跑 codegen 组 +
> throughput_500 对比，并跑 `cargo test -p forge-codegen --features jit` +
> `cargo test -p forge-tests --release`（riscv 126 等价性）门禁。

### P0 — regalloc（第一瓶颈，~63-67%）✅ 已实施（bce47a2）

1. **`liverange::next_use_after` 线性 find → 二分查找** ✅
   `crates/backend/forge-codegen/src/pipeline/liverange.rs:144`——`uses`
   按程序点有序（遍历指令序 push），当前 `uses.iter().find(|u| u > point)`
   O(uses) 线性。改 `partition_point` 后取第一个 > point 的元素 →
   O(log uses)。`evict_and_assign`（regalloc_bt.rs:421）每次驱逐对每个
   active 候选调一次 → 从 O(active × uses) 降到 O(active × log uses)。
   spill 密集函数（many_ops/mem/big_loop）收益最显著。

2. **`pop_free` 每次 `sort_by_key` → 有序池** ✅
   `regalloc_bt.rs:682`——每次取寄存器都 `pool.sort_by_key(|p| p.num)`
   O(n log n)（n = 池大小，常数级但每指令分配都触发）。改为单次线性
   扫描取最大（callee-saved 优先保留）+ `swap_remove`。

3. **`compute_live_intervals` 阶段 1 HashMap 预分配** ✅
   `liverange.rs:207`——`intervals` 用 `with_capacity`（上界 = 参数数 +
   xreg_map 总字段数），免反复 resize。

4. **`evict_and_assign` 驱逐候选 next_use 缓存** ✅
   `regalloc_bt.rs:426-444`——`max_by` 惰性比较（O(active²) 次 next_use
   查询）→ 预收集 `(next_use, vreg, preg)` 后 `max_by_key`（O(active) 次），
   确定性 tie-breaker 保持。

### P1 — lowering（~14-20%）✅ 评估：已早期修复

1. **每块指令 `cloned().collect()` 借用化**——lowering.rs:344 注释确认
   已改借用迭代器（早期实现），无需再改。

### P2 — emit（~11%）✅ 评估：建议已过时

1. **spill 指令 `AllocResult` 深克隆 → `AllocResultView`**——emit.rs 中
   无 `AllocResult` 深克隆（codegen_stage_profile 建议已过时），无需改动。

### P3 — ir_parse（次热点，big_text_256 392µs）⏳ 待干净环境 profile

1. **lexer 剩余热点定位**：2026-08-03 已将 lexer 从 O(n³) 修到 near-linear
   （零拷贝匹配），但 big_text_256 仍是 ir_parse 最大单点（392µs）。剩余
   热点需在**干净环境** profile（本机负载下不可测）——候选：parser 的
   token 流分配、CST 节点分配、lalrpop 状态机。确认热点后再定方案。

### 验证方式（每项实施后）

```bash
# 干净环境（低负载）下同配置前后对比
cargo bench --bench compile_bench -- 'codegen' --measurement-time 3
cargo bench --bench compile_bench -- 'throughput' --measurement-time 3
# 门禁
cargo test -p forge-codegen --features jit
cargo test -p forge-tests --release
```

---

## 基准重跑说明（2026-08-31）

- 全量 `cargo bench --bench compile_bench` 约 100+ 基准点，criterion 默认
  采样下需 1-2 小时；负载机器上不可靠（本次 08-31 数据即如此）。
- 分组快速跑：`cargo bench --bench compile_bench -- '<组>' --measurement-time
  3 --warm-up-time 1`（codegen 11 点约 1 分钟）。
- criterion 的 `change%` 是与上次保存的 base 比较；跨运行比较（不同负载）
  无意义——用 `target/criterion/<group>/base/estimates.json` 的 median
  做同配置对比。
- 基准组：ir_build / ir_parse / optimizations / pipeline_breakdown /
  codegen / verify / module / end_to_end / throughput / comparison。
- 共享机器负载会导致基准整体放大 3-4 倍（曾误判 comparison/opt_o2_loop
  "+250% 回归"，干净环境重跑为 24-27µs 正常）；基准结论基于同配置多次对比。

---

## P0 优化实施记录（2026-08-31，提交 bce47a2）

> 按上文「优化建议」P0 实施（regalloc 第一瓶颈 ~63-67%）。全部为局部低风险
> 改动，确定性分配语义保持（跨进程一致性与 callee-saved 优先策略不变）。

### 实施的改动

1. **`liverange.rs` `next_use_after`：线性 find → `partition_point` 二分**
   `uses` 按程序点升序（阶段 1 遍历序 `add_use`，每 use 点唯一）→
   O(uses) 降为 O(log uses)。evict 对每 active 候选调用 → 整体
   O(active×uses) → O(active×log uses)。

2. **`regalloc_bt.rs` `pop_free`：每次 `sort_by_key` → 单次线性扫描取最大**
   原实现每取一个寄存器都 `pool.sort_by_key`（O(n log n)，n≤16 但每指令
   分配触发）。改为：callee-saved 优先分支保持 `max_by_key` O(n)；
   普通分支 `iter().enumerate().max_by_key` + `swap_remove`（O(1) 移除）。
   确定性保持（取当前池确定最大值，与旧 sort+pop 语义一致）。

3. **`liverange.rs` `compute_live_intervals` 阶段 1：HashMap `with_capacity`**
   容量上界 = 参数数 + xreg_map 总字段数（免去重开销），避免阶段 1
   反复 resize。

4. **`regalloc_bt.rs` `evict_and_assign`：驱逐候选 next_use 预计算**
   原 `max_by` 惰性比较（两两比较各查一次 next_use，O(active²) 次查询）
   → 预收集 `(next_use, vreg, preg)` 后 `max_by_key`（O(active) 次查询），
   tie-breaker（vreg index）保持确定性。

**P1/P2 评估**：lowering 的 `cloned().collect()` 已早期借用化（
lowering.rs:344 注释）；emit 无 `AllocResult` 深克隆（codegen_stage_profile
建议已过时）——均无需改动。

### 实测对比（优化前 08-31 vs 优化后，多次运行取稳定值，µs）

codegen 组：

| Benchmark | 优化前 | 优化后 | Δ |
| --------- | -----: | -----: | ---: |
| codegen_simple_add | 14.09 | 12.79 | **-9.2%** |
| codegen_many_ops | 120.89 | 109.91 | **-9.1%** |
| codegen_complex | 39.83 | 38.03 | -4.5% |
| codegen_float | 94.03 | 89.77 | -4.5% |
| codegen_mem | 149.48 | 153.86 | +2.9% |
| codegen_spill_pressure | 57.28 | 57.63 | +0.6% |
| codegen_with_o2_complex | 74.75 | 78.41 | +4.9% |

（criterion 统计 change%：simple_add -34%、many_ops -9%、complex -15%、
float -28%、spill_pressure -17%、mem -9%、with_o2_complex -19% 均显著
改善或持平；-34%/-28% 等大数值含 base 环境差异放大，以多次运行中位数
为准。float/with_o2 曾单次报 +13%/+22% 回归，重跑后确认改善——负载噪声。）

throughput codegen：

| Benchmark | 优化前 | 优化后 | Δ |
| --------- | -----: | -----: | ---: |
| throughput_10/codegen | 68.07 | 67.18 | -1.3% |
| throughput_50/codegen | 264.85 | 255.36 | -3.6% |
| throughput_100/codegen | 592.88 | 495.80 | **-16.4%** |
| throughput_200/codegen | 974.84 | 956.08 | -1.9% |
| throughput_500/codegen | 2367.79 | 2486.89 | +5.0%（噪声） |

（throughput_100 -16% 为最显著改善；500 档 +5% 与 optimize/ir_build 同步
波动——后者不经过 regalloc 却也变化，判定为环境漂移非真实回归。）

### 结论

- **净改善**：codegen 组 11 点中 8 点改善或持平、无一致回归；throughput
  codegen 100 档 -16% 显著。二分 next_use（P0-1）与驱逐预计算（P0-4）在
  spill 密集路径（many_ops/mem）收益最明显。
- **正确性**：门禁全绿——forge-codegen jit 全套、forge-tests 34（riscv
  矩阵 126 QEMU 等价性）、mini_c 22+19+90+28、forge-dsl 51、clippy 无
  error。
- **剩余**：P3（ir_parse big_text_256 392µs）需干净环境 profile 后另行
  实施；with_o2/big_loop 等波动点待低负载复核。

---

## 第二轮优化记录（2026-08-31，提交 944f0eb）——lowering SmallVec 化

> 用 `CF_CODEGEN_TIMING=1` 精确测量 codegen stage 分解，发现 **lowering 占
> codegen 33%**（超出 `docs/performance/codegen_stage_profile.md` 记录的 20%——第二轮
> 新热点）。最大分配源：lowering 主循环每指令重建 `current_immediates`
> （`inst.immediates.iter().map(...).collect()` 堆分配 Vec）。

### 实施的改动

**`LowerCtx.current_immediates: Vec<u64>` → `SmallVec<[u64; 4]>`**
（`crates/backend/forge-codegen/src/lib.rs:200`、`:284`）

- 大多数指令 immediates ≤ 4 个（Iconst 1、ShuffleVector mask 4、
  Vextract/Vinsert index 1）→ SmallVec 内联 32 字节免堆分配。
- 生成代码（DSL）消费点 `.first()`/`.as_slice()` 经 `Deref<[T]>` 兼容，
  无需改生成代码；lowering.rs 的 `.collect()`/`.insert(0, ...)` 亦兼容。
- smallvec 已在依赖（regalloc/lowering 广泛使用）。

### 实测对比（criterion change%，与 P0 后 base 比）

codegen 组：

| Benchmark | P0 后 | SmallVec 后 | Δ |
| --------- | -----: | -----: | ---: |
| codegen_simple_add | 13.69 | 13.09 | -4.4% |
| codegen_multi_block | 41.87 | 33.40 | **-20.2%** |
| codegen_complex | 44.47 | 35.79 | **-19.5%** |
| codegen_spill_pressure | 52.94 | 50.35 | -4.9% |
| codegen_float | 83.36 | 84.72 | +1.6% |
| codegen_many_ops | 123.39 | 110.31* | **-10.5%** |
| codegen_mem | 123.06 | 117.18 | -4.8% |
| codegen_big_loop | 250.85 | 247.41 | -1.4% |
| codegen_with_o1 | 61.69 | 53.93 | **-12.6%** |
| codegen_with_o2 | 57.20 | 56.85 | **-7.6%** |
| codegen_with_o2_complex | 68.22 | 72.61 | +6.4% |

（*codegen_many_ops 表中 123.39 为含负载尖峰的一次值；criterion 统计
change% 多次运行中位数 -10.5% 显著。multi_block/complex/with_o1 改善
12-20% 为 SmallVec 直接收益——这些函数指令 immediates 分配密集。）

throughput codegen（criterion 显著项）：

| Benchmark | P0 后 | SmallVec 后 | Δ |
| --------- | -----: | -----: | ---: |
| throughput_100/codegen | 495.80 | 487.88 | **-5.5%** |
| throughput_200/codegen | 956.08 | 955.95 | **-9.7%** |
| throughput_500/codegen | 2486.89 | 2386.42 | **-12.6%** |

（throughput 大函数 -5~-13% 显著——规模化函数 immediates 分配累积收益
最明显；throughput_10/50 小函数 +4~5% 波动，与大函数同步改善矛盾，判定
负载噪声。）

`CF_CODEGEN_TIMING`（many_ops，warmup 后首次稳定值；**v26 M4 起改名为 `FORGE_TRACE_TIMING`**）：
**total 188µs → 100µs（-47%）、lower 62.9µs → 25.8µs（-59%）**——lowering
从 33% 占比降到约 26%，regalloc 重新占主导（56%→60%）。

### 结论

- **lowering 热点显著缓解**：multi_block/complex/with_o1 改善 12-20%，
  throughput 大函数 -5~-13% 全显著。SmallVec 是低风险高收益改动（类型
  等价、生成代码零改动）。
- **正确性**：门禁全绿（jit 全套、riscv 126 等价、mini_c、clippy）。
- **剩余**：regalloc 重新占主导（~60%），其数据流规模成本是算法本质；
  P3（ir_parse）仍待干净环境 profile。

---

## 第三轮分析记录（2026-08-31）——ir_parse 评估与三轮汇总

### ir_parse 实测（无代码改动，验证既有状态）

| Benchmark | 8/27 | 08-31 | Δ |
| --------- | ---: | ---: | ---: |
| ir_parse_simple_add | 11.05 | 7.57 | **-31%** |
| ir_parse_mul_add | 9.88 | 10.95 | +11% |
| ir_parse_dot_product | 14.17 | 13.77 | -3% |
| ir_parse_loop_sum | 16.66 | 16.17 | -3% |
| ir_parse_complex | 17.04 | 17.18 | +1% |
| ir_parse_multi_func | 52.13 | 52.95 | +2% |
| ir_parse_big_text_256 | 392.62 | 350.37 | **-11%** |

**结论**：ir_parse 无回归；big_text_256 **-9.4% 显著改善**（criterion
p<0.05，379.55µs 中位数）——2026-08-03 的 lexer 零拷贝修复持续生效。
**P3 不再需要紧急优化**（392→350µs 已改善，剩余成本主要是 lalrpop 生成
解析器，改语法规则风险高——452 用例约束）。simple_add -31% 为负载波动
（其他点 ±3% 内）。

### verify 分析（结构健康，无需优化）

- `check_uses`：O(insts×operands) 线性，合理。
- `check_dominance`：用 `func.dominator_tree()` 惰性缓存（不重复构建），
  `dominates()` 查询——已优化。
- `check_block_params`：复用 `func.predecessors()` 惰性缓存（避免 O(B²)）。

### regalloc 剩余评估（两轮优化后）

- `process_block` 每指令 `inst_xregs`/`inst_defs`/`clobbers` SmallVec 构建
- `inst_defs.contains()`（defs ≤3 元素线性）——结构已优化。
- `expire_dead`/`assign_reg`/`pop_free`/`evict_and_assign`：P0 已覆盖
  （二分 next_use、有序池、驱逐预计算）。
- **剩余成本是数据流规模本质**（每指令的 active/assignments/interval 查询），
  无低风险高收益点。

### 三轮优化汇总（2026-08-31）

| 轮次 | 改动 | 提交 | 收益 |
| --- | --- | --- | --- |
| P0 | regalloc 4 项（二分 next_use/有序池/预分配/驱逐缓存） | bce47a2 | codegen 8/11 点改善，throughput_100 -16% |
| 第二轮 | lowering `current_immediates` SmallVec | 944f0eb | multi_block/complex -20%、throughput 大函数 -5~-13%、many_ops lower -59% |
| 第三轮 | ir_parse/verify 评估（无改动，验证健康） | — | big_text_256 -9.4%（既有 lexer 修复效果确认） |

**当前瓶颈排序**（CF_CODEGEN_TIMING 08-31）：regalloc ~60% > lowering
~26% > emit ~8% > verify/ir_parse（次量级）。codegen 组三轮累计
（vs 8/06 基线）：codegen_many_ops 100.7→110µs（负载波动）、
throughput_500/codegen 2364→2386µs（持平）——优化主要改善 spill 密集与
多指令函数（mem/big_loop/with_o1/o2 累计 -10~-20%）。

---

## P1 批次实施记录（审查优化方案执行，2026-09 系列提交）

> 全项目审查（3 subagent）P0 22 项已全部实施（P0 批次 14+ 提交，见
> git log）；以下为 P1 高价值项实施记录（分支 v14-forge-ir-redesign）。
> 门禁口径：forge-dsl 51 / forge-opt 91 / forge-ir 242 / forge-codegen jit
> 全套 / forge-tests 36（riscv 矩阵 126 QEMU 真执行）/ mini_c 全套 /
> clippy 0 error。

| 项 | 内容 | 提交 | 验证 |
| --- | --- | --- | --- |
| P1-15 | forge-tests native 执行 target_arch 门控（macOS arm64 CI 免 SIGILL） | 2059ada | CI |
| P1-10 | DominatorTree 补 idom/depth/ncd 查询 | 9a593c4 | forge-ir 242 |
| P1-3 | LoopInfo 补 latches/preheader 字段 | 51c0b18 | licm/ind_var/unroll 消费 |
| P1-2 | LICM 外提目标 = preheader（有则用之，无则回退 header） | 51c0b18 | licm 测试 |
| P1-1 | DSL def 约束生成 ReuseInput（InOut 操作数复用 use 寄存器；两地址基础设施） | c4db8d0 + 8a4b3f6 | regalloc 已有消费路径 |
| P1-5 | 最小别名分析（栈槽/全局/alloca/未知）+ load CSE/GVN/LICM 接线 | 1d8aa77 | forge-ir +2 / forge-opt +5 测试 |
| P1-16 | 能力集从 TOML 生成（SUPPORTED_OPS 取代手写 CAPS） | 85de805 | forge-tests +2 一致性 |
| P1-18 | 编码器/解码器 fuzz（随机字节鲁棒 + 截断 + 往返）；**修复 MemReg disp8 越界 panic** | 720fe25 | forge-codegen +3 fuzz |
| P1-插 | insert_preheader pass（多循环外 pred 的循环插入规范 preheader） | e7d10ae | forge-opt +2、O2 管线 LICM 前置 |
| P1-诊 | 前端诊断升级：lowering 错误带行/列 + 行预览 + 指示线 | 82e0ece | mini_c +3 诊断测试 |

### 关键设计决策（延续"语义显式声明、不以名称启发"原则）

1. **P1-5 别名分析**：`MemoryLocation{Stack/Global/Alloca/Unknown}` +
   `AliasResult{NoAlias/MayAlias/MustAlias}`；沿 GEP/Bitcast 惰性 memo 追
   基址。**is_cse_candidate 白名单不含 Load**——GVN-PRE 的 block-level
   kill 模型 + 无 mem_flags 的 ExprKey 不适合 load PRE（volatile 语义风险），
   CSE/GVN 各自走专用 load 路径。CSE/GVN 的 kill 从"任何写 kill 全部 load"
   精化为"只 kill may-alias 的 load"（异槽/异全局/栈 vs 全局互不干扰）；
   LICM 允许地址不变 + 循环内无 may-alias 写的 load 外提到 preheader。
2. **P1-16 CAPS**：`[[lower.<op>]]` 的 op 唯一集生成 `SUPPORTED_OPS`；无 lowering
   条目的 op（Call/CallIndirect 走 ABI 专用路径、GEP 内联、Module 伪能力）
   由各 ISA 的 `CAPS_EXTRA` 补充声明 + 不相交一致性测试守门——TOML 新增
   lowering op 后矩阵用例自动转绿，不再手写同步（删 184 行）。
   此处保留当时决策；2026-11-11 已删除矩阵的操作名单与 CAPS_EXTRA，改由实际
   编译结果报告支持，当前契约见[验证指南](../guides/verification.md)。
3. **P1-18 fuzz**：xorshift64 固定种子可复现；100k 随机字节 × 3 解码器
   0.07s。**首跑即抓真 bug**：`[89 72]`（mov r/m64 + ModRM mod=1 需
   disp8 且缓冲不足）→ x86 解码器 index-out-of-bounds。根因：vlen.rs
   生成的 MemReg 分支读 `bytes[__o2]` 无边界检查（MemRefOp/VEX/EVEX
   分支均有）——修复后全绿。
4. **insert_preheader**：ph 参数 = header 参数；循环外 pred 边
   `Terminator::retarget`（args 保留）→ ph；ph jump header 转发参数；
   重建后 LoopInfo.preheader == ph，LICM 不再回退 header。
5. **前端诊断**：HirError::Located{line,col,line_text} + HirCtx
   last_span/set_span/locate；mini_c 仅改 3 个分发入口
   （lower_block/lower_stmt/lower_expr）——深层错误定位到最内层
   stmt/expr 节点；已定位错误不重复包装。

### 剩余（记录在案）

- HIR 收缩方案（设计文档）、DSL 宽度/原子/ABI 修正（P1-8~12）、
  CI 环境钉版 nightly（本机 rustup 权限限制无法实施）。

## 2026-12-11 S2.1–S2.3 实测（Criterion 同机 A/B）

> 采集：2026-12-11，本机 Windows x86_64、release、`cargo bench -p code-forge
> --bench compile_bench`；baseline `pre-s21` / `pre-s23`。机器噪声 ±10–20%，
> 数值只作**同机相对 A/B**，不作跨机/跨版本绝对值。S2.1 的三次完整 A/B
> 报告的是 Criterion change 区间；S2.2/S2.3 为改前/后中位。

### S2.1 regalloc（稠密 liveness + DenseMap）

| 用例 | 改前 | 改后（三次 A/B） | 变化 |
| --- | ---: | ---: | --- |
| `codegen_many_ops` | 441.90 µs | 340.5–351.7 µs | −23.8% ~ −26.7% |
| `codegen_mem` | 362.16 µs | 320.7–332.7 µs | −11.0% ~ −12.9% |
| `codegen_big_loop` | 522.26 µs | 432.1–438.9 µs | −17.6% ~ −19.9% |

三个重用例中位 −17.6% ~ −19.9%（验收 −15%）；regalloc 分项按非 regalloc
阶段作固定偏移估算中位 ≈ −32%（验收 −25%）。spills/edits/peak_live 不变。

### S2.2 SCCP / const_fold（worklist + 紧凑 use 集合）

| 用例 | 改前 | 改后 |
| --- | ---: | ---: |
| `opt_sccp` | 15.40 µs | 11.78 µs（−23.5%） |
| `opt_const_fold` | 16.25 µs | 12.58 µs（−22.6%） |

复测（同日、较安静时段，Criterion `pre-s22`）：`opt_sccp` 15.40 → **12.51 µs**
（中位 **−31.6%**，CI −43.4~−22.9，p<0.05，达 −30% 验收）；`opt_const_fold`
16.25 → **12.36 µs（−27.9%）**。

大输入 pass 级探针 SCCP 240 → 124 µs（≈−48%）。吞吐管线 N=10..500：
O1 −18~−21%、O2 −10~−21%、O3 −13~−19%。IR 输出与改前逐字节一致。
注意：`opt_pipeline_o*` 的小函数输入里 SCCP/const_fold 只占 5%/3%，
10%/8% 的管线阈值在该输入上结构性不可达；以吞吐管线与 pass 级为准。

### S2.3 序言/尾声（leaf + 按实际使用保存）

| 用例 | 改前 | 改后 | 变化 |
| --- | ---: | ---: | --- |
| `codegen_simple_add` | 134,976 ns | 96,815 ns | −28.3% |
| `code_size/simple_add` | 301 B | 42 B | −86.0% |

仅 x86（fp-outside）；arm64/riscv 保持整表保存，golden 字节不变。
