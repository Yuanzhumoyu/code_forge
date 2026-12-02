// 把同一份 arena 源码嵌入临时 no_std 程序；生成文件不依赖本机绝对路径或开发副本。
macro_rules! allocator_source {
    (plain, $offset:literal, $extra:literal) => {
        allocator_source!(
            "#[global_allocator]\nstatic HEAP: fixture_arena::Arena<8192> = fixture_arena::Arena::new(",
            stringify!($offset),
            ");\n",
            $extra
        )
    };
    (audit, $offset:literal, $extra:literal) => {
        allocator_source!(
            "#[global_allocator]\nstatic HEAP: fixture_arena::AuditArena<8192, 8> = fixture_arena::AuditArena::new(",
            stringify!($offset),
            ");\n",
            $extra
        )
    };
    ($($source:expr),+ $(,)?) => {
        concat!(
            "extern crate alloc;\n#[allow(dead_code)]\nmod fixture_arena {\n",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../verification/fixtures/arena.rs")),
            "\n}\n",
            $($source),+
        )
    };
}
