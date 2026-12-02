# 测试夹具：ISA-DSL 示例谱（非发行后端）

这些 TOML 只服务于 `forge-codegen` 的测试：指令集极小，便于对
汇编器/解码器/编码器/lowering 做穷尽断言。它们**不**属于
`forge-codegen` 的公开面——库本体只有 `x86` / `arm64` /
`riscv64` 这类真实后端（见 `crates/backend/forge-codegen/src/arch/`）。

| 文件 | 用途 |
| --- | --- |
| `demo.toml` | 同助记符多宽度自动分发（`add`/`mov` 按操作数类分发到 16/32/64 位编码） |
| `demo8.toml` | **1 字节寄存器** ISA（唯一 `[reg.gpr1]` 组）——「寄存器宽度写死」回归夹具 |
| `demo_inst8.toml` | **8 位指令字** ISA；label 域在字内（bits 0..2）——「指令字宽写死」回归夹具 |
| `demo_inst12.toml` | **12 位指令字**（非 8 倍数）：2 字节存储 + 填充位必须为 0 |
| `demo_inst100.toml` | **100 位指令字**（13 字节，超机器字）：位域落在 bit 92..100 |
| `demo_mixed16_32.toml` | **混合字长**（`[encoding] kind = "mixed"`，`widths = [16, 32]`）：低 2 位判别短/长编码，解码按字长升序分组 |
| `include_root.toml` + `include_base.toml` | **多文件组合**（v18 S7d）：根文件 `include` 片段 + `[[override]]` 覆盖 `[meta].version`；两份谱的指令合成一个模块（用例 `tests/include_tests.rs`） |

ISA 声明集中在 `tests/isa/declarations/`，构建脚本只跟踪该目录及谱的全部来源。
普通测试通过 `include!("isa/declarations/<测试名>.rs")` 引入自己需要的声明；
新增文件自动被发现，不必修改构建脚本。保持宏参数只声明一次，避免普通测试保存
触发发行库重编，也避免将全部夹具编入每个测试。

共享宿住方式见 `tests/common/mod.rs`：`forge_dsl::isa_from_file!("…")` 让生成代码落在测试
crate 里、路径一律指运行时 crate（`forge_isa_runtime::…`，v19 V1b 起；没有 `krate` 参数）。
`include_root.toml` 在那里被展开**两次**：一次默认（全部件），一次用
`name = "include_enc"` + `parts = ["encode"]`（同一份谱只生成编码器，证明部件选择
在真实宏路径上成立）。

回归守卫：`tests/library_surface.rs`（库源码/仓库根 `isa/` 不得再出现 demo 谱）。
字宽方向的规范见 `docs/reference/isa-dsl.md` 的「`[encoding]` — 指令宽度三态」与
「指令字宽」两节；生成期自测（v18 S6）见同文档「生成期自测（`__spec_tests`）」节
——夹具在 `tests/common/mod.rs` 里用 `spec_tests = false` 宿住（避免同一份谱被多个
测试二进制重复展开），由 `tests/spec_tests.rs` 重新打开其中三个极端形状夹具。
