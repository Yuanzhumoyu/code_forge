# 约定绑定（conventions）

本目录是 **A1 的参考数据**：把 `builtin` 里的**平台无关规则**绑到具体 ISA 的寄存器上。
它们是 `include_str!` 进 `forge_abi::builtin::bindings()` 的**随 crate 数据**，
CLI（`forge-isa abi …`）与集成测试都用同一份，避免"文档一套、测试一套"。

## 文件与覆盖关系

| 文件 | ISA 名 | 约定名 | 参数寄存器（int / float） | 间接结果指针 | callee-saved |
| --- | --- | --- | --- | --- | --- |
| `win64-x86_64.toml` | `x86_64` | `win64` | RCX-R9 / XMM0-3（按位置共用游标） | RCX（`int` 池 0 槽） | RBX,RDI,RSI,R12-R15 |
| `sysv64-x86_64.toml` | `x86_64` | `sysv64` | RDI,R9 序 / XMM0-7（按类各计数） | RDI（`int` 池 0 槽） | RBX,R12-R15 |
| `aapcs64-arm64.toml` | `arm64` | `aapcs64` | X0-X7 / **V0-V7** | **X8（独立池）** | X19-X28 |
| `lp64d-riscv64.toml` | `riscv64` | `lp64d` | X10-X17 / F10-F17（按类各计数） | X10（`int` 池 0 槽） | X9,X18-X27；F8,F9,F18-F27（64 位） |

四条与"从谱里抄 `[abi]`"不同的约定值得写下来：

1. **帧指针不列进 `cs_gpr`**：x86 的 RBP、riscv 的 X8、arm64 的 X29 都由帧件保存，
   规则侧用 `callee_saved.includes_fp` / `includes_link` 表达"它也被保存"。
   列进池里会让"保存谁"被算两遍。
2. **`sret` 有独立池时才独立**：AAPCS64 的 x8 不占用户参数序列，所以单开 `sret` 池；
   x86/riscv 的间接结果指针**就是第 0 个整数参数槽**（RCX / RDI / X10），由 `hidden.sret` 的 `input = { pool = "int" }` 声明。
   这一条正是旧实现"永远取首 int 槽"能碰对 x86、碰上 arm64 必错的原因。
3. **池是懒解析的**：没被任何签名用到的池可以不写，也不会有错；一旦规则要求它，
   引擎立刻报 `MissingPool`。池名不表示寄存器文件种类，实际物理视图由绑定决定。
4. **`c` 是抽象名，靠 `AbiRules::aliases` 落地**：IR 的缺省 `CallConvId::Builtin(C)`
   不带平台信息；"这台机器上的 C 是哪一份"写在**规则**里
   （`builtin.rs` 的 `win64`/`aapcs64`/`lp64d` 各带 `aliases = ["c"]`，`sysv64` 不声明），
   解析时**整套**代答（规则 + 本文件的绑定同源）——只让绑定代答会得到 by_class 的槽位
   与 RCX 返回（实测三个 JIT 用例红）。绑定文件因此**只有事实、没有策略**。

## 分类与变参协议

对象头也属于绑定的目标身份。`[object.elf]` 等格式表声明前端解析出的
`target_abi`、基础 `flags` 和 `feature_flags`；例如 ILP32D 与 LP64D 各自声明
硬浮点标志，RVC/TSO 位只消费 rustc 已解析的内部特性。特性位不能与基础 ABI
或其他特性位重叠；名称不匹配、字段越界或声明缺失时拒绝非空机器 ABI。
完整声明进入 v12 ABI 快照，插件与宿主无需第二份架构映射。对象模型仍通过
标准对象头验证并保留端序、子架构及文件标志，指针布局继续由 DataLayout 决定。

- AAPCS64 已声明浮点参数池 V0–V7、返回池 V0–V3，HFA 按成员形成物理片段；
  池的容量和寄存器视图由目标目录提供，不由池名或指针宽度推断。
- SysV 的 eightbyte 规则已覆盖基础 INTEGER／SSE／SSEUP 分类和整对象转栈；
  x87 与扩展向量 ABI 尚未接入，不能将基础聚合支持理解为完整 psABI 覆盖。
- 变参协议值由 hidden.variadic 声明目的池位置、逻辑位宽和值源。SysV 的 AL 使用
  float 池跨度；自定义协议可选择常量、池数量或实参数量，内置约定不附加 LEN。
  旧 va_meta_pool／va_len_pool 已删除，不能只给寄存器而省略值语义。

## 加自己的约定

```toml
# my-conv.toml —— 规则（平台无关）
name = "myconv"
parent = "c"
position = "by_class"
stack = { slot_bytes = 8, first_offset_slots = 1 }
classify = [ { when = { kind = "scalar" }, do = { direct = { pool = "int" } } } ]
```

```toml
# my-binding.toml —— (ISA, 约定) 绑定
isa = "my_isa"
conv = "myconv"
[pools]
int = ["R10", "R11"]   # 名字或该 ISA 的寄存器号（整数）都行
```

命令行用法与"注册表未注册即报错"的语义见
[`docs/reference/calling-conventions.md`](../../../../docs/reference/calling-conventions.md)。
