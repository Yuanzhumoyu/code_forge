# 门禁清单与执行证据

> 状态：`[active]`，2026-11-15。M5 验证体系迁移中；配置已统一，完整支持矩阵尚未验收。

本地 gate 与 CI 的常规构建、测试和文档检查使用
[verification/gates.json](../../verification/gates.json)。每个步骤在同一处声明命令、
子集和执行平台，删除 Rust 中的 GUARDS、Scope 和 rustc 步骤白名单。新增目标的
验证只需增加步骤和平台数据，执行器不维护 ISA 目录。

## 使用方式

根 `rust-toolchain.toml` 是渠道和组件的唯一配置；`rustc-identity.json` 固定完整
提交哈希、发行版本和 LLVM 版本。CI 的本地 action 与 `toolchain` 门禁使用
`verification/toolchain.py` 核对指定渠道、裸 `rustc` 及实际已装组件；安装需要
Python 3.11 或以上。CLI 的默认渠道、`init` 生成配置及 rustc e2e 直接读取根配置。
可显式设置 `RUSTUP_HOME`，不会自动根据工作区里的缓存目录重定向。

测试工具统一从环境配置或 `PATH` 查找：LLVM 使用 `FORGE_LLVM_BIN` 指定目录；
QEMU 使用 `QEMU_AARCH64`／`QEMU_RISCV64` 指定文件路径或命令名。未配置时按
`PATH` 次序搜索，显式配置缺少工具时直接报告缺失，避免混用工具版本。路径支持
空格与中文，按宿主平台解析；Windows 非插件 DLL 测试从 `SystemRoot` 获取系统目录。

`rustc-rv32-debug` 使用 `verification/rv32_debug.py` 验证生产 ELF32 的 ILP32D/RVC
标志、O0/O2 源码复合值、32 位指针及真实 DWARF 调用栈。先构建
`cargo build -p forge-rustc --lib`，在 PATH 提供 Clang、LLD、GNU objdump、支持
RV32 和内嵌 Python 的 GDB 与 `qemu-system-riscv32`；也可分别设置 `FORGE_CLANG`、`FORGE_LLD`、`FORGE_OBJDUMP`、
`FORGE_GDB` 和 `QEMU_RISCV32`。可搬迁的 GDB 发行包通过 `FORGE_GDB_DATA` 指定
随包的 share/gdb 数据目录，LLVM 目录仍可用 `FORGE_LLVM_BIN`。程序只使用
环境或 PATH，不猜系统安装盘符。运行 `cargo run -p cargo-forge -- gate --step
rustc-rv32-debug`；失败证据和逐项命令保存在 `target/tmp/rv32-debug`。
Windows 审计作业从 MSYS2 安装多架构 GDB，以 GDB Python 读取所选架构；
同一作业显式构建 `forge-rustc`，不依赖相邻作业的 DLL。工具自检不等于 O0/O2 客体验收。
该夹具使用真实 rustc GNU 目标编译 no_std 对象，在裸机 QEMU 中运行；这不构成
Linux 进程、加载器或系统 ABI 的验收。原始 slice/as_ptr 生态源码的短分支
重定位溢出仍是独立缺口，不能用此直接字段夹具代替。

GNU 系统 TLS 对照使用 `verification/linux_gnu.py` 准备固定渠道的目标标准库和
Debian 官方运行库。`verification/linux-gnu-targets.toml` 声明目标、包架构和客体
加载器路径；准备器通过当前编译器的官方清单核对标准库，通过 Release 的 SHA256
索引核对运行包，不运行安装脚本。包内链接按客体根解析，解包只产生项目目录内的
普通文件与硬链接。`linux-gnu-contract` 在本地和 CI 核对路径越界与包容器截断。

```powershell
python verification/linux_gnu.py --target x86_64-unknown-linux-gnu --output target/linux-gnu-tools/x86_64
python verification/native_tls.py `
  --runtime target/linux-gnu-tools/x86_64/config.json `
  --linux target/linux-abi-tools/config.toml --profile 0 `
  --init-target x86_64-unknown-linux-musl --init-sysroot target/linux-test-tools/sysroot `
  --output target/native-tls-gnu/x86_64
```

`native_tls.py` 使用主仓库 TLS 定义和独立 LLVM 观察者，默认执行 Forge／LLVM
两种定义者、O0／O2、主程序四模型及共享库 GD／LD／IE，全程保留 65536 字节对齐。
逐组检查地址身份、同时存活线程隔离及后续线程初值。共享动态模型同时核对传统
解析器调用或实际 TLSDESC 重定位和间接调用；不同编译器无需使用相同编码方案。
`--linker`、`--linker-flavor` 和重复的 `--linker-argument` 显式配置目标链接器，
不按架构名字分派；init 的目标和标准库也显式传入。`--memory` 配置客体内存，
默认256 MiB，完整测试集合和 TLS 对齐不随内存配置变化。

运行库配置的 `link` 显式声明 `shared_libraries`、`startup_objects` 和
`rustc_arguments`，全部链接文件必须位于配置的库目录且有准备器摘要。
GNU 准备器另外交付 `driver.gcc_toolchain`（可用于 Clang 的 `--gcc-toolchain=…`）及
`driver.files`（相对于 `native` 的 GCC 文件名映射）。这些不是 `link` 直接链接字段；
Clang 编译目标 C 依赖也要使用目标 sysroot，不能引用宿主的头文件。
GNU 与 musl 可使用同一执行器；不得按目标名猜测 libc、注入另一运行库的启动对象，
或用较低 TLS 对齐隐藏系统加载器缺陷。旧配置须重新准备或完整补齐链接声明。

当前 x86_64 与 AArch64 GNU／glibc 各84项高对齐执行通过。AArch64 GD／LD 已用
原生 TLSDESC 迁移，LD 保留模块基址与 DTPREL；新执行关闭旧 GNU 传统松弛的
6项主程序失败，旧失败记录继续保留。历史 musl 共享高对齐失败也继续保留；这些结果各自
限定运行库和链接器身份，不代表完整系统、架构矩阵或远程 CI 已验收。

原生 TLS **声明导入**由 `rustc-native-tls-imports` 验证独立 LLVM 定义者与 Forge
消费者的外部及跨 CGU 身份、普通静态身份、线程修改与后续线程初值。O0／O2 与
CGU1／4 共用一份夹具和 `verification/native_tls_imports.py`；Linux 本机默认
直接执行，其他宿主必须配置 `FORGE_NATIVE_TLS_IMPORTS_CONFIG`。缺少配置、
标准库、链接器、零测试或不完整的执行事件都会失败，门禁要求实际执行矩阵。

`verification/native-tls-imports.toml` 提供双 Linux 示例。目标清单可声明
`sysroot`、`linker`、`rustc_arguments` 和 `execution`；相对路径以配置文件所在
目录为基准，`${NAME}` 从环境读取，工具名从 PATH 查找。未声明标准库时使用当前
固定编译器的 sysroot。链接契约来自清单，不按 ISA 名字选择 GNU 或 LLD。
`execution.kind` 为 `native` 时必须匹配实际 Linux 宿主；为 `linux` 时通过
统一 Linux 内核执行器核对逐项 libtest 事件、进程退出码及内核身份。可通过
`execution.init` 显式声明初始化程序的目标、标准库和链接器。

```powershell
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
$env:FORGE_NATIVE_TLS_IMPORTS_CONFIG = 'verification/native-tls-imports.toml'
cargo run -p cargo-forge -- gate --step native-tls-imports-contract --step rustc-native-tls-imports
```

执行前需用 `verification/linux_abi.py` 准备内核，并通过
`FORGE_AARCH64_GNU_BIN` 配置示例中的 GNU 工具目录。新目标只需增加配置，
执行器不维护架构名单。每次使用独占输出目录；命令、日志、标准库及输入摘要、
完整终态保存于 `target/native-tls-imports`。可用 `FORGE_NATIVE_TLS_IMPORTS_OUTPUT`
指定尚不存在的证据目录，用 `FORGE_TEST_PYTHON` 覆盖 Python 工具。

`ir-long-literals` 在2 MiB线程栈上核对65536字节转义初值的完整内容与对齐、
中文及转义metadata的精确token边界，以及未闭合长字符串的词法错误。每项由
独立子进程执行；栈溢出或进程异常退出会使测试失败。文本层使用Logos上游循环
状态机生成器，所有词法状态共用同一控制流，不依赖优化器消除尾调用。
该模式会增加状态分派开销；未优化生成代码的固定栈帧也不能视为零开销。

当前固定渠道为 `nightly-2026-11-13`，对应 rustc `1.102.0-nightly`；组件与完整
身份仍由上述配置核对。本次内部 API 适配的库测试及构建已通过，完整升级复验
尚未完成，先前工具链的执行证据继续保留自身身份与有效范围。

rustc 后端同时生成供 rustc 加载的动态库及供 Rust 下游使用的 rlib，避免旧 dylib
在 Windows 链接时触及导入库成员上限。`cli-tests` 必须完成六条实际工作流及异常
退出回归，共至少七项测试；异常退出直接失败。每次使用独占夹具目录，重跑保留
前次源码、产物和失败记录。

`fmt` 从 Cargo 元数据读取全部工作区成员，逐包调用 cargo fmt；每包仍检查全部
Rust 目标和子模块。拆分用于避开 Windows 命令行长度上限，空清单、缺失成员及
任意包格式失败都会使步骤失败。

`features` 子集逐命令隔离 codegen 的默认、无默认、JIT、Rust ABI 桥和全特性检查，
并为默认、无默认及 JIT 配置实际生成库产物。测试目标也分别检查，不依赖工作区的
特性合并。`readme` 直接编译并执行 README 原文中的 x86_64 示例，要求至少一次
文档测试通过；关闭 JIT、跳过或零执行不能替代此步骤。

`audit-jit-values`、`jit-link-contracts` 和 `jit-publication` 从发行清单生成后端遍历，
三个完整套件分别为12、8、3项，不限制宿主架构。每个后端产物都完成 `Checked`
契约检查；只有实际宿主ABI参照确认兼容后才调用，并输出独立 `Executed` 矩阵。
独立客体验收还核对原测试名称、三个程序的退出码及原始事件，不能把其他后端的
编译成功当成该后端机器码已执行。`relocation-branch-ranges` 至少12项，包含
负PC相对高位、低位进位、首个越界值及原字节不变的独立机器码断言。

`global-data-contracts` 完整运行 `global_data` 七项及 `jit_data_contracts` 五项，
按发行清单输出十二个Checked矩阵，一个Executed矩阵要求释放源码及编译会话后
完成真实全局读写。默认C约定来自目标请求，端序冲突克隆完整目标布局后只反转端序，
全部指针大小、对齐表保持；导入对齐及对象大小来自产物，初值按目标端序核对。
该入口从旧综合步骤迁出，原覆盖不变。
`global-data-native-v3`／`global-data-linux-v2` 保留Windows与真实双Linux共
36项测试执行、108个Checked案例及6次调用；关闭JIT的原三项也通过。
窄位和双端序数据模型不代表相应系统ABI已经实际执行。

验证复用主仓库的 `target/build`，已结束的大型映像通过
[开发缓存与磁盘整理](development-storage.md) 中的归档命令保存。
复核历史执行输入前按索引恢复相应文件；源码、终态和原始日志继续位于原路径。

在仓库根目录运行：

```sh
cargo run -p cargo-forge -- gate --subset quick
cargo run -p cargo-forge -- gate --subset linux
cargo run -p cargo-forge -- gate --subset windows
cargo run -p cargo-forge -- gate --subset macos
cargo run -p cargo-forge -- gate --subset rustc
cargo run -p cargo-forge -- gate --subset features
cargo run -p cargo-forge -- gate --subset audit
cargo run -p cargo-forge -- gate --guards
cargo run -p cargo-forge -- gate --step gate-contract --list
```

步骤身份以清单为准；使用 `--list --json` 查看命令及约束。`--step` 可重复，按
清单次序执行，未知或重复身份报错；`--subset` 与 `--step` 不能混用。省略选择
表示执行 all，它包含当前 Windows 宿主执行要求，不会自动缩成当前机器能跑的
子集。其他宿主应选择相应子集；这也不意味着清单已证明该平台全部支持。

`audit` 在 Windows x86_64 逐项复验原审查 A01–A13 的内存、JIT、目标、链接、
插件和共享执行器契约；各步骤分别声明实际测试数下限，与 CI 使用同一清单。
其中 JIT 文档测试验证编译拒绝，内存解释模型验证优化语义，均不计作机器码执行。
执行器的 1024 函数负载纳入常规回归；独立的 `compile-executor` 八项门禁不限制
宿主架构或操作系统。上下文检查由同一 `audit-compile-context` 六项负责，
通过发行清单遍历全部后端；六个Checked矩阵核对配置、校验、pass选择、额度、
取消及ABI快照，两份Executed矩阵要求真实模块／JIT调用。默认C约定来自请求目录，
调用通过正式安装及独立宿主ABI检查。Linux、Windows、macOS的CI共用该入口，
不设置宿主白名单。`compile-context-native-v2` 与 `compile-context-linux-current`
保留Windows及真实Linux x86_64／AArch64完整18项测试执行、111次调用及无漂移终态。
该子集不能替代 A08 的平台互操作及 A14 的全部必需执行矩阵。

正式门禁 `executor-resource-matrix` 与 Windows、Linux、macOS CI 共用下列入口：

```text
cargo run --frozen -p cargo-forge -- gate --step executor-resource-matrix
```

先以 `cargo fetch --locked` 准备同一个 `CARGO_HOME`；测量构建使用 `--frozen`。
每次在 `target/executor-measurements/` 新建独占目录，保存源码清单、工具链身份、
Cargo 消息、逐进程原始记录和汇总。CI 即使失败也归档已有记录；不能从作业接线推出实际执行。
显式 `--test-binary` 只验证调用方提供的程序，不证明它来自当前源码。

`verification/executor_measurement.py` 从 Cargo JSON 获取当前测试程序，默认以独立
进程重复三次测量 1／2／4／8 worker、该测试程序从发行清单生成的全部目标机、小函数／大函数／菱形 CFG
及 off／O2。每次核对完整 libtest 生命周期、模块顺序与参照字节、工作量和额度回收：

```text
python -B verification/executor_measurement.py --output target/tmp/executor-measurement
```

输出目录必须不存在；`--targets`、`--workloads`、`--optimizations`、`--workers` 和
`--repeat` 可选择实验范围，worker 集合需包含 1 以采集不创建工作池的串行线程基线。
四个并发模块同时开始，测量包含排队时间；串行参照编译在计时之前进行，OS 内存
峰值包含输入、参照和结果。并发计时结束后，按原顺序对函数数量、每段长度和代码字节计算 SHA-256。
同一目标、负载、优化的各档 worker 和各次重复必须匹配；不据此断言调试信息或重定位相同。
跨 ISA 测量只执行编译器，不执行客体机器码。

Windows 用 SDK 的 `GetProcessMemoryInfo` 查询进程整个生命周期的工作集与提交量
峰值，Linux／macOS 用 Python `wait4` 返回的本次子进程 `ru_maxrss`，分别按 KiB／
字节转换。系统线程数每 20 ms 采样；它包含运行库及模块提交线程，增长上界以同负载
串行基线加实际工作池容量核对。采样不能证明没有更短的瞬时变化；执行器准入计数
仍单独核对，`ExecutionLimits` 继续表示工作集预留策略。

报告保留逐次日志、进程终态、二进制摘要、原始模块延迟及经验 nearest-rank 分位数。
默认每个组合只有十二个模块延迟样本，p95／p99 不代表统计保证，也不跨机器比较。
`executor-measurement-contract` 用真实子进程检查内存峰值和超时回收，并拒绝零测试、
忽略、失败、缺失测量及额度未归还。负载从目标机确定模块布局，算术固定为 i64，窄指针目标也必须完成相同计算。每次必须执行四个模块，单模块函数数和实际容量须与所选负载、worker 和工作集预算一致；仅报告较小但自洽的计数不通过。

平台契约参考 [Python wait4](https://docs.python.org/3/library/os.html#os.wait4)、
[Linux getrusage](https://man7.org/linux/man-pages/man2/getrusage.2.html)、
[Windows 进程内存计数](https://learn.microsoft.com/en-us/windows/win32/api/psapi/ns-psapi-process_memory_counters_ex)
及 [Apple proc_info](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/proc_info.h)。

2026-11-18 的 Windows 独立测量覆盖当时列出的三种模型（不含 RV32），执行216次，采集864个模块延迟样本；
18个负载组合均以8 worker获得最高吞吐，较串行提升5.302–5.739倍，峰值RSS为
72.40625 MiB。默认策略仍根据可用核心与256／32 MiB工作量预留计算容量，最多8；
该实测只覆盖一个Windows宿主，不能作为跨宿主最优容量或硬RSS限额。
证据为 `target/tmp/a10-guest-permissions/executor-measurement-v134/analysis.json`。

稳定 QEMU 11.0.3 在真实 Linux 6.12.115 的 x86_64、AArch64 客体分别完整执行
上下文与执行器14项，共28项；大模块各编译4160次，失败／取消后额度归零，
测量产物与串行参照一致。两客体可用CPU约束使默认容量为1，不能用这一结果
替代Windows历史三模型的216次资源矩阵，也不证明当前发行目标已全部测量。原始事件、内核及二进制摘要的独立验收位于
`target/tmp/a10-guest-permissions/executor-linux-v138/independent-acceptance.json`。

本机预发布 QEMU 11.0.92 曾使合法AArch64乘法溢出检查失败；独立Rust与汇编程序
在默认翻译下复现，稳定11.0.3与逐指令翻译均通过。项目没有改写CFI生成器或关闭
溢出检查。诊断及失败程序保留于 `target/tmp/a10-guest-permissions/executor-cfi-diagnosis-v136`，
本地执行配置选用已验证稳定包和配套固件；这是执行环境验收，不扩大平台支持承诺。
Windows运行库按实际PE导入闭包放入该本地工具包，摘要逐件核对；两个执行器版本、
AArch64四项独立算术与22项标准库测试在仅保留系统目录的子进程PATH下再次通过。
无需原QEMU安装目录参与搜索，不改系统安装或全局PATH。

当前生产DLL与独立LLVM编译同一完整标准库交互契约，两份程序在真实Linux客体
各执行11项，零失败、忽略、过滤或遗漏。完整执行及源码测试名核验见
`target/tmp/a10-guest-permissions/root-stdlib-current-v143-execution/independent-acceptance.json`。
官方标准库由LLVM构建，本轮验证Forge用户程序对分配、容器、线程、TLS、I/O及
宽整数等接口的使用，不等同于完整第三方生态或全部架构的标准库验收。

`clang-abi-aapcs64`、`clang-abi-sysv64`、`clang-abi-win64` 各要求两个测试和两份
必需执行矩阵。每份基础矩阵固定 20 项，变参矩阵固定 64 项，测试严格核对完成数量。
Clang 编译独立 C 调用者或被调者，另一侧为 Forge O0／O2 原始机器码；覆盖混合
整数／浮点、聚合、i128、sret、栈实参，以及八组非零固定前缀后的标量和对象变参。
需要 clang、ld.lld、llvm-objcopy、llvm-objdump 和 llvm-nm；可用 FORGE_LLVM_BIN 指定目录。
AArch64 还必须有 QEMU。工具缺失或执行失败不能授予通过；各次夹具和工具身份保存
于 target/tmp/clang-abi。x86 在 Windows 或 Linux 原生映射 ELF 映像，以明确的
SysV64／Win64 调用入口执行；Windows 上的 SysV64 证据不能计为 Linux 系统执行。

`object-macho-composition` 要求88项测试，直接读取完整 Mach-O 段、nlist 和重定位
目录，再统一分配地址、重映射身份并编码。LLVM 生成 x86_64、AArch64 和 i386 输入；
x86_64／AArch64 由 ld64.lld 链接后核对实际字段，i386 检查原始 scattered 配对。
独立字节夹具覆盖 Mach-O32／64 大端段和外部符号编号、非法配对、缺失目录、
输出溢出及只读失败。工具仍通过 FORGE_LLVM_BIN 或 PATH 发现，不固定安装位置。
普通段按原始符号边界选择完整弱 atom，强定义覆盖弱定义，实定义优于 common；
同地址别名跟随最终胜者，邻接 atom 保留，零填充只影响虚拟大小。局部引用及
SUBTRACTOR 配对中的局部被减数按目标 atom 重基址，输家畸形记录仍需完整校验。
compact unwind 按目标地址宽度切分；CIE/FDE 按 DWARF32／64 长度分界，支持 CIE
版本1／3／4、绝对与 PC 相对固定宽度指针。展开范围保持完整函数选择，普通内部
标签不能让部分输家代码存活。输家 compact/FDE 及仅供输家使用的 CIE 一并删除；
隐式函数、personality、LSDA、CFI set_loc 与表达式地址转为显式重定位，支持二次
合成。CFI 寄存器规则与值载荷原样保留，未知或需要外部上下文的表达式明确拒绝。
DWARF 5 §6.4.2 禁止类型 DIE 运算（包括 GNU 扩展）、对象地址和循环 CFA；
依赖函数 DIE frame_base 的 fbreg 也不能用于独立展开表达式。三种表达式规则、
CIE/FDE、32/64 位及大小端均检查，嵌套 entry_value 和被淘汰弱帧不能绕过输入校验。
原始重定位表在展开字段改写前完整校验，不能借 normalization 掩盖重叠或坏配对。
STAB 独立于普通链接符号，原始重定位与间接表不能把调试记录作为链接目标。
函数行号、寄存器与栈偏移随原定义生存，静态数据目录随数据 atom 生存。
GNU common 成员保存块内偏移，Darwin 空名 ECOML 保存本地块地址；整个数据目录
共同选择，成员偏移与长度同时满足原声明和最终存储范围。已解析别名使用真实目标，
未解析的 N_INDR／同名 N_UNDF 保留同一逻辑绑定。嵌套 include 标记、EXCL 校验值、
类型编号和结构成员目录原样保留，header 类型不会随弱函数或弱数据一起淘汰。
C++ 双冒号与 STABS 单冒号描述符分别解析。非法作用域、越界成员和畸形输家均拒绝；
32／64位与大小端字段对照、二次合成及 LLVM 双架构对象链接分别验证。
未知 STAB 类型、未实现的 load command／重定位、其他特殊段目录及无法确定
身份的输家内部局部引用明确拒绝；完整 unwind 扩展仍待实现。
LSDA按函数使用权和可达图选择，保留共享、普通代码／数据、跨输入、公开符号、
no_dead_strip及live_support反向依赖；无存活根的私有异常表环可删除。LPStart与
反向类型表地址随布局移动，call-site偏移、action及异常规格索引保持原义。Clang
C++独立生成多类型catch、catch-all、GOT类型指针及C++14异常规格，分别验证
x86_64／AArch64；原始容器另覆盖32／64位、大小端和二次合成。显式外部表保留
未定义身份供后续链接，畸形输家表也必须完整校验。日志位于target/tmp/macho-composition。
这些格式及链接证据不计作原生 macOS 执行验收。

CLI 工具链、自测与实际工作流的门禁使用固定 `target/gate-tools` 输出目录，
中间文件仍共享 `target/build`。这样在 Windows 运行主 CLI 时，自测可重建独立的
CLI 产物，不覆盖正在执行的 EXE；测试通过 Cargo 给出的实际产物路径调用工具。
`gate-contract` 要求22项实际测试，包含配置继承、真实进程与矩阵缺测契约。

Literal 记录独立于符号边界：字符串按 NUL 结尾切分，定长常量按 4／8／16 字节
位模式切分；同段身份与属性下的相同内容共享地址，内部别名保留偏移，重复记录
取最强对齐。弱 literal 的外部名字选择胜者，局部不同内容仍保留。段引用按原始
记录偏移映射，符号引用保留最终 `S + A` 加数语义，不把两种身份混同。独立 LLD
链接原始及合成输入，并再次合成；另有 32／64 位大小端容器、畸形尾部、literal
内部重定位及端点符号拒绝检查。全部工具来自环境配置或 `PATH`。

间接符号目录与原生指针／stub 槽同步选择和压缩，重建段 `reserved1` 与
`LC_DYSYMTAB` 的表偏移和计数；stub 宽度保留 `reserved2`，指针宽度来自目标
地址模型。支持 non-lazy、lazy、lazy-dylib、TLV 指针与 symbol stub，普通 nlist
索引随符号目录重映射，LOCAL／ABS 哨兵保留位模式。LOCAL 无显式字段时按原始
地址规范化，已有完整重定位仍保留自身 addend 语义；不完整字段明确拒绝。
间接局部引用加入异常表可达图，弱函数淘汰后仍被独立槽引用的私有表保留。
输入共享目录范围在输出按各段展开；空表偏移和计数归零，孤立目录条目拒绝。
独立 Clang 覆盖 i386／x86_64／AArch64／ARM64_32，原始容器覆盖 32／64 位大小端、
弱槽、错误事务及二次合成。目录由独立 llvm-readobj 核对，上游依据为
LLVM MachObjectWriter、MC 间接符号样本与 Apple ld64；不声明原生 macOS 执行。

`N_INDR` 的 `n_value` 是字符串索引，输出会重建目标名字。已知目标沿原始定义
身份参与弱选择、符号地址与展开引用；目标尚未提供时保留别名声明，并单独交付
同名 `N_UNDF` 供重定位绑定，不能把地址引用直接映射到 `N_INDR`。别名链按依赖
顺序交付，显式工作栈解析并拒绝环；弱性与保活属性继承目标，可见性逐层传播。
独立 Clang／LLD 验证原始、部分合成、后补定义及二次合成的调用指令和数据指针，
另有 32／64 位大小端原始 nlist、重复定义、坏字符串及环检查。
可用 LLD 的输入间接槽目录消费仍未证明：仅改变该目录目标的两个对象生成相同
最终映像。别名最终链接证据不能替代间接槽的原生消费或 macOS 运行验收。

`LC_LINKER_OPTION` 保留每条命令的 UTF-8／NUL 字符串分组和输入顺序，包括重复与
空分组；命令大小按目标容器宽度对齐，畸形计数、终止符和填充明确拒绝。文件级
选项不会随弱函数淘汰而删除。`LC_DATA_IN_CODE` 在可重定位对象中使用段地址，
最终映像才由链接器转换为从 Mach header 起算的偏移；每个范围属于一个代码 atom，
淘汰时删除，保留时随输出地址重算。空表不发射命令，未知 kind 与零长度载体保留；
跨 atom、非代码范围、截断表及重复命令在交付前拒绝，包含输家的错误范围。
代码身份遵循原生段类型、指令用户属性及 `__TEXT` 初始化段名字；不能只凭
`SOME_INSTRUCTIONS` 属性接纳数据段，原生初始化段则允许没有指令属性。
独立 Clang／LLD 使用链接选项自动加载真实静态库，核对 x86_64／AArch64 的原始、
合成及二次合成数据范围；另有 32／64 位大小端目录与失败事务验证。

`object-source-comdat` 要求十四项测试。Mach-O 原生不支持 COMDAT，不能用多个弱
定义代替整组选择；独立 Clang 对照五种规则的函数／数据成员均拒绝，未使用的源
目录仍合法。这是经过原生工具验证的不支持边界，不能登记为尚待实现的 Mach-O 功能。

`rustc-abi-linux` 使用实际 Linux 内核验收 Forge 与独立 Clang 的两个混链方向，
每个配置目标执行 O0／O2。默认夹具为 x86_64 和 AArch64，共八次系统执行，
分别核对混合结构、u128 完整位模式、隐藏结果地址及尾哨兵、间接调用、四元素
浮点聚合、寄存器耗尽后的栈参数和 Rust 调用独立 C 不定长参数函数。每次运行
必须同时取得 Linux uname 身份、唯一成功记录和正常工具退出；缺配置或工具均失败。

准备时需要 PATH 中的 clang、ld.lld、qemu-system-x86_64、qemu-system-aarch64
和 qemu-system-riscv32。默认清单覆盖 x86_64、AArch64、RV32 ILP32D 与 AArch64 大端。
工具可用 `--llvm-tools`／`--qemu-tools` 指定目录，QEMU 固件可用 `--qemu-data` 指定；内核下载到 target，使用清单中
固定 SHA-256 校验，已有文件也必须复核。官方发布路径若更新，须审查新内核并
显式更新摘要；校验失败不能继续。Linux／macOS 的运行方式如下：

```bash
cargo build -p forge-rustc --lib
python verification/linux_abi.py
FORGE_LINUX_ABI_CONFIG="$PWD/target/linux-abi-tools/config.toml" \
  cargo run -p cargo-forge -- gate --step rustc-abi-linux
```

PowerShell 中先执行准备命令，再设置
`$env:FORGE_LINUX_ABI_CONFIG = "$PWD/target/linux-abi-tools/config.toml"` 后运行同一 gate。
配置的目标 triple、启动代码、执行器和参数独立于宿主；新增目标可用 `--profiles`
提供配置，通用 Rust 驱动不按架构分派。启动汇编提供相应 Linux 系统调用，initramfs
采用[官方 newc 格式](https://github.com/torvalds/linux/blob/v6.12/Documentation/driver-api/early-userspace/buffer-format.rst)。
命令、stdout／stderr、对象、ELF、镜像及内核身份均保存在 target/linux-abi。
2026-11-15 的根目录最终验证 v7 通过该正式门禁：两个方向及 O0／O2 共八次系统
执行、56项检查，无跳过。当前源码的159项库测试、15项 Windows 回归与全目标
forge-rustc Clippy 由 v6 的源码、DLL 和日志摘要核对继承；v7 仅移除 gate 的
--nocapture 参数，测试输出由统一 JSON 结果收集器保存。
2026-11-21 的四系统验证已在当前生产 DLL 上完成16次执行、112项检查，
RV32为真实ELF32／小端，AArch64大端为真实ELF64／大端，二者内核均为6.4.16。
基础调用、混合结构体、u128、隐藏结果、间接调用、HFA、栈参数与嵌套变参均保留原检查。
RV32的Clang目标配置包含`-march=rv32gc -mabi=ilp32d -fforce-enable-int128`，
用Clang正式选项保留u128对照；启动汇编共用RISC-V Linux通用系统调用寄存器协议。
内核采用QEMU官方TuxRun固定资产；A64指令字仍按ISA小端编码，目标数据布局保持大端。
独立接受记录为`target/tmp/a10-guest-permissions/linux-width-endian-current-v1/execute-1795207428193114800/independent-acceptance.json`。
此证据接受这些系统ABI夹具；完整Linux标准库、JIT、插件及其他平台仍按各自条件验证。

### AArch64 Linux：区分 HVA 的 C 合同与固定 rustc 合同

`verification/hva_linux.py` 单独比较 Clang、固定 rustc/LLVM 和生产 Forge 的独立对象。每个子进程只测试一种形状和
一种调用，分别核对实参、非恒等返回值及回调身份。以下为小端 Linux 复跑示例（在仓库根目录用 PowerShell）：

```powershell
$n = 'target/evidence/narrow-jit-host-20261126'
$init = "$n/numeric-aarch64-1795721034543016900/o2/runs/run-1795721050104283100/init"
$rustc = rustup which --toolchain nightly-2026-11-13 rustc
python -B verification/hva_linux.py --target aarch64-unknown-linux-gnu `
  --config target/linux-width-endian-tools/config.toml --sysroot-config target/linux-gnu-tools/aarch64-v3/config.json `
  --backend target/debug/forge_rustc.dll --rustc $rustc --objdump (Get-Command llvm-objdump).Source `
  --init $init --init-sha256 08b9388039db1929f01212eb5f7fe56e93a22339b97418785980d6df3be7b7cc `
  --tcg-cache-mib 8 --output target/linux-abi/hva
```

配置来自已准备的目标内核、执行器及目标 sysroot，`llvm-objdump` 须支持 AArch64；也可直接传入匹配工具的绝对路径。
`init` 和期望摘要取自已验收 Linux 执行的输入清单，不用待测文件自算摘要充当来源。`--tcg-cache-mib` 仅限制宿主翻译缓存。
每次生成独占 `linux-hva-*/result.json`。退出 1 且 `matrixCompleted=true` 表示完整采集但 ABI 未通过，
`matrixCompleted=false` 则没有完成矩阵；不能只看 QEMU 进程的退出码。此矩阵不替代上面的四系统门禁。

大端复跑可沿用上例的工具、后端、执行配置及 `--tcg-cache-mib`，替换以下四项：

| 参数 | 已验证的输入（`$n` 同上） |
| --- | --- |
| `--target` | `aarch64_be-unknown-linux-gnu` |
| `--sysroot-config` | `$n/mixed-linux-endian-639313373583307742/core-sysroot.json` |
| `--init` | `target/narrow-host/aarch64_be-unknown-linux-musl/debug/init` |
| `--init-sha256` | `0a936fefb839b2c5cd820699e750b82a6bade8dc8b55ad6bda3b0a0378679da1` |

这里的大端 `/init` 是先前已执行的静态 musl 启动器，并非被测 GNU 目标库。被测对象使用固定 rustc 的 GNU 目标
`core`、`compiler_builtins`；配置绑定了成功的 Cargo 构建记录及四份 `.rlib`／`.rmeta` 的来源和摘要。
启动器可以是静态 PIE 或 ET_EXEC，但必须满足目标位宽、端序、机器、有效入口且无动态加载依赖；
矩阵中编译的对象要求 ET_REL，最终静态镜像要求 ET_EXEC。

默认 `--boundary native` 检查原始按值调用。要鉴别两种生产者是否使用了不同的传递方式，可用相同输入依次改为：

| `--boundary` | 如何过界 | 如何读报告 |
| --- | --- | --- |
| `typed-bridge` | 调用侧的入口按其生产者接收／返回 `T`；两指针跨界后，接收侧按自身生产者的约定调用原始函数 | `accepted` 只指显式适配，`nativeAbiAccepted` 不会变为真 |
| `swapped-bridge` | 使用相同对象，只在链接清单中交换两个目的入口 | 仅当每个进程均报告 `arg=ok return=ok callee=bad`、无 stderr 且 exit 17 时，`negativeControlMatched=true`、验证器退出零；这不是调用通过 |

对真实外部接口也应显式约定过界形式：若两侧已知接收／返回同一源布局却不能保证按值寄存器约定一致，可在构建时分别编译
两个有类型的入口，中间使用只读输入指针和可写输出指针。输入须有效、对齐且存活到调用结束；输出必须完整写入后才能读。
函数指针应注册为调用者所需类型的入口，而非把原函数地址强制转换。测试中的 `--wrap` 和 `--defsym` 只是连接这些已声明入口的方式，
并不检测任意第三方函数的 ABI。

#### 只改一个向量的有符号性

如果要判断新工具链是否值得跑完整矩阵，先分别编译 [Rust](../../verification/fixtures/hva-neon-sign.rs)
与 [C](../../verification/fixtures/hva-neon-sign.c) 两个小文件。
两者分别使用标准库和 Clang 头文件中的公开 Neon 类型；编译时断言对象为 32 字节、对齐为 16。第一组两个向量都是 `uint32x4_t`，第二组只把后一个换成 `int32x4_t`。
在上面的 `$rustc`、对应目标 `$target` 及与该编译器匹配的 `$sysroot` 下，以下 PowerShell 命令把 IR 发到一个新目录：

```powershell
$cfg = Get-Content -Raw target/linux-gnu-tools/aarch64-v3/config.json | ConvertFrom-Json
$target = $cfg.target; $sysroot = $cfg.sysroot
$out = (New-Item -ItemType Directory -Path (Join-Path 'target' ('hva-neon-' + [guid]::NewGuid()))).FullName
foreach ($signed in 0, 1) {
    $rs = @(); $cc = @()
    if ($signed) { $rs = @('--cfg', 'signed_member'); $cc = @('-DSIGNED_MEMBER') }
    & $rustc --target $target --sysroot $sysroot --edition=2024 --crate-type=lib --crate-name=neon_sign `
        -Cpanic=abort -Copt-level=0 @rs "--emit=llvm-ir=$out/rust-$signed.ll" verification/fixtures/hva-neon-sign.rs
    if ($LASTEXITCODE) { throw "rustc: $LASTEXITCODE" }
    & clang "--target=$target" -ffreestanding -std=c17 -O0 @cc -S -emit-llvm verification/fixtures/hva-neon-sign.c -o "$out/clang-$signed.ll"
    if ($LASTEXITCODE) { throw "clang: $LASTEXITCODE" }
}
Select-String -Path "$out/*.ll" -Pattern '^define .*@(consume|produce)\('
```

分别检查 `consume` 的首个参数和 `produce` 的返回类型／隐藏 `sret` 指针，而不是比较整行 IR 字符串。固定 nightly 在两种端序的有符号混合组均改用指针，而 Clang 两组都直接传值；这是待修复的分歧，不是应长期断言的正确行为。即便将来均为直接传值，仍需用上面的实际运行矩阵检查返回字节和函数指针调用。

`riscv-float-predicates`门禁用独立Clang调用者动态传入f32/f64，验证全部16个LLVM
浮点谓词。RV32/RV64及O0/O2共8份正式混链映像，每份100组输入、1600个谓词检查，
总计12800项实际结果；输入含正负零、无穷、次正规及正负NaN和信号NaN位模式。
有序不等用双向小于的并集，无序谓词用对应有序谓词的补集；两种语义不能共用FEQ取反。
需要PATH／FORGE_LLVM_BIN中的LLVM工具及QEMU_RISCV32／QEMU_RISCV64或对应PATH工具。
通用浮点位模式物化复用有类型私有对象与宽整数拆肢，取目标宽度、对齐和端序，
无需RV32专用栈槽；8／16／32位计算肢的双端序模型分别核对常量和两个重解释方向。

`object-linker-oracle` 要求三份完整链接矩阵：ELF 十八项、COFF 十二项、Mach-O 六项。
独立 ld.lld、lld-link、ld64.lld 生成最终映像，再依据符号地址核对相对／绝对字段、
正负 addend、局部代码锚点和非重定位字节；需要 llvm-objdump，目录也可由
FORGE_LLVM_BIN 指定。ELF 包含真实 32 位／64 位容器及 PowerPC 大端对象，COFF
包含两种地址模型。36 份映像记为 compiled，不声明这些填充字节或真实目标程序已执行。
输入对象、链接映像、工具身份和逐次日志保存在 target/tmp/object-linker-oracle。

`object-writer-atomicity` 要求四项回归，检查函数及整批调试段在晚期编码错误后
序列化字节完全不变，包含前向符号、非空段对齐、局部锚点 addend 溢出、对象类型号
越界及异序隐式回写。修正后必须能以同名重试，不留下失败请求的外部符号或调试段。
逐项函数 API 在私有对象中复用同一发射路径和实际 text 前缀预检；批量内容宜用
消费式 ObjectLayout／write_module，避免逐函数预检复制已有 text。编码能力由实际
目标编码器判断，验证不依赖宿主架构，也不声明夹具机器码已执行。

`relocation-branch-ranges` 要求十项完整字段回归，验证正负编码边界、addend 和 PC
基准调整，以及首次越界或未对齐时的原字节不变；外部大端目标包括 100 位指令。
这些结果证明声明编码范围内的字段语义，不代表超范围分支已经自动扩展或生成跳板。

`abi-variadic-model` 固定十八项独立布局检查，包含正／负游标、8／16／32／64 位
指针、四档游标宽度、两种端序与保存槽宽。`abi-call-registers` 固定两项，检查多个
调用及物理身份不完整的诊断；`abi-spill-edits` 固定五项，涵盖不同物理文件、非同号
存储别名和固定目的 reload。三步也加入 quick 与 audit，独立于工具是否安装。

`audit-memory-native` 在 Windows x86_64 执行 192 次，`memory-effects-qemu` 在
AArch64 和 RISC-V 各执行 192 次；覆盖 O0／O2、分离／部分／完整覆盖、未知偏移、
可观察调用、volatile，以及 8／16／32／64 位原子读取和写入。独立字节运算核对结果，
窄原子还检查相邻字节。单线程执行不证明跨线程内存模型；`audit-memory` 的优化模型
与独立指令编码断言另外约束排序，完整覆盖消除也由模型检查。

`clang-abi-ilp32d` 要求 RV32 基础与变参两份矩阵的 32 项全部实际执行。独立 Clang
选择 ILP32D ABI 和类型 DataLayout，Forge 输出正式 ELF32 对象，经 ld.lld 链接后
在 QEMU RV32 系统客体运行；入口完整采集 a0:a1 返回值。工具通过 FORGE_LLVM_BIN、
QEMU_RISCV32 或 PATH 获取，原始对象、链接映像、工具身份与日志保存在 target/tmp/clang-abi。
固定前缀 1/5/7/9 分别覆盖对齐空洞、寄存器／栈拆分及固定栈参数，随后验证
double 的两整数片段与间接聚合；CFI 核对实际发射 PC、整数列 4 字节及浮点列 8 字节保存。
通用对象事务直接生成帧段，GNU objdump 独立读取每份 forge.o 与 image.elf，
核对 CIE v4、目标地址宽度及完整 FDE 符号范围。工具由 FORGE_OBJDUMP 或 PATH 提供，
原始输出保存在每个案例目录；静态读取帧段不等于调试器在客体运行期间完成栈展开。
这一裸机矩阵不包含 Linux 系统调用、标准库或完整大端 ABI。

`atomic-access-riscv64` 验证自然对齐的四档原子读取／写入在完整 FENCE 之间，
独立核对 opcode、funct3 和零偏移；不足对齐、超宽及未实现的原子操作继续拒绝。
`riscv-cas-contract` 核对 A 扩展查询／发射／编译裁决、120 种最终 LR／SC 序列、
强制 SC 失败后的重试与对象改变，以及独立 Clang 顺序位编码。
`riscv-cas-qemu` 要求 32／64 位强弱 CAS 和全部整数 RMW 在 O0／O2 共 60 次
实际执行，逐字核对旧值、最终对象和相邻哨兵；解释模型不计作客体执行。
RISC-V 启动壳显式选择 rv64 CPU，支持 LP64D 的八个整数或浮点参数寄存器，
超出寄存器通道的输入明确拒绝；`qemu-result` 逐个验证八个不同参数的完整位模式。

`external-callbacks` 将入口和外部提供者分别编译为完整模块，再共同链接到实际执行
地址空间。提供者返回自己的私有函数地址，入口据此间接调用；嵌入宿主指针的用例
仍受 `HostAddressSpace` 限制。独立 Clang 提供者另外核对 ELF 目标、端序、入口和装载
对齐，与完整 Forge 入口产物混排，O0／O2 实际比较多组输入结果；不补造编译签名。
LLVM 和两个 QEMU 都从环境配置或 PATH 发现，缺工具或未执行不能授予通过。

`low-level-jit-safety` 以两项编译负例检查低层映射导出及一次性执行的 unsafe 边界。
`audit-jit-safety` 包含十四项借用与调用边界检查；`audit-jit-values` 完整运行独立
`jit_values` 套件，至少十二项，不按宿主架构筛选。每项通过发行清单生成的静态遍历
检查全部目标机，报告十二个 `Checked` 矩阵；机器提供的独立宿主ABI参照确认兼容后，
五项unsafe调用另报 `Executed` 矩阵。包括未写或部分写入的非Copy输出、
独立指针Option布局及有效可空指针调用；聚合布局从目标TypeStore取得。
只检查交叉目标不能满足实际调用矩阵，两个状态由门禁分别核对。

```text
cargo test -p forge-codegen --features jit --test jit_values
```

同一程序可由 `verification/linux_tests.py` 完整执行。2026-11-18的v150宿主和
v148双Linux批次，在Windows x86_64、Linux x86_64／AArch64各完整12/12，
每环境36个后端检查结果及五个本机调用结果，零过滤、忽略或内部遗漏。
独立终态位于 `target/tmp/a10-guest-permissions/jit-values-native-v150` 和
`target/tmp/a10-guest-permissions/jit-values-linux-v148`；实际客体内核、进程退出和
产物摘要均核对。该范围不包含原生macOS或完整32位／大端系统ABI；CI接线仍需实际运行。

`jit-publication` 要求三项泛型回归，不限制宿主架构。现有 x86、AArch64、RISC-V
后端共用安装、编译后安装和显式事务检查；未解析、重复定义及晚期编码错误均须
保持原函数映射和数据，失败后可重试。便捷函数的构建／编译／链接失败不能消耗
调用序编号，整模块的局部编号也不能进入该序列。便捷编号夹具使用无宿主执行
能力的检查编码器，超范围映射距离以零位移字段隔离；这些字节不执行，真实范围
另由 relocation-branch-ranges 验证。模块路径在同一映射内重试提供者与调用者，
只在后端提供独立宿主能力时执行；交叉目标的链接检查不计为机器码执行。

`audit-plugin` 至少十五项，包含真实 DLL 和独立协议参照；`cross_build` 独立接入
跨平台 `plugin-compatibility`，要求一个完整测试及非零实际执行矩阵，原合计覆盖未减少。
设置 `FORGE_PLUGIN_COMPAT_RUSTC` 为另一编译器路径后，测试要求完整提交哈希不同，
且两端实际 C 宿主相同。2026-11-15 更新后的 stable 1.100.0 与固定
nightly-2026-11-13 完成当前 C26／IR19／计划11 的十五项正式门禁，两个实际提交
不同。独立 DLL 的24组隐藏结果地址边界共96次执行同时通过；此前 Rust1.99.1
记录属于历史版本。这里证明 Windows x86_64 的同进程互操作，其他平台继续验收。

`plugin-frame-contracts` 固定十三项目标、精确签名、结果能力和导出宏测试；
`plugin-server-contracts` 固定八项服务器请求与预算检查。插件独立库测试在 Windows
x86_64 至少十三项，无默认特性测试至少一项；测试所用 JIT 特性由测试依赖显式声明。
这些入口单独纳入 CI，避免只运行真实 DLL 用例遗漏帧或特性隔离回归。

`plugin-library-lifetime` 固定三项真实 DLL 回归，不限制 Windows 的处理器架构。
操作系统查询三种能力释放顺序下的最终卸载，初始化失败要求全 ABI 快照不变；
覆盖元数据截断、初始化错误、非空成功响应和 panic 状态，均须释放所有已创建结果。
初始化 C 回调发布的后端或 ABI 胜者必须由最终提交重新校验并保留。每次夹具独立
保存在 target/tmp/plugin-library-lifetime；这些检查不执行手工协议夹具的填充机器码。

`rustc-configuration-model` 要求九项配置、目标捕获及响应契约检查，
`rustc-configuration` 要求五项真实后端回归。后者检查六档 rustc 等级和 24 组
显式覆盖的实际优化 pass、非法配置在对象交付前失败，以及并发请求中串行／并行
对象一致和独立事件路径；还检查真实 IR/MIR、符号与 DWARF 追踪的 off/on/off，
0/1/2 调度请求、无池回退及多对象／单对象的实际交付与完整函数定义集合。
`trace_knobs` 要求三项守卫，包括前端与 IR 仅在配置入口读取环境。
先执行 rustc-build；配置两步不限制宿主架构，夹具只生成
对象，不依赖 Windows 入口或链接参数，也不计为机器码执行。独占源码、命令、
对象和日志保存在 target/tmp/rustc-configuration；其他宿主的执行结果须各自验证。

每次运行写入独立的 `target/gate/<进程号>-<时间>/` 目录，包括逐步骤日志和
`report.json`；并发及重试不会覆盖前次证据。`--report <路径>` 可另存报告。
`--json` 的 stdout 只包含 JSON，进度和子进程输出写 stderr。

## 配置与验收规则

配置版本为 1。每步包含 id、description、groups、kind 和 command；kind 为
command、test 或 docs。platforms 可按 OS 和可选 arch 限制执行机器，均为开放
字符串；省略表示未限制。未知字段、空子集、重复身份、空命令和非法测试配置
在执行前拒绝。配置属于受信任的仓库代码，命令参数按数组传给进程。
测试步骤还可声明 matrices 名称列表；每个必需矩阵必须提供逐项证据，且至少
一项真实执行。矩阵名称是开放字符串，不由 ISA 枚举或步骤名推导。
明确只验证编译的步骤另声明 compiled_matrices；这些矩阵的每个用例都必须记录
compiled。缺少记录、未完成编译或混入其他结果均失败；同一身份不能同时声明多种
要求，compiled 不能代替必需执行，executed 也不充当仅编译的声明。
资料或源码守卫另声明 checked_matrices，每个用例必须完成实际检查并记录 checked；
该等级既不声明编译产物，也不计为机器码执行。

`asm-provenance` 递归核对本地 parse 语料与 PROVENANCE.md 的双向文件集合、字节数、
行数和 SHA-256；缺缓存交付 unavailable，读取或内容错误交付 failed，全部完成才
记录 checked。它不从本地文件重新生成期望，也不声明上游完整指令支持。
`asm-parse` 和 `asm-encoding` 完成原棘轮比较后交付 checked；刷新棘轮时交付
unavailable。`golden-codegen` 只在编译及原字节基线比较完成后记录 compiled，
FORGE_UPDATE_GOLDEN 更新文件后同样记录 unavailable。更新运行必须另行验证，
不能用新基线在同一次运行里授予通过。

`golden-behavior-native` 与 `golden-behavior-qemu` 复用金标构造器，每后端执行十六个
标量场景，并核对实际被调方的完整字节。`golden-contract-native` 使用独立 LLVM
调用者检查 XMM15 的两半与全部四个 Win64 home 槽；`golden-contract-qemu` 检查
实际 FA0 返回及 LP64D 的十二个浮点保存值，关闭优化与 O2 分别记录执行用例。
这些步骤要求 executed；字节基线的 compiled 不能替代行为或 ABI 义务。

`scalar-float-native` 与 `scalar-float-qemu` 使用运行时整数位模式输入，关闭优化和
O2 分别验证浮点符号操作、min/max、平方根及 f32/f64 转换，每个后端 462 次执行。
符号操作逐位检查安静／信号 NaN 载荷，min/max 检查两个参数顺序及正负零；算术
NaN 只检查其类别，不要求硬件保留载荷。全部用例必须 executed，工具缺失或编译
拒绝不能获得通过。另有合法化模型覆盖 8／16／32／64 位计算肢、大小端及不同
浮点格式；模型解释执行不算原生或 QEMU 机器码执行。

`scalar-rounding-native` 与 `scalar-rounding-qemu` 逐后端执行 896 个取整用例，
验证 floor、ceil、trunc 和确定的就近偶数 round；覆盖中点邻居、精度边界、
整数转换范围、负零、无穷和 NaN。`Fround` 的 LLVM 风格拼写统一为 `roundeven`，
其结果不依赖环境舍入模式。`scalar-rounding-fold` 独立验证常量折叠，包含超出
宿主浮点与整数范围的 f128；结果须与运行时契约相同，不以关闭优化规避问题。

`float-propagation-native` 与 `float-propagation-qemu` 每后端执行 50 个常量链，
分别覆盖关闭优化、常量折叠、SCCP、GVN 和完整 O2。检查普通加乘逐条舍入、
加法后取整及浮点结果位模式；`float-propagation-model` 再核对 f16／f128、
NaN、溢出与跨类型位转换。传播表内的浮点数须已按每条指令的结果类型舍入，
不能把常量池的 IEEE 位模式当作整数数值，也不能携带额外精度跨过指令边界。

`float-remainder-native` 与 `float-remainder-qemu` 每后端执行 448 个 fmod 用例，
分别覆盖关闭优化和 O2，核对余数符号、整除负零、无穷／NaN、次正规数及极大
指数差。期望值来自独立宿主取余，不使用浮点商乘回相减。`float-remainder-fold`
另验证常量折叠及 f128 次正规余数；完整 codegen 库中的模型覆盖六种格式、
四种计算肢及两种端序，包含非字节对齐格式和对象两侧哨兵。

`float-arithmetic-native` 与 `float-arithmetic-qemu` 每后端执行 252 个用例，其中
120 个常量运算分别经过关闭优化、常量折叠、SCCP、GVN 和 O2；另有 132 个
常量位图在关闭优化及 O2 下核对高低字边界、符号扩展和 NaN 载荷。独立宿主
算术核对中点附近乘积、上溢、次正规结果与零的符号。`float-arithmetic-fold`
另检查四种格式的精确常量
Fma，包括微小加数决定中点方向、乘积先溢出后抵消及长有效数；这不代表运行时
Fma 已完成验收。`float-encoding` 穷举五种小格式的位模式并独立核对值，验证
负次正规数、非内建指数范围和无效格式拒绝。固定守卫位不能替代精确加乘，
也不能用最低位指数直接判断长有效数是否下溢。

源码守卫使用共享必需读取器，目录、目录项及文件读取错误使检查失败；只有可能不存在的
模块声明候选可以忽略 NotFound，其他错误继续传播。发行目录守卫拒绝 demo 谱，
不按三后端的固定文件清单拒绝新增实现文件。
`source_guard` 验证生产语法项读取器，早期 `cfg(test)` 声明不能隐藏后续实现；
密集句柄表与 ABI 消费者检查类型和调用，观测开关检查真实查询及消费映射。
注释、提示与被拒绝的旧名称不算有效实现。

`rustc-fnabi-model` 至少执行 5 项目标无关模型，覆盖 Cast 的短尾、混合前缀、
源对象偏移、padding 槽、consecutive 与 InReg 保留。`rustc-fnabi-boundary`
至少执行 2 项 Windows x86_64 实际边界测试，包括 LLVM／Forge 双向定义、
直接／间接调用及整组寄存器压力；这个驱动范围不限制公共类型或后端接入。
真实其他目标执行仍须独立记录，不以模型的指针宽度和端序组合代替。

`abi-inreg-model` 至少执行五项模型，分别验证浮点池、带填充的混合字段、首结果
属性范围、资源条件不消费游标，以及继承和现行规则快照。`abi-inreg-pipeline` 至少
执行两项三后端编译及插件传输测试；在 x86_64 宿主还执行 O0／O2 的自定义浮点
寄存器调用。`abi-inreg-boundaries` 必须完成两项 QEMU 边界，直接和间接调用均
在 AArch64／RISC-V 的 O0／O2 下核对完整结果位模式；缺少工具不能满足门禁。
三项新门禁均无宿主架构名单，具体发行后端的执行证据不代表尚未接入的目标。

`abi-hidden-sret-model` 至少执行九项声明与物理视图模型，覆盖指针宽度与寄存器
容量分离、有序规则、普通／InReg 地址、首中末参数位置、别名冲突、钩子调整和
v11 快照。`abi-hidden-sret-pipeline` 至少执行三项模型、三后端编译及插件帧测试；
x86_64 宿主另行执行 O0／O2 的直接与间接调用。`abi-hidden-sret-boundaries` 必须
完成 AArch64／RISC-V 两个执行矩阵，每个 96 项，逐项检查完整结果与两侧哨兵。
三项门禁均无宿主平台名单；参数位置覆盖使用自定义固定隐藏槽约定。

`abi-hidden-sret-llvm-guests` 要求两项 QEMU 测试，`abi-hidden-sret-llvm-host` 要求
一项 x86_64 原生测试；后者明确限定 Linux／Windows x86_64，约束实际机器码执行
的宿主。四种约定各完成 O0／O2、LLVM→Forge 与 Forge→LLVM 四项，共 16 项
Executed。该旧集合的独立 LLVM 参照消费 `ptr sret(...) inreg`，限定首参数；
源顺序与耗尽参照由下面的独立集合承担。夹具拒绝未映入镜像的 GOT、data 或 bss，工具缺失
直接失败。16 位地址的大小端解释模型与这些系统 ABI 执行分别记录。

`abi-source-sret-model` 至少执行十九项模型，覆盖实际池游标、源参数位置、
起始槽对齐、完整指针容量与耗尽状态、独立固定回退、直接栈输入和无寄存器目标。
`abi-source-sret-wire` 至少执行三项手写 FGPLAN03 字节参照，不以编码器往返代替独立输入。
`abi-source-sret-aarch64-oracle` 执行两项独立手写 AArch64 入口与调用参照，
核对隐藏 x8 地址及首个用户参数；QEMU 缺失必须失败。
`abi-source-sret-stack-pipeline` 验证三个发行后端的栈地址入口、调用与隐式结果编译；
`abi-source-sret-stack-host` 在 Linux／Windows x86_64 执行三项入口与调用测试，
包括跨嵌套调用的地址回送和隐式向量结果。平台约束只描述这些机器码夹具的执行宿主。

`abi-source-sret-llvm-guests` 要求 AArch64／RISC-V 两个 QEMU 矩阵，
`abi-source-sret-llvm-host` 要求 SysV64／Win64 两个原生矩阵。每个矩阵必须完成
六十四项：首／次 LLVM 参数位置、普通／InReg、整数／浮点的单元素与九元素前置形状、
O0／O2 和两个互操作方向，共 256 项 Executed。九元素的 Forge 形参展开或整组分配
由参照声明，与 LLVM 原始聚合边界一致；该夹具选择不进入公共分类引擎。
模型类型检查、LLVM verifier 和只有外层 libtest 成功均不能替代这些逐项执行记录。
audit-plugin 的独立 stable DLL 另覆盖 SourceParameter／直接 Stack、位置 0／1／9、
普通／InReg 与 O0／O2 的 24 组，每组四次，共 96 次；同时检查结果、两侧哨兵、
实际指针布局、完整池耗尽和当前 C26／IR19 身份。更新后的 stable／nightly 已在
root-plugin-upgrade-validation-v3 核对这96次执行；外层十五项测试不能替代逐组记录。

`scalar-bitcast-pipeline` 至少执行两项：窄地址与独立浮点文件的大小端能力模型，
以及三个发行后端的双向转换、Copy、块参数与前向值编译；x86_64 宿主另行执行
全部位模式比较。`scalar-bitcast-boundaries` 要求两个 QEMU 矩阵的每项都实际
执行，覆盖 f32／f64 的独立双向读回、往返和转换后的浮点加法，保留负零、
subnormal、无穷和 NaN 载荷。两项门禁无宿主架构名单，工具缺失直接失败；
模型解释、生成编译和机器码执行分别记录。

`rustc-unsized-boundary` 至少执行一项独立 LLVM／Forge 双向边界，覆盖 O0／O2、
直接及间接调用、切片修改、str、零大小元素、空对象、地址保持、packed 与动态
尾字段、trait 对象大小／对齐和析构。该驱动从宿主工具协议取得文件后缀，
无 OS／ISA 名单；各系统的实际执行仍需各自报告，CI 配置不代替执行证据。

`rustc-debug-locations-model` 执行完整库模型，至少 100 项；覆盖目标宽度与大小端、
存储和函数身份隔离、动态布局、源码常量/碎片、完整函数签名、词法与内联作用域
及范围。签名模型独立解码 DIE，检查有序参数、零大小返回、可变参数尾部、
无存储根函数及不同 owned 集合共享内联参数来源。
动态字段属性另检查初始对象基址、多个失败栈深度及依赖内存读取，失败不得
留下基址或继续执行字段加法；非法运行时对齐由实际 DIE 字节独立求值。
`rustc-debug-locations-gdb` 至少执行七项独立 GCC／GDB／objdump 验证，包括多 CU、
源文件和 O0／O2 不定长参数、动态切片对象、源码常量/碎片与嵌套内联调用链。
objdump 独立检查物理和内联签名、匿名形参、泛型实例、单个源码元组参数及
各调用的参数来源；GDB 核对函数类型和实际泛型/解构值。三个外部工具均为必需，
当前驱动明确使用 Win64。
`dwarf_scopes` 还在 O0/O2 检查捕获闭包、无捕获闭包转函数指针、FnOnce 适配器、
显式 rust-call 元组以及 track_caller 重化实例。元组字段、单变体枚举、带负 tag 的
多变体、具名载荷和指针 niche 由 objdump 与 GDB 共同验证，空变体保留真实身份。
`dwarf_acceptance` 在 O0／O2 下核对七类合法动态对象的完整大小、地址、尾偏移、
元素内容及数组类型；七类场景与七项外层测试数分别记录。
非法运行时对齐的严格探针见 `tests/fixtures/dwarf_dynamic/unavailable.gdb`；
GDB 16.2 的动态字段消费尚未通过，不计入这七类合法场景的通过结论。
独立运行时失效复核可执行 `python verification/gdb_unavailable.py --compiler GCC路径
--debugger GDB路径 --output 新结果目录`；两个工具路径必需，目录拒绝覆盖。
该命令完整检查六种整对象／尾字段查询，保存合法、失效与恢复事件及原始工具状态，
只有整个结果明确不可用才通过。当前 `root-gdb-runtime-unavailable-v3` 六项合法对照
通过，六项失效消费失败，包含读取错误的exit0仍拒绝；生产失效契约继续未验收。
外部工具缺失时测试报告 SKIP，不能满足必需门禁。FORGE_DWARF_TOOLS 可指向
工具目录；Linux／Windows CI 只接入模型，不能据此推断真实调试器执行通过。
完整架构/系统/地址空间矩阵仍待验收；模型与当前驱动的通过不扩大平台支持承诺。
设计依据见 [LLVM、Rust 与 DWARF 参照](../reference/debug-info-design.md)。

根目录 v23 在固定 nightly 上完成 157 项库测试、新 DLL 构建和上述六项原生
验证，无跳过或忽略；232 份产物、夹具与日志已核对 SHA-256 并独立封存。
ABI254、IR45、协议7、参照4 共310项仅按生产源码和旧日志摘要继承，未在该聚焦
批次重跑。此记录不授予完整工作区、跨平台、closure 或全部动态类型验收通过。

最终中文注释、格式化与动态字段失败语义的根目录 v25 复验完成158项库测试、
新DLL构建及六项原生验证，全部通过；232份文件、113588133字节独立封存。
非法虚表字段属性的独立求值通过；2026-11-15 的真实 GDB 探针报错并触发内部
断言，该失效场景仍待完成。成功路径的七类新对象已有独立执行证据。

根目录 v39 完成类型检查、159 项库测试、新 DLL 及七项原生调试测试，全部通过。
七类新场景均在 O0／O2 下真实执行，没有 SKIP 或忽略。非法布局消费和完整目标
继续开放；ABI254、IR45、协议7、参照4 共310项仅按源码和日志摘要继承。

根目录 v53 完成类型检查、159 项库测试、当前 DLL 和七项原生调试测试，全部通过，
已包含上述闭包、函数重化及三类枚举验收。323 份文件、119951356 字节已核对
SHA-256 并独立封存；没有 SKIP 或忽略。310 项基础测试仍按源码及日志摘要继承。
forge-rustc 的 all-targets Clippy 通过；常量、指针投影及双向 LLVM 不定长参数三项
回归已实际执行通过，最终批次按相同 DLL 摘要和仅测试源码的差异核对继承。
最终非法布局 O0/O2 探针仍触发 GDB16.2 内部断言，该场景与完整架构矩阵继续开放。

test 步骤必须是 cargo test，并声明非零 min_tests。执行器追加 libtest 的
`-Z unstable-options --format=json --show-output`，因此需要 nightly。每项
测试的 started／ok／failed／ignored 与 suite 汇总互相核对；timeout 只记录为
仍在执行的提醒，不作为测试结果。套件未结束、
计数不一致、没有任何套件或实际通过数低于 min_tests 都失败。过滤项单独计数，
不能当成已执行项。子进程非零退出始终失败，即使之前部分套件已经通过。

| 步骤状态 | 含义 | 能否使所选门禁通过 |
| --- | --- | --- |
| passed | 命令成功，测试步骤同时满足事件与计数契约 | 是 |
| failed | 构建、启动、输出读取、事件校验或测试失败，以及零执行 | 否 |
| skipped | 显式排除文档，或测试输出保留忽略／缺测记录 | 否 |
| unsupported | 清单未声明当前执行平台 | 否 |

所有选中步骤都必须通过；不存在可选步骤放行。`--no-docs` 保留 skipped 记录，
不能得到完整门禁通过。文档工具不存在、Git 文件清单失败及空清单均失败。文档
清单包括已跟踪和未忽略的新文件，排除 docs/archive，并正确保留带空格的路径。

## 当前证据边界

libtest 成功仅证明测试函数完成。现有部分测试在缺工具时输出 SKIP 后提前返回，
gate 会保留捕获输出中的明确缺测标记，不能把它们当成能力证据。JIT 矩阵现在
使用 forge-test-model 的版本 1 记录，无条件输出 `FORGE-TEST-EVENT` 加 JSON；
三个内置矩阵共用生产入口。状态与含义如下：

| 用例状态 | 证据含义 | 对门禁的影响 |
| --- | --- | --- |
| executed | 已执行且用例断言通过 | 计入矩阵执行数 |
| compiled | 用例明确只验证编译及自身断言 | 可满足 compiled_matrices，不计入执行数 |
| checked | 资料或源码检查已完成 | 可满足 checked_matrices，不计入编译或执行数 |
| unsupported | 编译器明确拒绝支持，或缺所需执行条件／返回通道 | 保留原因，步骤缺测 |
| unavailable | 工具等执行条件缺失，能力未验证 | 保留原因，步骤缺测 |
| failed | 编译、执行或断言失败 | 即使外层 libtest 为 ok 也失败 |

报告保留所属外层测试、矩阵和全部用例；重复用例、重复矩阵、空清单、未知版本、
损坏记录及缺少原因均拒绝。CompileOnly 成功不能满足必需矩阵的执行条件；
缺少 QEMU 显式 unavailable，不能回退本机执行。执行器以开放名称和自身返回
通道范围接入，通道宽度不等于客体指针或计算宽度。

JIT 用例不再维护操作名单，runner 也不拼接 SUPPORTED_OPS、管线操作与额外能力表。
实际编译返回的 `IrError::Unsupported` 记录为 unsupported，保留阶段、函数和诊断；
其他编译错误、链接／绑定错误、执行错误、断言失败及 panic 均为 failed，不解析文本
中的 Unsupported 或缺口标记来改写分类。编译成功仍需实际执行并通过断言才能记为
executed，新增 lowering 或通用合法化实现无需同步另一张矩阵名单。

用例仅声明真实执行条件：嵌入本进程地址需要宿主地址空间；显式 CPU 扩展由宿主
能力或实际执行器确认，仅在 CompileOptions 中请求扩展不能证明环境支持。
扩展名称由后端拥有，无中央登记；CompileOnly 不要求执行环境。模块用例的入口
为无参 i64，窄整数计算须在入口显式扩展，不能依赖返回寄存器恰好同宽。

汇编测试同样由实际适配器与执行器接入，删除 ExecArch 及按名字选择汇编器的
入口，目标布局和代码对齐由调用方提供。`asm-exec` 要求 Windows x64 语料与
两个 QEMU 矩阵全部执行；`asm-exec-qemu` 供 Linux 子集选两套 QEMU 语料，
显式过滤 Windows ABI 用例。`asm-adapter` 验证不同位宽、端序与执行能力独立。
解析／编码必需语料缺失直接失败，每套编码语料都要实际对拍；不能相互抵消缺测。
并行语料扫描的工作线程 panic 同样向上传播，不能以部分结果生成成功报告。

2026-11-11 的 Cargo 回归确认三套解析计数与原基线一致，AArch64 保持
parsed 575／tail_mismatch 27／corpus_only 3116；没有刷新阈值。编码对拍共
1,405 条，执行档 12 个程序全部 executed，其中两个 AArch64 用例实际改变并
恢复 SP／WSP。汇编基础设施 15 项单测通过，补齐此前的运行缺口。

QEMU 返回值现使用独立 UART 二进制记录：8 字节版本头加 8 字节小端返回位模式，
宿主进程退出状态只表示工具成功与否。成功退出且恰好一条有效记录才接纳；空记录、
截断、错误版本、额外数据、非零退出和超时均失败。两套执行器统一为 15 秒超时，
错误路径终止并回收子进程；stderr 读取限 64 KiB，运行时轮询输出长度并有界读取。
每次创建独占临时目录，清理只删除本次已知文件及空目录。

`guest-result-protocol` 用独立子进程验证接收契约和超时回收，`qemu-result` 真正执行
两套 QEMU 的单函数、裸代码调用、浮点参数转整数结果及独立 f64 返回，共 96 次位模式检查。
f64 返回由客体 crt0 读取 AAPCS64 的 d0 或 LP64D 的 fa0，使用 FMOV 位搬运后
复用同一 UART 协议；不执行数值转换，不以整数返回寄存器内容代替浮点结果。
14 种浮点位模式包含正负零、次正规数、边界有限值、无穷及带载荷的安静／信号 NaN。
同一函数把整数返回设为不同值，分别运行两个返回模式，验证通道选择和位模式保真。
这些是当前两个执行器的 f64 能力，不推断任意客体位宽或其他浮点格式支持。

`guest-module-qemu` 借用实际编译的两个完整模块，每套 QEMU 在关闭优化／O2 下各
执行两种模块顺序，共 8 次执行。用例同时验证跨模块函数和数据声明、重复私有名称及
局部编号、4096 字节对象对齐、i24 分配填充、函数／数据指针和循环地址初值。
模块执行与手写 ABI 参照共用镜像布局，后者显式交付裸代码编号；实际产物的实例补丁器
和资源所有者保留至运行结束，不从 ISA 名补造模块能力。
`guest-module-native` 在 Windows x86_64 上用同一源码和两种模块顺序执行 4 次，
通过 NativeExecutor 的完整链接与编译适配器验证函数地址修复，矩阵与全局初值测试
共享此入口。执行器按实际解析地址找回提供者契约，并在调用期间保活全部模块资源。

`native-module` 在 Windows x86_64 验证私有入口、声明入口、两种模块顺序及同名
干扰函数；混合参数、窄整数／指针返回和原参数扩展在关闭优化／O2 下实际执行。
原生产物的实例编码器、Runtime 解析器和资源由完整模块副本保留；错误通道、异构
模块和同名 ABI 改写明确拒绝。适配器用私有模块身份绑定，用户同名导出不会冲突；
只解析到平台地址的声明缺少编译定义，不能作为该执行入口。`module-clone` 检查
完整目标、对象链接表、声明、私有定义与全局初值在原产物销毁后仍保留，代码独立。
非宿主指针宽度和大小端模型仍只完成模型检查，不计为实际机器码执行。

`native-prepared` 要求四项各自命名的实际执行证据。`NativeExecutor::prepare_modules`
一次链接完整模块；`prepare` 按实际提供者的模块身份、函数编号和源码通道缓存适配器。
声明与定义共享，同名私有函数独立。`NativeExecutor::prepare` 提供持久单函数整数入口；
模块准备还可显式选择 f32／f64 参数和返回位模式。句柄保活链接代码、数据、适配器及
实例资源，克隆共享同一会话，独立准备重新初始化数据。每次 unsafe 调用核对参数数量；
调用者仍须保证函数语义及外部地址有效。准备失败不会发布适配器或破坏已有调用。
编译事件、真实补丁计数与 Runtime 查询证明重复调用不重编、不重新链接；资源一直
保留到最后句柄释放。既有跨模块回归也在同一模块排列中复用准备对象，保持原断言。

`jit-vector-hardware` 要求三个原生向量用例各交付实际执行记录：V256 栈槽全宽往返、
V256 活值驱逐及 V512 参数高半区。CPU 与 OS 状态检查独立于生成期开关，缺少 AVX
或 AVX-512F 时记录 unsupported，未执行的闭包不能计为 executed。工作区 Windows
及完整 codegen-lib 同样要求三份各自命名的矩阵；缺失任何一份记录不能由其他用例
代替，外层 libtest 成功或辅助事件文件不能替代证据。
缺少任何所需硬件仍阻止完整支持门禁通过，不声明当前机器能执行 V512。

`abi-signature-execution` 在 Windows x86_64 运行十三项独立 SysV／Win64 签名参照，
宽向量间接栈参数分别在关闭优化与 O2 下双向调用，记录实际 executed；缺少 AVX
记录 unsupported，不能凭其余标量参照通过替代。Windows 工作区同时要求该矩阵。

`arm64-oracle` 要求四份各自命名的 compiled 矩阵，分别验证标量编码、NEON 编码、
向量常量材料化和真实 ELF 对象的 .text、机器类型及反汇编。Windows／macOS 工作区
同时要求四份编译证据。各项声明所需 LLVM 工具：未找到记录 unavailable，版本探测
或后续命令故障、文件操作及对照断言失败记录 failed；全部编译及对照完成才交付
compiled。工具进程运行不等于生成的 AArch64 机器码执行，QEMU 结果仍独立记录。

`qemu-smoke-riscv64` 要求整数常量、f64／f32 参数、加法、减乘及跨函数调用共六份
独立执行证据；加法检查高位回绕，减乘检查完整负数结果。`qemu-smoke-aarch64`
要求十份证据，覆盖大函数栈区、宽常量、控制流、直接调用、栈实参与 NEON 三条回归。
Windows／macOS 工作区与完整 forge-tests-lib 同时要求全部十六份矩阵；其他用例的
成功不能替代缺失记录。共享 report_test 先输出结果再使断言或展开失败，测试自带的
工具探测决定 unavailable；缺工具时不会构造或声称已经编译，不能替代实际执行。

`call-extension-model` 覆盖四种整数寄存器宽度、五种指针宽度、两种端序及直接／间接
调用。两个相同 SSA 实参按各自 signext／zeroext 属性扩展，实际寄存器身份和栈计划
保持不变，指针与间接目标不参与整数扩展；生成顺序、使用表和重复执行的幂等性均检查。

`guest-image-model` 验证五种指针宽度及大小端布局，并检查任意正代码对齐、地址空间
和资源预算边界、入口作用域、契约不匹配及失败时原产物不变。命名入口只接受所属模块
的函数定义或已解析函数声明；数据对象不能作为入口。未交付客体运行时、TLS、弱定义
选择和非默认地址空间提供者时明确拒绝，不查询宿主地址来补足客体引用。
模型不代表相应机器码已实际执行。链接布局先放置只读对象，再按执行器保护粒度分离
可写对象；对象自己的对齐、大小和地址重定位仍按最终布局兑现。

`guest-permissions-qemu` 要求两个裸机客体各完成 80 次真实执行，包括各 32 次只读写入
硬件拒绝。RISC-V 的锁定 PMP 范围约束机器模式；AArch64 的 EL1 身份页表约束只读页。
用例覆盖 O0／O2、交换模块顺序、跨模块指针初值、4 KiB 及 2 MiB 边界，正常读取和
可写对象更新必须同时成功。`FGER` 异常记录保留 mcause／ESR_EL1，区别于 `FGRS`
正常返回；缺记录、超时、构建失败或不相关异常不能满足权限负例。
这些配置用于具体 QEMU virt 执行器，不构成任意客体代码的安全隔离承诺。

`address-symbols` 执行生成编码器与 CodeSink 事务回归，验证函数、全局、命名及运行时
符号的独立身份；地址占位表在发射前交付，嵌套事务共享它，未交付或非法占位不能写入
字节。完整模块暴露的命名函数地址错用全局编号已有真实执行回归。

`single-artifact-model` 检查独立产物的源码签名、目标、参数数量、实例能力和模块引用
边界；客体运行时缺失时拒绝，不查询宿主地址。两个 QEMU 的启动壳用独立标准 ABI
参照检查实际入口计划，同名规则改写寄存器落点不能放行。

`single-artifact-qemu` 实际执行编译器生成的重定位字段及产物自己的补丁器，并直接
观测参数寄存器的 signext／zeroext 高位；内嵌字面量按最终入口地址对齐。
`single-artifact-native` 检查三参数、窄整数、指针、四个浮点参数、浮点返回位模式及
实例运行时资源。本机编译适配函数表达输入／输出转换，链接器核对恢复声明与原产物
的精确契约；Rust 的指针／u64 入口另由 JIT binder 的独立宿主 ABI 参照校验。
矩阵、harness 和性质测试保留完整 CompiledArtifact；执行失败返回 Result。
手写汇编使用显式裸代码通道，没有人工补造的源码签名。

`guest-entry-model` 在启动 QEMU 前拒绝模块入口的错误实参数量、浮点通道、隐藏对象
和变参；最终解析的声明入口也必须符合执行器的独立标准 ABI，同名约定改写不能放行。
`guest-entry-qemu` 在两套客体中实际观察 signext／zeroext 参数高位，覆盖关闭优化和
O2、定义／声明入口及私有同名干扰函数；通过显式混排接口检查编译与汇编的双向调用，
核对实例补丁器的真实字段调用次数及资源保活。启动参数留固定指令空间，高位准备不会
改变已链接函数地址。独立汇编参照不参与源码签名推断。
两套客体另从普通 i64 输入截断出窄实参，经实际编译的直接调用读取完整参数寄存器；
AArch64 同时实际执行间接调用。调用者必须消费扩展计划，不能依靠启动壳已经准备好的
高位掩盖错误。RISC-V 的 ISA-DSL CallIndirect 编译缺口仍开放，未计入实际执行。

`saturation-model` 用大整数数学区间检查四种饱和算术，覆盖 8／16／32／64 位计算肢、
1 至 257 位代表性源整数及大小端；`saturation-exec` 和 `saturation-qemu` 分别选择
三后端或两套 QEMU 的运行时输入、完整结果字节及尾哨兵执行验证。

`scalar-select-model` 用独立大整数期望验证 min/max、环绕 abs 和 freeze 的确定值，
覆盖 4 种计算肢、15 种源位宽及两种端序；空指针判断另行验证五种地址空间宽度。
`scalar-select-exec`／`scalar-select-qemu` 检查实际运行时输入、全部输出字节和尾哨兵，
并传入高位非零地址验证判空，地址仅用于比较。选择与饱和运算共用执行检查框架，
各自的数学期望保持独立；模型通过不算相应布局的原生机器码执行。

`vector-shuffle-model` 校验固定向量两源类型、结果长度、非空掩码、索引范围和
poison 位置，以及文本与二进制读取；布局回归覆盖 16／32／64 位指针和两种端序。
`vector-shuffle-exec` 用运行时输入比较全部结果字节及尾哨兵，覆盖任意源选择、重复、
反序、结果长度变化、整数与浮点位模式、poison，分别执行 off 与 O2。
两套QEMU的定宽与V256矩阵均为必需证据；x86宿主还执行原生用例和有AVX前提的
V256跨半区混洗。原生寄存器档位以ISA声明为准，缺少向量容量时在共享合法化中
按lane拆分，不能用宿主寄存器宽度或架构名字决定IR结果长度。
缺少工具、硬件或任一用例失败会使门禁失败；不将布局模型授予完整32位系统执行。

`vector-scalarize-model`检查目标档位、volatile访问拒绝、SSA/use-list一致性和幂等性。
`vector-scalarize-exec`要求RISC-V完成50次off/O2运行时检查，覆盖循环向量块参数、
动态抽取和插入、packed输入快照、完整输出及尾哨兵、NaN载荷、常量与显式访存端序。
ABI先物化原目标的调用边界，lane拆分随后处理内部值；合法化之后再次核对实际存活值。
volatile／atomic单次向量访问不能被拆成多次访问；整数Vdiv仍须先声明符号语义。
该实现参考[LLVM Scalarizer](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Transforms/Scalar/Scalarizer.cpp)。

这些记录仍由受信任测试代码产生，不是机器码正确性的独立证明。静态谱覆盖统计
不等于编译支持，其他提前返回测试尚未全部迁移；完整支持矩阵仍未验收。通用饱和算术现与
检查算术共享计算肢算法，删除 x86／RISC-V 的固定宽度重复规则；其运行证据仍与
模型验证分别记录，不能将模型执行等同对应目标的原生机器码执行。

根目录、CI、CLI 和 e2e 现共用固定日期渠道，并校验完整 rustc 身份和已装组件。
`readme` 直接执行首页示例；`features` 子集独立构建默认、无默认和 JIT 库产物，
并检查全部测试目标及独立 `jit_rust_abi` 依赖。编译检查不计为机器码实际执行。
CI 的覆盖率、供应链和诊断探针仍采用各自工具；它们不作为 gate 的测试执行数。
本机沙箱内嵌套 Cargo／rustc 返回过 0xc0000142，初次沙箱外重试又遇到
用户临时目录的 LNK1104。使用工作区临时目录在沙箱外运行后，gate 自身的
13 项回归与协议的 2 项测试通过生产门禁；矩阵生产派发另有 4 项实际通过。
2026-11-10 使用已有依赖缓存完成全工作区、全目标、全部特性 Clippy，不能
将静态检查解释为所有平台运行通过。完整支持与 M1–M5 完成状态见
[项目重构方案](../plans/project-audit-redesign-2026-11.md)。

`runtime-lib` 执行完整运行时库测试，涵盖代码映射的所有权、页大小、封存及修改。
Linux 原生 CI 调用同一门禁，配置接入不等于 CI 已执行。Windows 当前源码的正式
门禁62项通过。Linux x86_64完整运行时56项、AArch64与i686完整运行时各52项
均实际执行通过，无忽略或过滤。完整Linux后端旧批次已执行结束：3324项通过、
2失败，QEMU正常退出且没有超时；两项Win64测试的默认C约定假设已修正，新产物
在Linux聚焦复验通过，每项明确过滤3325项。该结果不能替代完整新批次验收。
各架构的完整运行时集合由目标条件决定，不能拿一个平台的测试数代替另一个。

已有静态链接 Linux libtest 程序可交给 `verification/linux_tests.py`：配置、目标、
sysroot、linker及runner均显式指定，使用 `--test NAME=EXECUTABLE` 传入产物。
配置由 `verification/linux_abi.py` 准备，启动内核必须匹配其 `kernels.json` 摘要。
驱动只打包测试程序、显式运行库及普通输入；会核对真实内核身份、每个程序的
退出状态、完整libtest生命周期及捕获输出中的缺测。ELF按文件自身位宽和端序
核对程序表、入口角色与动态依赖。动态测试用 `--runtime GUEST=ELF` 显式声明
加载器、运行库和插件，每条依赖核对消费者的架构；普通夹具仍用 `--input`。
缺少依赖、路径冲突及系统路径覆盖在构建init之前拒绝。init显式启用静态CRT，
不依赖各目标默认链接方式。映像与归档共用
[客体映像契约](../reference/elf-guest-image.md)，支持函数描述符入口、数据运行库
以及同一兼容内核启动不同位宽的静态程序。运行期间两份日志持续写盘，
逐项事件记录实际耗时，用于区分单项慢回归与整个套件累计达到超时。
超时先终止并回收进程，再保留超时及真实退出码；日志前缀不能代替完整套件。
需要实际执行的矩阵由
`--matrix NAME` 指定，每个用例都必须为 `executed`；混合执行和编译也不能满足它。
正式CLI的 `matrices` 使用相同逐项契约，部分执行归类为失败，保留原始逐项结果。
实际失败、非零退出及超时都会生成 `result.json`，保留后续套件、失败测试、
忽略项和矩阵缺测原因；报告生成不改变失败退出码。协议负例由
`linux-tests-contract` 门禁验证；它也检查源 IR 的 HVA 对象清单、逐进程的退出和精确输出，不代替系统执行。请求客体限额时，以原始内核串口为准：每个进程必须先安装限额，随后才允许输出，退出后才记录回收；仅有正确数值但次序颠倒不算受限执行。

实际源 IR 与 Clang 互调使用 `verification/hva_source_linux.py`。先用以下命令取得本轮 `clang_abi` 可执行文件，作为 `--libtest`：

```powershell
cargo test --locked --offline -p forge-tests --test clang_abi --no-run --message-format=json
```

还需指定 `--target`、包含 Clang、链接器及内核运行器的 `--config`、固定 `--rustc`、目标 `--init` 和独立的 `--init-sha256`、新证据目录 `--output`。
分别执行大小端目标；`--tcg-cache-mib` 只限制翻译缓存。每个系统把 60 对对象链接成独立程序，核对启动标记、结果、两个输出流及退出码。
全绿只证明源 IR 与 C 的直接互调，不等同于固定 rustc `FnAbi` 或完整 Linux 生态。

`elf-contract` 核对文件编码和运行库闭包，
`linux-image-contract` 核对路径归属、Linux字节上限和归档载荷。校验使用显式
异常，Python优化模式仍拒绝非法输入。Windows宿主交叉构建应使用Cargo官方的
host-config及target-applies-to-host配置，宿主栈参数不能传给Linux链接器。
同时启用`-Zhost-config`与`-Ztarget-applies-to-host`，配置
`target-applies-to-host=false`，再用`[host]`或具体宿主表传递宿主链接参数；
详见[Cargo官方说明](https://doc.rust-lang.org/cargo/reference/unstable.html#host-config)。
含多个`--config`的命令将这些参数统一放在`build`等子命令之后，避免前侧配置
被子命令后的重复选项覆盖。宿主编译器由nightly切换为stable时也须保留此配置，
验证实际生成器PE的栈预算及成功退出，不能只检查配置文件存在。

客体测试环境用 `--env NAME=VALUE` 显式配置，允许空值和后续等号。
映像将配置保存为 `test-environment.tsv`，init 只配置测试子进程的环境；
变量名、重复项、NUL 和 TSV 分隔符均验证，运行库搜索目录由已验证的 ELF 闭包管理。

Linux 测试可用 `--max-memory-bytes BYTES` 和 `--max-tasks COUNT` 请求 cgroup v2
限额。两项独立可选，必须为非零有限 u64；不配置时保持普通启动路径。
策略进入映像的 `test-resource-limits.tsv`，每个完整测试程序拥有单独的资源组。
init 留在组外，子进程在 exec 和动态库初始化前加入组；fork 后的闭包只调用
POSIX open/write/close，路径在 fork 前分配。内存设置 `memory.max` 和
`memory.oom.group`，可用时禁止 swap；`pids.max` 同时计入进程和线程。
内核控制器缺失、限额读回不符及组加入失败直接失败，不能退化为估算预算。

`result.json` 的 `resourceLimits` 核对每个程序唯一的限额及回收记录，保存
`memory.peak`、OOM 次数、任务拒绝次数和遗留任务数。程序退出后仍有任务时，
init 杀掉整个自有组并回收，验收保留遗留事实并失败。限额约束客体内核记账的
内存及组内任务；受信任测试仍能访问客体 cgroup 文件，不能据此声明任意插件隔离。
客体总内存 `--memory` 还须容纳内核和映像解包，两类预算分别配置。

独立负例源码是 `verification/fixtures/linux_resource_limits.rs`：用同一目标的
sysroot 和 linker 分别通过 `rustc --test` 构建 libtest 程序、普通 `rustc` 构建
压力 helper，再传入 `--test resource-limits=EXECUTABLE` 和
`--runtime resource-probe=HELPER`。同时显式传入
`--env FORGE_RESOURCE_PROBE=/resource-probe`、
`--env FORGE_RESOURCE_MEMORY_BYTES=BYTES`、`--env FORGE_RESOURCE_TASKS=COUNT`；
两项数值应与限额相同。三项完整测试分别验证启动前生效、额外线程被内核拒绝及
容量恢复、独立兄弟组 OOM 终止压力子进程后父测试继续。客体页大小从系统取得；
OOM 以 SIGKILL 和内核计数增加共同证明，不要求计数恰好等于一。

实现依据为 [Linux cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html)
及 [Rust CommandExt::pre_exec](https://doc.rust-lang.org/std/os/unix/process/trait.CommandExt.html#tymethod.pre_exec)。
本轮固定上游资料和 SHA-256 保存于 `target/evidence/cgroup-reference-20261119/`。

测试映像现在直接流式写入确定性的 `initramfs.cpio.gz`，不落地未压缩中间文件。
gzip 头不包含生成时间或输出文件名；newc 对齐仍按解压后的字节偏移计算。
压缩等级 1 在本轮 294,155,464 字节映像上耗时 0.94 秒，输出 90,913,036 字节，
长度减少 69.1%；等级 9 耗时 8.61 秒、输出 60,753,374 字节。两份完整解压摘要相同。
该测量只说明映像生成和存储开销，完整执行器负载仍分别记录真实耗时。
格式依据见 [Linux initramfs buffer format](https://docs.kernel.org/driver-api/early-userspace/buffer-format.html)。
生命周期测试可用 `FORGE_PLUGIN_LIFETIME_FIXTURE` 指向显式入镜像的预构建插件，
每例复制到独立临时目录，客体无需安装编译器；宿主普通门禁仍用当前 rustc 构建夹具。
`plugin-library-lifetime` 查询系统加载器并立即归还临时查询引用，验证最终资源拥有者
决定卸载、失败初始化回收及冲突后重试。`jit-host-symbols` 另验证默认搜索和真实系统
函数调用，两项门禁均不限制宿主架构，并在 Linux、Windows、macOS CI 中显式调用。
原生 macOS 与远程 CI 是否完成，仍须以对应平台实际执行报告判定。

代码映射参考
[Cranelift内存发布](https://github.com/bytecodealliance/wasmtime/tree/main/cranelift/jit/src/memory)
及[Wasmtime指令同步库](https://docs.rs/wasmtime-jit-icache-coherence/34.0.2)。
上游34.0.2的Linux AArch64缓存路径依赖页保护切换；流水线同步必须在它之后。
该依赖不构成全部Unix架构已验收的声明。

宽整数发射器参考
[Cranelift指令布局](https://github.com/bytecodealliance/wasmtime/blob/main/cranelift/codegen/src/ir/layout.rs)
按稳定指令句柄维护顺序的做法，按锚点收集新增指令，每轮一次重建块顺序。
使用关系即时登记，提前返回也保留已生成指令；使用链验证以密集操作数索引双向
核对，拒绝重复、陈旧及越界记录。当前Windows完整IR库284项、全部拆肢回归42项
及两库Clippy通过，2049位乘法回归耗时由4.04秒降至1.17秒。该测量不替代完整
Linux后端和三份必需向量矩阵的系统执行，新源码须重新构建后验收。

模型解释器共用IR的密集SSA句柄容器，保留未定义值报错及入边参数同时赋值，
对象内存仍按实际稀疏地址和独立字节期望核对。原完整Linux复验在3070项后端
测试通过后主动结束，已保留输出及退出状态，不能计为完整通过；解释器改造后
全部42项拆肢回归再次通过，本机耗时由290秒降到176秒，1024位除法由115秒
降到67秒。全部用例、位宽、端序和独立期望不变。随后完整Linux后端耗时
5338.385189296秒，慢矩阵均执行结束，结果为3324项通过、2项Win64测试失败；
修正后的聚焦执行及完整门禁状态见下文。

2026-11-15此前的主仓库正式CLI验证完成四步：`gate-contract`、
`linux-tests-contract`和`runtime-lib`通过，`codegen-lib`失败。Windows完整IR
284项及后端普通测试3325项均通过，两库lib／tests／all-features Clippy
使用`-D warnings`通过。V256栈槽往返和活值驱逐两份矩阵均实际执行；V512参数
矩阵明确报告`unsupported`，本机CPU及OS状态检测为AVX／AVX2可用、AVX-512F
不可用。显式请求AVX-512F时，QEMU TCG也报告不支持该特性。生成期开关和普通
测试通过均不能补足实际EVEX执行，正式报告保持失败及退出码1。`codegen-lib`
的Linux平台排除尚未解除，配置接入不构成GitHub CI已经运行的证据。

真实i686 IR完整284项通过，受检产物为ELF32／i386，64位Linux内核与init只负责
启动32位进程。压缩段夹具保留线格式u64的4 GiB声明，32位长度转换拒绝和64位
段上限拒绝均核对同一字段偏移。字符串枚举布局依据
[Rust官方带数据枚举布局](https://doc.rust-lang.org/reference/type-layout.html#primitive-representation-of-enums-with-fields)
计算各带tag的C变体布局，再取联合体尺寸和对齐。该验证不依赖宿主固定8字节对齐，
真实32位IR与运行时执行也不代表已有完整32位发行后端。

代码发布另在真实i686及AArch64客体中使用独立Clang20.1.8生成的无重定位函数。
四个在线CPU各固定一个持久线程，16轮修改原入口，每线程每轮调用1024次，
每平台65536次跨线程调用通过；直接编译主仓库生产模块，未复制生产实现。
屏障保证改码与执行不重叠，该证据覆盖修改后发布和跨线程可见性，未验收同时
写入与执行的代码。源码、产物、日志和失败记录的阶段封存见项目重构方案。

真实大端验证现补入PowerPC64：固定nightly官方musl组件按渠道摘要取得，
Debian PowerPC64内核按官方Release、Packages及二进制包清单逐层核对摘要。
实际Linux7.3.3+deb14-powerpc64中，完整IR284项及运行时52项通过，受检程序和
init均为ELF64／大端／EM_PPC64。修改后的通用执行器另外复验真实i686 IR284项、
运行时52项及x86_64运行时56项；32位init也实际执行。`linux-tests-contract`
正式门禁四项通过，全部完整集合零忽略及过滤。

PowerPC64另以独立Zig0.16.0 C编译器生成无重定位42／99函数，直接编译主仓库
映射模块；四个固定CPU的持久线程完成16轮原入口改码、每平台65536次调用，
外层10项通过。该证据来自QEMU Linux，不能代替实体机器缓存行为或完整大端
发行ISA／ABI／rustc链路；GDB非法布局消费、V512及完整支持目标仍未验收。

当前报告契约的六项协议回归和正式 `gate-contract`／`linux-tests-contract`
均通过；真实CLI夹具验证 `executed` 与 `compiled`／`unsupported` 混合仍失败，
受影响CLI的all-features Clippy以 `-D warnings` 通过。真实Linux负例保留前一
套件的失败及忽略，并继续保存完整运行时56项成功；驱动exit1，QEMU正常关机。
新版驱动另复验i686完整IR284／运行时52及PowerPC64大端运行时52／IR284，
均零失败、忽略或过滤。

当前完整Linux新批次 `root-linux-backend-events-v1` 已结束，运行时56项及后端
3326项全部通过，后端耗时5578.339秒，零失败、忽略及过滤；QEMU正常关机，
exit0且未超时，1876份输入无摘要漂移。两份V256矩阵均executed，V512矩阵
因缺AVX-512F仍unsupported，驱动exit1；普通集合通过不构成完整后端门禁通过。
`root-linux-backend-evidence-v1` 按摘要保全当前源码、日志、两份测试程序及内核，
原失败结果保持。Linux平台排除和完整支持目标继续开放。

统一映像CLI的当前复验为 `root-linux-plugin-cli-v1` 插件5项、
`root-linux-image-i686-v1` IR284项／运行时52项及
`root-linux-image-powerpc64-v1` 大端运行时52项／IR284项，均完整通过。
插件测试实际覆盖发布协议、产物生命周期、加载失败后的注册表恢复、重复加载
以及四线程编译32份机器码结果；该历史批次的宿主与插件编译器提交相同。
跨提交Linux验收见文末共享调用契约；插件内部线程硬资源上限仍开放。
`root-linux-image-gates-v1` 正式gate-contract、linux-tests-contract、elf-contract、
linux-image-contract四步通过，CLI all-features Clippy以 `-D warnings` 通过。

插件资源复验 `root-linux-plugin-resources-exec-v3` 使用主仓库的
`verification/fixtures/linux_plugin.rs`，预构建插件启用 `resource-tests`，
再由上述统一CLI打包显式运行库并执行。七项全部通过，驱动exit0、QEMU未超时，
源码摘要无漂移；大模块额度1／2下各16个请求实际执行正确机器码，线程基线2、
采样峰值7，结束后回到基线。原生调用以测试门闩同步取消，确认额度保留到返回，
排队取消不进入插件；随后恢复全部1024个结果槽并实际执行恢复请求。
`root-plugin-resources-evaluation-v2` 和 `root-plugin-resources-evidence-v1`
保留完整验收与源码证据。该批提供有限线程采样及取消回收证据，硬内存／线程上限、
完整架构矩阵仍待验收；Linux跨提交终态见文末，构建及控制契约见
[插件协议](../reference/plugin-protocol.md#验证入口)。

标准库契约位于 `verification/fixtures/stdlib.rs`，同一源码分别经 Forge 和 LLVM
编译，链接当前固定工具链的官方标准库，再交给 `verification/linux_tests.py`
执行完整集合。11项覆盖分配与格式化、集合、宽整数、动态派发与排序、析构、
中文文件路径、同步线程、线程 TLS、回环 TCP 和子进程输出／管道。标准库由 LLVM
提供，不能把用户契约编译成功当成 Forge 已经能编译整个标准库或完整第三方生态。

2026-11-15原批次 `root-linux-stdlib-build-v1` 已终结：Forge exit1，LLVM exit0，
冻结源码、DLL和驱动无摘要漂移。Forge保留25条实际诊断，涉及SIMD内建、
`catch_unwind`、`raw_eq`、错误的广播寄存器选择及字节比较循环的支配关系。
LLVM对照 `root-linux-stdlib-llvm-exec-v1` 在真实Linux完整11项通过，无忽略或过滤。

主仓库字节比较改用显式目标 C `memcmp` 边界，长度为目标usize、结果为目标C int，
并与 `raw_eq` 共用；零尺寸对象不读取地址。`panic=abort` 的 `catch_unwind`
通过真实回调FnAbi调用，展开策略仍明确拒绝。Rust分配器桥接按rustc的方法表和
目标布局独立生成，Windows裸堆及动态TLS由平台运行时提供。独立LLVM保护页回归
`memory_intrinsics` 在O0／O2通过，检查页尾1–32字节、三字节对象、禁止访问页上的
零尺寸对象和真实函数指针回调，证据为 `root-memory-intrinsics-regressions-v1`。

客体init的rtnetlink回环配置以固定Linux UAPI和iproute2为参照，四目标C布局检查
通过；实际复验 `root-loopback-i686-exec-v1` 和 `root-loopback-powerpc64-exec-v1`
各完整IR284／运行时52项通过。具体协议及证据范围见
[客体映像](../reference/elf-guest-image.md)。Forge完整标准库、TLS互操作、剩余SIMD、
完整优化及第三方生态矩阵继续开放。

Windows原运行时三组回归 `root-memory-runtime-regressions-v6` 完整通过：链接所有权
2项、内存函数1项、TLS并发／fiber／失败与退出回收2项。staticlib的独立LLVM驱动
按实际MSVC符号表补齐libcmt／libvcruntime／libucrt闭包，提供新版core对象引用的
CRT标记。Clippy覆盖库及四组相关集成测试，`-Dwarnings`通过；首次满盘失败保留。

Linux分配器聚焦源码为 `verification/fixtures/allocator.rs`，保留256字节对齐Box
及Vec扩容契约。`root-linux-allocator-build-v1` 完成代码及运行时对象生成，默认PIE
链接因绝对重定位失败；v2显式静态重定位被现有CODEGEN_OPTS守卫拒绝。
`root-linux-allocator-link-v1` 按rustc实际静态库和官方musl CRT闭包独立链接原对象，
仍因代码引用Windows `__chkstk` 失败。该探针尚未执行，不能计为Linux分配器或
完整标准库通过；PIC／PIE、选项契约和目标栈探测仍需统一处理。

后续 `root-stack-probe-rustc-validation-v1` 已重建主仓库后端，生成571968字节的
真实高对齐分配器 ELF 对象；独立 LLVM 符号及重定位表确认没有 `__chkstk` 或旧
Forge 栈探测入口。ISA 内联程序与辅助调用显式分开，x86 内联逐页读取覆盖 JIT 和
对象输出；32项聚焦回归及两库相关Clippy通过，含16位地址／40位大端分支位段。
对象仍有代码绝对重定位，默认PIE及显式静态选项契约未完成，尚无Linux分配器
执行验收；该批对象检查不替代完整标准库及生态矩阵。

当前通用链接会话门禁为 `jit-link-session`，宿主执行
`cargo run -p cargo-forge -- gate --step jit-link-session --step jit-link-contracts --step jit-publication`。
七项通用行为保留原测试名，Windows另验平台导入；三个系统CI共用完整套件，目标机取自
发行清单，Checked和实际Executed分别核对。`jit-session-native-v3` 与
`jit-session-linux-current` 分别保留本轮Windows和双Linux终态；双Linux共36项全通过。
原失败日志及归档映像索引保留，其他平台完整支持继续开放。

全指令编码复核可以显式设置 `FORGE_ENCODING_REPORT` 为新的输出文件，再运行
`cargo test -p forge-codegen --lib isa_roundtrip_guard -- --nocapture`，导出ISA、样本名和字节。
该入口不修改快照且禁止覆盖已有证据。编码变化先与已验收归档逐件比较，再用独立工具
核对新增或修改字节；本轮原计数及指纹精确重现、5105份共有样本不变、80份新编码全部
通过LLVM核对后才更新pins。测试二进制嵌入快照，更新pins后必须重建，不能复用旧程序。
RV32投影排除九条RV64双字原子，七项投影回归和独立LLVM准入对照通过，仍不代表系统ABI执行。

最近一次生产DLL消费记录为 `jit-session-native-v3`，其SHA256为
`9c46757619b65d24138048f7082c28fd4635ace2b7ff0fa2b2e98caa76ff91ac`，
FMA及静态指针／弱ODR跨CGU的独立LLVM消费者已在O0／O2通过。
格式、Clippy或旧DLL存在不能替代重建和当前消费证据。

ISA 宿主构建脚本通过 `pregenerate_host(&["tests/isa/declarations"])` 只跟踪独立声明
目录及谱的全部 include 来源，普通测试各自引入声明文件。新增声明自动发现，宏参数
只维护一次；生成物与注册表内容相同时保留时间戳，旧修改时间 probe 已删除。
真实对照记录在 `target/tmp/a10-guest-permissions/build-cache-after-current/result.json`：
同一测试保存从92.45秒降至3.12秒，仅测试程序重编，热构建0.77秒全部fresh。
76份生成文件的字节和时间戳均未变，136项回归、全目标全特性Clippy及20成员格式通过。
完整宏接入见 [ISA 宿主接入](../reference/isa-dsl.md)。

跨构建插件通过 `FORGE_PLUGIN_COMPAT_RUSTC` 选择另一份真实编译器，再运行
`cargo run -p cargo-forge -- gate --step plugin-compatibility`；完整提交必须不同。
主仓库共享134次调用契约同时用于本机与预构建Linux客体，客体入口为
`verification/fixtures/linux_plugin_compatibility.rs`，映像驱动显式提供插件库路径。
`plugin-compatibility-current-v8` 及 `plugin-compatibility-linux-v3` 保留Windows和真实
Linux x86_64／AArch64共402次调用、独立摘要核对及零遗漏终态；正式门禁要求非零Executed。
原AArch64回显及编码字段假设失败保留，测试现按目标完整计划和真实重定位字段验证。
构建缓存持续复用，完整支持范围和尚未验收的平台仍以审查方案为准。

完整生态入口为 `python verification/stdlib.py`，默认对照O0／O2、打开溢出检查，固定工具链
标准库和宿主构建工具由LLVM提供，所有目标Rust依赖与程序由Forge生成。Cargo原生分离
host／target配置，目标、跨目标runner和工具均显式指定。后端按内容摘要固定加载路径，
防止Cargo复用同路径旧DLL生成的依赖；每轮原始日志和完整有序输出保留在
`target/stdlib-programs/run-*`。Windows16依赖O0／O2已在对应冻结基线接受；其他目标仍分别验收。

每个生态夹具通过 Cargo manifest 的 `[package.metadata.forge-verification]` 声明
`stdout` 和 `stderr` 两个 UTF-8 字符串。验证器按原始字节检查两个流，包括顺序和末尾换行；
两种实现输出相同但共同截断也不算通过。成功的自定义 runner 只能转发客体输出；
Linux runner 自身的进度保存在对应执行目录的 `runner-progress.log`。
每个标为 O0／O2 的结果，还须核对 Cargo 实际交付的根程序与目标编译单元的 profile；
夹具按包覆盖优化级别、导致某个目标库实际使用其他档位时，即使程序输出正确也不能计入该档。
宿主构建脚本及过程宏不受这个目标档位约束，复用的目标缓存产物仍须核验。

跨目标可以用`--sysroot`、`--linker`和重复的`--link-arg=VALUE`交付目标编译环境。
这组参数只作用于目标程序与依赖，宿主过程宏仍使用固定宿主LLVM配置。
链接参数按独立数组项传输，包含空格的路径也不交给shell解释。
完整Linux程序可使用`--runner python -B verification/linux_program.py ... --program {executable}`：
GNU准备器的`config.json`提供运行库，`--config`指定已核验内核配置，目标triple选择唯一profile。
程序和libtest共用Linux映像启动与回收入口；init分别转发stdout／stderr的字节块，
逐流偏移和最终长度必须完整匹配。原始串口、程序输出、ELF闭包和内核摘要均保留，
缺失输出或客体退出失败不能由QEMU退出零掩盖。

多CGU回归 `rustc-cgu-debug` 使用真实rustc分区、GNU对象读取器与LLVM调用者；检查同名内部
副本各自的DWARF，并实际执行OnceLock首次初始化／缓存与系统错误转换。模型回归独立
解码8–64位、双端序的不同帧与源码范围。外部读取器来自FORGE_OBJDUMP或PATH；缺失工具
属于未执行，不能作为通过证据。
