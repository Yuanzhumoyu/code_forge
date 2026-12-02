# 标准库与第三方生态验证

从仓库根运行：

```sh
cargo build -p forge-rustc --lib
python verification/stdlib.py
```

正式门禁为`cargo forge gate --step rustc-std`。默认检查O0、O2，并打开整数溢出检查。
固定工具链的标准库与宿主构建脚本、过程宏使用LLVM；目标程序及全部目标依赖使用Forge。
Cargo 显式分离宿主和目标参数；门禁从 Cargo 消息核对根程序及目标依赖的实际优化档位。
两套程序的 stdout 和 stderr 分别与 `Cargo.toml` 中 `[package.metadata.forge-verification]`
声明的完整字节对照，包括末尾换行。只打印最后的成功标记不足以通过。

示例保留标准库文件、线程、回环TCP、子进程管道、集合、动态派发、递归、Drop顺序、
浮点及u128边界，以及itoa、ryu、memchr、smallvec、once_cell、bitflags、crc32fast、
blake3、hashbrown、base64、dashu-int、regex、serde、serde_json、sha2和clap。
子进程直接调用本次产物，无系统shell依赖；任一自校验失败输出`MISMATCH`并非零退出。

验证器核对完整rustc身份与组件；依赖必须已在Cargo缓存中，构建使用offline/locked，
不复制用户缓存，不下载、不改锁文件，也不重复构建同版标准库。
Cargo中间文件共用`target/build/stdlib-programs`，最终缓存位于`target/stdlib-programs/cache`。
每轮独占`target/stdlib-programs/run-*`，保存命令、日志、Cargo真实产物、源码与二进制摘要。
后端产物按SHA-256保存在`target/stdlib-programs/backends`；DLL内容变化会改变Cargo参数缓存键，
避免复用另一版后端生成的目标依赖，宿主LLVM构建工具仍共用缓存。

可显式选择优化档位和目标：

```sh
python verification/stdlib.py --levels 0 1 2 3 s z
python verification/stdlib.py --frontend-threads 4 --build-timeout 7200
python verification/stdlib.py --target <triple> --runner <command> <args-with-{executable}>
```

`--frontend-threads` 设置单次目标编译的线程上界。若调用者设置了 `CARGO_BUILD_JOBS`，
验证器保留该 Cargo 作业预算；未设置时才沿用线程上界。两项配置均写入运行证据。

跨目标必须已有对应固定工具链标准库、链接工具与真实执行器；目标程序不会在不匹配的
宿主直接执行。后端可用`--backend`指定，输出根可用`--output`指定。
增加架构无需修改执行器中的后端名单。实际支持以该目标的完整终态证据为准。
