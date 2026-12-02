# 调试信息模型的上游参照

2026-11-14：生产实现在仓库根目录维护。历史 `target/forge-integration-v1`
仅保留已有验证证据，后续源码修改、编译和验收使用根目录。

## 类型、变量与作用域

LLVM 的 [Source Level Debugging](https://llvm.org/docs/SourceLevelDebugging.html)
将源码变量、值或地址表达式、指令位置分开建模。位置持有词法作用域，
内联位置保留调用链。优化后无法可靠恢复的值应显示为不可用，不能报告
一个从未存在的源码状态。本项目分别使用 owned 类型集合、源码变量、
存储根与 `ScopeTree` 表达这些事实；机器行记录显式传递 scope，缺失位置
清空范围归属，类型显示名称不参与身份判定。

复合变量的源码类型及字段偏移来自 MIR `VarDebugInfoFragment`，值的传输表示
来自优化后的存储根。官方 `rustc_codegen_ssa/src/mir/debuginfo.rs` 的
`compute_per_local_var_debug_info` 同样分别处理这两种事实。GVN 消除共享重借用时，
`&T` 字段可以由 `&mut T` 参数的同一指针位模式承载，不能用类型编号相等拒绝。
Forge 保留原字段类型，并核对完整字节长度、标量类别、指针地址空间、标量对
偏移和固定范围；不同传输表示、越界、重叠及外部类型根仍拒绝发布。

LLVM 的 [Language Reference](https://llvm.org/docs/LangRef.html#disubroutinetype)
把子程序类型的返回类型与声明顺序参数组成完整签名，空返回类型表示 void。
本项目 `FunctionSignature` 保留类型编号、返回类型和可变参数标志；
函数项、函数指针、物理函数和内联来源采用同一份签名。DWARF 子程序类型和
子程序声明包含有序 formal parameter，可变参数尾部使用 unspecified parameters，
函数指针引用子程序类型。单元返回表示 void，其他零大小返回仍有类型。

安装的 Rust 编译器源码
`compiler/rustc_codegen_llvm/src/debuginfo/metadata.rs` 中
`build_subroutine_type_di_node` 从单态化 `Ty::fn_sig` 取得签名，消除晚绑定
区域后收集返回值与参数，再建立指针类型。本项目采集器采用同一语义入口，
在进入字段或签名前 intern 类型，以保留递归引用并避免通过名称解析类型。
函数签名引用与指针引用均不属于按值包含关系，不应被判为非法按值循环。

物理函数的参数来自单态化 MIR `args_iter`，保留源码元组参数及未命名参数，
不使用 ABI 展开槽。内联函数先解析实际 callee instance，再实例化其 MIR 的
参数和结果类型；FnAbi 仅提供可变参数标志。安装的官方
`rustc_codegen_ssa/src/mir/debuginfo.rs` 同样先实例化内联 callee，
`rustc_mir_build/src/builder/mod.rs` 区分参数本体与解构绑定的 argument index。
签名类型扩展 owned 类型图，但不制造存储根；没有参数存储或源码变量的函数
仍能发射完整签名。

物理函数的 formal parameter 按源码序号绑定名称和位置。缺失或优化掉的参数
保留类型声明，不能伪造位置；解构变量及多个别名保留各自词法变量身份。
内联 abstract origin 持有完整签名和唯一的有序参数声明，每个调用实例的参数
按序引用对应声明的 abstract origin。整个 CU 按单态化链接符号共享来源，
共享前按确定顺序重编号并比较完整可达类型图，支持递归引用和不同局部编号；
同名但语义不同的类型不能被误判为同一签名。

根目录 v23 的独立 DIE 解码检查返回类型、参数顺序、void 与非单元零大小返回、
可变参数尾部、无存储根函数，以及跨 owned 集合的内联来源共享。模型覆盖
8 至 64 位目标地址与大小端。实际 O0/O2 对象另由 GNU objdump 检查完整声明
及参数来源；GDB 验证未命名参数的函数类型、两种泛型实例的值与位宽、元组
解构变量。这些结果不代替 closure、rust-call shim 或其他平台的专属执行验收。

2026-11-15 的根目录 v53 验证两个闭包源码体、两个 FnOnce 适配器和显式
`extern "rust-call"` 实现的独立签名检查。闭包体保留环境及两个源码参数；适配器
与显式实现保留一个完整源码元组，缺失存储不伪造位置。O0/O2 的 GDB 检查捕获值、
两种闭包转换及实际参数。函数项重化采用官方 SSA 后端的 `Instance::resolve_for_fn_ptr`，
闭包转换采用 `Instance::resolve_closure`；统一函数地址入口登记代码依赖，保留
`#[track_caller]` 重化实例，不将零大小函数项或闭包当作可加载的指针。

元组、元组结构体与元组变体按官方 `tuple_field_name` 使用 `__0`、`__1` 等字段名。
原生枚举表示参照官方 `metadata/enums/native.rs`：`DW_TAG_variant_part` 持有判别
成员，每个 variant 只有一个具名载荷成员，引用枚举内部的独立结构类型；载荷使用
枚举的完整大小和对齐，源码字段偏移仍相对原对象。v53 的 objdump 与 GDB 同时验证
单变体、带负判别值的直接 tag、具名载荷和指针 niche，覆盖空变体及实际字段读取。
这些结果仅记录本机 Win64 消费，不替代其他系统或架构的执行。四份已读取官方源码
及摘要位于 `target/tmp/a10-guest-permissions/rustc-callable-enum-reference-v1`；另从官方
GitHub 固定提交读取原生枚举实现，HTTP200 的文件与安装源码 SHA-256 完全一致。

## 范围、值和目标契约

[DWARF 5](https://dwarfstd.org/doc/DWARF5.pdf) 提供词法块、内联子程序、
abstract origin、范围列表和组合值表达式。本项目使用 `.debug_rnglists`
记录不连续机器范围；变量由真实 scope 持有，死作用域保留空范围，
内联实例引用按单态化链接身份创建的 abstract origin。

符号指针值用可重定位地址表达式与 stack value 表示，原始常量字节只描述
非地址部分。源碎片组合先验证类型、字段偏移、范围和重叠，再扁平化为
DWARF pieces；未知片段明确不可用。

Rust 的 MIR 优化会将删除的借用保留为 `StmtDebugInfo::AssignRef`，
无法保持来源时使用 `InvalidAssign`。安装的官方编译器源码
`rustc_codegen_ssa/src/mir/debuginfo.rs::codegen_stmt_debuginfo` 消费这些记录，
有地址时发布值，否则发布 poison。生产采集器采用同一入口，使用必然性
数据流分析检查作用域内的全部路径、重新赋值与存活边界；被借用对象的
Move、Drop 与存储重用都会终止原地址描述。地址值保持原
指针类型与函数所有权，使用被借用对象的地址加 `DW_OP_stack_value` 表达；
宽指针按真实布局组合数据地址与 metadata，嵌入源碎片时直接扁平化 pieces。
借用投影可以在开头读取一次稳定描述符，随后只做固定字段、常量索引或子切片
投影；描述符重赋值、Move、存储失效和槽地址逃逸会终止或拒绝恢复。
嵌套指针读取和动态索引仍需要独立的程序位置值范围，不能发布作用域级地址描述。

MIR `ConstantIndex` 的 `min_length` 与尾端从一开始的索引语义完整保留；
`Subslice` 检查首尾边界及固定数组结果的精确元素数，减法发生在边界验证之后。
空区间合法，零大小元素仍按真实元素数校验。地址、metadata、算术和内存读取
共用表达式约束，任一子约束失败都会清理当前表达式的全部操作数并退出，
不继续执行依赖读取；无符号比较覆盖目标载体的完整范围。

`DW_OP_stack_value` 放在成功路径末尾，失败路径越过它。窄指针与宽指针统一
使用片段，动态失败以空片段表示不可用；不能将空栈直接交给单值求值结果。
独立字节码求值与真实 GDB 同时检查成功、失败及片段后续处理。根目录 v18 的
O0/O2 夹具导出实际 MIR，检查首尾索引、嵌套子切片、空内部切片及固定数组
子区间，并将实际描述符长度改为低于最小要求，验证首尾引用不可用及恢复行为。

动态 `DW_AT_data_member_location` 求值时已有对象基址在栈上。字段偏移、成功
路径的基址加法与失败出口由同一编码器处理；失败必须同时清除初始基址，并
跳过后续加法与依赖内存读取，不能在编码完成后追加运算。根目录 v24 的新增
回归先复现旧实现的栈下溢，再独立验证修正后的大小端及8至64位表达式；
实际 DIE 中的非法动态对齐返回不可用，合法偏移保留原值。独立属性的失败路径
交付零长度空片段，成功仍交付普通栈值；组合源码片段由外层提供实际位数。
完整源码位置还依赖完整对象大小与有效对齐，失效后不交付对象地址或继续读取依赖。
变量与字段位置已经提供对象地址，类型不再重复发射 `DW_AT_data_location`；类型
只描述布局和当前对象的 metadata，实际 DIE 回归检查所有类型均无该重复属性。

2026-11-15 的真实非法虚表探针确认消费端缺口：GDB 16.2 对不可用动态字段位置
报错；源码位置提前交付空片段后，访问未解析动态字段又触发内部断言。完整对象
显示也未达到明确不可用的契约。`tests/fixtures/dwarf_dynamic/unavailable.gdb`
保留严格探针，此项仍未验收。没有用零大小、零偏移或成功退出替代正确失效语义。
删除重复地址属性后，v40 及最终 v53 的 O0/O2 严格探针仍退出3，断言改为
`m_loc_kind == FIELD_LOC_KIND_BITPOS`；这改变了失败证据，没有解决消费端缺口。
Linux ABI 修复后的 v6 重新通过五 targets 七项原生调试回归；v7 在当前新夹具上
重跑 O0/O2 严格探针，仍均退出3并触发相同断言。旧 v53 封存产物保留为历史证据，
当前实现的结论以 v7 记录为准。

上游 GDB 的 `dwarf2/expr.c` 使用空片段表示不可用，但普通内存结果会先调用
`value_at_lazy` 解析动态类型；`gdbtypes.c::resolve_dynamic_field` 要求动态字段
成功转换为静态位置。`value.c::primitive_field` 又要求动态 data location 已解析。
这些不同消费入口不能仅靠独立表达式求值通过来证明兼容。读取源码和摘要位于
`target/tmp/a10-guest-permissions/gdb-dynamic-property-reference-v1`。

另以 GNU 汇编和 C 构造独立 DWARF5 消费矩阵，不使用 Forge 或 rustc：静态／动态
大小与静态／动态字段位置交叉，再分别交付空位置、零长度空片段和八字节空片段，
共十二项。每项先检查合法对象的 prefix=11、tail=29、sizeof=8；动态属性从实际
内存读取大小8及字段偏移4，不允许常量折叠代替运行时属性。全部合法对照通过，
不可用矩阵六项通过、六项失败。静态空位置均正确不可用；空片段进入组合值路径，
动态字段未解析时触发内部断言，动态大小另出现读取越界或 synthetic pointer 越界。
证据位于 `target/tmp/a10-guest-permissions/gdb-dynamic-unavailable-matrix-v1/result.json`。
这个独立实验确认 GDB 的消费缺口，生产端失效契约和严格探针仍保持，不能计为解决。

`verification/gdb_unavailable.py` 将消费探针放入主仓库，显式接收独立C编译器、
调试器及输出目录。`fixtures/dwarf_unavailable.S` 用工具链提供的地址载体和目标端序
生成同一DWARF5模型，真实内存提供大小与字段偏移；运行时开关撤销位置，再恢复。
整对象和尾字段各检查空栈、零长度空片段及八字节空片段，共六项；查询必须完整显示
明确不可用，读取错误、部分字段失效或单独exit0均不能通过。超时只终止本次工具
原句柄并等待退出，命令、PID、输出与状态完整保存。

`root-gdb-runtime-unavailable-v3` 六项合法对照均通过，六项运行时不可用消费均失败。
空栈报栈位置求值错误；零长度片段整对象显示包含读取越界，虽然exit0及恢复检查
通过，验收仍失败；尾字段触发内部断言并超时回收。八字节片段触发synthetic pointer
越界。该探针独立于Forge，不证明生产非法布局已解决，严格生产探针仍保留。
`root-gdb-unavailable-object-evaluation-v1` 按相同源码摘要复核i686、AArch64、
PowerPC及PowerPC64四份对象，覆盖32／64位和大小端；使用独立Clang或Zig构建并由
LLVM读对象头。这些是对象构建证据，未在四个目标上运行GDB。

七类合法动态对象使用主仓库 `dwarf_acceptance` 夹具验证：同帧两个独立长度的
按值切片尾对象、空切片尾、九元素 ZST 尾、32 字节对齐 trait 尾、ZST trait 尾、
独立胖指针字段和胖指针数组。Forge 生成库，LLVM 独立调用者及 GCC 观察器提供
实际地址、完整大小、对齐和尾偏移；O0/O2 的 GDB 读取全部元素并检查数组类型。
Win64 驱动使用固定编译器的 LLVM COFF 链接器保留 DWARF 长段名。

地址宽度、端序、帧寄存器、标量槽宽度和地址空间映射来自目标契约。
模型测试覆盖大小端、32/64 位与非常规宽度；这些测试不能代替目标系统上的
真实编译、链接和调试器执行。目前完整架构矩阵仍待验收。

三份官方文档已下载到 `target/tmp/a10-guest-permissions/upstream-references-v1`，
获取时间和 SHA-256 见其中 `retrieval.json`。这里记录设计依据，实际通过数
以每轮根目录验证记录为准。

2026-11-19 修复表达式图与实际 DWARF 字节码的算术差异：加法、减法、乘法、
向上对齐及字段偏移与对象基址相加均拒绝目标无符号范围外的结果。DWARF 的
除法和余数按有符号规则执行，乘法上界用低半区正数的商余数计算，避免把完整
无符号范围直接交给有符号除法。宽度和分支端序来自 CU；失败仍共用清栈出口，
不会继续读取依赖内存。独立求值器验证 1–8 字节、两种端序、全部单字节乘法
组合及字段基址溢出。完整库 162 项、五个测试目标的七项合法调试回归均通过。
权威记录为 `dynamic-debug-validation-current-v1/independent-acceptance.json`。

官方 GDB 18.1 六项独立运行时不可用消费仍全部失败，合法前置对照全部通过。
同一新生产 DLL 的 O0/O2 严格探针均退出 3，仍触发
`loc_bitpos: Assertion m_loc_kind == FIELD_LOC_KIND_BITPOS failed`。
失败保存在 `dynamic-debug-consumer-new-backend-current`；旧版本失败证据保留。
读取 GDB master 的动态字段处理并未找到完整不可用消费方案，参考及摘要位于
`target/evidence/dynamic-debug-reference-20261119`。算术修复不构成非法对象消费验收，
这项契约保持开放。

## 通用对象帧展开

2026-11-20：帧段由通用对象事务直接消费最终 `CompiledFunction.cfi`，不再由
rustc前端拥有第二份函数名、代码长度或帧事件。CIE v4的地址宽度和端序来自各
函数捕获目标，寄存器列及保存宽度来自CFI；相同入口契约和编码共享CIE。
DWARF32段偏移与目标地址重定位分别传输，提交前验证事件PC、状态栈和长度。
COMDAT帧贡献随所属原生组选择，避免丢弃代码后保留死符号引用。

设计参考[Gimli帧写入器](https://github.com/gimli-rs/gimli/blob/master/src/write/cfi.rs)
和[LLVM21.1.0帧读取器](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/DebugInfo/DWARF/DWARFDebugFrame.cpp)。
已读取源码、URL和SHA-256位于 `target/evidence/object-cfi-reference-20261120`。
源码变量仅借用最终函数的帧基址寄存器投影；同一目标的不同函数可选择不同列，
缺失信息不使用默认寄存器。`debuginfo=0`关闭源码描述时仍保留对象展开契约。

RV32基础与变参两份矩阵共32次真实执行，每份Forge对象及链接映像另经GNU
objdump解析CIE/FDE，核对指针宽度、真实符号入口和完整代码范围，共64份日志。
该批次是静态帧消费证据；后续GNU运行时展开及直接字段源码变量读取已接受，见下文。
对象235项、前端库162项、五步正式门禁和七项合法Win64调试消费通过，
独立验收记录见审计计划的当前证据表。

2026-11-20后续：官方MSYS2 GDB multiarch18.1-4已在真实QEMU RV32中展开
Forge→独立Clang调用者→启动壳，四项O0/O2双向调用的断点、保存寄存器、dwarf2
展开器、finish返回及完整串口结果均独立核对；LLDB远程PC识别失败保留为历史工具证据。
该阶段生产前端完成O0/O2源码变量读取：input=5、tag=12、Pair{12,29}、引用与原始
指针均为4字节、解引用29，真实64位结果为0x0000000c0000001d。正式入口为
verification/rv32_debug.py及rustc-rv32-debug门禁，不依赖临时脚本或系统安装盘符。
对象机器ABI身份来自绑定声明：ilp32d/lp64d及RVC/TSO特性位随v12快照传输，前端
核对rustc规范ABI后经标准对象头交付；虚构或软浮点自定义目标不能只凭gc名称冒认。
完整ABI模型、前端164项、插件字节协议、Clippy、20成员格式及六项生产门禁通过。
当时原始slice/as_ptr生态夹具复现短分支重定位溢出，失败证据保留；直接字段夹具不
代替该生态契约。GNU目标no_std对象在裸机运行不构成32位Linux系统ABI验收。

2026-11-21：原始数组／`as_ptr`夹具已在当前生产DLL的O0/O2真实QEMU/GDB中通过。
读取input=5、tag=12、数组`[12,29]`、引用和原始指针4字节，验证完整调用栈、
DWARF展开器及`0x0000000c0000001d`返回值。声明式分支松弛每轮重新发射源码行
和CFI；对象锚点按目标声明引用源字段局部Label，避免低位重定位指向最终数据符号。
夹具链接Cargo交付的匹配core/compiler_builtins及独立LLVM panic入口，显式排列
`.eh_frame`，避免孤立段排在裸机启动代码之前。O0的真实边界检查仍保留。
独立验收与2041份输入摘要位于`target/tmp/a10-guest-permissions/anchored-object-v1`；
238项对象、247项ABI、164项前端库、五项生产门禁及静态检查通过。
非法动态对象的严格GDB消费和完整32位Linux系统ABI仍为独立开放条件。

2026-11-21后续：生产DLL已完成真实RV32 Linux与AArch64大端Linux系统ABI，
连同x86_64／AArch64共16次内核执行、112项独立Clang混链检查，ELF位宽、
数据端序及内核身份逐轮核对。该批次采用Cargo匹配core/compiler_builtins，
并未扩大源码调试消费的接受范围；非法动态对象的严格GDB消费仍开放。
独立GCC/GDB负例与GDB官方当前源码已留存：普通内存位置会先解析动态类型，
空片段的computed value路径并不完整解析动态字段。当前GDB18.1负例仍会出现
内部断言或越界错误，空栈、零长度片段和零大小替代均不能算作可恢复的明确不可用。
