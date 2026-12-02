# 后端 v32：JIT 调用绑定 API（Bevy/Wasmtime 式）

> 状态：**[progress]**（2026-11-01 立项；2026-11-08 宿主能力随后端提供）
> 后续整体重构见 [项目审查方案](project-audit-redesign-2026-11.md)；本文件保留 v32 功能实施记录。
> 当前绑定已删除单类型 Win64 分类，按请求机器、ABI 快照及完整目标布局规划整个签名，
> 与产物原始入口计划核对；同架构产物再与独立宿主 C ABI 计划比较。
> 下面的里程碑进度按记录日期理解。原生 32 位、完整 TargetSpec、CPU 特性检查、
> 联合体及显式字段偏移布局仍未完成。
>
> 2026-11-02：counted/sentinel/format 三种变参截止、Bevy 标量适配、riscv64 spill `bytes`
> 宽度落地；**默认并行全量门禁 54/54**（冷构建若宿主链接内存不足，可临时设
> `CARGO_BUILD_JOBS=1`）。
>
> 目标：把 `runtime/jit/signature.rs` 从“宿主编译期的 `TypeId` 常量表”改成
> **目标感知的调用绑定层**：`usize`/指针/`bool`/函数指针/128 位/聚合/变参全部由
> 产物自己的 `JitTarget` 解析；`bind` 在装载期校验，返回带生命周期的 `JitFn`。

## 1. 设计依据（网络研究）

- **Bevy**：`SystemParam` 用 `State`+GAT `Item`+`get_param` 描述“参数如何取”；
  `SystemParamFunction<Marker>` 用 `In/Out/Param`+`run` 描述“函数如何执行”，按元数
  实现到 16（[SystemParam](https://docs.rs/bevy/latest/bevy/ecs/system/trait.SystemParam.html)、
  [SystemParamFunction](https://docs.rs/bevy/latest/bevy/ecs/system/trait.SystemParamFunction.html)、
  [PR #1805](https://github.com/bevyengine/bevy/pull/1805)）。
- **Wasmtime**：`WasmTy` 每个值类型自带 `valtype`/`typecheck`；`WasmParams`/`WasmResults`
  为元组做检查；`TypedFunc<Params, Results>` 是已静态类型化的函数，`new_unchecked`
  是逃生口（[typed.rs](https://docs.wasmtime.dev/api/src/wasmtime/runtime/func/typed.rs.html)）。
- **Rust 1.99**：C 变参**定义**稳定（`...` 类型为 `VaList`，[公告](https://blog.rust-lang.org/2026/10/01/Rust-1.99.0/)）；
  Rust 早就能调用外部 C 变参函数。
- **i128/u128**：已从 `improper_ctypes_definitions` 移除（[#141206](https://github.com/rust-lang/rust/issues/141206)），
  FFI 可用，但目标 ABI 需后端规划/交叉执行验证。
- **bool**：Rust `bool` 与 C99 `_Bool` 同表示（1 字节、0/1），IR 的 `i1` 在 ABI 边界按 8 位槽规范化。
- **IR 函数类型**：`forge-ir` 的 `TypeEntry::Function { params, rets, is_vararg }` 已存在，
  `JitType::Function` 可以真正与产物源码签名比较。

## 2. 类型面

```rust
pub enum JitType {
    Void, Bool, Int { bits: u16 }, Float { bits: u16 },
    Ptr { addr_space: u32 },
    Function { params: Vec<JitType>, rets: Vec<JitType>, variadic: bool },
    Struct { size: u32, align: u32, packed: bool, fields: Vec<JitType> },
    Enum { repr: Box<JitType>, variants: Vec<JitEnumVariant> },
    Union { size: u32, align: u32, fields: Vec<JitType> },
    Array { elem: Box<JitType>, len: u64 },
    Vector { elem: Box<JitType>, lanes: u32 },
    UnsupportedAbi(&'static str),
}
```

- `JitTarget { arch, pointer_bits, int_widths, endian }` 从产物 `TypeStore.data_layout`
  与 `TargetMachine` 捕获；**没有** `cfg(target_pointer_width)`。
- `JitType::from_ir` 递归构造，深度上限 64；`to_abi` 只规范化标量别名（`Bool→Int8`、
  函数指针→`Ptr`）。寄存器载体来自完整 `AbiPlan`，宽整数不再固定为 Win64 规则。
- `JitSig.data_layout` 保存完整目标布局，绑定请求与 IR 共用类型布局投影；类型面无法
  表达的联合体、字段枚举和显式偏移布局拒绝规划，不通过宿主默认布局补猜。
- 本机类型化绑定额外使用独立宿主规则、机器描述及 Rust 标量对齐核对整份计划；
  不要求源码拼写为 `C`，显式平台约定也可绑定。目标 C 别名不能冒充宿主 ABI，
  同名约定的不同物理绑定也会返回 `HostAbiMismatch`。异构目标只允许签名检查。
  宿主参照由 `TargetMachine::host_abi` 提供，发行清单目前声明 Win64、SysV64、
  Linux/Android AAPCS64 及 Linux LP64D；外部后端实现同一方法或通过 DSL 宏接线工厂，
  新增后端／约定不修改 JIT 核心，也不另注册宿主目录。装载器创建时捕获独立参照。
  i686/ARM32/RV32、ARM64 Darwin/Windows 等 ABI 仍待接入，不能套用上述 64 位规则。

## 3. API（M1 已落地）

```rust
pub unsafe trait JitValue { fn jit_type(target: &JitTarget) -> JitType; }
pub unsafe trait JitCallSignature: Copy + 'static {
    fn source(target: &JitTarget) -> JitSigShape;  // IR 语义
}
impl<M: TargetMachine> JitLoader<M> {
    pub fn bind<F: JitCallSignature>(&self, name: &str) -> Result<JitFn<'_, F>, JitBindError>;
    pub fn bind_source<F: JitCallSignature>(&self, name: &str) -> Result<JitSigShape, JitBindError>;
    pub unsafe fn bind_raw<F>(&self, name: &str) -> Result<JitFn<'_, F>, JitBindError>;
}
```

- `JitFn::call`（0–16 元数）为 unsafe，跨目标时 panic；`raw()` 也是 unsafe，
  导出后调用者负责装载器生命周期。异构产物可检查签名；基础目标匹配时，
  `bind` 还拒绝宿主 ABI 或签名布局不匹配的产物。
- `bind` 按 ABI 签名；`bind_source` 只校验源码，不返回可调用指针。
- 旧 `get`/`get_unchecked` 与 `JitSignatureInfo` 已删除，统一使用 `bind`/`bind_raw` 和 `JitSig`。

## 4. M1 已落地（2026-11-01）

- `CompiledUnit` 新增 `jit_sig: JitSig`（source + ABI + target）；`compile_with_jit_sig`
  在合法化后捕获 ABI 签名。
- `JitValue`/`JitCallSignature` 0–16：整数/浮点/`bool`/`char`/`usize`/`isize`/指针/
  可空指针/`NonNull`/函数指针/`i128`/`u128`（类型层）。
- `bind`/`bind_source`/`bind_raw` + `JitFn` + `JitBindError`（含形参下标与 hint）。
- 演示 `tests/jit_bind_demo.rs`（x86_64）：

  ```text
  add(2,3)=5
  not(true)=false
  ```

  并验证 `u8` 对 `i1` 源码签名必须失败、`bool` 源码签名通过。
- 单测：32 位 `JitTarget` 下 `usize→Int32`、函数指针 `JitType::Function`、
  `i128` ABI 显式 `UnsupportedAbi`；`Enum`/`Union` 的 C ABI 投影（无字段枚举→repr、
  带字段枚举/union 按值显式 `UnsupportedAbi`）；lib 3109 条、guards、clippy 绿。

## 4.1 M1.5：Enum/Union 与 `jit_rust_abi` 边界（2026-11-01）

- `JitType` 新增 `Enum { repr, variants }` 与 `Union { size, align, fields }`；
  无字段枚举按 `repr.to_abi()`（C 无字段枚举就是整数）；带字段枚举/union 按值
  返回 `UnsupportedAbi`（M2 planner / M3 反射桥），不静默猜布局。
- `forge-codegen` 增加 Cargo feature `jit_rust_abi`（默认关，不另建 crate），
  可选依赖 `bevy_reflect 0.20`；核心 `JitType`/`bind` 不依赖 Bevy。
- `runtime/jit/rust_abi.rs` 已实现**标量** `JitReflect` 与 `bevy_jit_type::<T>()`。
  **重要限制**：Bevy `TypeInfo` 只给字段/变体的逻辑形状，**不暴露字段偏移、大小或
  repr**，所以结构体/枚举/union 一律显式 `UnsupportedAbi`，不猜布局。
- 真正的 Rust ABI↔C 线格式（tag+payload / `extern "C"` shim）仍需 M2 的
  `#[derive(JitValue)]` 或显式 `repr(C)` 布局；不能把 Bevy 反射当成自动布局来源。

## 4.2 M3-a：变参绑定（2026-11-01）

- `JitCallSignature`/`JitValue` 增加 `unsafe extern "C" fn(fixed..., ...) -> R`
  实现（固定前缀 0–16，`variadic: true`）；`JitFn` 不生成泛型 `call`（varargs
  无法泛型表达），调用走 `raw()`。
- `JitLoader::bind_variadic`：安全检查产物为变参及固定前缀 ABI，返回 `JitFn`；
  非变参 `bind` 继续拒绝并提示。执行需经 unsafe `raw()`，由调用者保证参数提升、
  变参保存区和读取数量符合目标 ABI 与 callee 契约。
- demo：`vsum(i64, ...)` 返回常量 7，`raw()(1,2,3)` → `variadic_sum(1,2,3)=7`；
  `vsum_n(n, ...)` 用 `n` 驱动循环 → `variadic_counted(3,10,20,30)=60`；
  哨兵版扫描到 0 → `variadic_sentinel(10,20,30,0)=60`；
  format 版扫描 `"iii\0"`，每个 `i` 读一个 `va_arg` → `variadic_format(iii,10,20,30)=60`。
- **截止契约（M3-b）**：C/Rust 的 `...` 本身**没有计数**；IR 的 `VaArg` 只取一个值，
  无法从 ABI 推断调用者传了几个。必须由固定参数 `n`、sentinel 或 format 约定；
  demo `vsum_n(n, ...)` 用 `n` 驱动 IR 循环，`vsum_n(3,10,20,30)=60`（模块路径，
  非编译期固定 3 次）。
- **长度契约 API**：`VariadicTermination::{Unspecified, Counted{param}, Sentinel, Format}`；
  `bind_variadic_with_termination` 在绑定期校验 `Counted` 的固定参数是整数。
  `Sentinel`/`Format` 只记录契约，callee 负责扫描/解析；不假装 ABI 能自动计数。
- **host 直接变参已支持（Win64）**：`win64` 改为 `win64_reg_save`（GP 4×8B +
  XMM 4×16B + 溢出指针），`add_function` 编译前登记当前签名；host 整数
  `vsum3(3,10,20,30)=60`、host 浮点 `vfsum(2,4.5,7.0)=11`，JIT caller 的
  counted/sentinel/format 与浮点取参同时绿。2026-11-05 起绑定安全，导出和执行 unsafe。

## 4.3 M3-d：`ptr+len` 切片适配（2026-11-01）

- `JitLoader::bind_slice::<T, R>(name)` 绑定 ABI 为 `(ptr: *const T, len: usize) -> R`
  的 JIT 函数，返回 `JitSliceFn`；`call(&[T])` 为 unsafe、长度运行时可变。
- 显式 `len` 不依赖 C `...` 自动计数，但执行仍需证明 callee 遵守边界和借用规则，
  也没有外部 C 变参保存区问题。
- demo：`sum_slice(ptr, n)` 循环读切片，`slice_sum(10,20,30)=60`；
  `bind_slice_mut` 原地写回，`slice_fill(4)=[7,7,7,7]`。
- C `...` 使用 `bind_variadic` + unsafe `raw()`；真正动态 C 变参需要 libffi 或
  callee 保存参数寄存器，不在本切片里伪装成安全。

## 4.3.1 M2-a：聚合按引用绑定（2026-11-02）

- `JitLoader::bind_ref::<T, R>(name)` 绑定 `(ptr: *const T) -> R`，返回
  `JitRefFn`；unsafe `call(&T)` 的借用期覆盖整个 JIT 调用，callee 必须遵守共享借用。
- `bind_ref_mut::<T, R>(name)` 绑定 `(ptr: *mut T) -> R`，返回 `JitRefMutFn`；
  unsafe `call(&mut T)` 支持原地写回，返回时必须保持 T 有效且资源所有权正确。
- `T` 不需要 `repr(C)` 或 `JitValue`：绑定层只传指针，字段布局是宿主的约定；
  这是聚合 ABI 的第一步，**不冒充按值布局**。
- demo `tests/jit_ref_demo.rs`：`#[repr(C)] Pair` 经 `bind_ref` 读 `b=9`，
  经 `bind_ref_mut` 写 `a=42`。
- 仍待：按值聚合、`plan_jit_abi`、`Out` 隐藏返回。

## 4.3.2 M2-b：win64 大聚合按值形参（2026-11-02）

- `JitCallSignature::abi` 在 **win64** 上把 `Struct/Union` 且 `size > 8` 的形参
  投影成 `Ptr`：C ABI 本来就是“按引用传”，绑定层不复制、不猜字段偏移。
- 类型侧用显式 `unsafe impl JitValue`（示例给 `size=16, align=8`）；JIT 函数参数
  仍声明为聚合类型，合法化后就是 ptr。
- demo `tests/jit_byval_agg.rs`（Windows）：`#[repr(C)] Pair{1,9}` 按值传入，
  JIT 读两个字段，返回 `10`。
- 边界：只覆盖 **win64、>8B、形参**；小聚合、聚合返回、sysv64 按值仍
  `UnsupportedAbi`，不静默猜。
- **M2-c 探针（2026-11-03）**：16B 聚合返回用 `insertvalue` 构造时，合法化 sret
  路径产出非法 IR（`LoadAddrNotPointer`、`UndefinedValue`、`TypeMismatch`）；
  8B 聚合形参 + `extractvalue` 则缺 DSL lowering（`SPEC_LOWERING_RULE_MISSING`）。
  因此 M2-c 需要先补 legalize 的 `insertvalue`/sret 处理与小聚合取值 lowering，
  本批不写半套 ABI 映射。

## 4.3.3 M2-c：聚合输出缓冲区（2026-11-03）

- `JitLoader::bind_out::<T, R>(name)` 绑定 `(out: *mut T) -> R`，返回
  `JitOutFn`；unsafe `call() -> (MaybeUninit<T>, R)` 不推断初始化状态。
- callee 可以不写入或部分写入，但不得读取未初始化字段、越界或保留指针；
  调用者只有证明所有字段组成有效 T 后才能 assume_init，不能从签名推出初始化完成。
- demo `tests/jit_out_demo.rs`：JIT 写 `{11,7}`，宿主
  `bind_out::<Pair, ()>` 读回 `Pair { a: 11, b: 7 }`。
- `bind_out_with::<A, T, R>` 绑定 `(a: A, out: *mut T) -> R`，调用返回 `(MaybeUninit<T>, R)`；
  demo `jit_out_with_demo`：JIT 写 `{11,x}`，`bind_out_with::<i64, Pair, ()>(7)`
  得 `Pair { a: 11, b: 7 }`。
- 这是显式输出缓冲区适配；host Rust `extern "C" fn()->T`
  的按值返回见 §4.3.5（从栈 load 的聚合已能真执行；`insertvalue` 链仍待修复）。

## 4.3.5 M2：win64 按值聚合返回（sret 前插，2026-11-03）

- sret 缓冲指针在 C ABI 上是**首个整数槽**；`expand_sret_return` 改用
  `Function::prepend_param`，把 `<sret>` 放到 IR 形参第 0 位（同时整体后移
  `ValueDef::Param` 下标），不再追加到末尾。
- `JitCallSignature::abi` 对 win64 >8B 聚合返回做同一投影：ABI 形参最前面补
  `Ptr`、返回清空；与 host `extern "C" fn(i64)->Pair` 的隐藏 sret 一致。
- demo `tests/jit_byval_ret2.rs`：JIT 从栈 `load Pair` 后 `ret`，宿主
  `bind::<extern "C" fn(i64)->Pair>` 得 `Pair { a: 11, b: 7 }`。
- 边界：`insertvalue` 链构造的返回由早期改写 pass 处理（§4.3.8）；≤8B 小聚合见 §4.3.6。

## 4.3.6 M2：win64 ≤8B 小聚合按值返回（2026-11-03）

- `JitType::to_abi` 把 `Struct` 的 1/2/4/8B 映射成对应整数（win64 小聚合走 GPR）；
- JIT 从栈 `load Small` 后 `ret`，`bind::<extern "C" fn()->Small>` 真执行；
- demo `tests/jit_small_ret.rs`：`Small { v: 33 }`。
- 边界：小聚合 `extractvalue` 直接取字段见 §4.3.9；`insertvalue` 链见 §4.3.8。

## 4.3.8 M2：`insertvalue` 链早期改写（2026-11-03）

- 新 pass `InsertValuePass` 排在 ABI/物化之前：把 `insertvalue` 改写成
  `alloca + store(字段) + load(聚合)`，替换结果使用并墓碑化原指令；
- 后续 `materialize/leftover` 不再看到 `insertvalue`，避免把链中聚合值当地址；
- demo `tests/jit_ins_pass.rs`：`insertvalue` 构造 `Pair` 后按值返回，
  `bind::<extern "C" fn(i64)->Pair>` 得 `Pair { a: 11, b: 7 }`。

## 4.3.9 M2：`extractvalue` 早期改写（2026-11-03）

- 同一 driver 前置阶段把 `extractvalue` 降成 `alloca + store(聚合) + load(字段)`，
  结果使用替换、原指令墓碑化；
- 小聚合字段提取不再依赖缺失的 DSL `ExtractValue` lowering；
- demo `tests/jit_extract_pass.rs`：`Small{v:33}` 形参直接 `extractvalue` 取字段，`33`。

## 4.3.7 M2：win64 ≤8B 小聚合按值形参（2026-11-03）

- 小聚合形参在 ABI 上就是整数（`to_abi` 1/2/4/8B → Int）；
- JIT 把参数 `store` 进栈槽再按字段 `load`，绕过缺失的 `extractvalue` lowering；
- demo `tests/jit_small_param.rs`：`bind::<extern "C" fn(Small)->i64>` 得 `33`。
- 边界：`extractvalue` 直接取字段仍缺 DSL lowering；`insertvalue` 链见 §4.3.8。

## 4.3.4 M3：函数指针 JIT 回调（2026-11-03）

- JIT 函数 `apply(cb: ptr, x: i64)` 用 `call_indirect` 调宿主函数指针；
- Rust 侧 `bind::<extern "C" fn(Cb, i64) -> i64>`（`Cb = extern "C" fn(i64)->i64`），
  函数指针按 `JitType::Function → Ptr` 投影；
- demo `tests/jit_callback_demo.rs`：宿主 `double`，JIT 调用得
  `jit_callback(double, 21)=42`。

## 4.4 M1b：i128 by-ref 入口 + XMM0 返回（2026-11-01）

- win64 C ABI 的 `i128` 形参是**按引用**传（`cross_abi.rs` 已由 LLVM 对拍证实：
  `mov 0x8(%rcx),%rax`，返回走 XMM0）。`agg_param` 现在识别 `TypeId::I128` 的
  `ByRef` 落点：签名改 `ptr`，入口发 `load i128 [ptr]`，再交给 `wide_split` 拆肢。
- `tests/i128_entry_by_ref.rs`：直接 IR `(i128,i128)->i64` 先编译、再以
  `extern "C" fn(*const i128,*const i128)->i64` 真执行，`2+3=5`。
- **128 位返回已打通**：`wide_split` 把两个肢 `store` 进 16B 栈缓冲，再
  `load <2 x i64>`、`set_return_values` 重写终结符、签名返回改向量；
  测试 `widen(i64)->i128` 以 `extern "C" fn(i64)->i128` 真执行，`7→7`（经 XMM0）。
- 为什么不用 `Vinsert`：x86 `rd≤128` 的 lowering 只有 `MOVAPS+MOVSD`（恒写低
  lane，忽略 lane 立即数），插高肢会覆盖低肢；栈缓冲绕开这条缺陷。
- **安全 bind 双向可用**：`JitCallSignature::abi` 对 i128 做目标投影
  （形参 → `Ptr`，返回 → `<2 x i64>` 向量），所以
  `bind::<extern "C" fn(i128,i128)->i64>` 与 `bind::<extern "C" fn(i64)->i128>`
  都能直接绑定；测试不再需要 `bind_raw`。`JitType::to_abi` 的 Vector 分支改为
  identity（≤16B 向量就是 ABI 形态；>16B 的合法化函数已变成 ptr）。
- 仍待：sysv64 的**真执行**（宿主是 win64）；`JitType::Int{128}.to_abi` 直接调用仍是
  `UnsupportedAbi`（复杂入口仍应走函数指针投影）。
- **sysv64 入口/返回已编译**：`wide_split` 对非 by-ref 的入口宽值拆分 entry 块参数 +
  函数签名（i128 → 两个 i64）；返回按 `RetLoc::RegPair` 写成两个 i64 返回值。
  `tests/i128_sysv_entry.rs` 两项编译通过（宿主是 win64，不能直接以 sysv ABI 调用）。
- **sysv64 同 conv 调用已真执行**：main 与 callee 都是 sysv64 时，i128 实参经
  `AggCall` 拆两段，JIT 内部调用返回收窄 i64；`tests/i128_sysv_call.rs`
  得 `2+3=5`。宿主用 `bind_raw` 句柄调 sysv `main`（无参、i64 返回的形状在
  win64/sysv 上寄存器相同；类型化 `get` 仍拒绝非 C 约定）。
- **跨 conv 调用已 fail-closed**：`compile_module` 入口扫描所有直接 `Call`，比较
  caller/callee 约定（`C` 按宿主解析为 win64 或 sysv64），不同则拒绝并点名双方；
  `tests/cross_conv_call_guard.rs` 钉住 `main(C) → callee(SysV64)` 的拒绝。
  混合约定模块不再静默错值；要互调请统一约定或经 C shim。
- **sysv i128 结果调用已真执行**：`expand_large_agg_call_results` 把 sysv 的
  i128 call 结果拆成 RAX:RDX 两段，写回 16B 缓冲后再 `load i128`，交给
  `wide_split` 拆肢；`tests/i128_sysv_call_ret.rs` 得 `2+3=5`。
  win64 的 i128 返回仍走 XMM0 的独立路径。

## 5. 未完成（M1b / M2 / M3）

| 里程碑 | 内容 | 验收 |
| --- | --- | --- |
| M1b | 128 位入口/返回 ABI：`wide_split` 入口拆分、返回配对/sret；`plan_jit_abi` 初版；`rustc-abi-cross` 对拍 | i128/u128 by-value 真执行；三 ISA 编译。**进展**：win64 by-ref `i128` 形参 + XMM0 返回已真执行（`2+3=5`、`7→7`）；sysv64 入口/返回编译，同 conv i128 调用（收窄与宽结果）均真执行（`2+3=5`）；跨 conv 直接调用已 fail-closed |
| M2 | `#[derive(JitValue)]`、聚合/数组/向量、`ByVal`/`ByRef`/`Out`、sret/by-ref；完整 `plan_jit_abi`；转换 12 处 unchecked 指针站点 | win64/sysv64 聚合真执行；三 ISA；demo 聚合。**进展**：按引用、win64 >8B 按值形参、Out（含输入）、>8B sret 返回、≤8B 小聚合返回/形参、`insertvalue`/`extractvalue` 早期改写均已真执行；sysv 聚合仍待 |
| M3 | ~~`bind_variadic`~~、~~counted~~、~~sentinel~~、~~format~~、~~host 直接变参 callee~~（Win64 寄存器保存区，整数/浮点）、**Bevy 标量 `JitReflect` 已接**（聚合因 Bevy 无布局信息仍 `UnsupportedAbi`）、~~函数指针 JIT 回调 demo~~、跨目标 bind/call 测试、错误文档 | 变参 demo；带字段枚举/union 真执行；错误带下标；54/54 |

## 6. 边界

- 跨目标执行不在本方案（`bind` 允许检查，`call` panic，`raw()` 自担）。
- 变参的 `...` 部分由 Rust 变参类型与调用者保证；泛型安全调用无法表达，`raw()` 是语言边界内的正确形态。
- 聚合 by-value 的 Rust/C ABI 与 JIT 后端必须一致；M2 的 `plan_jit_abi` 是单一事实源，不一致 fail-closed。

## 7. Rust ABI 反射桥（`jit_rust_abi` feature）

> 目标：Rust 类型**不必** `#[repr(C)]`，由反射读取逻辑布局（字段/变体/判别值），
> 生成 **C ABI 线格式 + 适配器**，在 Rust ABI 与 JIT 的 C ABI 之间无缝转换；
> 官方反射稳定后只替换反射来源，不动 `JitType`/`bind`。

- **不另建 crate**：`forge-codegen` 的 Cargo feature `jit_rust_abi`（默认关）启用
  可选 `bevy_reflect` 依赖；核心 `JitType`/`bind` 不依赖 Bevy。
- **当前能力**：标量通过 `JitReflect`/`bevy_jit_type` 精确映射；`Struct/TupleStruct/
  Enum/List` 等聚合返回 `UnsupportedAbi`。原因不是没接反射，而是 Bevy `TypeInfo`
  **没有布局信息**（字段偏移/大小/repr），无法安全生成 C ABI 线格式。
- **C ABI 先稳定**：无字段枚举按 `repr` 整数传值；`Union` 先按引用；带字段枚举/
  union 的按值需要 M2 `plan_jit_abi` + 显式布局（derive 或 `repr(C)`），不是 Bevy
  反射能单独补上的。
- **交换格式**：反射桥只产出 `JitType`，`bind`/`JitFn` 不感知 Bevy；官方反射若暴露
  布局信息，再通过同一 `JitReflect` trait 接入。
- **当前环境**：registry 未 vendor `bevy_reflect`，所以先落地 Enum/Union 描述与
  C ABI 规则（fieldless enum、union by-ref），feature 骨架与依赖在可用时接入；
  不把未编译的反射 API 伪装成已支持。
