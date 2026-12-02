# 开发缓存与磁盘整理

日常 `cargo build`、`cargo check`、`cargo test` 共用主仓库缓存。
Cargo 原生 `build.build-dir` 将中间文件集中到 `target/build`，
最终 DLL、工具仍位于 `target/debug` 或 `target/release`。
不要在历史源码快照下开发，也不要为每轮验证创建新的 Cargo 输出目录。
改变目标、功能或编译选项时，由 Cargo 根据构建身份区分缓存。
IDE、终端和验证命令应选用同一个 `CARGO_HOME`。依赖源码所在路径参与 Cargo
构建身份；同一版本在全局目录与 `target/cargo-home` 间切换，会保留不同依赖构建。
需要使用已准备的本地离线缓存时，可在项目根目录的 PowerShell 会话中配置：

```powershell
$env:CARGO_HOME = (Resolve-Path target/cargo-home).Path
```

该选择不修改全局配置；采用其他 Cargo home 时，也应让开发工具保持一致。
项目 IDE 的保存检查使用常规目标，`rust-analyzer.check.allTargets=false` 避免
每次保存都检查工作区的全部测试与基准目标并长时间占住同一 Cargo 构建锁。
测试文件的编译与实际执行仍由相应 `cargo test` 和正式门禁负责，门禁不缩减测试范围。
默认包级构建并发为1，避免多架构生成代码与IDE检查同时耗尽提交内存。
可用 `CARGO_BUILD_JOBS` 或 `--jobs` 按本机资源覆盖；该设置不改变目标架构或调试配置。
本地门禁与 CI 也沿用这些 profile 和显式环境配置，不再单独改写测试调试级别。
门禁工具的自测将最终 CLI 写入固定的 `target/gate-tools`，避免 Windows 在运行门禁时
锁住需要重建的 `target/debug/cargo-forge.exe`；中间缓存仍复用 `target/build`。

默认开发与测试使用 `line-tables-only`，保留回溯的文件名与行号，关闭增量缓存。
Cargo 仍复用未变化的包；需要查看变量、参数和类型时使用完整调试配置：

```text
cargo build --profile dev-full
cargo test --profile dev-full -p forge-ir
```

完整调试产物位于 `target/dev-full`。需要恢复增量编译时可临时设置
`CARGO_INCREMENTAL=1`；大型生成代码会产生较大的增量缓存。
这些设置来自 [Cargo profiles](https://doc.rust-lang.org/cargo/reference/profiles.html)
与 [Cargo build cache](https://doc.rust-lang.org/cargo/reference/build-cache.html)。

| 目录 | 用途与清理方式 |
| --- | --- |
| `target/build` | 可重建的 Cargo 中间缓存，使用下面的清理命令 |
| `target/debug`、`target/release`、`target/dev-full` | 当前工具与最终产物，按需保留 |
| `target/cargo-home` | 本地可写离线依赖缓存，保持可用 |
| `target/guest-sysroot` | 所有客体测试共用的 Cargo build-std 入口，中间缓存为 `target/build/guest-sysroot` |
| `target/linux-*-tools` | 客体工具、内核与标准库，继续跨架构验证需要它们 |
| `target/evidence` | 历史源码压缩快照、日志归档与 SHA-256 清单 |
| `target/tmp` | 验证临时输出；终态记录和必要失败证据单独保留 |

客体测试使用 Cargo 原生 `build-std=core,compiler_builtins`，内存函数由
`compiler-builtins-mem` 特性提供。每次使用先让 Cargo 核对编译器、目标、源码和 profile，
再读取 JSON 产物消息中的实际 rlib／rmeta 文件组；库不要求位于同一个目录。
rustc 显式接收同名库的两个文件，独立链接器接收 rlib；新版 Cargo 的 rlib 元数据占位
不会被误认为完整元数据，缺失任何一件产物都使测试失败。
更新 Rust 或改变配置时由 Cargo 重建对应身份，所有测试复用这一入口。
客体缓存通过 Cargo 原生 `CARGO_BUILD_BUILD_DIR` 接收规范化后的平台路径，
集中到 `target/build/guest-sysroot`，与 IDE 的宿主构建锁分开，仍在默认清理范围内。
不对 Windows 扩展路径拼接 `../` 模板；显式环境覆盖遵循 Cargo 原生优先级。
依赖构建失败会保留诊断并使测试失败，不能拿旧目录里的同名库继续执行。
该机制直接使用项目固定的 nightly 与 rust-src，参考
[Cargo build-std](https://doc.rust-lang.org/nightly/cargo/reference/unstable.html#build-std)
和 [JSON 产物消息](https://doc.rust-lang.org/cargo/reference/external-tools.html#json-messages)。

统计整个项目，报告包含文件数、硬链接去重后的长度及磁盘可用空间：

```text
python verification/storage.py report --report target/storage-report.json
```

终端默认按大小显示前 30 个目录；需要更深的定位可用 `--depth 4 --limit 40`，
`--limit 0` 显示全部，JSON 始终包含完整统计。目录文件长度与硬链接去重后的长度
分别展示；实际释放空间以同一磁盘清理前后的可用空间变化为准。

停止正在运行的 Cargo 构建后，预览或执行中间缓存清理：

```text
python verification/storage.py clean
python verification/storage.py clean --apply --report target/storage-clean.json
```

清理只覆盖 `target/build` 和旧布局中的 dev/release 构建、增量缓存。
脚本拒绝经过符号链接或目录 junction 的清理路径；占用文件导致的失败会报告。
再次构建会重新生成中间文件，首次构建较慢。
不要对整个 `target` 使用 `cargo clean`，它还包含离线依赖和审计证据。
`CARGO_TARGET_DIR` 与 `CARGO_BUILD_BUILD_DIR` 可分别覆盖最终产物和中间缓存目录；
使用自定义目录时，应显式管理该目录，默认清理命令不会扩大删除范围。

已结束的验证目录保留终态 JSON、原始日志、源码清单及必要失败实物。
历史源码和大型产物应压缩归档，核对归档内容与 SHA-256 后再移除原件，
归档集中到 `target/evidence`，不恢复为开发副本。
已确认不会再写入的重复二进制证据，可以在同一文件系统中使用硬链接保留所有原路径；
替换前后须逐件核对 SHA-256，并记录共享关系。硬链接的内容修改会影响所有共享路径，
因此继续生成的临时文件、Cargo 缓存和活动验证输入不使用这种整理方式。
正在运行的验证结束后再整理其目录；保留仍有效的共享缓存，避免清理后立即全量重建。

大型临时证据可以用同一工具归档。显式指定已结束验证的文件，默认只预览：

```text
python verification/storage.py archive --path target/tmp/completed-run/linux/initramfs.cpio.gz
python verification/storage.py archive --path target/tmp/completed-run/linux/initramfs.cpio.gz --apply
```

重复传入 `--path` 可归档多个文件。原件仅限 `target/tmp` 内的普通文件；工具不会
自动选择活动目录，也不清理源码、离线依赖或当前工具。每份内容以 SHA-256 命名，
用 gzip 压缩保存到 `target/evidence/archived-files`；相同内容只保存一份。
工具完整解压核对摘要，并再次核对原件，在恢复索引持久化后才移除原件。
终态 JSON、原始日志与源码清单保留在验证目录，方便继续定位失败。
压缩或核验失败会清理本次创建的暂存件，原件和已完成文件的恢复索引仍保留。
暂存文件排他创建；遇到其他写入者已创建的文件会停止，保留该文件。

恢复时同样传入原路径；默认预览，添加 `--apply` 后完整解压核对并恢复：

```text
python verification/storage.py restore --path target/tmp/completed-run/linux/initramfs.cpio.gz --apply
```

原路径、大小、摘要及权限记录在 `target/evidence/archived-files/index.json`。
恢复不会覆盖现存文件，归档损坏时不会发布部分内容。历史复核器需要读取已归档的
大文件时，先恢复该文件；运行结束后可以再次归档，复用已有的压缩内容。
Linux 映像生成器已直接流式写入压缩 newc，避免先落地大型未压缩中间件；历史
`initramfs.cpio` 仍按原索引路径恢复。归档工具以文件内容去重，不依赖原件的压缩格式。
`target/storage-current-report.json` 用于当前统计；
`target/storage-cleanup-summary.json` 汇总历次清理与最近一次实测，避免把历史占用
当成当前占用。硬链接去重后的文件长度仍不包含文件系统元数据和分配单元开销。
