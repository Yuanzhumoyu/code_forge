# forge-rustc

将 `code-forge` 作为 rustc codegen backend（`-Zcodegen-backend`）使用，
通过标准 rust 工具链把 Rust 代码编译为可执行文件。

同次构建生成 `cdylib` 和 `rlib`：rustc 通过 `__rustc_codegen_backend` 加载动态库，
Rust 下游通过 rlib 使用公开接口。2026-11-12 已在 Windows x86-64 验证动态库加载、
CLI 六条工作流及 nightly 的三个后端集成测试；其他宿主的链接与执行仍待验证。

原子访存迁移中（2026-11-06）：load/store 与两类 fence 已保留泛型内存序、同步范围
和 volatile；访问大小来自目标布局，能力范围来自 rustc 目标声明，不以宿主位宽推断。
x86 与 AArch64 的 8/16/32/64 位读写已执行验证；8/16 位寄存器夹具的缺能力拒绝和
32 位指针布局测试不代表原生 32 位 ABI 已完成。RMW/CAS 已迁移泛型内存序，
整数 RMW 重试统一在 IR 合法化层展开。AArch64 的 8/16/32/64 位 CAS 在 ARMv8.0 上使用独占读写：
比较不符不写入，独占写失败重新读取；启用 `lse` 的请求优先使用对应宽度的 CASAL。
RISC-V 的 32/64 位 CAS 要求 `a` 扩展且访问不超过 XLEN；SC 失败必须重读。8/16 位 CAS 仍拒绝，不扩大访存。详见
[审查与重构方案](../../../docs/plans/project-audit-redesign-2026-11.md)。

CPU 扩展通过 `-Ctarget-feature` 和函数 `#[target_feature]` 传入独立编译请求，
不检测宿主 CPU。尚无型号数据库，显式 `-Ctarget-cpu` 只接受 `generic`；
`native` 和具体型号报错，避免与交叉编译目标混淆。f16/f128 可靠性 cfg 暂不声明。

通用 `fma`／`fmuladd` intrinsic 进入共享 IR。`fma` 保留精确乘积与最终一次舍入，
`fmuladd` 允许融合结果；x86 只有请求同时启用 `avx` 和 `fma` 才发射硬件融合指令，
缺少扩展时使用共享整数软件实现。RISC-V 发射显式最近偶数舍入的 FMADD。
Windows x86-64 的独立 LLVM 调用者已在 O0／O2 各核对 40 次对象边界结果；
IR 运行时用例分别覆盖软件、x86 融合、AArch64 与 RISC-V，每条路径 104 次执行。
软件模型另覆盖七格式、8／16／32／64 位计算肢和两种端序，这些模型不替代完整系统 ABI 验收。

FnAbi 的 InReg 声明保留到共享 ABI 分类，目标约定须提供明确规则或钩子；未知声明
不会改用普通规则或 fallback。该属性的参数、返回和聚合载体都由同一分类入口处理。
显式 sret 与 InReg 的组合仍需隐藏槽策略，当前明确拒绝。

每次 codegen_crate 捕获后端实例、目标 triple、ABI 目录和 CompileResources，入口、FnAbi 映射、
并行函数、按需补编、运行时桥和对象重定位表共用该快照。函数特性只派生编译选项，
不重新查找后端或读取全局 ABI。静态与插件入口共享宿主准入预算，工作集额度是估算；
取消为协作式检查，原生插件调用返回后才能回收结果，不提供强制抢占。

目标发现统一通过 backend_for_target 返回编译器 Arc；注册名和实际 ISA 分开，
ABI／链接规则使用实例的 isa，未知目标直接拒绝。删除原先的 manifest 优先查询
与字符串泄漏路径；global_asm 的语法取 rustc 已解析架构，包含 x86 的 32／64 位形式。
独立函数请求将该 triple 传给静态与插件后端，函数布局仍来自 rustc 类型投影；
外部 FuncRef 不被包装成模块内签名，目标环境也不会因缺少模块签名表而丢失。
返回的 CompiledFunction 必须携带不可变 TargetSpec；静态与插件编译均保留实际 ISA、环境、
完整布局、特性及对象目标。对象目标在编译前写入选项，普通任务、入口和运行时桥
均保留它；对象出口在定义符号前精确核对格式与平台属性，不从 ISA 名猜测布局。
Compilation 同时捕获完整对象链接表，核对每份 CompiledArtifact.object_link
与其一致后才提取机器码；CGU 和最终链接运行时消费同一份规则，不在导出时重查
目录。插件 v21 交付该表，旧协议直接拒绝。此契约不替代对象平台属性。

静态外部后端和插件响应共用 FunctionRequest::validate_artifact，提取机器码前
同时核对 ISA、环境、完整布局、CPU 特性、对象目标、源签名和链接表，不能只凭相同 ISA
接纳不同请求的产物。签名内的精确契约、完整目标及入口计划也必须一致；失败
直接释放响应资源，不用本地数据修正后继续导出。

后端整数计算能力必须由目标显式声明；缺省列表不再补 64 位能力，编译前明确拒绝。
8/16/32/64 位计算肢共用合法化校验，独立于 usize／指针布局及宿主位宽。
RV32 投影显式选择 `[8, 16, 32]`；该声明不代表原生 RV32 ISA/ABI 已完成。

IR 布局逐项复制 rustc 的目标标量、向量及指针对齐，不能只替换默认布局的指针宽度。
例如 i686 的 i64 对齐可以是 4 字节，不能套用 x86-64 的 8 字节。栈对齐与
计算能力分别由 ABI 计划和机器声明提供；布局投影本身不代表相应 ISA 已可执行。

对象目标使用 rustc 已解析的格式、架构、子架构与端序，不再由 Forge 二次解析
triple 或维护 ISA 白名单。对象容器宽度独立于 IR 指针布局，保留 x32／ILP32；
外部调用方可直接提供对象目标与文件标志。Mach-O 平台取 rustc 的 OS／环境，最低
系统版本取 Session 的部署目标；SDK 由最终链接器补充。对象层保留完整 CPU subtype
及平台命令，不将模拟器、Mac Catalyst 与设备混用；不能保留的版本命令明确拒绝。
rustc 的 ELF ABI 标志、GNU property、COFF 特征符号及 arm64e 认证能力选择仍待
接入，不能据对象可编码或能力位可保留推断完整链接和原生执行支持。

CGU 与最终链接运行时共用 forge-object 的 ObjectInput／ObjectLayout 事务：
先收集代码和数据，完成布局后生成 DWARF，全部重定位与序列化成功才写对象文件。
输入不要求 JIT 签名；对象错误不再记录后继续操作同一个 writer。文件写入本身
尚不保证原子替换，完整符号选择仍待重构。

普通 Rust main 通过 rustc 的 entry_fn 查询生成唯一平台入口，调用 start lang item
完成运行时初始化与 Termination 退出状态转换；库、no_main 和嵌套 main 不生成入口。
入口名、调用约定、C int 宽度和参数形式取目标描述，指针大小与对齐取目标布局。
UEFI 按 rustc 协议打包两个固件指针；模型验证覆盖 8/16/32/64/128 位与大小端，
普通入口原生执行目前仅验证 Windows x86-64。

定义、调用和返回统一消费 FnAbi 参数计划，rust-call 元组按字段展开；不匹配直接
报错，删除补零和 128 位专用 ABI 分支。Pair 偏移来自目标布局，track_caller
传递真实位置，内联多结果按 MIR 字段存储。包装 unsize 与虚调用保留 metadata。
独立 LLVM 双向测试覆盖 O0/O2。物理约定由 ABI 绑定的 frontend/abi/targets 声明选择，
不维护架构白名单；定义、函数指针与合成入口缺少映射时均明确拒绝。
多寄存器 Cast 分组仍未完成；映射声明不等于对应目标的原生执行已验收。
Assert 失败按 rustc lang item 与 FnAbi 传递消息参数和真实 caller location，由
运行时构造 PanicInfo；普通调用与断言共用参数打包，不猜布局、位宽或符号名。
标准 handler 消息和 LLVM 独立观察者已覆盖，不能据此推断完整 std 支持。

Drop 终结符同样消费 FnAbi：切片和 DST 尾字段保留 metadata，dyn 对象按 rustc
虚表槽间接调用，空析构项直接继续。普通作用域析构、空切片、高对齐 DST 与动态
对象由同一源程序在 LLVM/Forge 双向 O0/O2 边界验证；不按 ISA 选择传参方式。
metadata 标量类型与字段偏移来自目标布局，指针字段模型覆盖到 128 位与大小端；
这不代表原生 32 位／大端执行已验收。

map_type 在函数自己的 TypeContext 中投影目标标量和 SIMD，不再把未列出的整数
宽度回落 I64，也不维护 SIMD 固定编号目录。lane 数取 rustc 的逻辑表示，不从含
填充的对象大小反推；普通值、FnAbi 与指针 metadata 共用原语投影。未知类型和
写回映射失败明确报错。类型可表示不等于机器支持运算：可伸缩向量尚未接入，
f16/f128 运算与原生非 64 位执行仍需独立验收，部分旧聚合／算术路径也仍待迁移。

普通整数算术、比较和取负保留源位宽，不再先扩展为 I64；整数 cast 按当前
TypeContext 选择截断或符号／零扩展，删除 i128 取首个 I64 的访存绕行。
普通移位按 Rust 语义掩码计数，计数保留独立类型；unchecked 保留调用方前提。
指针 Offset 用目标 isize 缩放后生成 GEP，Ordering 的 i8 选择由机器映射承载。
聚合尺寸分类、完整原生 32 位／大端执行仍待后续处理。

整数与浮点转换按源／目的符号选择语义指令，Rust float-to-int 明确使用饱和转换，
NaN 得零。通用合法化依据 FloatFmt 与整数位宽生成位图运算，不按 ISA 指定 libcall，
也不把无符号转换交给有符号机器指令。整数转浮点只舍入一次，保留全部源有效位。
FloatToFloat 显式选择 Fpext/Fptrunc；其任意格式支持与 f16/f128 原生运算尚未验收。

无 provenance 的零静态分配只保存大小，可写且无重定位时导出稀疏 BSS；目标大小、
尾填充和对齐不会变成同规模宿主缓冲区。只读零数据保留只读段，含指针占位的数据
仍应用重定位。rustc 原始 allocation 本身与只读数据的稀疏化不在当前实现范围内。

静态图的 provenance 指针直接生成结构化 DataRelocation；偏移按目标宽度和端序
解码成任意精度整数。对象出口统一归约符号与常量，最终不能编码的重定位显式报错，
不会在前端先截成 i64。测试包含 24／128／256 位偏移，但不代表这些目标已能原生执行。

普通 volatile 内建直接按 MIR 对象布局读写，保留整数、指针和浮点访存标志；
聚合及显式未对齐访问按精确字节范围复制，ZST 不访存。宽整数拆分独立使用
目标指针宽度、计算宽度与端序，不把 i24 的计算升位变成四字节访存。
8/16/32/64 位交叉矩阵验证 IR 语义；实际 ISA/ABI 支持范围仍以上述边界为准。
volatile 不提供线程同步或宽对象原子性。
后端指针/整数转换按指针所属地址空间保留低位，扩宽补零；宽整数间转换
按多肢处理，符号扩展读取原值的有效最高位。指针宽于计算肢时通过私有对象
交换位模式，不解引用转换值。模型包含独立的 8/16/32/64 位指针和计算宽度，
不表示已实现原生 i686、ARM32、RV32 后端或能力指针。

位计数与位／字节反转直接表达源整数语义，统一交给后端合法化；
计数结果显式转为 Rust 签名要求的 u32，usize 的源位宽来自目标布局。
删除固定 32 位 Clz 校正与前端 SWAR 计数，缺失单态化整数类型时明确报错。
后端模型覆盖 8/16/32/64 位计算肢、大小端和 W=8 的 i1024 多肢计数；
三发行 ISA 另有 O0/O2 执行测试，原生 32 位目标执行仍未完成。

旋转直接表达为 IR 的 Rotl/Rotr，计数保持 Rust 的 u32，不借固定 I64 载体。
funnel shift 使用 `位宽 - 计数` 作为互补量，零计数返回相应输入，避免两个
输入被错误地按位或。普通 IR 移位的越界量产生零或全符号位，Rust wrapping
移位由前端先按源位宽掩码；usize 的位宽继续取目标布局。通用展开同时处理
短顶肢符号填充和跨肢计数，相关不变量已有源码注释。

ABI 重构（2026-11-07）：入口栈参数与调用侧统一在 IR 中按声明类型读写；
指针宽度、寄存器容量及栈槽步长各自取目标事实。旧固定宽度栈收参角色已删除，
宽整数整体落栈后再拆肢。后端 SysV 聚合已按字段偏移分类 INTEGER/SSE/SSEUP，
寄存器不足时整体回滚，packed 未对齐对象走内存；独立 Rust/LLVM 测试覆盖 O0/O2。
后端聚合 va_arg 共用该分类，任一寄存器类不足时整对象取栈；序言按保存槽宽写入，
保留 SSEUP 的完整向量。取参测试交叉覆盖指针/游标 8/16/32/64 位及大小端。
八字节是该 ABI 的分类单位，通用片段仍按目标寄存器容量，地址按目标指针布局。
这项后端能力尚不代表 rustc 的变参定义、完整 FnAbi 投影、扩展浮点/宽向量
或原生 32 位 ABI 已完成；AAPCS64/RISC-V 聚合取参仍待接入。
命名参数结束处由 ABI 引擎记录寄存器池位置与栈字节数，包含隐藏参数和共享位置，
删除按宿主系统改写目标浮点寄存器的路径。AAPCS64 负游标与溢出地址已由独立
机器码调用者验证；Win64 已迁移单指针 va_list、调用方 home 槽及显式浮点副本，
O0/O2 验证交错参数跨栈边界与原生 va_list 消费；完整变参类型与调用签名仍待扩展。
AAPCS64 HFA 寄存器不足时整体转栈并耗尽浮点池，后续命名/未命名浮点均从栈取；
含填充的浮点对象不再误分类为 HFA。RISC-V 浮点字段展开保持独立布局规则，
后端 i128 与自然对齐 16 的小聚合使用偶数 GP 起点，i128 返回占 X0/X1；
对象自身过对齐与自然对齐分开。独立机器码验证小端 AArch64 的双向调用、
宽返回及命名对象后的标量取参。宽整数四个传递方向已统一消费 ABI 对象片段，
内部低到高算术肢与外部大小端内存顺序分离；8/16/32/64 位指针、整数能力与
不同寄存器容量的模型验证包含短尾、多肢和向量载体。模型不代表原生 i686、
ARM32、RV32 或大端目标执行支持；HVA、聚合 va_arg 与 rustc 完整 FnAbi 仍待完成。
调用侧栈实参统一物化为带类型的 IR 访存，写入宽度来自对象类型；地址宽度和
ABI 槽步长分别来自目标布局与调用计划。删除固定宽度写栈回退，间接参数的
对象副本与指针写入分别处理；命名栈聚合和变参保存区共用最终帧地址平移。

局部变量与临时值统一创建带目标大小、对齐的 Alloca 对象。后端在独立预留区内
按实际地址取整，完成帧分配后回传对象位置；DWARF 使用同一位置及对齐公式，
被优化删除的对象不生成虚构地址。调试地址、usize/isize、指针类型及重定位宽度
采用目标布局，覆盖 8/16/32/64 位与大小端编码；这不等于原生 32 位 ISA/ABI 已完成。
CFI 已接入 x86_64 与 AArch64 扫描器和各自的入口规则；其他架构暂不输出展开信息。
调试段通过显式引用连接：地址字段使用目标指针宽度，abbrev/line/line_str/info/CIE
偏移使用 DWARF32 的 4 字节；类型 ref4 保持 CU 相对偏移。多 CU 混合 GNU 链接
已在 O0/O2 验证类型、行号、变量地址及调用栈，包含直接链接和先合成对象两种路径。
同 CU 的各模块及 `include!` 文件保留独立文件、行列和变量声明位置，
行程序和 DIE 共用零基文件表，文件号采用 ULEB128，不受目标地址宽度或 255 上限约束。
MSVC 链接器截短 DWARF 段名和原生 Mach-O 调试仍未完成。
复验入口为 `tests/dwarf_link.rs`，`FORGE_DWARF_TOOLS` 可指定 GCC/GDB 目录；
显式指定的工具不可运行会报错，未安装工具的跳过不算执行证据。

## 用法

### 推荐：cargo forge（`crates/tools/cargo-forge`，cargo 外部子命令）

把 forge-rustc 融进 rust 工具链的最省事入口——`cargo forge <build|run|doctor|backend|init>`
（cargo 外部子命令约定：`cargo forge …` = 执行 `cargo-forge …`）。

安装（任选其一，工具本身只依赖 clap/anyhow）：

```bash
# 仓库内直接构建（cargo-forge 是主 workspace 成员；产物 target/debug/cargo-forge.exe，
# 把仓库 target/debug 加入 PATH 即可）
cargo build -p cargo-forge
# 或安装到 cargo bin（~/.cargo/bin）
cargo install --path crates/tools/cargo-forge
```

```bash
# 环境自检矩阵（rustc / 组件 / backend dll / wrapper / host；全 PASS → exit 0）
cargo forge doctor

# 仓库内先构建 backend dll（target/debug/forge_rustc.dll；--release 切 release）
cargo forge backend

# cargo 工程模式（最小 no_std 工程；入口用下方「标准入口模板」：
# no_main + #[unsafe(no_mangle)] extern "C" fn main() -> i32，返回值 = 进程退出码）
cd <你的 no_std 工程>
cargo forge build                                     # 根配置的渠道 + build-std=core
cargo forge run                                       # 构建并运行；-- 后参数透传 exe
cargo forge build --release
cargo forge build --debuginfo 2 --codegen-units 4 --threads 4  # -Cdebuginfo / -Ccodegen-units / -Zthreads
cargo forge run --alloc                               # Vec/String：build-std=core,alloc + -Zshare-generics=yes

# 单文件模式（免 build-std：裸 rustc，core/alloc 用 sysroot rlib）
cargo forge run --file hello.rs
cargo forge build --file hello.rs --debuginfo 2

# init：为当前 cargo 工程写 .cargo/config.toml（rustflags 组 + rustc-wrapper +
# [unstable] build-std）与 rust-toolchain.toml（所选渠道和根配置的组件）——之后
# **裸 `cargo build` / `cargo run`** 即走 forge 后端（不经本工具）
cargo forge init
cargo build && ./target/debug/<包名>.exe

# `cargo test`：**必须加 `-Z panic-abort-tests`**
#   默认的 libtest 会捕获 panic ⇒ 要 unwind 的 std ⇒ 本后端按 [cap:UNWIND] 明确拒绝
#  （`error: the crate panic_abort does not have the panic strategy abort`）。
#   加了 `-Z panic-abort-tests` 后单元测试与 doc-test 都会跑（2026-10-19 实测：
#   2 条 `#[test]` + 0 条 doc-test，全绿）。
cargo test -Z panic-abort-tests
```

顶层全局参数：`--backend-dll <path>`（默认：env `FORGE_RUSTC_DLL` → 仓库
`target/debug/forge_rustc.dll`）、`--toolchain <str>`（默认读取根 `rust-toolchain.toml`，
可显式选择其他渠道）、`-v/--verbose`（打印组装好的 env 摘要与完整子进程输出）。
工具不在仓库内时：build/run/init 需 `--backend-dll`，backend 需 `--backend-src <repo>`。
`RUSTUP_HOME` 由调用者设置并继承，不根据本地缓存目录自动重定向。正式验收使用
根配置和 `rustc-identity.json` 声明的完整编译器身份。

> 限制：cargo 模式经 env `RUSTFLAGS` 注入参数，cargo 按空格分词——**dll 路径含
> 空格会解析错误**（init 生成的 `.cargo/config.toml` 用数组元素，无此限制；本
> 仓库场景 `target/debug` 无空格，可接受）。单文件模式直接传 rustc 参数，无此问题。
> cargo 模式 `--alloc`（build-std=core,alloc）仍受下方手工方式 alloc 一段记录的
> 已知残余影响（core 泛型辅助符号 is_null/precondition_check 双份定义/缺失，
> LNK2005/LNK2019）；单文件模式 `--file --alloc` 走 sysroot alloc rlib 无此问题。

### 底层手工方式（方式一/二/三）

```bash
# 构建 backend（需要 nightly + rustc-dev 组件）
cargo build -p forge-rustc

# 方式一：裸 rustc 编译 no_std 程序（mainCRTStartup 入口）
rustc \
  -Zcodegen-backend=target/debug/forge_rustc.dll \
  -C panic=abort -C overflow-checks=off \
  --edition 2024 \
  -C link-args="/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:vcruntime.lib" \
  hello.rs -o hello.exe

# 方式二：标准入口（no_main + #[no_mangle] extern "C" fn main() -> i32，
# MSVC 默认入口自动转调，无需 /ENTRY）
rustc \
  -Zcodegen-backend=target/debug/forge_rustc.dll \
  -C panic=abort -C overflow-checks=off \
  --edition 2024 \
  -C link-args="/SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:vcruntime.lib" \
  hello_main.rs -o hello_main.exe

# 方式三：cargo 工作流（rustc wrapper + build-std，系统 crate 回退 LLVM）
cargo build --manifest-path tools/forge-rustc-wrapper/Cargo.toml   # 先构建 wrapper
cd examples/forge-rustc-hello
RUSTC_WRAPPER=../../tools/forge-rustc-wrapper/target/debug/forge-rustc-wrapper.exe \
  RUSTFLAGS="-Zcodegen-backend=../../target/debug/forge_rustc.dll -C panic=abort \
  -C link-arg=/SUBSYSTEM:CONSOLE -C link-arg=/DEFAULTLIB:kernel32.lib -C link-arg=/DEFAULTLIB:vcruntime.lib" \
  cargo -Z build-std=core build
./target/debug/forge-rustc-hello.exe
```

使用 `alloc`（Vec/String 等）需 `-Z build-std=core,alloc`，并加 `-Zshare-generics=yes`：

```bash
RUSTFLAGS="... -Zshare-generics=yes ..." cargo -Z build-std=core,alloc build
```

`-Zshare-generics=yes` 消除上游（core/alloc）泛型实例的双重复定义（LNK2005：
`checked_mul`/`abs_diff` 等同时出现在 libcore 与 forge 产出的对象文件）。
**已知残余**：`GlobalAlloc::realloc` 经 forge 编译后引用 `core::ptr::mut_ptr::is_null`
实例，而 LLVM 侧 libcore（share-generics）未生成该符号 → LNK2019 待补
（需 forge 侧补生成"被引用但上游未生成的实例"）。**同类实证（裸 rustc 场景）**：
`core::slice::iter::Iter::next` 在用户 crate 实例化时引用
`core::num::unchecked_sub::precondition_check`（`v.as_ptr()`/`capacity()` 等
经 `iter().enumerate()` 路径触发），LLVM 侧未生成 → LNK2019 —— 同一机制：
core 泛型实例的辅助函数（is_null/precondition_check）缺失，需统一补生成。

## 对象文件形态（M6 Stage B：每 CGU 独立对象）

forge 消费 rustc 的真 CGU 分区（`collect_and_partition_mono_items`）：

- 多 CGU 时**每 CGU 一个对象文件** `forge_codegen_output.<cgu>.o`（rustc 原生
  多对象形态——rustc 分区出 >1 个 CGU 才触发；rustc 非增量默认会把过小
  CGU 合并，小 crate 常为单 CGU → 单对象 `forge_codegen_output.o`）；
- join_codegen 为每个对象产出独立 WorkProduct（CGU 级增量元数据）；
- Windows 运行时作为独立 allocator_module 由最终 bin/staticlib 链接一次，
  普通 CGU/rlib 和 `--emit=obj` 仅保留外部引用；外部链接交付对象时须提供运行时。
  Rust 分配器桥接消费 rustc 方法表，保留用户 GlobalAlloc，默认分配器转发到 std；
- 数据（vtable/promoted）由首见 CGU（owner）定义，其余对象 UNDEF 引用；
  实例（Fn/Static）跨 CGU 同名去重——MSVC link.exe/lld-link 多 .obj 链接，
  无 LNK2005；
- `-C debuginfo>=1` 与多对象并存（B-v2）：每个有函数的 CGU 对象带独立
  DWARF CU（per-CGU CU，reloc 目标符号 = 本对象定义）——不再强制单对象；
  `FORGE_SINGLE_OBJECT=1` 仍可强制单对象（`-C codegen-units=1` 为单对象
  回归锚，单 CU dwarf 形态与 Stage A 逐字节一致）；`-C incremental` 增量
  会话下多 CGU 编译可用（二次/含变更的编译不 ICE，CGU 级 WorkProduct 落盘）。

入口程序模板（`mainCRTStartup` 的返回值作为退出码）：

```rust
#![no_std]
#![no_main]

#[unsafe(no_mangle)]
pub extern "C" fn mainCRTStartup() -> i32 {
    // ... 程序逻辑 ...
    0
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}
```

标准入口模板（推荐，无需 `/ENTRY`）：

```rust
#![no_std]
#![no_main]

#[unsafe(no_mangle)]
pub extern "C" fn main() -> i32 {
    // ... 程序逻辑（返回值 = 进程退出码）...
    0
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}
```

## 测试

```bash
# 端到端真值测试（编译→链接→执行→校验退出码）
cargo test -p forge-rustc --test e2e

# PowerShell 集成测试（简化版，11 个标量用例子集；完整覆盖见 e2e）
powershell -ExecutionPolicy Bypass -File tests/rustc_integration_test.ps1
```

## 支持矩阵（x86_64-pc-windows-msvc 宿主）

### 当前验证（e2e 214 用例全部通过）

> **2026-11-07 实测**：`tests/e2e.rs` 的 `CASES` 为 **214 个 `Case`**，
> Stage A 为 **214/214 通过**，`known_failure: true` = 0、`FLAKY` 为空。
> 三个 `inline_asm_label*` 已通过 AsmBr 显式 CFG 出口修复；带输出标签通过逐出口
> AsmResult 捕获及写回，独立 inline_asm 测试验证 O0/O2 多输出和相邻字段。
> 当前 nightly 需要启用 asm_goto_with_outputs；窄位宽模型不能代替原生 32 位 ABI 执行。
> 普通整数汇编已移除固定 8 字节限制：输入与输出按目标 GPR 宽度扩展／截断，
> 源对象仍按真实宽度读写，指针宽度独立取目标布局。子寄存器修饰和专用寄存器类
> 暂时明确拒绝，不能丢弃约束后改用完整 GPR。
> 早先的「103 用例 + 5 个 `FLAKY`」（2026-09-06 回归）里的那 5 例
> （`vec_push`/`vec_string`/`vec_from_slice`/`vec_iter_enumerate`/`box_value`）已随
> **WA-42**（niche tag 写入宽度）在 2026-09-12 全部转正（见 WORKAROUNDS [WA-11]/[WA-42]）。
> v27 新增用例：`overflow_runtime_trap`（trap 语义）、`intrinsic_abort`（当前工具链的
> `core::process::crash()` → `abort_immediate` → IR Trap，验证立即异常终止）、
> `global_asm_call` / `global_asm_sym_const`（`global_asm!`）、
> `inline_asm_nop` / `inline_asm_ud2`（M2.5/S1 内联 `asm!`）、`inline_asm_reg_inout`
> （S2a 寄存器约束）、`inline_asm_const`（S3 `const` 占位符）、`inline_asm_named_reg`
> （S2b 显式寄存器名）、`inline_asm_clobber_abi`（S4 `clobber_abi`）、
> `inline_asm_noreturn`（S4 `options(noreturn)`）、`inline_asm_sym` / `inline_asm_sym_call`
> （S3 `sym`：函数/静态地址物化到寄存器，可作 `mov`/`call` 目标）、
> `inline_asm_label` / `inline_asm_label_cond` / `inline_asm_label_cond_skip`
> （S4 `label`：AsmBr 同时保存 IR CFG 出口与目标分支）；
> `inline_asm_i32_output` 覆盖四字节输出，负向 `neg_panic_unwind` / `neg_thread_local` 钉住缺口 ID 的 fail-closed，
> `inline_asm_sym_literal` 钉住「`sym` 只保证寄存器形态；`[rip + {0}]` 这类字面符号写法
> 编译期明确拒绝」，
> `neg_link_section` 钉住「`#[link_section]` 静默忽略 = 写了不生效」的明确拒绝；
> `static_align_64` 钉住「`#[repr(align(64))]` 的符号地址真 64 对齐」，
> `neg_u128` 钉住「`i128`/`u128` 此前被静默当 64 位算 ⇒ 现在 `[cap:WIDE_INT]` 拒绝」，
> `narrow_shift_semantics` / `narrow_arith_signed` 钉住窄宽度移位与算术的**符号性**，
> `cast_int_float_matrix` 钉住整数↔浮点转换（含 `f64 → i8/u8`）；
> `float_cmp_semantics` 钉住浮点比较语义（NaN：`==`/`<` 全 false、`!=` 为 true）、
> `bit_intrinsics_narrow` 钉住窄类型位运算内建按位宽、`ptr_arith_size12` 钉住非 2 幂元素大小的指针算术、
> `range_contains` 钉住 `Range::contains`（枚举判别宽度按变体数 + `tag_field` 偏移）、
> `char_from_u32` 钉住 `char::from_u32` 的合法性判定（niche 值按真实宽度读），
> `local_align16` 钉住栈槽按类型 ABI 对齐、`u128_trunc` 钉住 128 位截断（u64/u32/u8）、`u128_cmp` 钉住 128 位比较、
> `zst_field_struct`/`iter_map` 钉住 pair 半区越界、
> `u128_byval`/`u128_addsub`/`u128_bitops`/`u128_shift`/`u128_shift_var`（128 位全运算面）
> 、`range_fold_sum`/`range_sum`/`filter_product`（`Variants::Single` 判别）
> 、`struct12_byval`/`range_inclusive_count`
> 钉住聚合传递阈值（>8 字节按引用）、八条 CFG 形态用例（短路 `&&`/`||`、
> else-if 链、元组/Option `match`、`while`+`continue`、
> early return、match guard；期望值 LLVM 对照）钉住分支 lowering，
> `overflow_panic_shl` / `overflow_panic_div` 钉住 **溢出检查真的会 panic**（exit=101，`black_box` 防常量折叠）；期望值均由 LLVM 对照；
> v27 M6 新增负向三条 `flag_lto` / `flag_coverage` / `flag_sanitizer`：靠 LLVM 管线的
> 代码生成选项（`-C lto`、`-C instrument-coverage`、`-Zsanitizer`、PGO、CFG 防护、
> `prefer-dynamic`、非默认 `relocation-model`）**此前全部静默接受**，现在统一按
> `[cap:CODEGEN_OPTS]` 明确拒绝（静默忽略最坏等于"用户以为开了 ASan 而实际没开"）；
> `explicit_sysv64` 验证显式约定由后端数据解析；abi_boundary 使用独立 LLVM 对端验证
> 双向直接／间接混合调用及栈参数。未声明 vectorcall 的定义、直接与间接调用均以
> `[cap:CALL_CONV]` 拒绝，不能回落到平台 C；
> `narrow_switch_compare` 钉住 **`switchInt` 的 case 常量类型**（u8 判别值 + i32 常量曾是
> 非法 IR，`-O` 下 verifier 拒绝；rustc 会把 `b[0] == 7` 优化成 `switchInt`）；
> **`opt_const_index` 是第一条用 `-C opt-level=2` 编译的用例**（`opt_*` 前缀由 harness
> 注入该 flag）：优化过的 MIR 把 `a[1]` 写成 `ConstantIndex`（未优化是 `Index(_const)`），
> 而 `ConstantIndex` 曾被静默忽略（读到 `a[0]`）——正是"外部调用写完缓冲后 `buf[1]`
> 读到旧值"的真因。顺带修掉：`Call` 的 verifier 规则错误地要求"callee 在操作数 0"
> （实际在 `Immediate::Func` 立即数通道）⇒ 零参数调用在优化档下校验失败；
> `flag_emit_asm` 钉住 **`--emit=asm` 必须明确拒绝**（`[cap:EMIT_KINDS]`）——此前是
> "成功但没产物"（退出码 0、用户点名的 `.s` 根本不出现）；本后端只产机器码对象
> （`--emit=obj/link/metadata/mir` 正常），汇编请对产物反编译，不由后端伪造文本；
> 删除了被正当推翻的 `neg_global_asm`。
>
> <!-- 计数（机读，守卫 rustc_doc_counts_guard 钉住）：cases=214 hard=214 flaky=0 known=0 expect_trap=10 -->
>
> **上面这段机读标记与 `tests/e2e.rs` 双向相等**：改用例数/容忍名单时必须同步它，
> 否则 `cargo forge gate --guards` 会红（守卫就是为了治「文档与代码分叉」这件事）。

| 类别 | 内容 |
| ------ | ------ |
| 标量算术 | 整数加减乘除取余、移位、位运算、比较（有符号/无符号按类型分派） |
| 控制流 | if/else、while、loop+break、match（SwitchInt 多分支含 otherwise）、早期返回 |
| 函数调用 | 直接调用、递归、跨 crate 泛型单态化（如 `core` 的 `wrapping_add`）、`i64`/`f64` 返回值 |
| 调用约定 | Windows x64：参数按位置分类（前 4 位置寄存器/第 5+ 压栈，栈参数地址虚拟 XReg 参与分配）、浮点 XMM0-3（FPR→XMM 用 movsd，0F 6E 的 rm 是 GPR 命名空间会读到 GPR 垃圾）、32 字节 shadow space、sret（经 sret 指针参数）、**返回值 RAX 传递方向正确** |
| FFI | `extern "C"` 外部符号 → UNDEF 重定位 + 系统库链接（验证：`ExitProcess`）；diverging call（`-> !`）后发 unreachable 终结符 |
| 聚合类型 | 结构体/元组构造与字段读写、嵌套结构体、可变字段、引用（`&`/`&mut`/解引用）、数组多索引 |
| 浮点/混合参数 | 纯浮点参数、整数+浮点混合参数；浮点常量经 `Fconst` 加载到 FPR（iconst 走 GPR）、比较按 `is_fp` 分派 `fcmp`、`Fload`/`Fstore` 按类型分派（MOVSD_RM/MR）——f64 值全程 FPR，不再走 GPR 位模式 |
| 内存模型 | 局部变量栈槽（layout 驱动大小）、`stack_addr`+`load/store`、帧布局（spill+locals） |
| 枚举 | Direct tag 与 niche 枚举的构造、判别读取、match（`enum_basic`/`enum_payload`/`option_*`/`if_let`） |
| alloc 运行时 | 最终链接的独立对象提供 Windows 裸堆与 TLS；裸堆按目标布局支持超页对齐、失败保留旧块和精确 realloc 复制；Rust 版本化入口选择用户 GlobalAlloc 或 std；完整窄指针运行时待验收 |
| 标准入口 | 普通 Rust main 经 start／Termination；no_main 保留手写平台入口，库和嵌套 main 不产生猜测入口 |
| cargo 工作流 | `tools/forge-rustc-wrapper`（系统 crate 回退 LLVM）+ `cargo -Z build-std=core build` + 模板工程 `examples/forge-rustc-hello` |
| 闭包 | 捕获、`FnOnce`/`FnMut` 调用（`closure_capture`/`closure_fnmut`） |
| Drop | 显式／作用域末析构共用 FnAbi，切片与 DST 保留 metadata；dyn 从 rustc 虚表取得可空析构入口。LLVM/Forge 双向 O0/O2 验证析构顺序与次数 |
| static 数据段 | static/promoted/虚表统一进入 `DataGraph`；保留指针重定位、偏移、共享与循环引用，按目标宽度和端序解码。只读数据使用格式标准只读段（COFF `.rdata`、ELF `.rodata`），内部可变或 `static mut` 使用可写段；独立链接验证见 `tests/static_data.rs` |
| Box 封装层 | `Unique`/`NonNull` 聚合 + `ptr::write` + 解引用读/写回（`box_value`/`box_write`，需 `#[global_allocator]`） |
| 链接/增量 | 多 codegen unit 合并、`-C incremental` 增量缓存、MSVC 链接器（`/DEFAULTLIB:vcruntime.lib` 提供 `__CxxFrameHandler3`） |

### ⚠️ 已知限制（记录为待办）

> 绕法编号（[WA-NN]）见 [WORKAROUNDS.md](./WORKAROUNDS.md)（机读清单）。

| 限制 | 原因 |
| ------ | ------ |
| 动态分发（trait object） | `&T → &dyn Trait`、虚方法和引用/裸指针 trait upcast 已实现；upcast 按 rustc 的父 trait 槽查询调整虚表，支持仅含 auto trait 的对象。虚表来自 `tcx.vtable_allocation`，保留 TraitVPtr 边及只读属性；metadata 和方法槽使用目标布局。`size_of_val`/`align_of_val` 读取动态布局，覆盖带高对齐尾字段的 DST；完整非 64 位 ABI 仍待验收 |
| Vec/String 完整运行 | **⚠️ 2026-09-06 回归（重标 `known_failure` + 列入 `FLAKY`）**：曾于 2026-09 全部转正（下述历史修复链仍然有效），回归后 `vec_push`/`vec_string`/`vec_from_slice`/`vec_iter_enumerate`/`box_value` 一并进入容忍名单（见上节），根因指向 WORKAROUNDS [WA-40]（regalloc def-spill × 写死物理寄存器）。历史修复链：`vec_push`/`vec_string`/`vec_from_slice`/`string_concat_len` 均 PASS。历史定性为**嵌套 niche 传播**（grow 链 Result/ControlFlow/TryReserveError 错误传播）与最小复现 cf5（`CF::Break(Err(5u8))`）同源；累积修复：field_offset Primitive 防护 + 窄类型宽度（write_bytes_loop）+ 编译层（sret 计数/Ignore 参数）+ **WA-29**（Niche CONSTRUCT 写入宽度按 tag 标量——8 字节指针 tag 恒 movl 残留高 4 字节 → 判别误判，vec_iter_enumerate 由此转正）。[WA-11] 收尾。[WA-29] 已关闭。**诊断注意：编译非确定性**（HashMap 顺序影响函数布局；reloc 用符号名不受影响）。诊断 env FORGE_TRACE_ABI/CALL/TERM/VCODE/LOWER 保留 |
| ~~write_bytes 内联循环（count>1）~~ | **已转正（PASS exit=342）**：两层块参数传参修复（映射覆盖 + pre_allocate 顺序）+ **窄类型宽度修复**（主库 Load/Store 真实内存宽度 `mem_opsize_from_type`——u8 读/写 1 字节不再越界 4 字节、位宽不枚举不截断自定义非常规宽度原样传递；forge-rustc IntToInt cast 对 u8/u16 无符号源零扩展 mask）——`write_bytes_loop` 移除 known_failure 转硬断言，[WA-14] 已关闭。最小复现回归测试 `test_loop_block_param_write_bytes_style`（forge-codegen lib） |
| Assert 失败路径 | 调用 rustc 对应 panic lang item，由运行时构造真实 PanicInfo。消息参数、隐藏位置与普通调用共用 FnAbi；标准 handler 和独立 LLVM 观察者核对消息、文件、行列，覆盖 Windows 与 AArch64 O0/O2。仍只支持 panic=abort，不提供展开。 |
| 浮点比较分支（float_args） | **已修复**：`if a + b > 3.0 { 1 } else { 0 }` 最小用例 f(1.5, 2.0) 实测 exit=1 通过——Fcmp 模板（xor rd,rd; comisd rs1,rs2; set$CC rd）的 rd 类别/Setcc 宽度/分支链均正确，known_failure 为过时标志，已移除（float_args 转 PASS） |
| Box 写回 | **已修复（转正）**：`let mut b = Box::new(7); *b = 42; *b` 曾 0xC000001D——五轮定位：movabs 绝对地址 + .reloc VirtualSize 截断（ASLR 下第 5 个重定位不应用）已**根治**（[lower.GlobalAddr] 重构为 RIP 相对 lea + REL32，@lea_rip_rel）；六轮后（统一聚合框架：槽零初始化 + enum 嵌套投影 field_ty 修复 + copy_agg/pack_sp 统一原语）累积修复了两次 deref 的 [rbp-0x68] 槽未初始化垃圾与 Box 链 enum 解构偏移——**ASLR 与固定基址下均稳定 exit=42（多次运行确认），e2e 中 box_write 用例已实际通过，known_failure 移除** |
| checked 算术 | 前端生成六种 `*Overflow` IR；后端 `wide_split` 按 TypeStore 位宽同时物化数值和标志。普通、窄位宽与多肢整数共用计算肢语义，乘法比较完整乘积与截断后的恢复值。删除固定 I32/I64 中间类型及 ISA 重复规则；8/16/32/64 位计算肢和大小端由模型验证，三份发行 ISA 另验 O0/O2 执行。原生 32 位 ISA/ABI 仍未完成。 |
| 整数比较 | 符号性来自 IntCC；窄比较按条件码扩展，宽比较翻转顶肢的有效符号位后作无符号字典序比较，覆盖 i1 与短顶肢。x86 字节比较使用独立编码，AArch64/RISC-V 比较先规范化源位图；RISC-V i33–i63 常量完整物化。独立字节模型覆盖 8/16/32/64 位计算肢与大小端，三份发行 ISA 验证十种条件码、混合加载值/常量和 O0/O2；原生 32 位 ISA/ABI 仍待实现。 |

### ❌ 明确不支持（编译报错而非静默错误）

- 带 `std` 的程序（运行时符号未提供，编译失败）
- async/await、生成器
- 非 x86_64 目标的端到端验证（aarch64/riscv64 backend 已注册，指令覆盖未验证）

## 架构

```text
rustc (codegen_crate)
  └─ collect_and_partition_mono_items → MonoItem::Fn 实例
      └─ tcx.instance_mir → MIR Body
          └─ LowerCtxt（forge-rustc）MIR → forge-ir Function
              ├─ 栈槽内存模型：全部 local 落栈，load/store 读写
              ├─ 直接调用：FnDef → Instance → 符号名 → FuncRef（@N 重定位）
              └─ 聚合：rustc layout_of 驱动槽大小/字段偏移
                  └─ forge-codegen 编译 → CompiledFunction（机器码+重定位）
                      └─ forge-object ObjectWriter（ELF/COFF/MachO）
                          └─ rustc 链接器（COFF REL32 addend 已补偿 -4）
```

关键设计决策：

- **无 phi**：forge-ir 无 phi 节点，循环回边重定义靠栈槽内存模型（重新 load）保证正确。
- **失败即报错**：任何不支持的 MIR 构造 → `tcx.dcx().err(...)` 使编译失败，绝不产出桩函数。
- **溢出策略**：可选溢出断言服从当前会话设置，包括跨 crate 内联继承的检查；除零与有符号 MIN/-1 等强制断言不受 `overflow-checks=off` 影响。
- **对象文件形态（M6 Stage B）**：默认按 rustc 真 CGU 分区产出对象——rustc 分区出 >1 个 CGU
  时**每 CGU 一个 `.o`**（`forge_codegen_output.<cgu>.o` + 每 CGU 一个 WorkProduct，CGU 级增量；
  debuginfo per-CGU CU）；单 CGU/`FORGE_SINGLE_OBJECT=1` = 单对象 `forge_codegen_output.o`
  （Stage A 锚，与旧产物逐字节一致）。详见上文「对象文件形态」节。
- **M3/M4 并行 CGU（Stage A，2026-09）**：`-C codegen-units=N` 只影响 rustc 的 CGU 划分——forge
  在 `collect_instances`（按符号名稳定排序）后把**每个函数**作为独立任务（任务私有
  `FuncRefTable`：`@N/G{N}` 编号任务内分配、每函数编译完就地 resolve，零加锁）；
  数据由 `DataGraph` 按任务解析，调试函数与声明行只归并到所属 CGU；机器行表、代码尺寸和
  帧位置保持对象所有权，不按全局符号名合并合法的同名泛型副本。主线程按组内实例序收集对象。
  **并行机制（M4，根治 WA-38）**：rustc 1.99+ 的 tcx 查询只能在 rustc 自建查询池线程
  上执行（WorkerLocal registry / 作业 ImplicitCtxt / per-thread SessionGlobals，无注册 API）——
  forge 直接复用 rustc 自家并行原语 `rustc_data_structures::sync::par_map`（rustc_codegen_ssa
  在 `-Z threads` 下同款），把函数降级任务作为**嵌套池作业**提交 rustc 查询池。启用 =
  `FORGE_CODEGEN_THREADS>1` + rustc `-Z threads>=2`（RUSTFLAGS；`--jobs-frontend` 亦可）+
  函数数>1；否则串行（`-Z threads` 缺失时 par_* 自动串行/显式 map——**默认 T=1 与旧路径
  逐字节一致**）。`FORGE_CODEGEN_THREADS>1` 但无 `-Z threads` 仅 stderr 提示。

## 调试信息（`-C debuginfo=1`，C1 line-tables-only）

**已实现（2026-09）**：`-C debuginfo=1` 生成 DWARF **v5** 并入对象文件：

- `.debug_line`：行号程序（v5 头：opcode_base=13 + standard_opcode_lengths/
  line_base=-5；文件表 [DW_LNCT_path→DW_FORM_line_strp] 统一使用零基文件号，
  路径存 `.debug_line_str`）。**每函数一个 sequence**
  （gcc/clang 布局——每行一个 sequence 会让行零跨度，gdb 丢弃零长度行）：
  函数级条目 + **per-statement 条目**（B1：主库 emission 逐指令收集
  (机器码偏移, 行)，逐行 set_address reloc + advance_line 累加）；序列
  末行 copy 后发 **DW_LNS_advance_pc 到函数真实末地址**（M2：终端行不再
  零跨度——否则末行 [X, X) 被 gdb 丢弃，序列终端行显示 line 0）
- `.debug_info`：单编译单元（v5 头 unit_type/address_size；
  producer/name=**源文件路径**/language=Rust/low_pc+high_pc（代码范围，
  reloc 首函数 + data8 总长）/stmt_list）+ 每函数 `DW_TAG_subprogram`
  （name/low_pc/**high_pc=函数代码字节**/decl_line）
- `.debug_aranges`：单 CU 地址范围（gdb 16 cooked index 的 pc→CU 映射）
- `.debug_abbrev`：缩写表（字符串属性用 `DW_FORM_string` 内联）
- `.debug_frame`（**M2 CFI，2026-09**）：x86_64 每函数一条 FDE（CIE +
  initial_location ADDR64 reloc→函数符号）。gdb 16.2 amd64-windows 无
  SEH(.pdata) 时落 dwarf2-frame 解 .debug_frame 建栈帧——**此前无 CFI 是
  bt / info args / info locals 全空的根因**（实证）；CFA=rbp+16 定帧 +
  7 callee-saved 保存槽（forge-codegen 新 `machine/cfi.rs` 对发射机器码
  前缀扫描——emission 经 `TargetMachine::function_cfi` 按 ISA 名派发，不
  直接引用 ISA 专属代码；自校验安全退化）

**版本必须是 v5**：w64devkit gdb 16.2 对 PE 只支持 DWARF5——gcc 同源代码
`-gdwarf-4` 编译后 gdb 同样全失效（断点不解析/无行号，对照实证）。
实现：`src/dwarf.rs`（生成）+ forge-object `add_dwarf`（COFF 调试段）。
行号表来源：`LowerCtxt` 每语句及终结符的 `set_current_loc`（span → 文件、行、列）→
forge-ir `Instruction.loc` → 主库 vcode `inst_locations` → emission
`CompiledFunction.line_entries` → backend.rs 本对象行表 → 写盘前生成。
相邻位置只有文件、行、列全部相同时才合并。插件 v8 传输完整位置；地址重定位
按目标指针宽度发射，段偏移按 DWARF32 编码。`-C debuginfo=0` 不生成调试段，
源码位置仍用于内部诊断。`tests/dwarf_link.rs` 验证实际源码断点及变量地址。

**C2 变量级 debuginfo（-C debuginfo=2 full，2026-09 已实现）**：
lower 从 rustc `body.var_debug_info` 采集源变量（无投影 local），先登记对象编号；
编译成功后从 stack_objects 解析真实帧偏移与对齐，再由 dwarf.rs 生成变量位置。
局部区平移来自目标最终帧布局，不再固定减去 64：

- `DW_TAG_subprogram` 加目标帧寄存器的 `DW_AT_frame_base`（x86_64 为 reg6）+
  `DW_AT_high_pc`（函数代码字节——**gdb 需函数结束地址建 function
  block，缺则变量 DIE 全部被丢**，对照 gcc 实证）
- 参数 `DW_TAG_formal_parameter` / 局部 `DW_TAG_variable`（name/type/
  location=DW_OP_fbreg 加实际地址对齐表达式/decl_line）；删除对象保留空位置
- `DW_TAG_base_type`（标量：name/byte_size/encoding——i8..i128/u8..u128/
  f32/f64/bool/char/usize/isize）+ `DW_TAG_pointer_type`（&T/*const T，
  指向内层标量 base_type；聚合/嵌套指针 pointee 未建模 → DW_AT_type 引用
  兜底 `DW_TAG_unspecified_type`——**绝不写 ref 0**（0 指 CU 头非 DIE，
  gdb 报 "Cannot find DIE at 0x0" 拒整个 CU，M10 实证））
- **`DW_TAG_structure_type` + `DW_TAG_member`（聚合类型，2026-09）**：
  lower 对命名 struct 变量采集成员清单（layout `fields().offset(i)` 实测
  字节偏移——含 repr/对齐重排，与槽内布局一致）→ structure_type DIE
  （name/byte_size）+ member 子项（name/type ref4/data_member_location）。
  类型区顺序 base → pointer → structure（成员反指前两类），变量/成员
  type ref4 占位统一回填（未解析引用 → unspecified_type 兜底）。V1：仅非
  enum/union 的命名 struct；成员聚合
  类型（嵌套 struct/enum 字段）= 未解析 → unspecified_type（递归结构待续）。rustc 2026
  field.ty Debug 形态带 "Unnormalized { value: X, .. }" 包装——layout.rs
  `normalize_ty_debug` 剥壳与变量侧 ty_desc 对齐（WA-34）。
- **`DW_TAG_enumeration_type` + `DW_TAG_enumerator`（C-like 枚举，2026-09）**：
  unit 变体枚举（无 payload）→ enumeration_type（name/byte_size）+
  enumerator 子项（name/const_value data8，判别值取 rustc
  `adt.discriminants`）。枚举变量 type ref 同样占位回填。带 payload 变体
  （discriminant+payload 布局）V1 不设类型。

**验证路径（2026-09）**：objdump `--dwarf=info/decodedline/rawline/frames`
全解析干净（类型/变量/fbreg/行号正确；FDE 行流 = CIE(RA 16) + CFA=rbp+16 +
7 callee-saved 保存槽，gcc mingw 字节形态对照）；**w64devkit gdb 16.2
实证（M2，.debug_frame 落地后）**：函数名断点设点/命中 ✓；**`bt 3` =
helper ← mainCRTStartup 双帧正确**（返回地址经 CFA-8 读取——此前无 CFI
时 bt/info args 全空）；`info args`/`info locals` 列出参数/局部（名/位置
正确，`set language c` 后 `p (int)y` 转型可读值）；源码断点/`list`/`next`
单步 ✓；序列终端行解码到函数末地址（decodedline 末行 end = fn end，不再
line 0）。**注意**：①MSVC link.exe 截断 COFF 段名
（`.debug_l`）gdb 读不到——验证用 `-C linker=lld-link`（保留完整段名）
或 GNU ld（另含 COFF 符号表，但其 `__end__`/`___tls_*` 伪符号压到
.text 起点 0x1000 与首函数冲突——GNU ld 会话里首函数入口断点命中后
帧名显示 `__end__`，其余函数正常；lld-link 无符号表 → 名称断点走
cooked index 可设但命中帧同受 0x1000 冲突影响）；②~~gdb-PE 残余~~
**gdb-PE 类型打印（M10 已根治，2026-09）**：`p y` 曾显示 "< unknown type >"
（`ptype i32`/`info types` 正常、typedef 已注册、`info scope` 位置正确、
`set language c` 后 `p (int)y` = 42）——根因 = abbrev 表 **DW_AT_type(0x49)
的 form 字节误写 0x06（DW_FORM_data4 常量类）而非 0x13（DW_FORM_ref4 引用
类）**（code 4/5/7/9 四处）：gdb `die_type` 拒收非引用 form → "DWARF Error:
Bad type attribute"（`set complaints 10` 首屏实证）→ 变量类型落 error type；
`typedef i32` 仍注册故 ptype i32 正常——与 CFI/行表/gdb-PE 边界无关，是
发射侧单字节错误（objdump 宽容解码自洽造成"发射正确"假象）。修复后 gdb
16.2 实证：**`p y` = 42、`ptype y` = i32、`info scope` length=4、
complaints 清零**（详见 WORKAROUNDS WA-33 M10 增补）；③类型/行号语义以
objdump 解码 + dwarf 结构单测（12 个：逐字节解析 info/line/aranges/frames +
abbrev 表单回归——M10 新增 abbrev_type_attr_uses_ref4_form /
unresolved_type_refs_fall_back_to_unspecified）为准。e2e `debuginfo_full` + dwarf 单测守护。
**待续**：结构成员类型递归/枚举变体（DW_TAG_enumeration_type/variant）；
嵌套聚合字段类型。

## 路线图（远期，2026-09 调研修订）

> **已移除：并行 CGU（`-C codegen-units=N`）目标** —— 2026-09 M3→M6/B-v2 全链路
> 已完成并关闭（提交 `b43ce8d`…`42bf37e`；task 化并行（M4 par_map 上 rustc 查询池）、
> 每 CGU 独立对象 + 多 WorkProduct（M6 Stage B）、debuginfo per-CGU CU（B-v2）、
> `-C incremental` 多 CGU 端到端；验证见 e2e/determinism 用例与 WORKAROUNDS
> WA-38/WA-39，形态说明见上文「对象文件形态（M6 Stage B）」节）。
> **已关闭：gdb-PE 类型打印（M10 对照矩阵，2026-09）** —— 最后开放项命中
> 并根治（提交见 WORKAROUNDS WA-33 M10 增补）：`p y` "< unknown type >" 的
> 根因是 **abbrev 表 DW_AT_type form 误写 0x06（DW_FORM_data4 常量类）而非
> 0x13（DW_FORM_ref4 引用类）**（dwarf.rs `gen_debug_abbrev` code 4/5/7/9
> 四处）——gdb die_type 拒收非引用 form（`set complaints 10` 报 "Bad type
> attribute"），变量/参数类型全部落 error type；`typedef i32` 仍注册故
> `ptype i32` 正常。objdump 宽容解码自洽，掩盖了该单字节错误。修后 gdb
> 16.2：`p y`=42、`ptype y`=i32、complaints 清零。对照矩阵其余项（M3-M9：
> external/decl_column/prototyped、comp_dir/name 形态、language C11、
> decl_file/文件表、类型 DIE 排位、ref_addr、双 CU）**全无需执行**——M10
> 自诊 + M1 abbrev 字节 diff 直接命中发射侧 form 错误（收敛优先）。
>
> ⚠️ **2026-10-11 起：路线图不再是"无剩余开放项"**——v27 专项（
> [`docs/archive/forge-rustc-v27-plan.md`](../../docs/archive/forge-rustc-v27-plan.md)，
> 2026-10-31 收口归档）
> 重新定义了"什么算完整后端"，并把下面这些缺口**变成带 ID 的台账项**（见下一节）。

## v27 能力与缺口面（2026-10-11）

**新增能力**（v27 M2 落地）：

- **`global_asm!` 全支持**：字面文本（指令/标签/伪指令，交给 LLVM 的 asm parser）、
  `const` 占位符（按常量类型符号性格式化）、`sym` 占位符（复用 crate 内**同一份**
  `symbol_name_for_instance`）。实现走 cranelift 后端同构的"委托汇编器"路线：
  另起 `rustc` 子进程（默认后端 = LLVM，`--emit obj`）汇编成**独立对象**，经
  `CompiledModule::global_asm_object` 交给 rustc 链接。e2e：`global_asm_call`、
  `global_asm_sym_const`（`sym` 名字写错 ⇒ **链接期**报未定义符号）。
- **e2e 表达"必须 trap"**：`Case::expect_trap` + 三态退出结局（正常/异常终止/超时）；
  panic 出口是**确定性 abort**（FFI `ExitProcess(101)`，经 `#[link_name]` 别名）。
  e2e 新用例 `overflow_runtime_trap` 钉住"运行期溢出必须被拦"。
- **`known_failure` 清零**：`known_failure: true` = **0**、`FLAKY` 为空 ⇒ 110 用例**真全过**。

**四个缺口 ID**（进 `docs/reference/backend-gaps.md` 台账，由 `cargo forge gate --guards`
的 `capability_gaps` 双向钉住；源码侧在 `crates/tools/forge-rustc/src`）：

| ID | 决策 | 现状 |
| --- | --- | --- |
| `INLINE_ASM` | 待做 | 内联 `asm!` 明确拒绝（此前是静默降级成 `unreachable` ⇒ 编译无声通过、运行退出 `0xC000001D`）；真实现需 IR 层「原始文本 + 寄存器约束」，分期 S1–S4 |
| `UNWIND` | 不做 | `panic=unwind` 明确拒绝（缺 SEH `.pdata`/`.xdata` + `__rust_eh_personality`） |
| `TLS` | Windows 动态模型已实现 | 单个进程索引、每线程实例；退出后异步回收，fiber 保持线程身份。无 Rust Drop/DLL 卸载协议；原生 32 位 ABI 待验收 |
| `MIR_TERMINATOR` | 不做 | MIR 终结符兜底**明确拒绝**，不再静默 `unreachable` |

**裸函数（`#[unsafe(naked)]`）已支持（2026-10-19）**：函数体里的汇编自带 `ret`，后端
**不发射**序言/尾声、不保存 callee-saved（IR `FunctionAttributes::NO_FRAME`），lowering 也
不给它建任何栈槽（`LowerCtxt::new` 的 `naked` 形参）。`const` 操作数（`k = const 7`）走
"就地替换成字面文本"的既有路径，同样无栈帧（e2e `naked_const_operand` 钉住）。

**语言面澄清**：`naked_asm!` 里的**寄存器操作数**是 rustc 前端自己禁止的
（原文 `the ... operand cannot be used with naked_asm!`，对 LLVM 后端同样报），不是本后端的限制
⇒ 裸函数的操作数形态只有 `const`/`sym`；`sym` 已支持（v27 M6-93：地址物化到输入寄存器，
可作 `mov`/`call` 目标；把 sym 当字面符号的写法在编译期明确拒绝）。

**IR 优化管线已接入（2026-10-19，v27 M6）**：此前 `forge-opt` 在生产路径上**一次都没跑过**
（`CompileSession::with_opt_level` 只有测试在调），所以每个 MIR 局部都留在栈槽、`-C opt-level`
几乎无效。现在按 rustc 的 `-C opt-level` 映射档位（0 = 不优化、1/2/3 = O1/O2/O3、s/z = O2），
`FORGE_OPT_LEVEL=0..3` 可覆盖（对照实验用）。接线时一并修掉了 6 处既有非法 IR 与 2 个
pass 记账 bug（详见方案账本「从未启用 IR 优化管线」一节）。

**门禁**：`cargo forge gate --subset rustc` 从
[统一清单](../../../verification/gates.json) 选择后端构建、e2e、完整模板工程、
std、确定性、优化档位、DWARF 与静态检查等步骤。守卫子集另含
`rustc_doc_counts`（本 README 的计数标记与用例声明一致）和 `workarounds_guard`
（`[WA-NN]` 编号及引用）。声明数量不等于实际执行数量；通过数取自本次 libtest
事件，缺工具、忽略、提前返回的缺测标记及零执行均不能作为完整通过。平台约束
和命令用 `cargo forge gate --subset rustc --list --json` 查看，报告与当前工具链
限制见[门禁指南](../../../docs/guides/verification.md)。

**`std` 探测工程**：
[`examples/forge-rustc-std-hello/`](../../../examples/forge-rustc-std-hello/README.md)
由`python verification/stdlib.py`离线运行。固定工具链预编译标准库与宿主构建工具
使用LLVM，目标程序及依赖使用Forge；Cargo配置分离宿主和目标，默认O0/O2及溢出检查，
完整输出与LLVM构建逐行比较。需要已缓存的锁定依赖；不复制个人Cargo缓存或重建同版std。

后续工作以[项目审查重构方案](../../../docs/plans/project-audit-redesign-2026-11.md)为准。
运行时按目标数据模型区分 PTR、usize/size_t 和 C int，Rust 分配器桥接与 C 字节函数
不再写死 I64。内存函数采用 SSA 循环，覆盖 8/16/32/64 位指针与 16/32/64 位 C int、
大小端和非自然对齐；TLS 另有 32/64 位布局验证。未知宽度明确拒绝。
静态指针图已经保留指针偏移和重定位，TLS 初值亦共用此路径；对象检查覆盖 i386、ARM、
RISC-V 32 位和大端 ARM，Windows O0/O2 独立链接确认只读页权限。原生 32 位系统 ABI
与运行时卸载协议仍未完成；这些布局/对象验证不代表其它目标已可原生运行。
TypeId provenance、非常规指针表示和完整聚合 ABI 仍有缺口；代码/数据指针宽度
不同的静态重定位明确拒绝。胖指针赋值/投影/常量共用 lower/pointer.rs，覆盖运行时
切片尾索引、子切片与动态尾字段；测试入口为 tests/pointer_values.rs、tests/static_data.rs
和 tests/memory_runtime.rs。旧 Pair ABI 传递域仍待整体迁移。
常量赋值、聚合字段、数组重复和调用实参共用完整值物化：Indirect 从已重定位数据图
复制，整数按目标端序精确写入，临时实参独占按目标大小/对齐分配的槽。
tests/constant_values.rs 检查 packed 尾部哨兵、超过 32 字节的多个实参和聚合内指针；
常量字节存储另有 8/16/32/64 位、大小端的 128 组 IR 验证。
局部槽与临时槽共用目标大小/对齐分配，不再最少占 8 字节或默认清零。BOOL
按一字节访存，checked 算术按真实字段偏移存储；低对齐 Direct 聚合按字节序
组装整数载体，收参与调用结果写回不扩大对象边界。复制索引采用目标 usize，
typed_swap_nonoverlapping 精确交换对象字节。tests/local_storage.rs 覆盖保护页
边界与紧凑局部，存储 IR 覆盖 8/16/32/64 位及大小端；原生窄位宽 ABI 仍待验收。
枚举统一由 lower/enum_value.rs 处理：tag 位置取 tag_field，字段访问保留具体变体，
判别结果取 discriminant_ty；niche 在自身位宽内回绕。tests/enum_values.rs 用独立
LLVM 调用者验证不同变体字段布局、负值和单变体判别、非零变体 niche、跨零区间
及 SetDiscriminant；IR 穷举另外覆盖 8/16/32/64 位和大小端。

整数除法与取余统一发出 IR 运算，删除仅针对 u128 的常量幂次降级特例。
合法化使用源位宽轮数的循环，计算肢来自目标声明，计数可跨肢；除零商全 1、
余数为被除数，MIN/-1 按源位宽回绕。Rust 的 panic/checked 行为仍由 MIR
检查表达。tests/integer_division.rs 以 LLVM 驱动核对十二种 Rust 整数类型
和 u128 常量幂次除数的 O0/O2 行为，并覆盖 (i128, bool) 在 Forge/LLVM 之间
的双向直接及函数指针调用。间接返回查询目标 FnAbi，不能从 ScalarPair
布局推断两个寄存器足够；其余参数和直接聚合返回仍待统一迁移。
原生硬件除法优化尚未接入，存在性能退化；
该测试在 Windows x86_64 执行，不代表原生 32 位 ABI 已完成。
