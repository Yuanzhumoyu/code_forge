//! x86 矩阵绑定自身机器及本机执行模式；用例状态与统计使用公共结果模型。

// 此夹具仍使用 Windows x64 默认约定；其他宿主的原生覆盖须另行验证。
#[cfg(all(target_arch = "x86_64", windows))]
#[test]
fn jit_matrix_x86() {
    use crate::jit_matrix::{Execution, Runner, report_execution, run_all};
    let runner = Runner {
        machine: code_forge::backend::x86::TargetMachine::new,
        options: Default::default(),
        execution: Execution::Native,
    };
    report_execution("x86", run_all(&runner));
}
