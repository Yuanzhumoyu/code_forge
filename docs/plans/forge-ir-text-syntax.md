# Forge IR 文本方言 语法与教程

> [progress] 2026-12-09 · **目标方言（S1.1b/c 实现）**。Forge IR 与 LLVM IR
> 共享同一份内存表示；本文定义的文本方言面向**人**（调试、测试、手写 IR），
> LLVM 严格方言面向**工具**（clang/llc/语料）。最终默认 `Display` 切换为本方言，
> 严格 LLVM 输出走 `text::llvm::print`。
>
> 相关：[LLVM 严格方言](../reference/llvm-ir-text.md)、
> [S1.1 解析器拆分设计](forge-ir-parser-split.md)、
> [性能优化计划](perf-optimization-plan.md)。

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

## 3. EBNF

```ebnf
file            = [ version ] { item } ;
version         = "forge-text" int ;
item            = type-def | global | function | decl | metadata-def ;

type-def        = "type" "%" name "=" type ;
global          = [ linkage ] [ "extern" ] [ "thread_local" "(" tls-model ")" ]
                  ( "global" | "constant" ) "@" name ":" type
                  [ "=" const ] [ global-attr ] ;
function        = "fn" "@" name "(" [ params ] ")" "->" type
                  [ return-attrs ] [ calling-conv ] [ "attrs" "(" attr-list ")" ]
                  "{" block+ "}" ;
decl            = "decl" "@" name "(" [ type-params ] ")" "->" type
                  [ return-attrs ] [ calling-conv ] [ "attrs" "(" attr-list ")" ] ;
params          = param { "," param } ;
param           = type [ "%" name ] { param-attr } ;
type-params     = type { "," type } [ "," "..." ] ;

block           = label [ "(" params ")" ] ":" { instruction } terminator ;
label           = name | string ;

instruction     = [ results "=" ] op operands [ flags ] [ metadata ] ;
results         = "%" name | "(" "%" name { "," "%" name } ")" ;
operands        = [ operand { "," operand } ] ;
operand         = value | const | literal ;

type            = "void" | "i" int-width | float-type | "ptr" [ "addrspace" "(" int ")" ]
                | "[" int "x" type "]" | "<" int "x" type ">"
                | "{" [ type { "," type } ] "}" | "%" name | function-type ;
float-type      = "half" | "float" | "double" | "fp128" | "bfloat" ;

const           = "const" type const-value | "vconst" type "[" const-value { "," const-value } "]"
                  [ "big" ] ;
const-value     = int-lit | float-lit | "undef" | "poison" | "null" | zeroinit
                | c-string ;

metadata        = "," "!" name "!" int ;
```

终结符/分支的精确产生式：

```ebnf
terminator      = ret | jmp | br | switch | unreachable | invoke | resume ;
ret             = "ret" [ value { "," value } ] ;
jmp             = "jmp" block-ref [ "(" [ value { "," value } ] ")" ] ;
br              = "br" value "," block-ref [ args ] "," block-ref [ args ] ;
args            = "(" [ value { "," value } ] ")" ;
switch          = "switch" value "{" case { "," case } "," "default" "=>" block-ref "}" ;
case            = int-lit "=>" block-ref ;
invoke          = "invoke" callee "(" [ value { "," value } ] ")"
                  "to" block-ref "unwind" block-ref ;
resume          = "resume" value ;
block-ref       = "%" name | "%" string ;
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
| 比较 | `icmp <cond>` `fcmp <cond>` | 两操作数同型 T，结果 `i1` |
| 选择 | `select` | cond `i1`，两值同型 T，结果 T |
| 转换 | `sextend` `uextend` `ireduce` `fptrunc` `fpext` `fptosi` `fptoui` `sitofp` `uitofp` `ptrtoint` `inttoptr` `bitcast` `addrspacecast` `fptosi_sat` `fptoui_sat` | 源类型由操作数推导，目标 **必须** `to <ty>` |
| 内存 | `load <ty>, %p` / `store %v, %p` | `load` 显式类型；`store` 值类型来自 SSA |
| 栈/地址 | `alloca <ty>[, count N][, align(N)]` / `stack_addr <off>` / `tls_addr @g, <model>` / `outgoing_arg_addr <idx>` | 结果为 `ptr` |
| GEP | `gep <srcty>, %p, <idx>, ...` | 结果为 `ptr` |
| 调用 | `call @f(...)` / `call_indirect %fp(...) : (T,...) -> R` | 直接调用用声明；间接必须写签名 |
| 聚合 | `extractvalue %agg, i` / `insertvalue %agg, %v, i` | 元素类型由聚合类型与下标推导 |
| 向量 | `vadd` `vsub` `vmul` `vdiv` `vneg` `vabs` `vbitcast` `vbroadcast` `vsplit` `vconcat` `vextract` `vinsert` `shufflevector` | 同长度/同元素类型；`vextract` 结果为元素类型；`vinsert` 的插入值同元素类型 |
| 原子 | `atomic_load <ty>, %p, <ord>` / `atomic_store %v, %p, <ord>` / `atomicrmw <op> %p, %v, <ord>` / `cmpxchg %p, %old, %new, <succ>, <fail>` / `fence <ord>` | 值与指针分别由 SSA/显式类型给出 |
| 其它 | `copy` `freeze` `is_null` `is_not_null` `va_arg %p, <ty>` `trap` `nop` | `copy`/`freeze` 同型；`is_null` 结果 `i1`；`va_arg` 显式结果类型 |

**常量作为操作数**：`const <ty> <v>` 可出现在任何值位置；其类型必须与
上下文要求一致，否则报错（不隐式转换）。十进制整数按操作数类型位宽取补码。

## 5. 与 LLVM 方言的对照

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

## 6. 打印与解析规则

- **打印**：每个块一条标签行；有入参时 `b1(T %x, ...):`；每个指令一行；
  结果名省略时打印自动编号 `%0`、`%1`…；常量内联为 `const ...` 操作数。
  打印 → 解析 → 打印必须逐字节幂等（实现时列入回归测试）。
- **解析**：操作数类型从"第一个带类型的定义"或指令规则推导；推导失败、
  类型不一致、块实参数不符、值未定义/越界一律报错并给行号。
- **名字**：值 `%name`、全局 `@name`、类型 `%name`、块引用 `%name`；含特殊字符
  时用双引号形式 `%"..."`/`@"..."`。块名与值名分属不同命名空间。
- **版本**：首行 `forge-text 1` 可省略；出现未知版本报错。

## 7. 实现与验收

1. **打印机**（S1.1b）：实现于 `forge-ir` 核心（纯格式化，无重依赖）；
   `Display for Module/Function` 切换到本方言，严格 LLVM 文本改由
   `text::llvm::print` 显式请求。
2. **解析器**（S1.1c）：独立 `forge-ir-forge-parser`，使用 logos/lalrpop，
   只作 dev-dependency；普通依赖图不得出现它。
3. **回归**：本方言的 print→parse→print 幂等、错误用例（未定义值/块、
   块实参数不符、类型冲突）、与内存 IR 的字段级对照。
4. **验收**：S1.1b/c 的测试与门禁全绿；LLVM 方言的 clang 验证不受影响。

## 8. 参考

- [LLVM IR 文本方言（严格）](../reference/llvm-ir-text.md)
- [S1.1 解析器拆分设计](forge-ir-parser-split.md)
- [性能优化计划](perf-optimization-plan.md)
- 指令元数据单一事实源：`crates/foundation/forge-ir/ops.toml`
- 现有打印器：`crates/foundation/forge-ir/src/text/display.rs`
