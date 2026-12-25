# 编译器对比结果（生成）

> 本文件由 `python -B perf/render.py` 从 run JSON 生成，**不要手改**。
> 数据格式见 `perf/schema/run-v1.schema.json`；方法与噪声说明见
> `docs/performance/comparison-methodology.md`。

## 运行 20261224T145231Z-446091251841

- 采集：2026-12-24T14:52:32.000037+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`446091251841467bc1ac952ef28be8a2de707873`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `…`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | kernel:simple_add | O0 | 341,788 | 20,379,100 | 221696 | 166392 | 41699 | 6163 | 203 | 1758 | 13 |
| llvm | kernel:simple_add | O0 | 246,375 | 3,775,700 | 155136 | 105544 | 31265 | 5847 | - | - | - |
| forge | kernel:simple_add | O2 | 350,574 | 1,574,700 | 168960 | 120024 | 33818 | 5975 | 140 | 1119 | 14 |
| llvm | kernel:simple_add | O2 | 279,582 | 1,245,900 | 142848 | 99752 | 29447 | 5588 | - | - | - |
| forge | kernel:many_ops | O0 | 345,350 | 50,519,500 | 226304 | 170424 | 42393 | 6172 | 209 | 1793 | 13 |
| llvm | kernel:many_ops | O0 | 249,138 | 5,147,700 | 155136 | 105656 | 31287 | 5847 | - | - | - |
| forge | kernel:many_ops | O2 | 356,789 | 4,754,800 | 168960 | 120216 | 33846 | 5975 | 141 | 1113 | 14 |
| llvm | kernel:many_ops | O2 | 281,540 | 4,598,700 | 143360 | 99864 | 29476 | 5588 | - | - | - |
| forge | kernel:loop | O0 | 337,738 | 18,824,000 | 222720 | 166904 | 41804 | 6169 | 205 | 1768 | 13 |
| llvm | kernel:loop | O0 | 247,323 | 6,095,000 | 155136 | 105624 | 31274 | 5849 | - | - | - |
| forge | kernel:loop | O2 | 350,026 | 4,677,200 | 168960 | 120216 | 33836 | 5978 | 141 | 1124 | 14 |
| llvm | kernel:loop | O2 | 282,176 | 4,641,500 | 143360 | 99848 | 29472 | 5589 | - | - | - |

### 对比

| a | b | metric | ratio | 95% CI | n | verdict |
| --- | --- | --- | ---: | --- | ---: | --- |
| forge/simple_add/O0 | llvm/simple_add/O0 | compile_us | 1.39 | 1.36–1.42 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | llvm/simple_add/O0 | runtime_ns_per_iter | 5.38 | 5.28–5.54 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | compile_us | 1.26 | 1.24–1.26 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | runtime_ns_per_iter | 1.27 | 1.22–1.29 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | compile_us | 1.38 | 1.30–1.42 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | runtime_ns_per_iter | 9.87 | 9.68–9.96 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | compile_us | 1.27 | 1.24–1.33 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | runtime_ns_per_iter | 1.03 | 1.03–1.04 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | compile_us | 1.37 | 1.35–1.40 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | runtime_ns_per_iter | 3.10 | 3.06–3.14 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | compile_us | 1.24 | 1.23–1.26 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | runtime_ns_per_iter | 1.00 | 1.00–1.01 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
