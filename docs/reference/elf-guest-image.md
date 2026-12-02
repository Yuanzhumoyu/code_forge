# Linux 客体映像契约

`verification/elf.py` 按 ELF 文件自身的编码读取头部、程序表、动态表和字符串表。
32／64 位与大小端走同一解析入口，不根据宿主或目标架构名称选择实现。
`verification/linux_image.py` 负责客体文件归属、输入摘要、测试清单和 newc 归档。
Linux执行CLI共用这两个模块，静态测试与动态插件使用同一输入和验收入口。

测试和 init 必须有已映射的非零入口，映像必须含代码段。入口不必直接位于代码段：
PowerPC64 ELFv1 的 `e_entry` 可以指向数据段中的函数描述符。
这些是启动前置条件，实际 ABI 启动仍由配置的 Linux 内核验证。
运行库可以只提供数据，不能因其缺少执行入口而拒绝。

测试、加载器和运行库分别按其角色验证。每条加载器或运行库依赖必须匹配消费者的
ELF 位宽、端序和机器编号。兼容内核可以由 64 位 init 启动 32 位静态测试，
不能把所有映像都要求为同一架构。文件身份检查不代替目标 ABI 的实际链接和执行。

运行库必须显式声明。裸 `DT_NEEDED` 名称按这个最小客体的约定对应 `lib/NAME`；
含路径的依赖保留 gABI 的直接路径语义，相对路径以客体根目录为基准。
解析保留依赖顺序及重复项，不把合法的直接依赖路径当作损坏的 ELF。
加载器搜索行为和插件的显式加载最终由实际系统执行验证。

`LinuxImage` 保存每个文件的唯一客体路径，拒绝重复文件、文件与目录冲突、
保留文件覆盖和会被 `/dev`、`/proc`、`/sys`、`/tmp` 挂载隐藏的输入。
普通夹具不替代运行库声明，init 必须静态链接。封装后不能追加或替换输入。
Linux共用UAPI要求路径含结尾NUL不超过4096字节，每个分量不超过255字节；
中文名称按UTF-8字节计数，不能用字符数替代。
归档按 Linux newc 的固定十三个 32 位十六进制字段和四字节填充流式写入，
外层使用内核支持的 gzip，生成确定性的压缩映像；不会覆盖已有归档。
填充偏移按解压后的字节计数，gzip 头不包含输出文件名或当前时间。

```python
from linux_image import LinuxImage

guest = LinuxImage()
guest.add_test('plugin', 'linux_plugin_tests')
guest.add_runtime('lib/ld-musl-x86_64.so.1', 'libc.so')
guest.add_runtime('lib/libc.so', 'libc.so')
guest.add_runtime('lib/libgcc_s.so.1', 'libgcc_s.so.1')
guest.add_runtime('plugins/fixture.so', 'fixture.so')
guest.add_input('fixtures/config.json', 'config.json')
guest.finish('init')
guest.write_archive('initramfs.cpio.gz')
```

CLI使用 `--test NAME=EXECUTABLE`、`--runtime GUEST=ELF` 和 `--input GUEST=FILE`
分别声明测试、运行库及普通夹具。输入缺少运行库或路径冲突时，在构建init之前
给出具体错误并退出。`elf-contract` 和 `linux-image-contract` 为正式门禁入口。

校验使用显式异常，在 Python 优化模式下仍保留。独立测试覆盖文件编码、
函数描述符入口、数据运行库、地址溢出、动态闭包、直接依赖路径、路径冲突、
摘要、测试清单与实际归档载荷。普通模式和 `-O` 模式均必须通过。

2026-11-15统一CLI实际通过x86_64 Linux插件5项、i686完整IR284项及运行时52项、
PowerPC64大端完整运行时52项及IR284项，零失败、忽略及过滤。新静态init、
运行库闭包及归档均由这个入口生成和验收。证据覆盖这些已执行集合，
完整发行后端和跨平台支持目标继续开放。

init 挂载文件系统后，通过 Linux rtnetlink 启用真实 `lo` 接口。接口编号由
`if_nametoindex` 查询，`RTM_NEWLINK` 请求只修改 `IFF_UP`，整数按客体本机端序
序列化。描述符由 `OwnedFd` 持有，在启动测试进程前关闭；应答等待有五秒上限，
核对内核来源、序列、完整 `nlmsgerr` 头和错误号，失败进入原 init 失败报告。

独立 C 工具链按实际 Linux／musl 头文件检查消息常量、结构大小与偏移及 libc
参数宽度，x86、AArch64、PowerPC32、PowerPC64 的四份成功对象分别核对 ELF
位宽和端序，合并证据为 `root-loopback-evaluation-v1`。PowerPC32 首次缺头文件
失败保留；重试显式配置工具链已有的目标头目录，没有替换成宿主头文件。

新 init 实际复验 i686 和 PowerPC64：完整 IR284 项及运行时52项均通过，init
分别为 ELF32／小端和 ELF64／大端。x86_64 的 LLVM 标准库对照完整11项通过，
其中回环 TCP、线程 TLS、中文路径及子进程管道均实际执行。该对照不代表 Forge
标准库后端通过；后端原批次25条编译诊断和失败状态保留。

规范依据为 [ELF gABI 程序头](https://gabi.xinuos.com/elf/07-pheader.html)、
[动态链接](https://gabi.xinuos.com/elf/08-dynamic.html)与 Linux v6.18 的
[PowerPC 进程启动实现](https://github.com/torvalds/linux/blob/v6.18/arch/powerpc/kernel/process.c)。
归档与路径依据为同版本的
[initramfs格式规范](https://github.com/torvalds/linux/blob/v6.18/Documentation/driver-api/early-userspace/buffer-format.rst)
和[共用UAPI上限](https://github.com/torvalds/linux/blob/v6.18/include/uapi/linux/limits.h)。
源码读取记录和 SHA-256 分别保存在 `root-elf-upstream-reference-v1` 与
`root-elf-portability-reference-v2` 验证目录。
newc及路径上限原文分别保存在 `root-linux-newc-reference-v1` 与
`root-linux-limits-reference-v1`。
