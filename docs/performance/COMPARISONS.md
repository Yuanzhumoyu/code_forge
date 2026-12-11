# 编译器对比结果（生成）

> 本文件由 `python -B perf/render.py` 从 run JSON 生成，**不要手改**。
> 数据格式见 `perf/schema/run-v1.schema.json`；方法与噪声说明见
> `docs/performance/comparison-methodology.md`。

## 运行 20261211T140553Z-7b860c0de170

- 采集：2026-12-11T14:05:53.170116+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`7b860c0de170438dda51dacaf8551b994f0ba749`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `…`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | kernel:simple_add | O0 | 410,054 | 99,154,700 | 285696 | 228952 | 56688 | 6789 | 741 | 5252 | 12 |
| llvm | kernel:simple_add | O0 | 255,712 | 3,764,300 | 155136 | 105544 | 31265 | 5847 | - | - | - |
| gcc | kernel:simple_add | O0 | 834,524 | 935,500 | 74774 | 19504 | 5906 | 1384 | - | - | - |
| forge | kernel:simple_add | O2 | 371,387 | 23,047,800 | 229888 | 179880 | 45899 | 6366 | 723 | 4656 | 13 |
| llvm | kernel:simple_add | O2 | 284,573 | 1,290,700 | 142848 | 99752 | 29447 | 5588 | - | - | - |
| gcc | kernel:simple_add | O2 | 897,284 | 931,500 | 74370 | 19408 | 5877 | 1382 | - | - | - |
| forge | kernel:many_ops | O0 | 423,825 | 280,358,700 | 297984 | 241384 | 59205 | 6824 | 831 | 5998 | 12 |
| llvm | kernel:many_ops | O0 | 256,176 | 5,022,600 | 155136 | 105656 | 31287 | 5847 | - | - | - |
| gcc | kernel:many_ops | O0 | 838,397 | 4,764,100 | 74774 | 19696 | 5943 | 1384 | - | - | - |
| forge | kernel:many_ops | O2 | 382,184 | 77,461,300 | 236032 | 186328 | 47306 | 6366 | 752 | 4824 | 13 |
| llvm | kernel:many_ops | O2 | 286,523 | 4,769,000 | 143360 | 99864 | 29476 | 5588 | - | - | - |
| gcc | kernel:many_ops | O2 | 922,871 | 5,091,400 | 74882 | 19520 | 5905 | 1382 | - | - | - |
| forge | kernel:loop | O0 | 445,548 | 188,967,800 | 288256 | 231640 | 57216 | 6809 | 765 | 5394 | 12 |
| llvm | kernel:loop | O0 | 269,308 | 5,893,300 | 155136 | 105624 | 31274 | 5849 | - | - | - |
| gcc | kernel:loop | O0 | 909,653 | 10,495,500 | 74774 | 19552 | 5909 | 1386 | - | - | - |
| forge | kernel:loop | O2 | 375,285 | 22,646,200 | 230912 | 181128 | 46140 | 6374 | 740 | 4743 | 13 |
| llvm | kernel:loop | O2 | 287,799 | 4,791,100 | 143360 | 99848 | 29472 | 5589 | - | - | - |
| gcc | kernel:loop | O2 | 892,121 | 4,788,800 | 74882 | 19472 | 5890 | 1383 | - | - | - |
| cranelift | kernel:simple_add | O0 | 340.1 | 939,800 | - | - | - | - | - | - | - |
| cranelift | kernel:simple_add | O2 | 378.5 | 919,700 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O0 | 472.4 | 4,949,100 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O2 | 585.2 | 5,056,800 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O0 | 478.1 | 5,858,400 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O2 | 570.0 | 5,846,000 | - | - | - | - | - | - | - |

### 对比

| a | b | metric | ratio | 95% CI | n | verdict |
| --- | --- | --- | ---: | --- | ---: | --- |
| forge/simple_add/O0 | llvm/simple_add/O0 | compile_us | 1.60 | 1.57–1.64 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | llvm/simple_add/O0 | runtime_ns_per_iter | 26.3 | 26.0–26.7 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.49 | 0.48–0.50 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 105.6 | 105.1–106.5 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.31 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 3.97 | 3.89–4.11 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/simple_add/O2 | llvm/simple_add/O2 | compile_us | 1.30 | 1.28–1.31 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | runtime_ns_per_iter | 18.1 | 17.6–18.5 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.41 | 0.41–0.41 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 24.9 | 24.7–25.3 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.32 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 1.39 | 1.36–1.42 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O0 | llvm/many_ops/O0 | compile_us | 1.66 | 1.63–1.67 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | runtime_ns_per_iter | 55.8 | 55.4–56.6 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.51 | 0.50–0.51 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 58.9 | 58.3–59.3 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.31 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 1.05 | 1.04–1.07 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O2 | llvm/many_ops/O2 | compile_us | 1.33 | 1.32–1.35 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | runtime_ns_per_iter | 16.3 | 15.6–16.7 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.41 | 0.41–0.42 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 15.1 | 14.2–16.3 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.31 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 0.97 | 0.89–1.02 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O0 | llvm/loop/O0 | compile_us | 1.65 | 1.54–1.88 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | runtime_ns_per_iter | 32.1 | 31.7–32.3 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | gcc/loop/O0 | compile_us | 0.50 | 0.49–0.53 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 18.1 | 17.8–18.1 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O0 | gcc/loop/O0 | compile_us | 0.30 | 0.27–0.33 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 0.56 | 0.55–0.57 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O2 | llvm/loop/O2 | compile_us | 1.31 | 1.28–1.33 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | runtime_ns_per_iter | 4.82 | 4.75–5.03 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | gcc/loop/O2 | compile_us | 0.42 | 0.42–0.43 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 4.72 | 4.62–5.10 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O2 | gcc/loop/O2 | compile_us | 0.32 | 0.32–0.33 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.00 | 0.97–1.02 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
