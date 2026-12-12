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

## 运行 20261211T145829Z-f929170e6388

- 采集：2026-12-11T14:58:29.969660+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`f929170e6388d8dd8f9f5a1a45eb29b97e3789ba`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `…`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | kernel:simple_add | O0 | 380,300 | 37,421,600 | 254464 | 198232 | 50764 | 6387 | 507 | 3931 | 12 |
| llvm | kernel:simple_add | O0 | 262,435 | 3,881,200 | 155136 | 105544 | 31265 | 5847 | - | - | - |
| gcc | kernel:simple_add | O0 | 858,560 | 952,000 | 74774 | 19504 | 5906 | 1384 | - | - | - |
| forge | kernel:simple_add | O2 | 360,078 | 4,826,100 | 211456 | 161528 | 42263 | 6121 | 539 | 3650 | 12 |
| llvm | kernel:simple_add | O2 | 297,166 | 1,297,300 | 142848 | 99752 | 29447 | 5588 | - | - | - |
| gcc | kernel:simple_add | O2 | 930,770 | 944,800 | 74370 | 19408 | 5877 | 1382 | - | - | - |
| forge | kernel:many_ops | O0 | 389,116 | 149,076,100 | 265216 | 208744 | 52901 | 6401 | 587 | 4599 | 12 |
| llvm | kernel:many_ops | O0 | 264,487 | 5,036,900 | 155136 | 105656 | 31287 | 5847 | - | - | - |
| gcc | kernel:many_ops | O0 | 868,421 | 4,864,500 | 74774 | 19696 | 5943 | 1384 | - | - | - |
| forge | kernel:many_ops | O2 | 356,669 | 22,663,100 | 213504 | 163672 | 42687 | 6121 | 568 | 3800 | 12 |
| llvm | kernel:many_ops | O2 | 291,992 | 4,741,800 | 143360 | 99864 | 29476 | 5588 | - | - | - |
| gcc | kernel:many_ops | O2 | 935,735 | 4,666,900 | 74882 | 19520 | 5905 | 1382 | - | - | - |
| forge | kernel:loop | O0 | 384,483 | 64,054,700 | 256512 | 200040 | 51126 | 6395 | 519 | 3991 | 12 |
| llvm | kernel:loop | O0 | 267,072 | 5,995,600 | 155136 | 105624 | 31274 | 5849 | - | - | - |
| gcc | kernel:loop | O0 | 861,526 | 10,731,800 | 74774 | 19552 | 5909 | 1386 | - | - | - |
| forge | kernel:loop | O2 | 363,991 | 13,589,000 | 212480 | 162632 | 42483 | 6125 | 552 | 3717 | 12 |
| llvm | kernel:loop | O2 | 295,747 | 4,875,700 | 143360 | 99848 | 29472 | 5589 | - | - | - |
| gcc | kernel:loop | O2 | 939,670 | 4,873,600 | 74882 | 19472 | 5890 | 1383 | - | - | - |
| cranelift | kernel:simple_add | O0 | 343.1 | 925,100 | - | - | - | - | - | - | - |
| cranelift | kernel:simple_add | O2 | 392.1 | 937,900 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O0 | 479.5 | 5,066,200 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O2 | 598.3 | 5,018,300 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O0 | 482.9 | 5,926,900 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O2 | 572.8 | 5,908,300 | - | - | - | - | - | - | - |

### 对比

| a | b | metric | ratio | 95% CI | n | verdict |
| --- | --- | --- | ---: | --- | ---: | --- |
| forge/simple_add/O0 | llvm/simple_add/O0 | compile_us | 1.44 | 1.43–1.48 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | llvm/simple_add/O0 | runtime_ns_per_iter | 9.80 | 9.62–9.93 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.44 | 0.43–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 39.0 | 38.2–40.1 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.31 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 4.05 | 3.95–4.12 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/simple_add/O2 | llvm/simple_add/O2 | compile_us | 1.21 | 1.14–1.23 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | runtime_ns_per_iter | 3.75 | 3.63–3.82 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.38 | 0.38–0.39 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 5.08 | 4.95–5.21 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.32 | 0.31–0.34 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 1.34 | 1.31–1.39 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O0 | llvm/many_ops/O0 | compile_us | 1.47 | 1.45–1.50 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | runtime_ns_per_iter | 29.5 | 28.7–29.8 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.45 | 0.44–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 30.6 | 29.8–31.5 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 1.04 | 1.03–1.05 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O2 | llvm/many_ops/O2 | compile_us | 1.22 | 1.21–1.23 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | runtime_ns_per_iter | 4.72 | 4.63–4.80 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.38 | 0.38–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 4.81 | 4.70–4.96 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.31 | 0.31–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.02 | 1.00–1.03 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O0 | llvm/loop/O0 | compile_us | 1.45 | 1.42–1.46 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | runtime_ns_per_iter | 10.7 | 10.5–10.8 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | gcc/loop/O0 | compile_us | 0.45 | 0.44–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 5.96 | 5.86–6.09 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O0 | gcc/loop/O0 | compile_us | 0.31 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 0.56 | 0.56–0.57 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O2 | llvm/loop/O2 | compile_us | 1.22 | 1.20–1.24 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | runtime_ns_per_iter | 2.77 | 2.72–2.79 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | gcc/loop/O2 | compile_us | 0.39 | 0.37–0.39 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 2.78 | 2.75–2.82 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O2 | gcc/loop/O2 | compile_us | 0.31 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.01 | 1.00–1.02 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |

## 运行 20261211T150812Z-b7500963ef15

- 采集：2026-12-11T15:08:12.440715+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`b7500963ef15213e3aebb95627fb67a399e21fc3`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `…`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | kernel:simple_add | O0 | 422,177 | 37,534,700 | 254464 | 198232 | 50764 | 6387 | 507 | 3931 | 12 |
| llvm | kernel:simple_add | O0 | 296,027 | 3,947,600 | 155136 | 105544 | 31265 | 5847 | - | - | - |
| gcc | kernel:simple_add | O0 | 968,324 | 989,100 | 74774 | 19504 | 5906 | 1384 | - | - | - |
| forge | kernel:simple_add | O2 | 390,045 | 4,285,100 | 207872 | 158200 | 41605 | 6118 | 499 | 3273 | 13 |
| llvm | kernel:simple_add | O2 | 321,944 | 1,378,700 | 142848 | 99752 | 29447 | 5588 | - | - | - |
| gcc | kernel:simple_add | O2 | 1,021,529 | 992,800 | 74370 | 19408 | 5877 | 1382 | - | - | - |
| forge | kernel:many_ops | O0 | 417,641 | 153,145,300 | 265216 | 208744 | 52901 | 6401 | 587 | 4599 | 12 |
| llvm | kernel:many_ops | O0 | 279,855 | 5,257,100 | 155136 | 105656 | 31287 | 5847 | - | - | - |
| gcc | kernel:many_ops | O0 | 953,794 | 4,976,300 | 74774 | 19696 | 5943 | 1384 | - | - | - |
| forge | kernel:many_ops | O2 | 409,010 | 20,278,100 | 209920 | 160200 | 41993 | 6118 | 528 | 3399 | 13 |
| llvm | kernel:many_ops | O2 | 324,240 | 4,637,300 | 143360 | 99864 | 29476 | 5588 | - | - | - |
| gcc | kernel:many_ops | O2 | 1,087,815 | 4,768,300 | 74882 | 19520 | 5905 | 1382 | - | - | - |
| forge | kernel:loop | O0 | 380,888 | 64,027,600 | 256512 | 200040 | 51126 | 6395 | 519 | 3991 | 12 |
| llvm | kernel:loop | O0 | 260,207 | 6,083,400 | 155136 | 105624 | 31274 | 5849 | - | - | - |
| gcc | kernel:loop | O0 | 862,312 | 10,508,000 | 74774 | 19552 | 5909 | 1386 | - | - | - |
| forge | kernel:loop | O2 | 387,210 | 9,536,700 | 208896 | 159208 | 41808 | 6122 | 511 | 3322 | 13 |
| llvm | kernel:loop | O2 | 317,521 | 4,822,500 | 143360 | 99848 | 29472 | 5589 | - | - | - |
| gcc | kernel:loop | O2 | 1,007,466 | 4,866,200 | 74882 | 19472 | 5890 | 1383 | - | - | - |
| cranelift | kernel:simple_add | O0 | 346.0 | 951,100 | - | - | - | - | - | - | - |
| cranelift | kernel:simple_add | O2 | 398.6 | 982,400 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O0 | 486.2 | 5,167,800 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O2 | 598.0 | 5,200,300 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O0 | 490.3 | 5,990,800 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O2 | 582.4 | 6,005,300 | - | - | - | - | - | - | - |

### 对比

| a | b | metric | ratio | 95% CI | n | verdict |
| --- | --- | --- | ---: | --- | ---: | --- |
| forge/simple_add/O0 | llvm/simple_add/O0 | compile_us | 1.45 | 1.43–1.53 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | llvm/simple_add/O0 | runtime_ns_per_iter | 9.59 | 9.35–9.78 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.43 | 0.41–0.47 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 38.5 | 37.5–39.3 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.30 | 0.29–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 4.02 | 3.86–4.17 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/simple_add/O2 | llvm/simple_add/O2 | compile_us | 1.21 | 1.16–1.26 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | runtime_ns_per_iter | 3.13 | 2.85–3.21 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.38 | 0.37–0.40 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 4.44 | 4.20–4.54 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.31 | 0.30–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 1.39 | 1.33–1.47 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O0 | llvm/many_ops/O0 | compile_us | 1.46 | 1.41–1.55 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | runtime_ns_per_iter | 29.2 | 28.7–29.6 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.44 | 0.42–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 30.7 | 30.5–31.1 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.30 | 0.28–0.30 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 1.06 | 1.03–1.08 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O2 | llvm/many_ops/O2 | compile_us | 1.22 | 1.16–1.26 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | runtime_ns_per_iter | 4.34 | 4.24–4.42 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.38 | 0.33–0.39 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 4.22 | 4.18–4.30 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.30 | 0.28–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 0.99 | 0.96–1.00 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O0 | llvm/loop/O0 | compile_us | 1.47 | 1.45–1.48 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | runtime_ns_per_iter | 10.6 | 10.3–10.8 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | gcc/loop/O0 | compile_us | 0.44 | 0.44–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 6.11 | 5.97–6.22 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O0 | gcc/loop/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 0.57 | 0.57–0.58 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O2 | llvm/loop/O2 | compile_us | 1.22 | 1.20–1.31 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | runtime_ns_per_iter | 1.96 | 1.91–2.00 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | gcc/loop/O2 | compile_us | 0.39 | 0.37–0.42 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.95 | 1.91–1.98 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O2 | gcc/loop/O2 | compile_us | 0.31 | 0.31–0.34 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 0.99 | 0.98–1.01 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |

## 运行 20261211T155411Z-846fac976227

- 采集：2026-12-11T15:54:11.491859+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`846fac976227e4f3c4626b313007ee038871937f`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `…`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | kernel:simple_add | O0 | 384,318 | 37,637,700 | 252928 | 196824 | 50467 | 6387 | 510 | 3928 | 12 |
| llvm | kernel:simple_add | O0 | 261,364 | 3,887,400 | 155136 | 105544 | 31265 | 5847 | - | - | - |
| gcc | kernel:simple_add | O0 | 869,143 | 950,700 | 74774 | 19504 | 5906 | 1384 | - | - | - |
| forge | kernel:simple_add | O2 | 351,113 | 2,412,600 | 201216 | 151832 | 40332 | 6123 | 455 | 3043 | 13 |
| llvm | kernel:simple_add | O2 | 292,079 | 1,271,800 | 142848 | 99752 | 29447 | 5588 | - | - | - |
| gcc | kernel:simple_add | O2 | 921,794 | 969,400 | 74370 | 19408 | 5877 | 1382 | - | - | - |
| forge | kernel:many_ops | O0 | 385,895 | 129,705,700 | 262656 | 206248 | 52345 | 6401 | 590 | 4587 | 12 |
| llvm | kernel:many_ops | O0 | 261,573 | 5,190,200 | 155136 | 105656 | 31287 | 5847 | - | - | - |
| gcc | kernel:many_ops | O0 | 864,710 | 4,916,100 | 74774 | 19696 | 5943 | 1384 | - | - | - |
| forge | kernel:many_ops | O2 | 356,725 | 5,614,300 | 202240 | 152344 | 40431 | 6123 | 460 | 3066 | 13 |
| llvm | kernel:many_ops | O2 | 297,791 | 4,753,500 | 143360 | 99864 | 29476 | 5588 | - | - | - |
| gcc | kernel:many_ops | O2 | 945,974 | 4,705,100 | 74882 | 19520 | 5905 | 1382 | - | - | - |
| forge | kernel:loop | O0 | 375,056 | 63,716,000 | 254976 | 198248 | 50759 | 6395 | 520 | 3984 | 12 |
| llvm | kernel:loop | O0 | 258,593 | 5,919,600 | 155136 | 105624 | 31274 | 5849 | - | - | - |
| gcc | kernel:loop | O0 | 851,522 | 10,811,400 | 74774 | 19552 | 5909 | 1386 | - | - | - |
| forge | kernel:loop | O2 | 352,593 | 5,891,500 | 201728 | 152024 | 40382 | 6127 | 457 | 3047 | 13 |
| llvm | kernel:loop | O2 | 297,020 | 4,884,700 | 143360 | 99848 | 29472 | 5589 | - | - | - |
| gcc | kernel:loop | O2 | 927,229 | 4,891,600 | 74882 | 19472 | 5890 | 1383 | - | - | - |
| cranelift | kernel:simple_add | O0 | 342.3 | 945,800 | - | - | - | - | - | - | - |
| cranelift | kernel:simple_add | O2 | 393.3 | 947,200 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O0 | 486.1 | 5,151,900 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O2 | 595.1 | 5,151,800 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O0 | 478.4 | 5,861,700 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O2 | 572.4 | 5,862,800 | - | - | - | - | - | - | - |

### 对比

| a | b | metric | ratio | 95% CI | n | verdict |
| --- | --- | --- | ---: | --- | ---: | --- |
| forge/simple_add/O0 | llvm/simple_add/O0 | compile_us | 1.46 | 1.44–1.49 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | llvm/simple_add/O0 | runtime_ns_per_iter | 9.84 | 9.69–9.91 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.44 | 0.43–0.50 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 39.1 | 38.7–39.8 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 4.02 | 3.96–4.06 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/simple_add/O2 | llvm/simple_add/O2 | compile_us | 1.20 | 1.18–1.21 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | runtime_ns_per_iter | 1.89 | 1.83–1.94 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.38 | 0.37–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 2.45 | 2.38–2.53 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.32 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 1.27 | 1.23–1.34 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O0 | llvm/many_ops/O0 | compile_us | 1.47 | 1.42–1.49 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | runtime_ns_per_iter | 24.9 | 24.4–25.5 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.45 | 0.44–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 26.4 | 25.9–26.9 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.31 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 1.05 | 1.05–1.08 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O2 | llvm/many_ops/O2 | compile_us | 1.19 | 1.17–1.23 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | runtime_ns_per_iter | 1.18 | 1.17–1.20 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.38 | 0.37–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.19 | 1.17–1.22 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.32 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.01 | 1.01–1.02 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O0 | llvm/loop/O0 | compile_us | 1.45 | 1.43–1.47 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | runtime_ns_per_iter | 10.8 | 10.6–10.9 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | gcc/loop/O0 | compile_us | 0.44 | 0.43–0.44 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 5.93 | 5.78–6.04 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O0 | gcc/loop/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 0.55 | 0.53–0.56 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O2 | llvm/loop/O2 | compile_us | 1.19 | 1.17–1.20 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | runtime_ns_per_iter | 1.20 | 1.18–1.22 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | gcc/loop/O2 | compile_us | 0.38 | 0.38–0.39 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.21 | 1.19–1.24 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O2 | gcc/loop/O2 | compile_us | 0.32 | 0.32–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.00 | 0.97–1.02 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |

## 运行 20261211T172114Z-3ccc7c184f73

- 采集：2026-12-11T17:21:14.488191+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`3ccc7c184f735a019dc9ee80eee55e0ecb7a9cd2`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `…`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | kernel:simple_add | O0 | 374,348 | 35,691,800 | 250880 | 195032 | 49958 | 6387 | 460 | 3630 | 12 |
| llvm | kernel:simple_add | O0 | 257,959 | 3,779,000 | 155136 | 105544 | 31265 | 5847 | - | - | - |
| gcc | kernel:simple_add | O0 | 856,112 | 937,100 | 74774 | 19504 | 5906 | 1384 | - | - | - |
| forge | kernel:simple_add | O2 | 377,428 | 2,254,300 | 200192 | 150984 | 40141 | 6123 | 422 | 2860 | 13 |
| llvm | kernel:simple_add | O2 | 296,888 | 1,320,700 | 142848 | 99752 | 29447 | 5588 | - | - | - |
| gcc | kernel:simple_add | O2 | 965,810 | 941,900 | 74370 | 19408 | 5877 | 1382 | - | - | - |
| forge | kernel:many_ops | O0 | 389,672 | 118,581,000 | 260608 | 204184 | 51739 | 6401 | 534 | 4260 | 12 |
| llvm | kernel:many_ops | O0 | 264,208 | 5,153,300 | 155136 | 105656 | 31287 | 5847 | - | - | - |
| gcc | kernel:many_ops | O0 | 877,963 | 4,919,000 | 74774 | 19696 | 5943 | 1384 | - | - | - |
| forge | kernel:many_ops | O2 | 344,764 | 5,525,300 | 201216 | 151400 | 40225 | 6123 | 422 | 2860 | 13 |
| llvm | kernel:many_ops | O2 | 292,346 | 4,760,200 | 143360 | 99864 | 29476 | 5588 | - | - | - |
| gcc | kernel:many_ops | O2 | 924,127 | 4,657,600 | 74882 | 19520 | 5905 | 1382 | - | - | - |
| forge | kernel:loop | O0 | 371,190 | 62,518,900 | 252928 | 196456 | 50250 | 6395 | 470 | 3686 | 12 |
| llvm | kernel:loop | O0 | 255,231 | 5,879,300 | 155136 | 105624 | 31274 | 5849 | - | - | - |
| gcc | kernel:loop | O0 | 851,140 | 10,606,200 | 74774 | 19552 | 5909 | 1386 | - | - | - |
| forge | kernel:loop | O2 | 343,097 | 5,918,400 | 201216 | 151176 | 40191 | 6127 | 424 | 2864 | 13 |
| llvm | kernel:loop | O2 | 288,615 | 4,796,800 | 143360 | 99848 | 29472 | 5589 | - | - | - |
| gcc | kernel:loop | O2 | 907,643 | 4,800,100 | 74882 | 19472 | 5890 | 1383 | - | - | - |
| cranelift | kernel:simple_add | O0 | 337.8 | 914,700 | - | - | - | - | - | - | - |
| cranelift | kernel:simple_add | O2 | 388.3 | 925,400 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O0 | 475.2 | 5,081,700 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O2 | 590.1 | 5,065,300 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O0 | 484.5 | 5,827,400 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O2 | 580.5 | 5,940,400 | - | - | - | - | - | - | - |

### 对比

| a | b | metric | ratio | 95% CI | n | verdict |
| --- | --- | --- | ---: | --- | ---: | --- |
| forge/simple_add/O0 | llvm/simple_add/O0 | compile_us | 1.44 | 1.41–1.47 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | llvm/simple_add/O0 | runtime_ns_per_iter | 9.49 | 9.32–9.76 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.44 | 0.43–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 38.3 | 37.6–38.6 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 4.00 | 3.92–4.10 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/simple_add/O2 | llvm/simple_add/O2 | compile_us | 1.22 | 1.12–1.25 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | runtime_ns_per_iter | 1.73 | 1.70–1.76 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.38 | 0.37–0.40 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 2.39 | 2.36–2.41 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.31 | 0.30–0.34 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 1.39 | 1.37–1.41 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O0 | llvm/many_ops/O0 | compile_us | 1.48 | 1.45–1.49 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | runtime_ns_per_iter | 23.0 | 22.9–23.0 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.44 | 0.43–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 24.1 | 24.0–24.2 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 1.05 | 1.05–1.05 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O2 | llvm/many_ops/O2 | compile_us | 1.19 | 1.16–1.20 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | runtime_ns_per_iter | 1.16 | 1.15–1.17 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.37 | 0.37–0.39 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.19 | 1.18–1.21 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.32 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.02 | 1.01–1.05 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O0 | llvm/loop/O0 | compile_us | 1.46 | 1.42–1.47 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | runtime_ns_per_iter | 10.7 | 10.6–10.7 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | gcc/loop/O0 | compile_us | 0.44 | 0.43–0.44 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 5.91 | 5.84–5.96 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O0 | gcc/loop/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 0.55 | 0.55–0.57 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O2 | llvm/loop/O2 | compile_us | 1.18 | 1.16–1.20 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | runtime_ns_per_iter | 1.23 | 1.21–1.24 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | gcc/loop/O2 | compile_us | 0.38 | 0.37–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.22 | 1.20–1.24 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O2 | gcc/loop/O2 | compile_us | 0.32 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.00 | 0.98–1.02 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |

## 运行 20261212T031134Z-4c31205560ba

- 采集：2026-12-12T03:11:34.124839+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`4c31205560ba93d6bb30d998a5dc8ba2ad738b16`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `…`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | kernel:simple_add | O0 | 369,853 | 35,914,200 | 253952 | 197688 | 50304 | 6387 | 460 | 3630 | 12 |
| llvm | kernel:simple_add | O0 | 267,276 | 3,739,000 | 155136 | 105544 | 31265 | 5847 | - | - | - |
| gcc | kernel:simple_add | O0 | 883,773 | 934,000 | 74774 | 19504 | 5906 | 1384 | - | - | - |
| forge | kernel:simple_add | O2 | 336,557 | 2,033,300 | 201216 | 151768 | 40218 | 6123 | 422 | 2847 | 13 |
| llvm | kernel:simple_add | O2 | 287,527 | 1,214,200 | 142848 | 99752 | 29447 | 5588 | - | - | - |
| gcc | kernel:simple_add | O2 | 890,261 | 956,200 | 74370 | 19408 | 5877 | 1382 | - | - | - |
| forge | kernel:many_ops | O0 | 374,318 | 117,147,500 | 263680 | 206968 | 52087 | 6401 | 534 | 4260 | 12 |
| llvm | kernel:many_ops | O0 | 255,377 | 5,066,600 | 155136 | 105656 | 31287 | 5847 | - | - | - |
| gcc | kernel:many_ops | O0 | 848,544 | 4,870,500 | 74774 | 19696 | 5943 | 1384 | - | - | - |
| forge | kernel:many_ops | O2 | 339,251 | 5,567,800 | 201728 | 151960 | 40267 | 6123 | 422 | 2847 | 13 |
| llvm | kernel:many_ops | O2 | 290,341 | 4,746,400 | 143360 | 99864 | 29476 | 5588 | - | - | - |
| gcc | kernel:many_ops | O2 | 907,500 | 4,712,300 | 74882 | 19520 | 5905 | 1382 | - | - | - |
| forge | kernel:loop | O0 | 368,573 | 62,946,100 | 255488 | 199160 | 50620 | 6395 | 470 | 3686 | 12 |
| llvm | kernel:loop | O0 | 256,764 | 5,909,200 | 155136 | 105624 | 31274 | 5849 | - | - | - |
| gcc | kernel:loop | O0 | 844,111 | 10,634,800 | 74774 | 19552 | 5909 | 1386 | - | - | - |
| forge | kernel:loop | O2 | 341,439 | 5,850,700 | 201728 | 151960 | 40288 | 6127 | 424 | 2851 | 13 |
| llvm | kernel:loop | O2 | 287,829 | 4,834,200 | 143360 | 99848 | 29472 | 5589 | - | - | - |
| gcc | kernel:loop | O2 | 913,958 | 4,786,600 | 74882 | 19472 | 5890 | 1383 | - | - | - |
| cranelift | kernel:simple_add | O0 | 335.5 | 922,400 | - | - | - | - | - | - | - |
| cranelift | kernel:simple_add | O2 | 393.1 | 920,400 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O0 | 475.9 | 5,051,300 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O2 | 591.4 | 5,032,800 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O0 | 481.9 | 5,812,900 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O2 | 570.7 | 5,869,500 | - | - | - | - | - | - | - |

### 对比

| a | b | metric | ratio | 95% CI | n | verdict |
| --- | --- | --- | ---: | --- | ---: | --- |
| forge/simple_add/O0 | llvm/simple_add/O0 | compile_us | 1.39 | 1.33–1.48 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | llvm/simple_add/O0 | runtime_ns_per_iter | 9.66 | 9.35–9.84 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.42 | 0.41–0.44 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 38.2 | 37.5–38.9 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.31 | 0.29–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 3.97 | 3.91–4.00 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/simple_add/O2 | llvm/simple_add/O2 | compile_us | 1.17 | 1.16–1.20 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | runtime_ns_per_iter | 1.69 | 1.63–1.72 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.38 | 0.37–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 2.13 | 2.10–2.15 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.32 | 0.31–0.33 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 1.25 | 1.23–1.30 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O0 | llvm/many_ops/O0 | compile_us | 1.47 | 1.39–1.50 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | runtime_ns_per_iter | 23.0 | 22.7–23.3 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.45 | 0.43–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 24.2 | 23.8–24.6 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 1.04 | 1.02–1.05 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O2 | llvm/many_ops/O2 | compile_us | 1.18 | 1.17–1.20 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | runtime_ns_per_iter | 1.17 | 1.15–1.20 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.38 | 0.37–0.39 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.18 | 1.16–1.20 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.32 | 0.32–0.33 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.01 | 0.99–1.03 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O0 | llvm/loop/O0 | compile_us | 1.43 | 1.38–1.48 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | runtime_ns_per_iter | 10.7 | 10.5–10.8 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | gcc/loop/O0 | compile_us | 0.43 | 0.42–0.44 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 5.92 | 5.81–5.96 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O0 | gcc/loop/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 0.56 | 0.55–0.56 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O2 | llvm/loop/O2 | compile_us | 1.19 | 1.17–1.20 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | runtime_ns_per_iter | 1.22 | 1.20–1.23 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | gcc/loop/O2 | compile_us | 0.38 | 0.37–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.23 | 1.21–1.24 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O2 | gcc/loop/O2 | compile_us | 0.32 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.01 | 1.00–1.03 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |

## 运行 20261212T041638Z-4d27900b224b

- 采集：2026-12-12T04:16:38.479975+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`4d27900b224be2a051a46660f614275083379bb4`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `…`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | kernel:simple_add | O0 | 395,188 | 59,735,800 | 266752 | 210168 | 52798 | 6529 | 560 | 4240 | 12 |
| llvm | kernel:simple_add | O0 | 261,590 | 3,822,300 | 155136 | 105544 | 31265 | 5847 | - | - | - |
| gcc | kernel:simple_add | O0 | 852,832 | 950,400 | 74774 | 19504 | 5906 | 1384 | - | - | - |
| forge | kernel:simple_add | O2 | 360,409 | 8,284,200 | 208896 | 159192 | 41751 | 6200 | 499 | 3286 | 13 |
| llvm | kernel:simple_add | O2 | 296,368 | 1,320,700 | 142848 | 99752 | 29447 | 5588 | - | - | - |
| gcc | kernel:simple_add | O2 | 924,922 | 941,800 | 74370 | 19408 | 5877 | 1382 | - | - | - |
| forge | kernel:many_ops | O0 | 404,330 | 177,399,600 | 276480 | 220152 | 54753 | 6552 | 640 | 4912 | 12 |
| llvm | kernel:many_ops | O0 | 260,398 | 5,149,500 | 155136 | 105656 | 31287 | 5847 | - | - | - |
| gcc | kernel:many_ops | O0 | 860,138 | 4,904,400 | 74774 | 19696 | 5943 | 1384 | - | - | - |
| forge | kernel:many_ops | O2 | 358,724 | 9,160,000 | 209408 | 159384 | 41794 | 6200 | 499 | 3286 | 13 |
| llvm | kernel:many_ops | O2 | 293,160 | 4,944,400 | 143360 | 99864 | 29476 | 5588 | - | - | - |
| gcc | kernel:many_ops | O2 | 924,784 | 4,699,300 | 74882 | 19520 | 5905 | 1382 | - | - | - |
| forge | kernel:loop | O0 | 397,653 | 95,429,400 | 268288 | 211960 | 53186 | 6540 | 576 | 4326 | 12 |
| llvm | kernel:loop | O0 | 261,633 | 6,124,100 | 155136 | 105624 | 31274 | 5849 | - | - | - |
| gcc | kernel:loop | O0 | 859,220 | 10,898,400 | 74774 | 19552 | 5909 | 1386 | - | - | - |
| forge | kernel:loop | O2 | 372,099 | 6,247,000 | 209408 | 159512 | 41812 | 6204 | 506 | 3318 | 13 |
| llvm | kernel:loop | O2 | 305,785 | 4,816,900 | 143360 | 99848 | 29472 | 5589 | - | - | - |
| gcc | kernel:loop | O2 | 978,067 | 4,859,600 | 74882 | 19472 | 5890 | 1383 | - | - | - |
| cranelift | kernel:simple_add | O0 | 341.5 | 941,700 | - | - | - | - | - | - | - |
| cranelift | kernel:simple_add | O2 | 394.7 | 943,200 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O0 | 487.8 | 5,177,100 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O2 | 606.9 | 5,162,500 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O0 | 488.2 | 6,019,100 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O2 | 586.6 | 6,005,400 | - | - | - | - | - | - | - |

### 对比

| a | b | metric | ratio | 95% CI | n | verdict |
| --- | --- | --- | ---: | --- | ---: | --- |
| forge/simple_add/O0 | llvm/simple_add/O0 | compile_us | 1.51 | 1.49–1.51 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | llvm/simple_add/O0 | runtime_ns_per_iter | 15.9 | 15.7–16.3 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.46 | 0.45–0.47 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 63.1 | 62.1–64.6 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.31 | 0.31–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 3.99 | 3.88–4.11 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/simple_add/O2 | llvm/simple_add/O2 | compile_us | 1.23 | 1.22–1.27 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | runtime_ns_per_iter | 6.31 | 6.13–6.62 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.39 | 0.39–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 8.68 | 8.64–8.81 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.32 | 0.32–0.35 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 1.34 | 1.31–1.42 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O0 | llvm/many_ops/O0 | compile_us | 1.54 | 1.52–1.58 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | runtime_ns_per_iter | 34.5 | 34.1–34.8 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.47 | 0.46–0.47 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 36.5 | 35.6–37.0 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 1.05 | 1.03–1.07 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O2 | llvm/many_ops/O2 | compile_us | 1.23 | 1.20–1.24 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | runtime_ns_per_iter | 1.87 | 1.77–1.95 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.39 | 0.38–0.39 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.94 | 1.92–2.02 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.32 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.06 | 1.03–1.07 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O0 | llvm/loop/O0 | compile_us | 1.52 | 1.49–1.54 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | runtime_ns_per_iter | 15.7 | 15.4–15.9 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | gcc/loop/O0 | compile_us | 0.46 | 0.46–0.48 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 8.74 | 8.67–8.82 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O0 | gcc/loop/O0 | compile_us | 0.31 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 0.56 | 0.56–0.56 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O2 | llvm/loop/O2 | compile_us | 1.22 | 1.21–1.25 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | runtime_ns_per_iter | 1.30 | 1.28–1.31 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | gcc/loop/O2 | compile_us | 0.38 | 0.38–0.39 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.29 | 1.27–1.29 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O2 | gcc/loop/O2 | compile_us | 0.31 | 0.31–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.00 | 0.98–1.01 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |

## 运行 20261212T150610Z-34e1a3b343cb

- 采集：2026-12-12T15:06:10.554027+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`34e1a3b343cbf68493f3fa2f616c929e1e131f9c`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `…`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | kernel:simple_add | O0 | 375,313 | 36,418,300 | 254464 | 197752 | 50353 | 6387 | 460 | 3630 | 12 |
| llvm | kernel:simple_add | O0 | 256,258 | 3,780,000 | 155136 | 105544 | 31265 | 5847 | - | - | - |
| gcc | kernel:simple_add | O0 | 852,250 | 940,900 | 74774 | 19504 | 5906 | 1384 | - | - | - |
| forge | kernel:simple_add | O2 | 340,413 | 2,294,400 | 201728 | 151832 | 40258 | 6123 | 422 | 2847 | 13 |
| llvm | kernel:simple_add | O2 | 291,230 | 1,302,900 | 142848 | 99752 | 29447 | 5588 | - | - | - |
| gcc | kernel:simple_add | O2 | 907,313 | 962,000 | 74370 | 19408 | 5877 | 1382 | - | - | - |
| forge | kernel:many_ops | O0 | 376,704 | 119,089,000 | 263680 | 207032 | 52152 | 6401 | 534 | 4260 | 12 |
| llvm | kernel:many_ops | O0 | 256,368 | 5,255,700 | 155136 | 105656 | 31287 | 5847 | - | - | - |
| gcc | kernel:many_ops | O0 | 847,670 | 4,865,600 | 74774 | 19696 | 5943 | 1384 | - | - | - |
| forge | kernel:many_ops | O2 | 342,917 | 5,370,800 | 201728 | 152024 | 40311 | 6123 | 422 | 2847 | 13 |
| llvm | kernel:many_ops | O2 | 290,629 | 4,792,700 | 143360 | 99864 | 29476 | 5588 | - | - | - |
| gcc | kernel:many_ops | O2 | 914,022 | 4,787,100 | 74882 | 19520 | 5905 | 1382 | - | - | - |
| forge | kernel:loop | O0 | 371,551 | 63,498,800 | 256000 | 199224 | 50677 | 6395 | 470 | 3686 | 12 |
| llvm | kernel:loop | O0 | 256,604 | 5,913,100 | 155136 | 105624 | 31274 | 5849 | - | - | - |
| gcc | kernel:loop | O0 | 851,880 | 10,790,400 | 74774 | 19552 | 5909 | 1386 | - | - | - |
| forge | kernel:loop | O2 | 345,234 | 5,944,200 | 201728 | 152024 | 40320 | 6127 | 424 | 2851 | 13 |
| llvm | kernel:loop | O2 | 289,470 | 4,806,500 | 143360 | 99848 | 29472 | 5589 | - | - | - |
| gcc | kernel:loop | O2 | 913,214 | 4,798,000 | 74882 | 19472 | 5890 | 1383 | - | - | - |
| cranelift | kernel:simple_add | O0 | 336.2 | 946,300 | - | - | - | - | - | - | - |
| cranelift | kernel:simple_add | O2 | 388.9 | 941,700 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O0 | 480.7 | 5,153,900 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O2 | 585.2 | 5,123,800 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O0 | 475.5 | 5,967,300 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O2 | 576.1 | 5,985,800 | - | - | - | - | - | - | - |

### 对比

| a | b | metric | ratio | 95% CI | n | verdict |
| --- | --- | --- | ---: | --- | ---: | --- |
| forge/simple_add/O0 | llvm/simple_add/O0 | compile_us | 1.46 | 1.40–1.49 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | llvm/simple_add/O0 | runtime_ns_per_iter | 9.75 | 9.39–10.0 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.44 | 0.42–0.44 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 38.5 | 37.8–39.0 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.30 | 0.29–0.30 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 4.02 | 3.92–4.07 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/simple_add/O2 | llvm/simple_add/O2 | compile_us | 1.18 | 1.15–1.21 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | runtime_ns_per_iter | 1.79 | 1.75–1.81 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.38 | 0.36–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 2.35 | 2.28–2.40 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.32 | 0.31–0.33 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 1.29 | 1.25–1.33 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O0 | llvm/many_ops/O0 | compile_us | 1.47 | 1.46–1.49 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | runtime_ns_per_iter | 23.3 | 22.4–23.6 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.45 | 0.44–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 24.5 | 23.9–24.9 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 1.06 | 1.04–1.10 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O2 | llvm/many_ops/O2 | compile_us | 1.18 | 1.17–1.20 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | runtime_ns_per_iter | 1.13 | 1.10–1.15 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.37 | 0.37–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.11 | 1.11–1.13 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.32 | 0.31–0.33 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.00 | 0.97–1.03 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O0 | llvm/loop/O0 | compile_us | 1.45 | 1.42–1.47 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | runtime_ns_per_iter | 10.7 | 10.5–10.9 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | gcc/loop/O0 | compile_us | 0.44 | 0.44–0.44 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 5.91 | 5.84–5.98 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O0 | gcc/loop/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 0.55 | 0.54–0.56 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O2 | llvm/loop/O2 | compile_us | 1.20 | 1.18–1.21 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | runtime_ns_per_iter | 1.22 | 1.20–1.26 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | gcc/loop/O2 | compile_us | 0.38 | 0.37–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.23 | 1.21–1.25 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O2 | gcc/loop/O2 | compile_us | 0.32 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 0.99 | 0.98–1.01 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |

## 运行 20261212T172326Z-b7384985ec2b

- 采集：2026-12-12T17:23:26.367785+00:00
- 机器：windows-amd64-Intel64 Family 6 Model 154 Stepping 3, GenuineIntel（Intel64 Family 6 Model 154 Stepping 3,
  GenuineIntel；16890978304 bytes）
- 提交：`b7384985ec2b92ce432778dce3c269111e7f14f3`；dirty：True
- 工具：rustc `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`（LLVM 23.1.5）、clang `clang version 20.1.8`、gcc `gcc.EXE (GCC)
  15.2.0`、cranelift `…`

### 用例

| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forge | code_size/complex/size | criterion | 194.2 | - | - | - | - | - | - | - | - |
| forge | code_size/many_ops/size | criterion | 351.3 | - | - | - | - | - | - | - | - |
| forge | code_size/multi_block/size | criterion | 226.0 | - | - | - | - | - | - | - | - |
| forge | code_size/simple_add/size | criterion | 95.5 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/complex | criterion | 196.8 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/loop | criterion | 221.3 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/many_ops | criterion | 345.5 | - | - | - | - | - | - | - | - |
| forge | comparison/codegen/simple_add | criterion | 97.8 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/complex | criterion | 24.3 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/loop | criterion | 27.8 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/many_ops | criterion | 27.0 | - | - | - | - | - | - | - | - |
| forge | comparison/opt_o2/simple_add | criterion | 7.96 | - | - | - | - | - | - | - | - |
| forge | comparison/setup/session | criterion | 75.5 | - | - | - | - | - | - | - | - |
| forge | comparison/size/complex | criterion | 194.3 | - | - | - | - | - | - | - | - |
| forge | comparison/size/loop | criterion | 222.2 | - | - | - | - | - | - | - | - |
| forge | comparison/size/many_ops | criterion | 349.0 | - | - | - | - | - | - | - | - |
| forge | comparison/size/simple_add | criterion | 98.2 | - | - | - | - | - | - | - | - |
| forge | throughput/10/codegen | criterion | 263.1 | - | - | - | - | - | - | - | - |
| forge | throughput/10/optimize_o1 | criterion | 15.8 | - | - | - | - | - | - | - | - |
| forge | throughput/10/optimize_o2 | criterion | 20.0 | - | - | - | - | - | - | - | - |
| forge | throughput/10/optimize_o3 | criterion | 22.2 | - | - | - | - | - | - | - | - |
| forge | throughput/100/codegen | criterion | 1,025 | - | - | - | - | - | - | - | - |
| forge | throughput/100/optimize_o1 | criterion | 102.6 | - | - | - | - | - | - | - | - |
| forge | throughput/100/optimize_o2 | criterion | 105.5 | - | - | - | - | - | - | - | - |
| forge | throughput/100/optimize_o3 | criterion | 110.2 | - | - | - | - | - | - | - | - |
| forge | throughput/200/codegen | criterion | 1,903 | - | - | - | - | - | - | - | - |
| forge | throughput/200/optimize_o1 | criterion | 228.1 | - | - | - | - | - | - | - | - |
| forge | throughput/200/optimize_o2 | criterion | 236.9 | - | - | - | - | - | - | - | - |
| forge | throughput/200/optimize_o3 | criterion | 239.0 | - | - | - | - | - | - | - | - |
| forge | throughput/50/codegen | criterion | 597.8 | - | - | - | - | - | - | - | - |
| forge | throughput/50/optimize_o1 | criterion | 53.3 | - | - | - | - | - | - | - | - |
| forge | throughput/50/optimize_o2 | criterion | 58.1 | - | - | - | - | - | - | - | - |
| forge | throughput/50/optimize_o3 | criterion | 60.6 | - | - | - | - | - | - | - | - |
| forge | throughput/500/codegen | criterion | 4,757 | - | - | - | - | - | - | - | - |
| forge | throughput/500/optimize_o1 | criterion | 744.9 | - | - | - | - | - | - | - | - |
| forge | throughput/500/optimize_o2 | criterion | 787.8 | - | - | - | - | - | - | - | - |
| forge | throughput/500/optimize_o3 | criterion | 789.5 | - | - | - | - | - | - | - | - |
| forge | forge-rustc-std-hello | O0 | 398,582 | - | 194592768 | 59621624 | 12424538 | 444824 | - | - | - |
| llvm | forge-rustc-std-hello | O0 | 383,091 | - | 5686784 | 4376632 | 957368 | 144643 | - | - | - |
| forge | forge-rustc-std-hello | O2 | 607,210 | - | 217496576 | 59998648 | 12286202 | 477046 | - | - | - |
| llvm | forge-rustc-std-hello | O2 | 336,846 | - | 2699264 | 1683592 | 410967 | 74402 | - | - | - |
| forge | kernel:simple_add | O0 | 360,453 | 36,092,800 | 254464 | 197752 | 50353 | 6387 | 460 | 3630 | 12 |
| llvm | kernel:simple_add | O0 | 252,355 | 3,768,800 | 155136 | 105544 | 31265 | 5847 | - | - | - |
| gcc | kernel:simple_add | O0 | 825,652 | 945,300 | 74774 | 19504 | 5906 | 1384 | - | - | - |
| forge | kernel:simple_add | O2 | 335,447 | 2,240,500 | 201728 | 151832 | 40258 | 6123 | 422 | 2847 | 13 |
| llvm | kernel:simple_add | O2 | 283,418 | 1,262,100 | 142848 | 99752 | 29447 | 5588 | - | - | - |
| gcc | kernel:simple_add | O2 | 883,925 | 938,400 | 74370 | 19408 | 5877 | 1382 | - | - | - |
| forge | kernel:many_ops | O0 | 366,915 | 118,534,400 | 263680 | 207032 | 52152 | 6401 | 534 | 4260 | 12 |
| llvm | kernel:many_ops | O0 | 250,616 | 5,159,200 | 155136 | 105656 | 31287 | 5847 | - | - | - |
| gcc | kernel:many_ops | O0 | 825,420 | 4,791,300 | 74774 | 19696 | 5943 | 1384 | - | - | - |
| forge | kernel:many_ops | O2 | 334,199 | 5,232,700 | 201728 | 152024 | 40311 | 6123 | 422 | 2847 | 13 |
| llvm | kernel:many_ops | O2 | 282,855 | 4,687,300 | 143360 | 99864 | 29476 | 5588 | - | - | - |
| gcc | kernel:many_ops | O2 | 890,910 | 4,721,500 | 74882 | 19520 | 5905 | 1382 | - | - | - |
| forge | kernel:loop | O0 | 361,493 | 62,492,600 | 256000 | 199224 | 50677 | 6395 | 470 | 3686 | 12 |
| llvm | kernel:loop | O0 | 249,032 | 6,071,500 | 155136 | 105624 | 31274 | 5849 | - | - | - |
| gcc | kernel:loop | O0 | 825,091 | 10,464,100 | 74774 | 19552 | 5909 | 1386 | - | - | - |
| forge | kernel:loop | O2 | 333,670 | 5,897,200 | 201728 | 152024 | 40320 | 6127 | 424 | 2851 | 13 |
| llvm | kernel:loop | O2 | 283,871 | 4,664,700 | 143360 | 99848 | 29472 | 5589 | - | - | - |
| gcc | kernel:loop | O2 | 884,970 | 4,793,600 | 74882 | 19472 | 5890 | 1383 | - | - | - |
| cranelift | kernel:simple_add | O0 | 334.0 | 919,500 | - | - | - | - | - | - | - |
| cranelift | kernel:simple_add | O2 | 379.6 | 926,700 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O0 | 472.3 | 5,124,400 | - | - | - | - | - | - | - |
| cranelift | kernel:many_ops | O2 | 576.8 | 5,007,800 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O0 | 467.8 | 5,845,600 | - | - | - | - | - | - | - |
| cranelift | kernel:loop | O2 | 567.6 | 5,920,900 | - | - | - | - | - | - | - |

### 对比

| a | b | metric | ratio | 95% CI | n | verdict |
| --- | --- | --- | ---: | --- | ---: | --- |
| forge/simple_add/O0 | llvm/simple_add/O0 | compile_us | 1.43 | 1.42–1.47 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | llvm/simple_add/O0 | runtime_ns_per_iter | 9.53 | 9.39–9.79 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.43 | 0.42–0.44 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 38.0 | 36.8–39.4 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | compile_us | 0.30 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O0 | gcc/simple_add/O0 | runtime_ns_per_iter | 3.98 | 3.86–4.07 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/simple_add/O2 | llvm/simple_add/O2 | compile_us | 1.20 | 1.17–1.21 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | llvm/simple_add/O2 | runtime_ns_per_iter | 1.78 | 1.75–1.80 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.38 | 0.37–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 2.39 | 2.37–2.42 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | compile_us | 0.32 | 0.32–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/simple_add/O2 | gcc/simple_add/O2 | runtime_ns_per_iter | 1.35 | 1.32–1.38 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O0 | llvm/many_ops/O0 | compile_us | 1.47 | 1.46–1.49 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | llvm/many_ops/O0 | runtime_ns_per_iter | 23.0 | 22.8–23.3 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.45 | 0.44–0.45 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 24.8 | 24.7–25.1 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | compile_us | 0.31 | 0.30–0.31 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O0 | gcc/many_ops/O0 | runtime_ns_per_iter | 1.07 | 1.07–1.09 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/many_ops/O2 | llvm/many_ops/O2 | compile_us | 1.19 | 1.16–1.20 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | llvm/many_ops/O2 | runtime_ns_per_iter | 1.11 | 1.09–1.13 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.38 | 0.37–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.11 | 1.09–1.12 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | compile_us | 0.32 | 0.31–0.32 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/many_ops/O2 | gcc/many_ops/O2 | runtime_ns_per_iter | 1.00 | 0.98–1.01 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O0 | llvm/loop/O0 | compile_us | 1.45 | 1.42–1.48 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | llvm/loop/O0 | runtime_ns_per_iter | 10.3 | 10.2–10.5 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O0 | gcc/loop/O0 | compile_us | 0.44 | 0.43–0.44 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 5.96 | 5.91–5.99 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O0 | gcc/loop/O0 | compile_us | 0.30 | 0.30–0.30 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O0 | gcc/loop/O0 | runtime_ns_per_iter | 0.58 | 0.57–0.58 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| forge/loop/O2 | llvm/loop/O2 | compile_us | 1.17 | 1.16–1.19 | 9 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | llvm/loop/O2 | runtime_ns_per_iter | 1.26 | 1.24–1.28 | 31 | forge/llvm 同源 Rust 内核,比值 = forge/llvm |
| forge/loop/O2 | gcc/loop/O2 | compile_us | 0.38 | 0.37–0.38 | 9 | 跨语言等价内核(C),比值 = forge/gcc |
| forge/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 1.23 | 1.20–1.25 | 31 | 跨语言等价内核(C),比值 = forge/gcc |
| llvm/loop/O2 | gcc/loop/O2 | compile_us | 0.32 | 0.32–0.33 | 9 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |
| llvm/loop/O2 | gcc/loop/O2 | runtime_ns_per_iter | 0.97 | 0.96–0.98 | 31 | 跨语言等价内核(C),比值 = llvm-rustc/gcc |

### 不可用工具/家族

| 工具/家族 | 原因 |
| --- | --- |
| qemu_system_aarch64 | qemu-system-aarch64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| qemu_system_riscv64 | qemu-system-riscv64 不在 PATH、显式目录或 FORGE_* 覆盖中 |
| asm | family 尚未接线：见 comparison-methodology §1 第 4 行 |
