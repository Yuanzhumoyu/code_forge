# Code Forge

**规范驱动的编译器基础设施**：用 TOML 描述 ISA、用 EBNF 描述语言，得到可运行的编码/解码/汇编/
降级/寄存器分配/JIT 后端，并可把同一套后端作为 **rustc codegen backend** 使用。

[![CI](https://github.com/Yuanzhumoyu/code_forge/actions/workflows/ci.yml/badge.svg)](https://github.com/Yuanzhumoyu/code_forge/actions/workflows/ci.yml)

## 它是什么

- **ISA-DSL v23（TOML 声明式后端）**：用 `isa/*.toml` 描述指令编码（通用 `segments` 字节流 / 定宽 / 混宽）、位域、开放 `[reg.*]` 能力类、字符串表达式谓词与降级规则；
  `isa_from_file!` 在编译期生成完整后端。发行后端由 [`isa/manifest.toml`](isa/manifest.toml) 统一登记，`forge-codegen/build.rs` 生成模块与目标工厂，编译请求直接持有后端实例。
- **语言用 EBNF 描述**（`.lx`）：词法 / 语法 → CST / AST → HIR → SSA IR → 优化 → 机器码。
  `forge-grammar` 仍在工作区；`forge-hir` / `mini_c` 已降级到 `examples/hir-demo/`，只作示例。
- **四份发行 ISA**：x86_64（`isa/x86/*`）、AArch64（`isa/arm64/*`）、RISC-V64、RISC-V32，四谱 `LINT-OP-GAP` 真缺口均已清零；有原生 JIT 与 QEMU 执行回归，各项执行、编译和缺测由门禁报告分别记录。
- **现代化中后端管线**：中端采用 `AeGraphPass` + `MemorySSA` + `KnownBits`/`SCEV`；后端采用双轨寄存器分配（O2/O3 Ion 风格 + O0 `FastAlloc`）、
  ISLE 确定性决策树降级、Ext-TSP 基本块布局与架构无关通用合法化。
- **rustc 后端**：`forge-rustc` 生成供 `-Zcodegen-backend` 加载的动态库及 Rust 下游使用的 rlib；
  回归覆盖标量、控制流、调用、
  聚合、枚举、alloc、闭包、`dyn`、DWARF、多 CGU 与负向 compile-fail。
- **JIT 可执行内存**：W^X、Windows RX/RW dual mapping、guard pages、64 KiB 块 + 64 B 子页
  分配器（`query`/`shrink`/`reset_jit_memory`）。详见
  [`docs/reference/jit-memory.md`](docs/reference/jit-memory.md)。

## 快速开始

下面的示例自动选用当前宿主的发行后端与宿主 C 调用约定，需要启用 `jit` 特性（根 crate 默认开启）。

```rust
use code_forge::prelude::*;

let mut jit = JitLoader::host();
let sig = FunctionSignature::void()
    .param(TypeId::I32)
    .param(TypeId::I32)
    .ret(TypeId::I32);
jit.define_function("add", sig, |b, params| {
    let sum = b.iadd(params[0], params[1]);
    b.ret(&[sum]);
})?;

let add = jit.bind::<extern "C" fn(i32, i32) -> i32>("add")?;
assert!(add.is_host_compatible());
// SAFETY: 此函数只对传入的整数相加，没有外部内存访问；绑定句柄借用 jit。
assert_eq!(unsafe { add.call(3, 4) }, 7);
# Ok::<(), Box<dyn std::error::Error>>(())
```

本段直接纳入根 crate 的文档测试：`cargo test -p code-forge --doc --features jit`。
`bind` 校验调用契约，执行仍由调用者承担 `unsafe` 责任。更完整的逐指令演示见
[`examples/jit_demo.rs`](examples/jit_demo.rs)。

根 crate 可选特性速查：

- `jit`（默认开启）：启用宿主 JIT 编译与可执行内存加载（`JitLoader::host()`）。
- `object-file`：启用 AOT 对象文件写出（`CompiledModule::emit_object` / `forge-object`）。
- `plugins`：启用动态后端插件加载与版本握手（`forge-plugin`）。
- `ir-text` / `ir-parse` / `llvm-ir`：启用 Forge IR / LLVM IR 文本打印与解析门面（与 `forge-codegen` 冷构建解耦）。

## Crate 地图

| Crate | 层 | 说明 |
| --- | --- | --- |
| `forge-ir` | 基础 | SSA IR、函数/模块、任意位宽整数与位模式常量、操作码元数据、二进制序列化 |
| `forge-ir-{forge,llvm}{,-text}` | 基础 | Forge/LLVM IR 文本解析与打印，与 `forge-codegen` 冷构建解耦 |
| `forge-{compile,object,test}-model` | 基础 | 跨层共享的编译选项、对象模型与测试契约数据结构 |
| `forge-isa-runtime` | 基础 | 生成物使用的 trait/数据型、后端目录、可执行内存 `mem`、CPU 探测、诊断通道 |
| `forge-abi-model` / `forge-abi` | 基础 | 调用约定：规则/绑定/计划三层；约定是使用者的数据，ISA 只申报能力 |
| `forge-opt` | 中层 | O1/O2/O3 优化流水线（`AeGraphPass`、`MemorySSA`、`KnownBits`、`SCEV`、内联/循环优化） |
| `forge-codegen` | 后端 | ISLE 决策树降级、双轨寄存器分配（Ion / O0 `FastAlloc`）、Ext-TSP 布局、通用合法化、发射与 JIT |
| `forge-dsl` / `forge-isa-dsl` | ISA 前端 | `isa_from_file!` proc-macro 与 ISA-DSL v23 编译器本体（模型/解析/校验/代码生成） |
| `forge-grammar` | 语言前端 | EBNF 解析、CST 构造、schema 驱动 AST 降级；下游示例已移出工作区 |
| `forge-object` | 工具 | ELF / PE / Mach-O 对象写出与重定位 |
| `forge-plugin` | 工具 | 动态后端加载、序列化协议、版本握手；产物与后端保留动态库所有权 |
| `forge-rustc` | 工具 | rustc codegen backend（nightly + `rustc-dev`） |
| `cargo-forge` | 工具 | 门禁执行、后端构建与 `inspect` 单文件 IR/VCode/反汇编检视 CLI |
| `forge-isa` | 工具 | ISA-DSL v23 静态校验、`lint`、`diff`、`fmt`、`abi` CLI |
| `forge-tests` | 工具 | 集成测试、ISA 编码黄金、JIT/汇编真执行与模糊测试 |

`forge-hir` / `forge-hir-macro` / `mini_c` 已移到 [`examples/hir-demo/`](examples/hir-demo/)，
不属于工作区门禁。

## 支持的 ISA

| ISA | 状态 | 谱 |
| --- | --- | --- |
| x86_64 | 编码/解码/汇编/寄存器分配/JIT 执行回归 | `isa/x86.toml`（入口 → `isa/x86/*`） |
| RISC-V64 | 后端 + QEMU 真执行矩阵 | `isa/riscv64.toml` |
| RISC-V32 | RV32IMAFD／ILP32D，LLVM 双向裸机执行；完整系统 ABI 继续验收 | `isa/riscv32.toml` |
| AArch64 | 后端 + QEMU 真执行矩阵 | `isa/arm64.toml`（入口 → `isa/arm64/*`） |

RV32 裸机 ILP32D 已有真实执行证据，完整 32 位 Linux 系统 ABI 仍待验收。
四份发行谱的 `LINT-OP-GAP` 宿主 IR 映射真缺口均已清零；`forge-isa-dsl` v23 通过 `arbitrary_isa_tests` 覆盖 Intel SDM / ARM ARM / RISC-V Spec 全编码形态及任意自定义架构（如大小端、`msb0`、地址/数据分离、向上增长栈、延迟槽、VLIW）。
i686 后端尚未提供；demo8/demo16 用于验证通用 IR/JIT 编译契约。
动态产物 `cdylib/dylib/proc-macro` 仍 fail-closed；对象层有最小 DLL 链接/导出验证。

## 构建与测试

工具链渠道及组件统一声明于 [rust-toolchain.toml](rust-toolchain.toml)，完整 rustc
身份由 [rustc-identity.json](rustc-identity.json) 固定。CI、CLI 和 e2e 读取同一配置。
首次准备环境可运行以下命令（验证脚本需要 Python 3.11 或以上）：

```bash
python verification/toolchain.py install
python verification/toolchain.py verify
```

`RUSTUP_HOME` 可显式指定工具链安装目录；脚本和 CLI 保留调用方的设置。

常用验证命令：

```bash
# 选择当前执行平台的门禁（也可选 linux / macos）
cargo run -p cargo-forge -- gate --subset windows

# 只跑后端
cargo run -p cargo-forge -- gate --subset rustc

# 单文件检视降级前 IR、优化/分配后 VCode 与目标反汇编
cargo run -p cargo-forge -- inspect path/to/file.rs

# 核验四份发行 ISA 谱的 IR 映射覆盖与静态体检
cargo run -p forge-isa -- lint isa/x86.toml isa/arm64.toml isa/riscv64.toml isa/riscv32.toml --ops crates/foundation/forge-ir/ops.toml

# 首页示例文档测试
cargo test -p code-forge --doc --features jit

# 全量 workspace（除 rustc 后端）
cargo test --workspace --exclude forge-rustc
```

开发与测试默认保留文件和行号信息、关闭增量缓存，默认同时构建 1 个包。
Cargo 中间缓存统一位于 `target/build`，各轮验证复用该目录。
本机内存紧张时可设置 `CARGO_BUILD_JOBS=1`，供当前 Cargo 及门禁启动的构建共同使用：

```powershell
$env:CARGO_BUILD_JOBS = "1"
cargo run -p cargo-forge -- gate --subset windows
```

完整变量调试、磁盘占用统计及缓存清理见[开发缓存与磁盘整理](docs/guides/development-storage.md)。

本地与 CI 的步骤统一声明于 [verification/gates.json](verification/gates.json)。
省略子集选择 all，其中含 Windows 宿主要求；不兼容平台、缺工具、跳过或零测试
执行都不能得到完整通过。新增验证步骤无需修改 Rust 执行器；用 `--list --json`
查看当前命令，日志与计数规则见[门禁指南](docs/guides/verification.md)。

`forge-rustc` 的 e2e 需要仓库根 `target/debug/forge_rustc.dll`，先
`cargo build -p forge-rustc`（或 `cargo-forge backend`）。真 `std` 示例见
[`examples/forge-rustc-std-hello/`](examples/forge-rustc-std-hello/README.md)，通过
`python verification/stdlib.py` 运行固定工具链下的 Forge／LLVM 完整输出对照。

## 文档

- 文档总索引：[`docs/README.md`](docs/README.md)
- ISA-DSL v23 规范：[`docs/reference/isa-dsl.md`](docs/reference/isa-dsl.md)；报错速查：
  [`docs/reference/isa-dsl-errors.md`](docs/reference/isa-dsl-errors.md)；教程：
  [`docs/guides/isa-dsl-tutorial.md`](docs/guides/isa-dsl-tutorial.md)
- 后端管线契约：[`docs/reference/backend-pipeline.md`](docs/reference/backend-pipeline.md)
- 调用约定：[`docs/reference/calling-conventions.md`](docs/reference/calling-conventions.md)
- JIT 内存：[`docs/reference/jit-memory.md`](docs/reference/jit-memory.md)
- 能力缺口台账：[`docs/reference/backend-gaps.md`](docs/reference/backend-gaps.md)
- 门禁与验证指南：[`docs/guides/verification.md`](docs/guides/verification.md)
- 变更日志：[`CHANGELOG.md`](CHANGELOG.md)
- 开发约定与测试口径：[`CLAUDE.md`](CLAUDE.md)

## 许可

**MIT 或 Apache-2.0 双许可**，任选其一：

- [`LICENSE-MIT`](LICENSE-MIT)
- [`LICENSE-APACHE`](LICENSE-APACHE)

除非你明确另行声明，任何有意提交给本项目的贡献（按 Apache-2.0 的定义）均按上述双许可授权，
不附加额外条款。
