# 编译器对比结果（生成）

> 本文件由 `python -B perf/render.py` 从 run JSON 生成，**不要手改**。
> 数据格式见 `perf/schema/run-v1.schema.json`；方法与噪声说明见
> `docs/performance/comparison-methodology.md`。

## 运行 20261206T164213Z-3ad16744e1a1

- 采集：2026-12-06T16:42:13.899918+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`3ad16744e1a1c8f79aff8171127d4fa1b57af529`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `-`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | code_size/complex/size | criterion | 1,124 | - | - | - | - | - | - | - | - |
| forge | code_size/many_ops/size | criterion | 1,057 | - | - | - | - | - | - | - | - |
| forge | code_size/multi_block/size | criterion | 1,073 | - | - | - | - | - | - | - | - |
| forge | code_size/simple_add/size | criterion | 864.7 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/complex | criterion | 1,055 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/loop | criterion | 1,055 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/many_ops | criterion | 1,060 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/simple_add | criterion | 887.9 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/complex | criterion | 26.4 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/loop | criterion | 28.9 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/many_ops | criterion | 31.1 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/simple_add | criterion | 7.92 | - | - | - | - | - | - | - | - |
| forge | comparison/setup/session | criterion | 79.4 | - | - | - | - | - | - | - | - |
| forge | comparison/size/complex | criterion | 1,036 | - | - | - | - | - | - | - | - |
| forge | comparison/size/loop | criterion | 1,038 | - | - | - | - | - | - | - | - |
| forge | comparison/size/many_ops | criterion | 1,045 | - | - | - | - | - | - | - | - |
| forge | comparison/size/simple_add | criterion | 879.8 | - | - | - | - | - | - | - | - |

### 对比

（本次运行没有生成配对比值。）

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| cranelift | perf/harness 尚未建立 |

## 运行 20261206T172218Z-6e5ab6b741e6

- 采集：2026-12-06T17:22:18.844064+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`6e5ab6b741e66bfa20519740de8cd117f60d3fca`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `-`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | code_size/complex/size | criterion | 965.6 | - | - | - | - | - | - | - | - |
| forge | code_size/many_ops/size | criterion | 1,006 | - | - | - | - | - | - | - | - |
| forge | code_size/multi_block/size | criterion | 1,008 | - | - | - | - | - | - | - | - |
| forge | code_size/simple_add/size | criterion | 830.7 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/complex | criterion | 958.7 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/loop | criterion | 991.1 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/many_ops | criterion | 1,031 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/simple_add | criterion | 823.4 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/complex | criterion | 25.8 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/loop | criterion | 29.5 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/many_ops | criterion | 31.6 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/simple_add | criterion | 8.16 | - | - | - | - | - | - | - | - |
| forge | comparison/setup/session | criterion | 78.1 | - | - | - | - | - | - | - | - |
| forge | comparison/size/complex | criterion | 962.7 | - | - | - | - | - | - | - | - |
| forge | comparison/size/loop | criterion | 978.5 | - | - | - | - | - | - | - | - |
| forge | comparison/size/many_ops | criterion | 1,021 | - | - | - | - | - | - | - | - |
| forge | comparison/size/simple_add | criterion | 834.7 | - | - | - | - | - | - | - | - |

### 对比

（本次运行没有生成配对比值。）

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| cranelift | perf/harness 尚未建立 |

## 运行 20261206T173523Z-3901c86fd42e

- 采集：2026-12-06T17:35:23.577855+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`3901c86fd42e996982a5e76a4d2488686ea55204`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `-`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | code_size/complex/size | criterion | 426.6 | - | - | - | - | - | - | - | - |
| forge | code_size/many_ops/size | criterion | 520.0 | - | - | - | - | - | - | - | - |
| forge | code_size/multi_block/size | criterion | 440.4 | - | - | - | - | - | - | - | - |
| forge | code_size/simple_add/size | criterion | 334.7 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/complex | criterion | 396.1 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/loop | criterion | 452.4 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/many_ops | criterion | 474.9 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/simple_add | criterion | 314.6 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/complex | criterion | 25.1 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/loop | criterion | 28.9 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/many_ops | criterion | 30.7 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/simple_add | criterion | 8.25 | - | - | - | - | - | - | - | - |
| forge | comparison/setup/session | criterion | 77.2 | - | - | - | - | - | - | - | - |
| forge | comparison/size/complex | criterion | 410.2 | - | - | - | - | - | - | - | - |
| forge | comparison/size/loop | criterion | 449.8 | - | - | - | - | - | - | - | - |
| forge | comparison/size/many_ops | criterion | 476.7 | - | - | - | - | - | - | - | - |
| forge | comparison/size/simple_add | criterion | 307.5 | - | - | - | - | - | - | - | - |

### 对比

（本次运行没有生成配对比值。）

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| cranelift | perf/harness 尚未建立 |

## 运行 20261206T185702Z-3dd3ad2816b6

- 采集：2026-12-06T18:57:02.843265+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`3dd3ad2816b64f8e90ce0aef8fe047f792686acc`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `-`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | code_size/complex/size | criterion | 340.9 | - | - | - | - | - | - | - | - |
| forge | code_size/many_ops/size | criterion | 413.6 | - | - | - | - | - | - | - | - |
| forge | code_size/multi_block/size | criterion | 375.0 | - | - | - | - | - | - | - | - |
| forge | code_size/simple_add/size | criterion | 245.7 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/complex | criterion | 333.3 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/loop | criterion | 374.2 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/many_ops | criterion | 413.2 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/simple_add | criterion | 243.4 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/complex | criterion | 28.0 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/loop | criterion | 28.2 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/many_ops | criterion | 31.5 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/simple_add | criterion | 7.99 | - | - | - | - | - | - | - | - |
| forge | comparison/setup/session | criterion | 76.7 | - | - | - | - | - | - | - | - |
| forge | comparison/size/complex | criterion | 327.6 | - | - | - | - | - | - | - | - |
| forge | comparison/size/loop | criterion | 359.6 | - | - | - | - | - | - | - | - |
| forge | comparison/size/many_ops | criterion | 415.7 | - | - | - | - | - | - | - | - |
| forge | comparison/size/simple_add | criterion | 256.6 | - | - | - | - | - | - | - | - |

### 对比

（本次运行没有生成配对比值。）

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| cranelift | perf/harness 尚未建立 |

## 运行 20261206T191617Z-c5cd9878d6de

- 采集：2026-12-06T19:16:17.914389+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`c5cd9878d6de2d58f00b20baf34dbd09b85f7ace`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `-`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | code_size/complex/size | criterion | 224.2 | - | - | - | - | - | - | - | - |
| forge | code_size/many_ops/size | criterion | 433.3 | - | - | - | - | - | - | - | - |
| forge | code_size/multi_block/size | criterion | 286.1 | - | - | - | - | - | - | - | - |
| forge | code_size/simple_add/size | criterion | 154.3 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/complex | criterion | 229.2 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/loop | criterion | 275.8 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/many_ops | criterion | 402.0 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/simple_add | criterion | 147.0 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/complex | criterion | 25.3 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/loop | criterion | 28.8 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/many_ops | criterion | 31.0 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/simple_add | criterion | 7.89 | - | - | - | - | - | - | - | - |
| forge | comparison/setup/session | criterion | 81.5 | - | - | - | - | - | - | - | - |
| forge | comparison/size/complex | criterion | 233.5 | - | - | - | - | - | - | - | - |
| forge | comparison/size/loop | criterion | 288.7 | - | - | - | - | - | - | - | - |
| forge | comparison/size/many_ops | criterion | 400.6 | - | - | - | - | - | - | - | - |
| forge | comparison/size/simple_add | criterion | 148.0 | - | - | - | - | - | - | - | - |

### 对比

（本次运行没有生成配对比值。）

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| cranelift | perf/harness 尚未建立 |

## 运行 20261207T044141Z-d0ed674e21d5

- 采集：2026-12-07T04:41:41.380242+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`d0ed674e21d5337fdb602c25510d00d2dce8aed0`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `-`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | code_size/complex/size | criterion | 218.6 | - | - | - | - | - | - | - | - |
| forge | code_size/many_ops/size | criterion | 387.6 | - | - | - | - | - | - | - | - |
| forge | code_size/multi_block/size | criterion | 259.1 | - | - | - | - | - | - | - | - |
| forge | code_size/simple_add/size | criterion | 133.0 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/complex | criterion | 217.0 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/loop | criterion | 263.5 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/many_ops | criterion | 371.5 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/simple_add | criterion | 132.3 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/complex | criterion | 25.3 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/loop | criterion | 28.8 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/many_ops | criterion | 30.3 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/simple_add | criterion | 7.88 | - | - | - | - | - | - | - | - |
| forge | comparison/setup/session | criterion | 76.2 | - | - | - | - | - | - | - | - |
| forge | comparison/size/complex | criterion | 213.0 | - | - | - | - | - | - | - | - |
| forge | comparison/size/loop | criterion | 257.6 | - | - | - | - | - | - | - | - |
| forge | comparison/size/many_ops | criterion | 393.2 | - | - | - | - | - | - | - | - |
| forge | comparison/size/simple_add | criterion | 133.2 | - | - | - | - | - | - | - | - |

### 对比

（本次运行没有生成配对比值。）

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| cranelift | perf/harness 尚未建立 |

## 运行 20261207T103507Z-1f5035a75fbf

- 采集：2026-12-07T10:35:07.681045+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`1f5035a75fbfdb2853067e3e3063ee7f02789ae8`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `-`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | code_size/complex/size | criterion | 200.9 | - | - | - | - | - | - | - | - |
| forge | code_size/many_ops/size | criterion | 375.4 | - | - | - | - | - | - | - | - |
| forge | code_size/multi_block/size | criterion | 258.3 | - | - | - | - | - | - | - | - |
| forge | code_size/simple_add/size | criterion | 129.6 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/complex | criterion | 215.9 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/loop | criterion | 249.7 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/many_ops | criterion | 379.3 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/simple_add | criterion | 125.2 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/complex | criterion | 24.7 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/loop | criterion | 28.7 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/many_ops | criterion | 31.3 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/simple_add | criterion | 7.85 | - | - | - | - | - | - | - | - |
| forge | comparison/setup/session | criterion | 73.3 | - | - | - | - | - | - | - | - |
| forge | comparison/size/complex | criterion | 203.7 | - | - | - | - | - | - | - | - |
| forge | comparison/size/loop | criterion | 258.8 | - | - | - | - | - | - | - | - |
| forge | comparison/size/many_ops | criterion | 370.8 | - | - | - | - | - | - | - | - |
| forge | comparison/size/simple_add | criterion | 125.2 | - | - | - | - | - | - | - | - |

### 对比

（本次运行没有生成配对比值。）

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| cranelift | perf/harness 尚未建立 |
