//! 无发行后端参与的 DSL 契约：资源名不透明，异号别名、独立文件及任意窄宽度。
use forge_isa_dsl::abi_view;

const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/register_views.toml");

#[test]
fn undeclared_or_ambiguous_views_are_rejected_before_generation() {
    for (old, new) in [
        (
            "views = [\"gpr8\", \"gpr16\"]",
            "views = [\"gpr8\", \"gpr32\"]",
        ),
        ("write = [0, 32]", "write = [0, 7]"),
        ("file = \"float\"", "file = \"\""),
        ("base_index = 41", "base_index = 4294967295"),
    ] {
        let modified = SPEC.replace(old, new);
        assert_ne!(modified, SPEC);
        assert!(
            forge_isa_dsl::expand_str(&modified, "probe", std::path::Path::new("probe.toml"))
                .is_err()
        );
    }
}

#[test]
fn reserved_views_follow_storage_even_when_encoding_numbers_differ() {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/topology-dsl");
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("reserved.toml");
    let spec = SPEC
        .replace("\r\n", "\n")
        .replace(
            "scratch = [\"A4\", \"A5\"]",
            "scratch = [\"A4\", \"A5\", \"H0\"]",
        )
        .replace(
            "names = [\"H0\", \"H1\"]\nbase_index = 41",
            "names = [\"H0\", \"H1\"]\nbase_index = 601",
        );
    std::fs::write(&path, spec).unwrap();
    let view = abi_view::inspect(&path).unwrap();
    for name in ["B0", "H0", "F0"] {
        let index = view.reg_index(name).unwrap() as usize;
        assert!(
            !view.regs[index].allocatable,
            "{name}: scratch 的同资源别名必须排除分配"
        );
        assert!(
            !view.regs[index].pinned,
            "{name}: scratch 仍可用作 ABI 输入"
        );
    }
    for name in ["V0", "M0"] {
        let index = view.reg_index(name).unwrap() as usize;
        assert!(view.regs[index].allocatable, "{name}: 独立资源仍可分配");
    }
}

#[test]
fn spill_scratch_cannot_overwrite_fixed_or_frame_storage() {
    let path = std::path::Path::new("scratch-conflict.toml");
    for (scratch, fixed, protected) in [
        ("A2", "A2", "A2"), // 同名，而且不能从普通分配池借用返回地址
        ("A7", "F0", "A7"), // SP 与 FP 都无需在 fixed 中重复声明
        ("A6", "F0", "A6"),
        ("H0", "F0", "F0"), // 异号且异名，写窄视图仍覆盖固定宽视图
    ] {
        let spec = SPEC
            .replace("\r\n", "\n")
            .replace(
                "names = [\"H0\", \"H1\"]\nbase_index = 41",
                "names = [\"H0\", \"H1\"]\nbase_index = 601",
            )
            .replace(
                "scratch = [\"A4\", \"A5\"]",
                &format!("scratch = [\"{scratch}\"]"),
            )
            .replace(
                "fixed = [\"A3\", \"A2\"]",
                &format!("fixed = [\"A3\", \"{fixed}\"]"),
            );
        let error = forge_isa_dsl::validate_source(&spec, path)
            .unwrap_err()
            .join("\n");
        assert!(
            error.contains(&format!(
                "[machine].scratch: {scratch} 与固定用途寄存器 {protected}"
            )),
            "{error}"
        );
    }
}

#[test]
fn equal_encoding_numbers_in_independent_files_are_not_a_scratch_conflict() {
    // 两个编码 73 分别在向量、掩码文件中；不能因编码相等误拒外部目标。
    let spec = SPEC
        .replace("base_index = 97", "base_index = 73")
        .replace("scratch = [\"A4\", \"A5\"]", "scratch = [\"V0\"]")
        .replace(
            "fixed = [\"A3\", \"A2\"]",
            "fixed = [\"A3\", \"A2\", \"M0\"]",
        );
    forge_isa_dsl::validate_source(&spec, std::path::Path::new("independent-files.toml")).unwrap();
}
