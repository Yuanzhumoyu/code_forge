# Forge IR 文本方言 语法与教程

> ⚠️ **ARCHIVED（2026-12-10）**：Forge 方言的打印/解析已落地为
> `forge-ir-forge-text`（`ForgePrint`）与 `forge-ir-forge`（`ForgeParser`）。
> 本文保留语法设计与教程，**现行行为以代码与测试为准**（部分构造仍在补齐）。
> [archive] 2026-12-09 · **目标方言（S1.1b/c 实现）**。Forge IR 与 LLVM IR
> 共享同一份内存表示；本文定义的文本方言面向**人**（调试、测试、手写 IR），
> LLVM 严格方言面向**工具**（clang/llc/语料）。`Module`/`Function` 不再实现 `Display`，
> 打印统一经 `Print`（`ForgePrint` / `LlvmPrint`）显式调用。
>
> 相关：[LLVM 严格方言](../reference/llvm-ir-text.md)、
> [S1.1 解析器拆分设计](forge-ir-parser-split.md)、
> [性能优化计划](../plans/perf-optimization-plan.md)。

## 1. 设计原则

1. **类型只写一次**：操作数不带类型，类型从定义/签名推导；只有常量、
   `load`、`alloca`、转换目标这些"无法从上下文得出"的位置写类型。
2. **块参数替代 `phi`**：合流值写在块头参数表，分支直接携带实参。
3. **块与值共用 `%`**：值 `%x`，块引用 `%b1`（标签定义仍是 `b1:`）。
   两者是不同命名空间，按语法位置区分（分支目标位置的名字只能是块）。
4. **失败即明确**：无法从语法推导的类型、未知 opcode、悬空块/值一律报错，
   不猜、不静默补默认。
5. **可往返**：打印 → 解析 → 打印必须幂等；文本与 IR 一一对应。
6. **版本化**：文件首行可写 `forge-text 1`；不认识的版本直接拒绝。
7. **完整性**：IR 的每个持久化实体/属性都要有文本对应（§5 覆盖审计逐项列出）；
   墓碑等纯内部状态不属于语义，不打印、也不接受。

## 2. 教程

### 2.1 最小函数

```text
forge-text 1

fn @add(i32 %a, i32 %b) -> i32 {
b0:
  %s = iadd %a, %b
  ret %s
}
```

- `fn` 开始定义；`-> i32` 是返回类型；参数必须带类型与名字。
- 入口块是第一个块；它的参数就是函数形参（`define` 头不再另列）。
- `iadd %a, %b`：操作数不带类型，结果类型由操作数推导；`ret %s` 同理。
- 注释用 `#`，可写在行尾：`%s = iadd %a, %b  # a + b`。

### 2.2 控制流：用块参数代替 `phi`

```text
fn @sum_to(i32 %n) -> i32 {
b0:
  jmp %b1(0, 0)
b1(i32 %i, i32 %sum):
  %done = icmp slt %i, %n
  br %done, %b2, %b3(%sum)
b2:
  %next_sum = iadd %sum, %i
  %next_i = iadd %i, 1
  jmp %b1(%next_i, %next_sum)
b3(i32 %result):
  ret %result
}
```

- 块头 `b1(i32 %i, i32 %sum):` 声明该块的入参；所有跳入该块的边必须
  提供**数量与类型一致**的实参。
- `jmp %b1(0, 0)` / `br %c, %b2, %b3(%sum)`：分支携带目标块实参。
- 不再需要 `phi`：合流就是块参数，打印器也不会生成 `phi` 行。

### 2.3 常量

```text
fn @consts() -> f64 {
b0:
  %c = const i32 42
  %neg = const i64 -1
  %f = const f64 1.5
  %v = vconst <4 x i32> [1, 2, 3, 4]
  %r = fadd %f, %f
  ret %r
}
```

- `const <ty> <value>` 统一整数/浮点；`<ty>` 决定落成 `Iconst` 还是 `Fconst`。
- 浮点写十六进制位模式（`0x3FF8000000000000`）可保证位精确；十进制是
  无损简写。
- 向量常量写 `vconst <ty> [lane, ...]`；端序扩展写 `vconst <ty> [...] big`。

### 2.4 内存

```text
fn @mem(ptr %p, i32 %x) -> i32 {
b0:
  %slot = alloca i32, align(8)
  store %x, %slot
  %v = load i32, %slot
  %q = gep i8, %p, 4
  %w = load i32, %q
  %s = iadd %v, %w
  ret %s
}
```

- `alloca <ty>[, count N][, align(N)]`；结果类型是 `ptr`。
- `store %v, %p`：值类型来自 SSA，无需重复；`load <ty>, %p` 必须写类型
  （内存里读不出类型）。
- `gep <srcty>, %p, <idx>, ...`：索引不带类型，结果类型 `ptr`。

### 2.5 调用

```text
decl @puts(ptr) -> i32

fn @call_demo(i32 %x) -> i32 {
b0:
  %r = call @puts(ptr null)
  %g = call_indirect %fp(i32 %x, f64 1.0) : (i32, f64) -> i64
  ret %r
}
```

- 直接调用 `call @f(...)`：返回类型与参数类型取自函数声明；
  多返回值写成 `(%a, %b) = call @f(...)`。
- 间接调用（或被调方无声明）必须给签名：
  `call_indirect %fp(args) : (参数类型) -> 返回类型`。
- 约定名写在 `call` 后：`call c @f(...)`、`call sysv64 @f(...)`；
  缺省使用函数/声明上的约定。

### 2.6 全局与类型

```text
global @counter: i32 = 0, align(4)
constant @msg: [3 x i8] = c"hi\00"
extern global @errno: i32
thread_local(general_dynamic) @tls: i32 = 0

type %pair = { i32, i64 }

fn @field(%pair %p) -> i64 {
b0:
  %v = extractvalue %p, 1
  ret %v
}
```

- 全局：`global` / `constant` / `extern global` / `thread_local(<model>)`；
  `@name: <ty> = <init>`，可选 `align(N)`。
- 命名的类型与值用同一个 `%` 前缀，但属于**不同命名空间**（`type %pair`
  与局部值 `%pair` 互不影响）。
- 类型语法：`iN`、`f16/f32/f64/f128/bf16`、`ptr`、`[N x T]` 数组、
  `<N x T>` 向量、`{T, ...}` 结构体、`(T, ...) -> T` 函数类型。

### 2.7 属性

```text
fn @fast(i32 signext %x) -> i32 signext cc(c) attrs(nounwind, noinline) {
b0:
  ret %x
}
```

- 形参属性**后置**：`i32 %x signext`、`ptr %p byval(i32) align(8)`。
- 返回属性写在返回类型后：`-> i32 signext`。
- 函数级：`)` 后依次 `cc(<名>)`、`attrs(<逗号列表>)`，再写 `{`。
- `byval(T)`/`sret(T)` 的属性槽必须与形参类型一致（fail-closed）。

### 2.8 比较、选择与转换

```text
fn @misc(i32 %a, i32 %b, f64 %x) -> i1 {
b0:
  %lt = icmp slt %a, %b
  %eq = fcmp oeq %x, %x
  %s = select %lt, %a, %b
  %w = sextend %a to i64
  %f = sitofp %a to f64
  %t = fptosi %f to i32
  %c = icmp eq %w, 0
  ret %c
}
```

- `icmp <cond> %a, %b` / `fcmp <cond> %a, %b`：条件名与 IR 条件一一对应；
  结果恒为 `i1`。
- `select %c, %a, %b`：`%c` 必须是 `i1`，`%a`/`%b` 同型。
- 转换指令统一写 `... to <ty>`；源类型从操作数推导。

### 2.9 向量与聚合

```text
fn @vec(<4 x i32> %a, <4 x i32> %b) -> i32 {
b0:
  %s = vadd %a, %b
  %e = vextract %s, 2
  %m = shufflevector %a, %b, [0, 1, 4, 5]
  %x = vinsert %s, %e, 0
  %p = vbitcast %x to <2 x i64>
  %r = vextract %x, 0
  ret %r
}
```

- `vextract <vec>, <lane>`；`vinsert <vec>, <value>, <lane>`；
  `shufflevector <a>, <b>, [mask...]`（`-1` 表示 poison lane）。
- 聚合：`extractvalue %agg, <idx>` / `insertvalue %agg, %elem, <idx>`。

### 2.10 终结符

```text
ret                       # 无返回值
ret %x                    # 单值
ret %a, %b                # 多值返回（函数签名多返回）
jmp %next                 # 无条件
jmp %merge(%x, %y)        # 携带块实参
br %c, %then, %else       # 条件
br %c, %then(%x), %else   # 两侧都可带实参
switch %x { 0 => %a, 1 => %b, default => %c }
unreachable
invoke @f(%x) to %ok unwind %pad
resume %ex
```

### 2.11 模块级构造

```text
forge-text 1
target triple "x86_64-pc-windows-msvc"
target layout "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-n8:16:32:64-S128"
source "demo.rs"
module_asm "nop"

comdat "ctr" = any
alias @g_alias: i32 = @counter
ifunc @resolve: i32 (i32) = @resolver
```

- `target triple` / `target layout` 用字符串；datalayout 的字符串语法沿用 LLVM。
- `source` 对应 `source_filename`；`module_asm` 可多条、按序输出。
- `comdat <名> = <any|exactmatch|largest|nodeduplicate|samesize>`；符号上引用写
  `comdat(<名>)`。
- `alias`/`ifunc` 的别名目标与常量表达式（`ptrtoint (...)` 等）**原样沿用
  LLVM 常量表达式语法**（IR 以文本载荷保存，见 §5）。
- 元数据定义见 §2.14。

### 2.12 变参、异常与内联汇编

```text
decl @printf(ptr, ...) -> i32

fn @varargs(ptr %fmt) -> i32 {
b0:
  %ap = va_start
  %arg = va_arg %ap, i64
  %r = call @printf(ptr %fmt, i64 %arg)
  ret %r
}

fn @landing(%x) -> void {
b0:
  invoke @f(i64 %x) to %ok unwind %pad
ok:
  ret
pad:
  %lp = landingpad token cleanup catch ptr @typeinfo
  resume %lp
}
```

- `%ap = va_start`：无操作数，结果 `ptr`；`va_arg %ap, <ty>` 结果显式类型。
- 异常：`invoke ... to %ok unwind %pad`；`landingpad token` 的从句写
  `cleanup` / `catch <ty> @sym` / `filter <ty> @sym`（可重复）。
- 内联汇编：`%r = asm "<模板>", "<约束>"(输入...) -> <ty>`；多输出写
  `(%a, %b) = asm "..."(...) -> (i32, i64)`。约束串包含 clobber 描述。
- `asm_br`（汇编分支出口）：`asm_br "<模板>", "<约束>"(输入...)
  { fallthrough => %next, "cold" => %cold(%x) }`；`fallthrough` 边不交给汇编器。
- `asm_br` 的捕获块里用 `%v = asm_result <ty>, <index>` 取该边输出。

### 2.13 标志、内存属性与调用点

```text
fn @flags(i32 %a, i32 %b, f64 %x, f64 %y, ptr %p) -> f64 {
b0:
  %s = iadd %a, %b [nsw, nuw]
  %q = fadd %x, %y [fast]
  %v = load i32, %p mem(volatile, noalias, unaligned)
  store %a, %p mem(nt, heap)
  %g = gep inbounds i8, %p, 4
  %r = tail call c @f(%a, %b signext) -> i32 signext attrs(nounwind)
  ret %x
}
```

- 指令标志写在操作数后的 `[...]`：`nsw`/`nuw`/`exact`/`noundef`/`inalloca`/
  `tail`；快速数学可写 `fast` 或逐项 `[fast(nnan, ninf, nsz, arcp, reassoc,
  contract, afn)]`。
- `gep inbounds ...` 的 `inbounds` 紧跟助记符（与 IR 的 GEP 标志一致）。
- 内存访问属性写 `mem(...)`：`volatile` `nt` `inv` `noalias` `notrap` `le`
  `be` `unaligned` `readonly` `writeonly` `heap` `tls`。
- 调用点：`[tail|musttail] call [<conv>] @f(实参...) [-> <ty> 返回属性]
  [attrs(...)]`；变参转发写末尾 `...`（`musttail call @g(%x, ...)`）；
  实参属性后置（`%b signext`、`%p byval(i32) align(8)`）。

### 2.14 元数据与调试信息

元数据**直接沿用 LLVM 语法**（不重新设计）：附件 `, !<kind> !<id>`，节点定义
`!<id> = !{...}`、`!<name> = distinct !DI...`；指令的源位置以 `!dbg` 附件表达，
`metadata` 类型只出现在元数据值里。

```text
fn @meta() -> void {
b0:
  %x = const i32 1, !dbg !5
  ret, !dbg !6
}

!5 = !DILocation(line: 3, column: 7, scope: !6)
!6 = distinct !DISubprogram(name: "meta", scope: null, file: !7, line: 2)
!llvm.module.flags = !{!8}
```

- 节点字段值（字符串/整数/浮点/null/节点引用/`key: value`）与 DI 节点种类
  **全部**由 LLVM metadata 语法承载，不在本方言内另立文法。
- 全局、函数、指令都可带附件；模块级命名节点写 `!name = !{...}`。

## 3. EBNF

```ebnf
file            = [ version ] { item } ;
version         = "forge-text" int ;
item            = target | source | module-asm | comdat-def | type-def | global
                | alias | ifunc | function | decl | metadata-def ;

target          = "target" ( "triple" | "layout" ) string ;
source          = "source" string ;
module-asm      = "module_asm" string ;
comdat-def      = "comdat" name "=" comdat-kind ;
comdat-kind     = "any" | "exactmatch" | "largest" | "nodeduplicate" | "samesize" ;

type-def        = "type" "%" name "=" type ;
alias           = [ symbol-prefix ] "alias" "@" name ":" type "=" const-expr
                  { metadata } ;
ifunc           = [ symbol-prefix ] "ifunc" "@" name ":" type "(" [ type-params ] ")"
                  "=" "@" name { metadata } ;

global          = [ symbol-prefix ] ( "global" | "constant" ) "@" name ":" type
                  [ "=" ( const | const-expr ) ]
                  [ "addrspace" "(" int ")" ] [ "align" "(" int ")" ]
                  { "section" string | "comdat" "(" name ")" | metadata } ;
symbol-prefix   = { linkage | "extern" | "hidden" | "protected" | "dllimport"
                  | "dllexport" | "dso_local" | "unnamed_addr" | "discardable"
                  | "thread_local" "(" tls-model ")" } ;
linkage         = "private" | "internal" | "available_externally" | "linkonce"
                | "linkonce_odr" | "weak" | "weak_odr" | "appending" | "common"
                | "extern_weak" ;
tls-model       = "general_dynamic" | "local_dynamic" | "initial_exec" | "local_exec" ;

function        = "fn" [ symbol-prefix ] "@" name "(" [ params ] ")" "->" type
                  [ return-attrs ] [ "cc" "(" conv ")" ] [ "attrs" "(" attr-list ")" ]
                  [ "personality" "@" name ] "{" block+ "}" ;
decl            = "decl" [ symbol-prefix ] "@" name "(" [ type-params ] ")" "->" type
                  [ return-attrs ] [ "cc" "(" conv ")" ] [ "attrs" "(" attr-list ")" ]
                  { metadata } ;
params          = param { "," param } ;
param           = type [ "%" name ] { param-attr } ;
type-params     = type { "," type } [ "," "..." ] ;
param-attr      = "zeroext" | "signext" | "noalias" | "readonly" | "writeonly"
                | "byval" "(" type ")" | "sret" "(" type ")" | "inreg"
                | "consecutive" | "nocapture" | "nonnull" | "noundef"
                | "align" "(" int ")" | name ;
return-attrs    = { param-attr } ;

block           = label [ "(" params ")" ] ":" { instruction } terminator ;
label           = name | string ;

instruction     = [ results "=" ] op [ "inbounds" ] operands
                  [ "mem" "(" flag-list ")" ] [ "[" flag-list "]" ] [ metadata ] ;
results         = "%" name | "(" "%" name { "," "%" name } ")" ;
operands        = [ operand { "," operand } ] ;
operand         = value | const | const-expr | literal ;

type            = "void" | "i" int-width | float-type | "ptr" [ "addrspace" "(" int ")" ]
                | "[" int "x" type "]" | "<" int "x" type ">"
                | "<" "vscale" "x" int "x" type ">"
                | "{" [ field { "," field } ] "}" | "<" "{" [ field { "," field } ] "}" ">"
                | "%" name | function-type | "token" | "metadata" | "opaque" ;
field           = [ name ":" ] type ;
float-type      = "half" | "float" | "double" | "fp128" | "bfloat"
                | "f" int "_" int ;
function-type   = type "(" [ type { "," type } ] [ "," "..." ] ")" "->" type ;

const           = "const" type const-value
                | "vconst" type "[" const-value { "," const-value } "]" [ "big" ] ;
const-value     = int-lit | float-lit | c-string | "undef" | "poison"
                | "null" | "zeroinitializer" ;
const-expr      = "(" const-expr-body ")" ;   # LLVM 常量表达式语法原样承载

flag-list       = flag { "," flag } ;
flag            = "nsw" | "nuw" | "exact" | "noundef" | "inalloca" | "tail"
                | "musttail" | "fast" | "nnan" | "ninf" | "nsz" | "arcp"
                | "reassoc" | "contract" | "afn" | mem-flag ;
mem-flag        = "volatile" | "nt" | "inv" | "noalias" | "notrap" | "le"
                | "be" | "unaligned" | "readonly" | "writeonly" | "heap" | "tls" ;

metadata        = "," "!" name "!" int ;
metadata-def    = "!" ( int | name ) "=" [ "distinct" ] metadata-node ;
```

终结符/分支的精确产生式：

```ebnf
terminator      = ret | jmp | br | switch | unreachable | invoke | asm-br | resume ;
ret             = "ret" [ value { "," value } ] [ metadata ] ;
jmp             = "jmp" block-ref [ "(" [ value { "," value } ] ")" ] [ metadata ] ;
br              = "br" value "," block-ref [ args ] "," block-ref [ args ] [ metadata ] ;
args            = "(" [ value { "," value } ] ")" ;
switch          = "switch" value "{" case { "," case } "," "default" "=>" block-ref "}"
                  [ metadata ] ;
case            = const-value "=>" block-ref ;
invoke          = "invoke" callee "(" [ call-args ] ")" "->" type [ return-attrs ]
                  "to" block-ref "unwind" block-ref [ metadata ] ;
asm-br          = "asm_br" string "," string "(" [ value { "," value } ] ")" "{"
                  [ "fallthrough" "=>" block-ref [ args ] ]
                  { "," string "=>" block-ref [ args ] } "}" [ metadata ] ;
resume          = "resume" value [ metadata ] ;
block-ref       = "%" name | "%" string ;

call            = [ "tail" | "musttail" ] "call" [ conv ] callee
                  "(" [ call-args ] ")" [ "->" type [ return-attrs ] ]
                  [ "attrs" "(" attr-list ")" ] [ "[" flag-list "]" ] ;
callee          = "@" name | value ;
call-args       = call-arg { "," call-arg } [ "," "..." ] ;
call-arg        = value { param-attr } ;

asm             = "asm" string "," string "(" [ value { "," value } ] ")"
                  "->" ( type | "(" type { "," type } ")" ) ;
asm-result      = "asm_result" type "," int ;
landingpad      = "landingpad" type { ( "cleanup" | "catch" type "@" name
                  | "filter" type "@" name ) } ;
va-start        = "va_start" ;
va-arg          = "va_arg" value "," type ;

atomic-load     = "atomic_load" type "," value "," order [ "," scope ]
                  [ ",align" "(" int ")" ] [ ",volatile" ] ;
atomic-store    = "atomic_store" value "," value "," order [ "," scope ]
                  [ ",align" "(" int ")" ] [ ",volatile" ] ;
atomicrmw       = "atomicrmw" atomic-op value "," value "," order [ "," scope ]
                  [ ",align" "(" int ")" ] ;
cmpxchg         = "cmpxchg" [ "weak" ] value "," value "," value "," order ","
                  order [ "," scope ] [ ",align" "(" int ")" ] ;
fence           = "fence" order [ "," scope ] ;
order           = "not_atomic" | "unordered" | "monotonic" | "acquire" | "release"
                | "acq_rel" | "seq_cst" ;
scope           = "cross_thread" | "single_thread" ;
atomic-op       = "xchg" | "add" | "sub" | "and" | "nand" | "or" | "xor"
                | "max" | "min" | "umax" | "umin" | "fadd" | "fsub" ;
```

## 4. 指令目录与类型规则

操作数/结果类型不再逐处书写，由下表推导（同族指令共享规则）：

| 族 | 指令（助记符） | 类型规则 |
| --- | --- | --- |
| 整数算术 | `iadd` `isub` `imul` `udiv` `sdiv` `urem` `srem` | 两操作数同型 T，结果 T；`iadd` 另允许 `ptr + int` → `ptr` |
| 浮点算术 | `fadd` `fsub` `fmul` `fdiv` `frem` | 同型浮点 T，结果 T |
| 位运算 | `and` `or` `xor` | 同型整数/向量 T，结果 T |
| 移位 | `shl` `ushr` `sshr` | 同型 T，结果 T |
| 一元 | `ineg` `not` `fneg` `fabs` `fsqrt` `clz` `ctz` `popcnt` `bitreverse` | T → T |
| 旋转 | `rotl` `rotr` | 同型 T，结果 T |
| 整数扩展 | `abs` `smin` `smax` `umin` `umax` `sadd_sat` `ssub_sat` `uadd_sat` `usub_sat` `bswap` | 一元 T→T；二元同型 T→T |
| 溢出 | `sadd_overflow` `uadd_overflow` `ssub_overflow` `usub_overflow` `smul_overflow` `umul_overflow` | 两操作数同型 T；结果 **两个**：`(T, i1)`（值 + 溢出位） |
| 浮点扩展 | `fma` `fmin` `fmax` `fcopysign` `ffloor` `fceil` `ftrunc` `fround` | `fma` 三操作数同型；其余同型 T→T |
| 比较 | `icmp <cond>` `fcmp <cond>` | 两操作数同型 T，结果 `i1` |
| 选择 | `select` | cond `i1`，两值同型 T，结果 T |
| 转换 | `sextend` `uextend` `ireduce` `fptrunc` `fpext` `fptosi` `fptoui` `sitofp` `uitofp` `ptrtoint` `inttoptr` `bitcast` `addrspacecast` `fptosi_sat` `fptoui_sat` | 源类型由操作数推导，目标 **必须** `to <ty>` |
| 内存 | `load <ty>, %p` / `store %v, %p` / `fload <ty>, %p` / `fstore %v, %p` | `load`/`fload` 显式类型；`store`/`fstore` 值类型来自 SSA；`fload`/`fstore` 保留浮点/向量取值身份 |
| 栈/地址 | `alloca <ty>[, count N][, align(N)][, addrspace(N)]` / `stack_addr <off>` / `global_addr @g` / `tls_addr @g, <model>` / `outgoing_arg_addr <idx>` / `va_start` | 结果为 `ptr` |
| GEP | `gep [inbounds] <srcty>, %p, <idx>, ...` | 结果为 `ptr` |
| 调用 | `call @f(...)` / `call_indirect %fp(...) : (T,...) -> R` | 直接调用用声明；间接必须写签名；调用点见 §2.13 |
| 聚合 | `extractvalue %agg, i` / `insertvalue %agg, %v, i` | 元素类型由聚合类型与下标推导 |
| 向量 | `vadd` `vsub` `vmul` `vdiv` `vneg` `vabs` `vbitcast` `vbroadcast` `vsplit` `vconcat` `vextract` `vinsert` `shufflevector` | 同长度/同元素类型；`vextract` 结果为元素类型；`vinsert` 的插入值同元素类型 |
| 原子 | 见 §3 的 `atomic-load` / `atomic-store` / `atomicrmw` / `cmpxchg` / `fence` 产生式 | 对齐、序、同步范围全部显式（缺省值不猜） |
| 异常/汇编 | `invoke` / `landingpad` / `resume` / `asm` / `asm_result` / `asm_br` | 见 §2.12 与终结符产生式 |
| 值 | `poison <ty>` / `undef <ty>` | 结果类型显式；也可作为常量操作数出现 |
| 其它 | `copy` `freeze` `is_null` `is_not_null` `va_arg %p, <ty>` `trap` `nop` | `copy`/`freeze` 同型；`is_null` 结果 `i1`；`va_arg` 显式结果类型 |

**未列出的 opcode 必须写结果类型**：类型规则表是"可推导"的白名单；新增
opcode 未登记时，语法要求 `%r: <ty> = ...` 形式（冒号类型），否则解析失败。

**常量作为操作数**：`const <ty> <v>` 可出现在任何值位置；其类型必须与
上下文要求一致，否则报错（不隐式转换）。十进制整数按操作数类型位宽取补码。

## 5. 覆盖审计（IR 特性 → 文本）

审计基准：`crates/foundation/forge-ir/src/ir/` 的数据模型与 `ops.toml` 的
**126 个 opcode**（2026-12-09）。状态含义：**已补全** = 本轮补进本文；
**已覆盖** = 原教程已表达；**派生** = 由 opcode/规则推导，不需文本字段；
**排除** = 纯内部状态，不属于持久化语义。

| # | IR 特性 | 文本表达 | 状态 |
| --- | --- | --- | --- |
| 1 | `target_triple` / `data_layout` / `source_filename` / `module_asm` | `target triple/layout`、`source`、`module_asm` | 已补全（§2.11） |
| 2 | 符号属性：linkage（11 种）、visibility、dll、section、comdat、TLS、`unnamed_addr`、`dso_local`、`can_discard` | `symbol-prefix`、`section`、`comdat(...)`、`thread_local(...)`、`discardable` | 已补全（§2.11、§3） |
| 3 | 全局：类型/初值/常量表达式/addrspace/align/metadata/extern/is_constant | §2.6 全局行 + `addrspace(N)` + `align(N)` | 已补全 |
| 4 | 模块别名 `GlobalAlias`、ifunc | `alias` / `ifunc`；aliasee 常量表达式原样沿用 LLVM 语法 | 已补全（§2.11） |
| 5 | 函数：签名/参数名/多返回/变参/约定/personality/函数属性/参数与返回属性/未知属性 | `fn`/`decl` 头 + `cc(...)` + `attrs(...)` + `personality` + 后置属性 | 已补全（§2.7、§2.13、§3） |
| 6 | 块、块参数、边实参、多后继 CFG | 块头参数 + `jmp/br/switch` 携带实参 | 已覆盖（§2.2） |
| 7 | 类型：iN、任意 IEEE 浮点格式、ptr+addrspace、向量、可伸缩向量、数组、结构体/打包/命名、函数、token、metadata、opaque | §3 `type`；浮点格式 `f<exp>_<mant>` | 已补全（§3） |
| 8 | 常量：Bits、任意精度 Big、向量（字节+端序）、聚合、undef/poison/null/zeroinitializer、常量表达式、全局地址 | `const` / `vconst [ ... ] [big]` / `null` / `zeroinitializer` / `const-expr` | 已补全（§2.3、§3） |
| 9 | 126 个 opcode | §4 类型规则表 + §2.12/2.13；未列出的 opcode 需显式结果类型 | 已补全（§4） |
| 10 | `MemFlags`（volatile/nt/inv/noalias/notrap/端序/unaligned/readonly/writeonly/heap/tls） | `mem(...)` 修饰 | 已补全（§2.13、§3） |
| 11 | `InstFlags`（nsw/nuw/exact/inbounds/noundef/inalloca/快速数学/tail） | 操作数后的 `[...]`、`gep inbounds`、`fast(...)` | 已补全（§2.13、§3） |
| 12 | 调用点：约定/签名/返回属性/参数属性/函数属性/`musttail`/变参转发 `...` | `call` 产生式 + 后置属性 + 末尾 `...` | 已补全（§2.13、§3） |
| 13 | 原子：序（7 种含 not_atomic/unordered）、同步范围、对齐、volatile、RMW 运算（13 种）、weak、失败序 | `atomic-load`/`atomic-store`/`atomicrmw`/`cmpxchg`/`fence` 产生式 | 已补全（§3） |
| 14 | 元数据 DAG、DI 节点、命名元数据、模块 flags、附件 | 沿用 LLVM metadata 语法（§2.14） | 已覆盖（委托语法） |
| 15 | 指令源位置 `SourceLocation` | 以 `!dbg` 附件表达 | 已覆盖（§2.14） |
| 16 | `MAY_UB`/`SIDE_EFFECT`/`ATOMIC` 标志、墓碑、块构建态 | 由 opcode/规则推导；墓碑不持久化 | 派生 / 排除 |

**审计结论**：补全前本文只能描述核心子集（约 2/3 的 IR 特性），无法完整表达
任意浮点格式、Big/聚合常量、符号链接属性、变参/异常/内联汇编、内存与指令
标志、原子细节和元数据；补全后上述 16 组特性均有明确文本对应。仍明确**不**在
文本中出现的是纯内部状态（墓碑、构建中块），它们不影响打印-解析往返。

## 6. 与 LLVM 方言的对照

| 主题 | Forge 方言 | LLVM 方言 |
| --- | --- | --- |
| 函数头 | `fn @f(T %x) -> R {` | `define R @f(T %x) {` |
| 值类型 | 操作数不带类型（类型一次） | 二元/比较一次；其余逐操作数写 |
| 合流 | 块参数 + 分支实参 | `phi` |
| 块引用 | `%b1`（与值同符号，按位置区分） | `%b1`（目标处另写 `label`） |
| 块定义 | `b1:` / `b1(T %x):` | `b1:` / `entry:` |
| 常量 | `const <ty> <v>` | `<ty> <v>`（内联） |
| 注释 | `#` | `;` |
| Forge 扩展 | 原生支持（`stack_addr` 等） | 不属于该方言 |

## 7. 打印与解析规则

- **打印**：每个块一条标签行；有入参时 `b1(T %x, ...):`；每个指令一行；
  结果名省略时打印自动编号 `%0`、`%1`…；常量内联为 `const ...` 操作数。
  打印 → 解析 → 打印必须逐字节幂等（实现时列入回归测试）。
- **解析**：操作数类型从"第一个带类型的定义"或指令规则推导；推导失败、
  类型不一致、块实参数不符、值未定义/越界一律报错并给行号。
- **名字**：值 `%name`、全局 `@name`、类型 `%name`、块引用 `%name`；含特殊字符
  时用双引号形式 `%"..."`/`@"..."`。块名与值名分属不同命名空间。
- **版本**：首行 `forge-text 1` 可省略；出现未知版本报错。

## 8. 实现与验收

1. **打印机**（S1.1b）：实现于 `forge-ir` 核心（纯格式化，无重依赖）；
   `Display for Module/Function` 切换到本方言，严格 LLVM 文本改由
   `forge-ir-llvm-text::llvm` 显式请求。
2. **解析器**（S1.1c）：独立 `forge-ir-forge`，使用 logos/lalrpop，
   只作 dev-dependency；普通依赖图不得出现它。
3. **回归**：本方言的 print→parse→print 幂等、错误用例（未定义值/块、
   块实参数不符、类型冲突）、与内存 IR 的字段级对照。
4. **验收**：S1.1b/c 的测试与门禁全绿；LLVM 方言的 clang 验证不受影响。

## 9. 参考

- [LLVM IR 文本方言（严格）](../reference/llvm-ir-text.md)
- [S1.1 解析器拆分设计](forge-ir-parser-split.md)
- [性能优化计划](../plans/perf-optimization-plan.md)
- 指令元数据单一事实源：`crates/foundation/forge-ir/ops.toml`
- 现有打印器：`crates/foundation/forge-ir/src/text/display.rs`
