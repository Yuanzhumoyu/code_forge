//! 构建脚本：按真实声明跟踪谱依赖 + **预生成 ISA 生成物**（v18 S10d）+
//! **由 `isa/manifest.toml` 生成后端注册表**（v28 M2）。
//!
//! 背景一（依赖跟踪）：`isa_from_file!` 是 proc-macro，运行时用 `std::fs::read_to_string`
//! 读取 TOML——cargo 无法感知 proc-macro 内部读取的文件，修改 TOML 不会触发
//! forge-codegen 重编（历史上需手动 `cargo clean -p forge-codegen`）。
//!
//! 方案：预生成入口登记谱及全部 include 分片，生成代码另以 `include_bytes!` 跟踪来源。
//! 不再用修改时间 probe：依赖已完整声明，额外时间戳只会制造无意义的文件变化。
//!
//! 背景二（生成物落盘，v18 S10d）：生成物改由 `$OUT_DIR/forge_gen_<模块>_<参数哈希>.rs`
//! 承载，展开只剩一句 `include!`（原因见 `forge-isa-dsl` 的 `gen_file` 模块头：
//! rust-analyzer 对"proc 宏展开出来的 1 MB token"会报假阳性语法错）。RA **只在分析开始前**
//! 登记一次可加载文件，所以必须在这里预生成一遍——它自己会跑 build script。
//!
//! 背景三（v28 M2）：发行后端由 manifest 描述；机器适配器不依赖管线工厂表。本脚本读
//! `isa/manifest.toml`，生成：
//!
//! - `arch_registry.rs`：`pub mod <module>`（`isa_from_file!`）+ 原子注册入口 +
//!   `ensure_all()` + `has_alloc_shim()`；
//! - `host_abi.rs`：声明的宿主 ABI 参照工厂，由机器实例直接提供。
//!
//! 新增 ISA 只改 TOML + manifest 一条，不再改 Rust。

use forge_isa_dsl::gen_file::write_if_changed;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    // workspace 根：crates/backend/forge-codegen → 上三级
    let root = manifest_dir.join("../../..");
    let isa_dir = root.join("isa");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    // 仅跟踪独立 ISA 声明目录；测试逻辑通过 include! 引入，不使发行库失效。
    // 新增声明文件由目录依赖自动发现，不增加中央架构或测试名单。
    match forge_isa_dsl::pregenerate_host(&["tests/isa/declarations"]) {
        Ok(n) => println!("cargo:warning=forge-codegen: 预生成 {n} 份 ISA 生成物到 OUT_DIR"),
        Err(e) => panic!("ISA 生成物预生成失败：{e}"),
    }

    // v28 M2：发行后端清单 → 预生成 + 注册表。
    let manifest_path = isa_dir.join("manifest.toml");
    println!("cargo:rerun-if-changed={}", manifest_path.display());
    let manifest = forge_isa_dsl::manifest::load(&manifest_path)
        .unwrap_or_else(|e| panic!("读 isa/manifest.toml 失败：{e}"));
    for e in &manifest.isa {
        let args = e
            .macro_args()
            .unwrap_or_else(|err| panic!("manifest 条目 {} 参数无效：{err}", e.name));
        forge_isa_dsl::gen_file::pregenerate(&args, &out)
            .unwrap_or_else(|err| panic!("预生成 {} 失败：{err}", e.spec));
    }

    write_if_changed(
        &out.join("arch_registry.rs"),
        forge_isa_dsl::manifest::render_arch_registry(&manifest).as_bytes(),
    )
    .expect("write arch_registry.rs");
    write_if_changed(
        &out.join("host_abi.rs"),
        forge_isa_dsl::manifest::render_host_abi(&manifest).as_bytes(),
    )
    .expect("write host_abi.rs");
    // 测试与发行清单共用目标机集合；这里只生成编译期遍历，不增加公共宿主工厂。
    write_if_changed(
        &out.join("machine_contracts.rs"),
        forge_isa_dsl::manifest::render_machine_contracts(&manifest).as_bytes(),
    )
    .expect("write machine_contracts.rs");
}
