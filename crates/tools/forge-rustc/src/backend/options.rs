//! 编译选项校验、输出格式拒绝与重定位模型映射。
use super::*;

/// 这些选项的"关闭"拼写（`Debug` 形式）。用拼写而不是变体路径比较：这些枚举在
/// rustc 内部**反复改名/搬家**（`Lto`→`LtoCli`、`ControlFlowGuard`→`CFGuard`），
/// 而"关"总归是 `Unspecified`（= 目标默认）/`No`/`Off`/`Disabled`/`None` 之一。
/// **认不出就当开着**（fail-closed：宁可多拒一次并让用户看到实际拼写，
/// 绝不静默放过一个安全特性开关）。
pub(super) fn option_is_off(value: &impl std::fmt::Debug) -> bool {
    matches!(
        format!("{value:?}").as_str(),
        "Unspecified" | "No" | "Off" | "Disabled" | "None" | "Default"
    )
}

/// 用户请求了**本后端不产出**的产物种类？返回它的 `--emit=` 拼写。
///
/// 覆盖面：只判"需要 LLVM 侧产物"的那几种。`Exe`（链接）、`Object`（对象）、
/// `Metadata`（rustc 自己写）、`DepInfo`、`Mir` 都不在此列。
///
/// 为什么必须显式拒绝：`--emit=asm`/`--emit=llvm-ir` 在本后端上**静默什么都不生成**
/// （退出码 0，用户要的文件根本不存在）——实测如此。静默不产出比报错更伤人。
pub(super) fn unsupported_emit_kind(tcx: TyCtxt<'_>) -> Option<&'static str> {
    use rustc_session::config::OutputType;
    // 固定顺序，保证报错稳定（output_types 的遍历序不定）。
    // 本 rustc 的 `OutputType` 变体全集：Assembly / Bitcode / DepInfo / Exe /
    // LlvmAssembly / Metadata / Mir / Object / ThinLinkBitcode（**没有** `LlvmIr`，
    // LLVM IR 就是 `LlvmAssembly`）——所以这里只列四个"需要 LLVM 侧产物"的。
    const ORDER: [(OutputType, &str); 4] = [
        (OutputType::Assembly, "asm"),
        (OutputType::LlvmAssembly, "llvm-ir"),
        (OutputType::Bitcode, "llvm-bc"),
        (OutputType::ThinLinkBitcode, "thin-link-bitcode"),
    ];
    ORDER
        .iter()
        .find(|(ty, _)| tcx.sess.opts.output_types.contains_key(ty))
        .map(|(_, name)| *name)
}

pub(super) fn unsupported_codegen_option<'tcx>(tcx: TyCtxt<'tcx>) -> Option<String> {
    let cg = &tcx.sess.opts.cg;
    let opts = &tcx.sess.opts;

    // LTO / 位码：两者都建立在"后端吐 LLVM bitcode"之上，我们吐的是成品对象文件。
    // 注意：**不拒 `-C embed-bitcode`**。它在新版 rustc 里默认就是开（rlib 里存 bitcode
    // 供下游 LTO 用）——本后端不产出 bitcode，但这个选项不改变**本次产物**的语义，
    // 只是"给下游留不留料"。拒它会拒掉每一次正常构建（实测踩过）。
    if !option_is_off(&cg.lto) {
        return Some(format!(
            "`-C lto`（当前 {:?}）不支持：LTO 需要后端产出 LLVM bitcode，\
             本后端直达机器码/对象文件。请去掉 `-C lto`（跨 crate 优化本后端不做）",
            cg.lto
        ));
    }
    // 覆盖率 / 插桩 / PGO / CFG 防护 / sanitizer：全是 LLVM pass 或 IR 插桩的语义。
    if !option_is_off(&cg.instrument_coverage) {
        return Some(
            "`-C instrument-coverage` 不支持：覆盖率计数与 `__llvm_covmap` 段由 LLVM 插桩产生，\
             本后端没有该管线。请去掉该 flag（覆盖率请用 LLVM 后端构建）"
                .to_string(),
        );
    }
    if !opts.unstable_opts.sanitizer.is_empty() {
        return Some(format!(
            "`-Zsanitizer`（当前 {:?}）不支持：sanitizer 是在 IR 上插桩的 LLVM pass，\
             本后端没有该管线 ⇒ 静默忽略会让你以为有检测、实际没有。请去掉该 flag",
            opts.unstable_opts.sanitizer
        ));
    }
    if !option_is_off(&opts.unstable_opts.instrument_mcount) {
        return Some(
            "`-Z instrument-mcount` 不支持：函数入口计数插桩由 LLVM 产生。请去掉该 flag"
                .to_string(),
        );
    }
    if !option_is_off(&cg.profile_generate) {
        return Some(
            "`-C profile-generate`（PGO 采集）不支持：插桩由 LLVM 产生，本后端没有该管线。\
             请去掉该 flag"
                .to_string(),
        );
    }
    if cg.profile_use.is_some() {
        return Some(
            "`-C profile-use`（PGO 使用）不支持：profile 指导优化由 LLVM pass 实现。请去掉该 flag"
                .to_string(),
        );
    }
    if !option_is_off(&cg.control_flow_guard) {
        return Some(format!(
            "`-C control-flow-guard`（当前 {:?}）不支持：CFG 检测在 LLVM 里插入 \
             `__guard_check_icall` 检查，本后端没有该插桩 ⇒ 静默忽略等于**安全特性没开**。\
             请去掉该 flag",
            cg.control_flow_guard
        ));
    }
    // Rust 动态运行时链接与代码取址模式分别校验；PIC 不等于动态链接 std。
    if cg.prefer_dynamic {
        return Some(
            "`-C prefer-dynamic` 不支持：对象/链接层按**静态**链接 rustc 运行时发射。\
             请去掉该 flag"
                .to_string(),
        );
    }
    if relocation_model(tcx.sess).is_err() {
        return Some(format!(
            "`-C relocation-model={:?}` 不支持：当前编译契约支持 static／pic",
            tcx.sess.relocation_model()
        ));
    }
    None
}

/// 使用 rustc 已解析的实际模式，包含目标默认值；不通过 Debug 字符串猜测。
pub(super) fn relocation_model(sess: &Session) -> Result<code_forge::backend::RelocationModel, ()> {
    use rustc_target::spec::RelocModel;
    match sess.relocation_model() {
        RelocModel::Static => Ok(code_forge::backend::RelocationModel::Static),
        RelocModel::Pic => Ok(code_forge::backend::RelocationModel::Pic),
        _ => Err(()),
    }
}
