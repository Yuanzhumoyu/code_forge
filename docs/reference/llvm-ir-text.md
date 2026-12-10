# LLVM IR 文本方言（严格）语法与教程

> [active] 2026-12-09 · 本文描述 **`text::llvm` 方言**：严格遵循
> [LLVM Language Reference](https://llvm.org/docs/LangRef.html) 的官方文本语法，
> 用于 clang/llc 互操作、汇编语料与编译器对比。当前实现：打印器
> `forge-ir-llvm-text`（`LlvmPrint` + `support` 共享面），解析器
> `forge-ir-llvm`（`LlvmParser`）；均经 `forge_ir::text::{Print, Parse}`
> 显式调用（见 [forge-ir-parser-split.md](../archive/forge-ir-parser-split.md)）。
>
> **方言边界**：只接受官方 LLVM 文本语法。Forge 专有构造（`stack_addr`、
> `tls_addr`、`asm_br` 等）**不属于**本方言，见 §10 与 Forge 方言文档
> [forge-ir-text-syntax.md](../archive/forge-ir-text-syntax.md)。

## 1. 教程：从零写一个模块

### 1.1 最小函数

```llvm
define i32 @add(i32 %a, i32 %b) {
entry:
  %s = add i32 %a, %b
  ret i32 %s
}
```

- `define` 开始函数定义；`i32` 是返回类型；`@add` 是全局符号；
  括号里每个形参都带**自己的类型**。
- 块标签 `entry:` 定义在行首、**不带 `%`**；引用块时写 `%entry`
  （带引号的标签 `"b0":` 等价，见 §9）。
- 二元指令只写**一次**类型：`add i32 %a, %b`。第二个 `i32` 会被 LLVM
  拒绝（`expected value token`）——这是最常见的书写错误。

### 1.2 控制流与 `phi`

LLVM 的 SSA 合流点是 `phi` 指令；传入值**不带类型**：

```llvm
define i32 @sum_to(i32 %n) {
entry:
  br label %header
header:
  %i = phi i32 [ 0, %entry ], [ %next, %body ]
  %c = icmp slt i32 %i, %n
  br i1 %c, label %body, label %exit
body:
  %next = add i32 %i, 1
  br label %header
exit:
  ret i32 %i
}
```

- `phi i32 [ 0, %entry ], [ %next, %body ]`：类型写一次，每个
  `[ 值, 前驱标签 ]` 的值不带类型。
- `br` 的两个目标都必须写 `label`：`label %body`、`label %exit`。

### 1.3 内存、调用与全局

```llvm
@counter = global i32 0, align 4
@msg = private constant [3 x i8] c"hi\00"

declare i32 @puts(ptr)

define i32 @bump(ptr %p) {
entry:
  %v = load i32, ptr %p, align 4
  %n = add i32 %v, 1
  store i32 %n, ptr %p, align 4
  call i32 @puts(ptr @msg)
  ret i32 %n
}
```

- `load <ty>, ptr %p` / `store <ty> <val>, ptr %p`：两个操作数**各自**
  带类型（与二元指令不同）。
- 调用：`call <retty> @f(<ty> <arg>, ...)`；返回类型与实参类型都要写。
- 全局：`@name = global <ty> <init>`、`constant`、`private`、`align N`。

### 1.4 复合类型与向量

```llvm
%pair = type { i32, i64 }

define <4 x i32> @vadd(<4 x i32> %a, <4 x i32> %b) {
entry:
  %r = add <4 x i32> %a, %b
  ret <4 x i32> %r
}
```

数组写作 `[N x T]`，结构体 `{T, ...}`，打包结构 `<{T, ...}>`，
向量 `<N x T>`，可伸缩向量 `<vscale x N x T>`；指针是 **opaque**
`ptr`（可带 `addrspace(N)`）。

## 2. 词法与名字

| 元素 | 规则 |
| --- | --- |
| 注释 | `;` 到行尾 |
| 局部名 | `%name`、`%42`；含特殊字符时用 `%"quoted name"` |
| 全局名 | `@name`；`@"quoted name"` |
| 局部标签 | 定义 `name:` 或 `"name":`；引用 `%name`（引号名写 `%"name"`） |
| 元数据 | `!name` / `!0` |
| 属性组 | `#0` |
| 整数 | 十进制（`-1`、`42`）；解析器额外容忍 `0x` 位图写法（宽松项） |
| 浮点 | 十进制（`1.5`、`1e-3`）或位模式 hex：`0x...`（half `0xH...`、bfloat `0xR...`） |
| 字符串 | 双引号，转义 `\xx`（两位十六进制字节）、`\"`、`\\` |

## 3. EBNF：模块与类型

以下 EBNF 给出本方言的**核心**结构；完整定义以官方 LangRef 为准，
表达式/常量语法在 §4–§7 展开。

```ebnf
module          = { top-item } ;
top-item        = target-line | source-file | module-asm
                | global | type-def | function-def | declare
                | attribute-group | metadata-def ;

target-line     = "target" ("triple" | "datalayout") "=" string ;
source-file     = "source_filename" "=" string ;
module-asm      = "module" "asm" string ;

type-def        = "%" name "=" "type" type ;

global          = [ linkage ] [ dso-local ] [ visibility ] [ dll-storage ]
                  [ thread-local [ "(" tls-model ")" ] ]
                  [ unnamed-addr ] [ addrspace ]
                  "global" | "constant"
                  type const [ "," global-attrs ] ;

function-def    = "define" [ linkage ] [ dso-local ] [ calling-conv ]
                  [ return-attrs ] type "@" name
                  "(" [ params ] ")" [ function-attrs ]
                  "{" { block } "}" ;
declare         = "declare" [ linkage ] [ calling-conv ] [ return-attrs ]
                  type "@" name "(" [ params ] ")" [ function-attrs ] ;

params          = param { "," param } ;
param           = type [ param-attrs ] value ;

block           = label ":" { instruction } terminator ;

type            = "void" | "i" int-width | float-type | "ptr"
                | "ptr" "addrspace" "(" int ")"
                | array-type | struct-type | packed-struct-type
                | vector-type | scalable-vector-type
                | "%" name | function-type | "token" | "opaque" ;
float-type      = "half" | "float" | "double" | "fp128" | "bfloat" ;
array-type      = "[" int "x" type "]" ;
struct-type     = "{" [ type { "," type } ] "}" ;
packed-struct   = "<" struct-type ">" ;
vector-type     = "<" int "x" type ">" ;
scalable-vec    = "<" "vscale" "x" int "x" type ">" ;
function-type   = type "(" [ type { "," type } ] [ "..." ] ")" ;

label           = name | string ;
```

## 4. 指令：逐步讲解

### 4.1 二元算术/位运算/移位（类型写一次）

```ebnf
inst-binop = ( "add" | "sub" | "mul" | "udiv" | "sdiv" | "urem" | "srem"
             | "fadd" | "fsub" | "fmul" | "fdiv" | "frem"
             | "and" | "or" | "xor"
             | "shl" | "lshr" | "ashr" )
             [ flags ] type value "," value ;
flags      = "nuw" | "nsw" | "exact" | fast-math-flag ;
```

```llvm
%a = add nsw i32 %x, %y
%b = shl i32 %a, 2
%c = fadd fast double %p, %q
```

布尔/整数比较与浮点比较：

```ebnf
inst-cmp = ( "icmp" int-cond | "fcmp" float-cond )
           [ "samesign" ] type value "," value ;
```

```llvm
%lt = icmp slt i32 %i, %n
%ord = fcmp olt double %x, 1.0
```

### 4.2 一元与选择

```llvm
%n = fneg float %x
%s = select i1 %cond, i32 %a, i32 %b
%f = freeze i32 %poison
```

`select` **重复**类型三次：`select <ty> <cond>, <ty> <a>, <ty> <b>`。

### 4.3 转换（destination 写 `to <ty>`）

```llvm
%z = zext i8 %b to i32
%p = ptrtoint ptr %q to i64
%f = bitcast i32 %i to float
```

### 4.4 内存

```llvm
%p = alloca i32, align 4
%v = load i32, ptr %p, align 4
store volatile i32 %v, ptr %p, align 4
%q = getelementptr inbounds %pair, ptr %p, i64 0, i32 1
```

- `alloca <ty>[ , <count>][ , align N][ , addrspace(N)]`。
- `load`/`store` 的两个操作数各自带类型；`volatile` 在 `store` 关键字后。
- `getelementptr [inbounds] <srcty>, ptr <p>, <idxty> <i>, ...`。

### 4.5 调用与内联汇编

```llvm
%r = call i32 @f(i32 %a, ptr @g)
tail call void @g()
%x = call i32 asm sideeffect "mov $1, $0", "=r,r"(i32 %v)
```

调用点可写 `tail`/`musttail`、约定（`fastcc` 等）、实参属性
（`signext`、`byval(T)`、`align 8`）与函数属性（`nounwind` 等）。

### 4.6 聚合与向量

```llvm
%v = extractvalue { i32, i64 } %pair, 0
%w = insertvalue { i32, i64 } %pair, i32 7, 0
%e = extractelement <4 x i32> %vec, i32 2
%i = insertelement <4 x i32> %vec, i32 %x, i32 2
%m = shufflevector <4 x i32> %a, <4 x i32> %b, <4 x i32> <i32 0, i32 1, i32 4, i32 5>
```

### 4.7 终结符

```llvm
ret void
ret i32 %x
br label %next
br i1 %c, label %then, label %else
switch i32 %x, label %default [ i32 0, label %a  i32 1, label %b ]
unreachable
invoke i32 @f(i32 %x) to label %ok unwind label %pad
```

`switch` 的每个条目写成 `<ty> <value>, label %name`；`phi` 的每个入边
写成 `[ <value>, %label ]`。

## 5. 常量

| 形式 | 示例 |
| --- | --- |
| 整数 | `i32 42`、`i64 -1` |
| 浮点十进制 | `double 1.5`、`float 0x3FC00000` |
| 浮点位模式 | `double 0x3FF8000000000000`、`half 0xH3C00`、`bfloat 0xR3F80` |
| 空值 | `null`、`zeroinitializer`、`undef`、`poison` |
| 向量 | `<4 x i32> <i32 1, i32 2, i32 3, i32 4>` |
| 数组 | `[3 x i8] c"hi\00"`、`[2 x i32] [i32 1, i32 2]` |
| 结构 | `{ i32, i64 } { i32 7, i64 9 }` |
| 全局地址 | `ptr @g`、`ptr null` |

浮点的十进制写法必须与位模式无损往返；打印器统一输出 hex 位模式
（指数/尾数三元组类型写作标准名 `half/float/double/fp128/bfloat`）。

## 6. 属性与元数据

```llvm
define signext i32 @f(i32 zeroext %x, ptr byval(i32) align 8 %p) nounwind {
entry:
  %v = add i32 %x, 1, !dbg !5
  ret i32 %v
}

attributes #0 = { nounwind "frame-pointer"="all" }
!5 = !DILocation(line: 3, column: 7, scope: !6)
```

- 形参属性在**类型与值之间**（`i32 signext %x`）；函数属性在参数表之后。
- 尾 metadata 用 `, !kind !N`（如 `!dbg`、`!prof`）。
- 模块级 metadata：`!N = !{...}`、`!name = !{...}`。

## 7. 打印器口径（本仓库）

以下口径与本仓库 `text::display` 的实现一致，教程示例可直接用
`clang -x ir` 验证：

1. 标签定义写引号形态 `"entry":`，引用写 `%entry`（两者对 LLVM 等价）；
2. 浮点类型写 `half/float/double/fp128/bfloat`；非标准三段格式输出
   `f<exp>_<mant>`（扩展，非 LLVM）；
3. 二元/比较指令只写一次类型；`select`/`store`/`call` 等按官方语法重复；
4. 常量内联为操作数字面量（不输出 `iconst`/`fconst` 指令行）；
5. `phi` 由 Forge 的块参数生成：块首每个参数一条 `phi`，入边值不带类型。

验证命令（本仓库四个对比内核实测通过）：

```bash
clang -x ir -O2 -c kernel.ll -o kernel.o
# 缺 triple 时 clang 只警告：overriding the module target triple
```

## 8. 与 Forge 内存 IR 的映射

| LLVM 文本 | Forge IR |
| --- | --- |
| `define`/`declare` | `Function` + `FunctionSignature`（参数名与类型） |
| 块标签 | `Block`；文本名只用于打印（`NameResolver` 消歧） |
| `phi` | 块参数（`Block::param_values`）+ 入边实参（`edge_args`） |
| `ret`/`br`/`switch` | `TermKind::{Return, Branch, Jump, Switch, …}` |
| `add`/`icmp`/… | `Opcode` 对应变体（`Iadd`/`Icmp`/…） |
| `load`/`store` | `Load`/`Store`（指针类型与值类型分别落位） |
| 属性/元数据 | `DeclAttrs`/`Function::metadata`/`MetadataStore` |

## 9. 方言的严格边界

**属于本方言**：上文所有 LLVM 官方构造（含内联汇编、原子、异常、
`va_arg`、`landingpad`、`blockaddress` 等）。

**不属于本方言（严格层必须拒绝或由 Forge 方言承载）**：

- `stack_addr`、`tls_addr`、`outgoing_arg_addr`、`asm_br`；
- `vconst` 大端扩展（打印为 `vconst <ty> [...] big`）；
- 非标准浮点格式 `f<exp>_<mant>`；
- Forge 内部的 `nop`/`iconst`/`fconst` 指令行（常量内联，不输出）。

当前实现的解析器为照顾内部测试与语料，对少量写法更宽松（十六进制整数、
引号标签等）；S1.1b 切换默认方言时，严格层将对上述扩展显式报错，
而不是静默接受。

## 10. 参考

- [LLVM Language Reference](https://llvm.org/docs/LangRef.html)（语法权威）
- 本仓库解析器：`crates/foundation/forge-ir-llvm/src/grammar.lalrpop`
- 打印器：`crates/foundation/forge-ir-llvm-text/src/`（module/function/insts/… 职责模块）
- 方言拆分设计：[forge-ir-parser-split.md](../archive/forge-ir-parser-split.md)
- Forge 方言：[forge-ir-text-syntax.md](../archive/forge-ir-text-syntax.md)
