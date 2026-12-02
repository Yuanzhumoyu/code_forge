# Code Forge

**规范驱动的编译器基础设施**：用 TOML 描述 ISA、用 EBNF 描述语言，得到可运行的编码/解码/汇编/
降级/寄存器分配/JIT 后端，并可把同一套后端作为 **rustc codegen backend** 使用。

[![CI](https://github.com/Yuanzhumoyu/code_forge/actions/workflows/ci.yml/badge.svg)](https://github.com/Yuanzhumoyu/code_forge/actions/workflows/ci.yml)

## 它是什么

- **ISA 用 TOML 描述**（`isa/*.toml`）：指令编码、位域、汇编模板、降级规则、机器事实；
  `isa_from_file!` 在编译期生成完整后端。发行后端由 [`isa/manifest.toml`](isa/manifest.toml)
  统一登记，`forge-codegen/build.rs` 生成模块与目标工厂，编译请求直接持有后端实例。
- **语言用 EBNF 描述**（`.lx`）：词法 / 语法 → CST / AST → HIR → SSA IR → 优化 → 机器码。
  `forge-grammar` 仍在工作区；`forge-hir` / `mini_c` 已降级到 `examples/hir-demo/`，只作示例。
- **三套真实后端**：x86_64、RISC-V64、AArch64；有原生 JIT 与 QEMU 执行回归，
  各项执行、编译和缺测由门禁报告分别记录。
- **rustc 后端**：`forge-rustc` 生成供 `-Zcodegen-backend` 加载的动态库及 Rust 下游使用的 rlib；
  回归覆盖标量、控制流、调用、
  聚合、枚举、alloc、闭包、`dyn`、DWARF、多 CGU 与负向 compile-fail。
- **JIT 可执行内存**：W^X、Windows RX/RW dual mapping、guard pages、64 KiB 块 + 64 B 子页
  分配器（`query`/`shrink`/`reset_jit_memory`）。详见
  [`docs/reference/jit-memory.md`](docs/reference/jit-memory.md)。

## 快速开始

下面的示例在 x86_64 宿主运行，需要启用 `jit` 特性（根 crate 默认开启）。

```rust
use code_forge::backend::arch::x86;
use code_forge::backend::jit::JitLoader;
use code_forge::backend::TargetMachine;
use code_forge::ir::*;

let machine = x86::TargetMachine::new();
let host = machine.host_abi().ok_or("当前平台缺少宿主 ABI 参照")?;
let sig = FunctionSignature::new(&[(TypeId::I32, "a"), (TypeId::I32, "b")], &[TypeId::I32])
    .with_calling_convention(CallConvId::named(host.convention()));
let mut jit = JitLoader::new(machine);
jit.add_function("add", &sig, |b| {
    let (entry, params) =
        b.create_block_with_params(&[(TypeId::I32, "a"), (TypeId::I32, "b")]);
    b.switch_to_block(entry);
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

## Crate 地图

| Crate | 层 | 说明 |
| --- | --- | --- |
| `forge-ir` | 基础 | SSA IR、函数/模块、任意位宽整数与位模式常量、操作码元数据、二进制序列化 |
| `forge-isa-runtime` | 基础 | 生成物使用的 trait/数据型、后端目录、可执行内存 `mem`、CPU 探测、诊断通道 |
| `forge-abi-model` / `forge-abi` | 基础 | 调用约定：规则/绑定/计划三层；约定是使用者的数据，ISA 只申报能力 |
| `forge-opt` | 中层 | 优化流水线（O1/O2/O3）与合法化；优化默认关闭直到有真执行证据 |
| `forge-codegen` | 后端 | ISA 降级、寄存器分配、发射、对象写出、JIT；发行后端由 manifest 生成 |
| `forge-dsl` / `forge-isa-dsl` | ISA 前端 | `isa_from_file!` proc-macro 与 DSL 编译器本体（模型/解析/校验/代码生成） |
| `forge-grammar` | 语言前端 | EBNF 解析、CST 构造、schema 驱动 AST 降级；下游示例已移出工作区 |
| `forge-object` | 工具 | ELF / PE / Mach-O 对象写出与重定位 |
| `forge-plugin` | 工具 | 动态后端加载、序列化协议、版本握手；产物与后端保留动态库所有权 |
| `forge-rustc` | 工具 | rustc codegen backend（nightly + `rustc-dev`） |
| `forge-tests` | 工具 | 集成测试、ISA 编码黄金、JIT/汇编真执行与模糊测试 |

`forge-hir` / `forge-hir-macro` / `mini_c` 已移到 [`examples/hir-demo/`](examples/hir-demo/)，
不属于工作区门禁。

## 支持的 ISA

| ISA | 状态 | 谱 |
| --- | --- | --- |
| x86_64 | 编码/解码/汇编/寄存器分配/JIT 执行回归 | `isa/x86.toml` |
| RISC-V64 | 后端 + QEMU 真执行矩阵 | `isa/riscv64.toml` |
| RISC-V32 | RV32IMAFD／ILP32D，LLVM 双向裸机执行；完整系统 ABI 继续验收 | `isa/riscv32.toml` |
| AArch64 | 后端 + QEMU 真执行矩阵 | `isa/arm64.toml` |

RV32 裸机 ILP32D 已有真实执行证据，完整 32 位 Linux 系统 ABI 仍待验收。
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
- ISA-DSL 规范：[`docs/reference/isa-dsl.md`](docs/reference/isa-dsl.md)；教程：
  [`docs/guides/isa-dsl-tutorial.md`](docs/guides/isa-dsl-tutorial.md)
- 后端管线契约：[`docs/reference/backend-pipeline.md`](docs/reference/backend-pipeline.md)
- 调用约定：[`docs/reference/calling-conventions.md`](docs/reference/calling-conventions.md)
- JIT 内存：[`docs/reference/jit-memory.md`](docs/reference/jit-memory.md)
- 能力缺口台账：[`docs/reference/backend-gaps.md`](docs/reference/backend-gaps.md)
- 开发约定与测试口径：[`CLAUDE.md`](CLAUDE.md)

## 许可

**MIT 或 Apache-2.0 双许可**，任选其一：

- [`LICENSE-MIT`](LICENSE-MIT)
- [`LICENSE-APACHE`](LICENSE-APACHE)

除非你明确另行声明，任何有意提交给本项目的贡献（按 Apache-2.0 的定义）均按上述双许可授权，
不附加额外条款。
