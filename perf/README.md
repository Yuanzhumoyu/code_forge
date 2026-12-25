# perf — 性能与编译器对比基座

本目录不属于 Cargo workspace；重依赖（Cranelift 等）只进 `perf/harness` 的独立
workspace，不进常规门禁。

## 命令

```bash
python -B perf/run.py identity                 # 工具/机器/提交身份
python -B perf/run.py validate                 # 校验 perf/baselines 下的 run-v1 JSON
python -B perf/run.py smoke                    # Forge Criterion 子集 + 机读 JSON
python -B perf/run.py collect                  # 从已有 Criterion 报告生成 JSON（不重跑）
python -B perf/run.py stdlib --levels 0 2      # Forge vs rustc/LLVM 整程序
python -B perf/run.py kernels                  # S3 内核：forge/llvm/gcc/cranelift 编译与运行
python -B perf/run.py full                     # 组合：Criterion + stdlib + 内核；asm 仍显式 unavailable
python -B perf/ratchet.py --previous 3         # 棘轮：按机器分组比较基线
python -B perf/render.py --input <run.json>    # 生成 docs/performance/COMPARISONS.md
```

## S3 内核对比（`kernels`、`harness`）

`perf/kernels/` 是三组逐位等价的内核（`simple_add`、`many_ops`、`loop`），每组各有
`.rs` 与 `.c`：

* forge 与 llvm 用**同一份** `.rs`（rustc 只换 codegen backend）；gcc 用等价的 `.c`；
  cranelift 由 `perf/harness` 用等价 IR 构建（后端级，不经 rustc 前端）。
* 内核协议：stdout 打印 `checksum=<u64>`，stderr 打印自计时的 `time_ns=<u64>`。
  运行器要求同一内核在各实现间的 checksum 逐位一致，否则这些用例记 `error`。
* 编译时间是进程墙钟（warmup 后交错采样）；运行时间取内核自计时，不含进程启动。
* forge 用 **release** 构建的 `forge-rustc` 后端（`debug` 后端会单方面抬高 Forge 的
  耗时）；`full` 的整程序对比与内核对比共用这一份。
* Cranelift 家族需要先构建 harness：
  `cargo build --release --manifest-path perf/harness/Cargo.toml`；未构建时该家族记
  `unavailable` 并给出原因。

缺工具必须 `unavailable` + 原因，不写 0，不静默省略。原始样本、产物与 Forge 的
codegen 事件留在 `target/perf/kernels/`，不入库。

## 环境变量（不写死本机目录）

| 变量 | 用途 |
| --- | --- |
| `FORGE_LLVM_BIN` | LLVM 工具目录（clang/llvm-objdump/llvm-readobj/ld.lld 等） |
| `FORGE_CLANG` / `FORGE_GCC` / `FORGE_AS` / `FORGE_LD` / `FORGE_OBJDUMP` | 显式工具路径 |
| `QEMU_AARCH64` / `QEMU_RISCV64` | QEMU 可执行文件；跨 ISA 只做正确性，不做性能计时 |
| `CARGO_HOME` / `TEMP` / `TMP` | 沙箱下指向仓库 `target/` 内，避免写用户目录或 C 盘 |

工具只从环境变量与 `PATH` 查找；缺失记 `unavailable` 与原因，不静默跳过。

## 噪声与数据

* 同机 Criterion `--save-baseline`/`--baseline`；外部工具 A/B 交错、31 样本、
  配对比值。
* 基线 append-only，放在 `perf/baselines/<host>/`；只存中位数/比值。
* `run-v1` 契约见 `perf/schema/run-v1.schema.json`；方法说明见
  `docs/performance/comparison-methodology.md`。
* 构建产物、原始日志、对象文件留在 `target/perf/`，不入库。
