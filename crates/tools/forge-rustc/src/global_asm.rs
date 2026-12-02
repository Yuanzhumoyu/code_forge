//! `global_asm!` 支持（v27 M2，参考 cranelift 后端的 `global_asm.rs`）。
//!
//! ## 为什么是"委托汇编器"而不是我们自己汇编码
//!
//! `global_asm!` 的输入是**汇编文本**：指令、标签、局部标签，还有一串伪指令
//! （`.globl`/`.p2align`/`.byte`/`.quad`/`.section`…）。我们自己的 ISA 汇编器
//! （`TargetAssembler::parse_insts`）只认谱里声明的指令模板——它既不懂伪指令，
//! 也没有符号表，硬做等于把"LLVM 的 asm parser"重写一遍（**冗余**）。真实后端
//! （cranelift / gcc 后端）的做法一致：**把文本交给系统上的汇编器**。
//!
//! 本实现走 cranelift 那条**可移植**的路：另起一个 `rustc` 子进程（默认后端 = LLVM）
//! 把文本包成 `global_asm!` 汇编成对象。它不依赖 GNU `as`（MSVC 上没有），
//! 也不需要用户装额外工具链。
//!
//! ## 归属与链接
//!
//! 汇编对象先作为组成对象登记，交付阶段合入普通 CGU 对象，再交给 rustc。
//! 因而单独 --emit=obj 与后续链接都包含汇编符号及其重定位。
//!
//! ## 支持面（其余 fail-closed，点名缺口 ID）
//!
//! | 形态 | 状态 |
//! | --- | --- |
//! | 字面文本（指令/标签/伪指令） | **支持**（交给 LLVM 的 asm parser ⇒ 伪指令与语法全覆盖） |
//! | `const` 占位符 | **支持**（按常量类型的符号性格式化成十进制） |
//! | `sym`（函数/静态符号）占位符 | **支持**（复用 crate 内同一份 `symbol_name_for_instance`） |
//! | 寄存器操作数（`in`/`out`/`inout`）、`label` | 不支持 → `[cap:GLOBAL_ASM_OPERAND]`（`global_asm!` 本不该有） |
//!
//! "不支持"的那条是**编译期报错**、带缺口 ID，不静默。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rustc_ast::{InlineAsmOptions, InlineAsmTemplatePiece};
use rustc_hir::{InlineAsmOperand, ItemId, ItemKind};
use rustc_middle::ty::TyCtxt;

/// 一个 crate 里所有 `global_asm!` 项拼成的汇编文本。
pub struct GlobalAsmText {
    text: String,
    count: usize,
    is_x86: bool,
}

/// 常量 → 汇编文本（**内核**：`global_asm!` 与内联 `asm!` 共用这一处）。
///
/// 口径：按常量类型的**符号性**格式化成十进制（有符号 ⇒ i128，负值可读；无符号 ⇒ u128）。
/// rustc 自带的 `asm_const_to_str` 需要 LayoutCx（本 crate 没实现那套 helper trait）⇒ 简化。
pub(crate) fn const_text<'tcx>(
    tcx: TyCtxt<'tcx>,
    did: rustc_hir::def_id::DefId,
) -> Result<String, String> {
    let signed = tcx.type_of(did).skip_binder().is_signed();
    let cv = tcx
        .const_eval_poly(did)
        .map_err(|e| format!("[cap:GLOBAL_ASM_CONST] `const` 求值失败：{e:?}"))?;
    let rustc_middle::mir::ConstValue::Scalar(rustc_middle::mir::interpret::Scalar::Int(i)) = cv
    else {
        return Err("[cap:GLOBAL_ASM_CONST] `const` 不是整数标量（仅支持整数常量）".to_string());
    };
    Ok(scalar_text(
        signed,
        i.to_bits(i.size()),
        i.size().bits() as u32,
    ))
}

/// 标量 → 汇编文本（**纯函数**：`const_text` 与 MIR 侧 `Const` 操作数共用）。
///
/// 口径：按**符号性**格式化成十进制——有符号按位宽做符号扩展（负值可读），无符号直出。
pub(crate) fn scalar_text(signed: bool, bits: u128, width: u32) -> String {
    if signed {
        let v = if width < 128 {
            ((bits as i128) << (128 - width)) >> (128 - width)
        } else {
            bits as i128
        };
        format!("{v}")
    } else {
        format!("{bits}")
    }
}

impl GlobalAsmText {
    /// 委托 rustc 汇编时，语法由 rustc 已解析的目标架构决定，不能从插件名称猜测。
    /// x86 的 32／64 位形式共用 Intel 默认语法；其他架构不添加该专属指示。
    pub fn new(arch: &rustc_target::spec::Arch) -> Self {
        let is_x86 = matches!(
            arch,
            rustc_target::spec::Arch::X86 | rustc_target::spec::Arch::X86_64
        );
        let mut text = String::new();
        if is_x86 {
            // rustc 的 x86 `asm!`/`global_asm!` 默认 Intel 语法（`.att_syntax` 需显式）。
            text.push_str(".intel_syntax noprefix\n");
        }
        Self {
            text,
            count: 0,
            is_x86,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// 展开一个 `global_asm!` 项（`MonoItem::GlobalAsm(ItemId)` 携带的 id）。
    pub fn push_item<'tcx>(
        &mut self,
        tcx: TyCtxt<'tcx>,
        item_id: ItemId,
        traces: &crate::trace::TraceSnapshot,
    ) -> Result<(), String> {
        let item = tcx.hir_item(item_id);
        let ItemKind::GlobalAsm { asm, .. } = item.kind else {
            return Err(format!(
                "[cap:GLOBAL_ASM] 期望 GlobalAsm 项，实际是 {:?}",
                item.kind
            ));
        };
        if self.is_x86 && asm.options.contains(InlineAsmOptions::ATT_SYNTAX) {
            self.text.push_str(".att_syntax\n");
        }
        for piece in asm.template {
            match piece {
                InlineAsmTemplatePiece::String(s) => self.text.push_str(s),
                InlineAsmTemplatePiece::Placeholder { operand_idx, .. } => {
                    let (op, _span) = &asm.operands[*operand_idx];
                    // 字面量（const/sym）与寄存器：**同一份**格式化逻辑见 `operand_text`
                    // （避免 global_asm 与内联 asm 两处漂移）。
                    match Self::operand_text(tcx, op, traces)? {
                        Some(text) => self.text.push_str(&text),
                        None => {
                            return Err(format!(
                                "[cap:GLOBAL_ASM_OPERAND] global_asm! 里出现寄存器操作数 {op:?}\\
                                 ——global_asm! 只接受字面文本/常量/符号"
                            ));
                        }
                    }
                }
            }
        }
        self.text.push('\n');
        self.count += 1;
        Ok(())
    }

    /// 把 `const`/`sym` 操作数格式化成**汇编文本**（v27 S3；`global_asm!` 与内联 `asm!` 共用）。
    ///
    /// 返回 `Ok(None)` 表示"不是字面量类操作数"（寄存器等），由调用方自行处理。
    /// 口径与 `global_asm!` 完全一致（这里就是它那份实现搬出来的，避免两处漂移）：
    /// `const` 按常量类型的**符号性**格式化成十进制；`sym` 复用 crate 内同一份
    /// `symbol_name_for_instance`。
    pub(crate) fn operand_text<'tcx>(
        tcx: TyCtxt<'tcx>,
        op: &rustc_hir::InlineAsmOperand<'tcx>,
        traces: &crate::trace::TraceSnapshot,
    ) -> Result<Option<String>, String> {
        match op {
            InlineAsmOperand::Const { anon_const } => {
                Ok(Some(const_text(tcx, anon_const.def_id.to_def_id())?))
            }
            InlineAsmOperand::SymFn { expr } => Ok(Some(Self::sym_fn_text(tcx, **expr, traces)?)),
            InlineAsmOperand::SymStatic { def_id, .. } => {
                let inst = rustc_middle::ty::Instance::new_raw(
                    *def_id,
                    rustc_middle::ty::GenericArgs::empty(),
                );
                Ok(Some(crate::lower::symbol_name_for_instance(
                    tcx, &inst, traces,
                )))
            }
            _ => Ok(None),
        }
    }

    /// `sym` 占位符里的**函数**表达式 → 符号名（自由函数版，供 [`operand_text`] 用）。
    fn sym_fn_text<'tcx>(
        tcx: TyCtxt<'tcx>,
        expr: rustc_hir::Expr<'tcx>,
        traces: &crate::trace::TraceSnapshot,
    ) -> Result<String, String> {
        use rustc_middle::ty::{self, TyKind};
        let ty = tcx.typeck(expr.hir_id.owner).node_type(expr.hir_id);
        let TyKind::FnDef(def_id, args) = *ty.kind() else {
            return Err(format!("[cap:ASM_SYM] `sym` 不是函数项（实际类型 {ty}）"));
        };
        let args = args.skip_binder();
        let resolved =
            ty::Instance::try_resolve(tcx, ty::TypingEnv::fully_monomorphized(), def_id, args)
                .ok()
                .flatten();
        let instance = resolved.unwrap_or_else(|| ty::Instance::new_raw(def_id, args));
        let instance = crate::abi::body_instance(tcx, instance);
        Ok(crate::lower::symbol_name_for_instance(
            tcx, &instance, traces,
        ))
    }

    /// 把文本汇编成对象文件（`<outdir>/forge_global_asm.o`）。
    ///
    /// 走"另起 rustc（LLVM 默认后端）"这条路：包装成 `global_asm!` 从 stdin 喂进去，
    /// `--emit obj` 出对象。**必须清掉 `RUSTFLAGS`/`CARGO_ENCODED_RUSTFLAGS`**：
    /// 否则子 rustc 会再次加载本后端（`-Zcodegen-backend=<本 dylib>`）⇒ 递归。
    /// 子 rustc 必须消费调用方目标；否则交叉编译会混入宿主架构/格式的对象。
    pub fn assemble(&self, outdir: &Path, target: &str) -> Result<PathBuf, String> {
        if self.is_empty() {
            return Err("global_asm 文本为空——不应调用 assemble".to_string());
        }
        let obj = outdir.join("forge_global_asm.o");
        // 去掉 LLVM 风格的 `//` 注释（cranelift 同款处理：汇编器不认 `//`）。
        let body: String = self
            .text
            .lines()
            .map(|l| match l.find("//") {
                Some(i) => &l[..i],
                None => l,
            })
            .collect::<Vec<_>>()
            .join("\n");
        // 包装源码：`#![no_core]` + 内建 `global_asm!` 宏声明（cranelift 同款最小骨架）。
        // `{{`/`}}` 转义：文本会进 `format!`。
        let escaped = body.replace('{', "{{").replace('}', "}}");
        let src = format!(
            "#![feature(decl_macro, no_core, rustc_attrs)]\n\
             #![allow(internal_features)]\n\
             #![no_core]\n\
             #[rustc_builtin_macro]\n\
             #[rustc_macro_transparency = \"semiopaque\"]\n\
             macro global_asm() {{ /* compiler built-in */ }}\n\
             global_asm!(r###\"\n{escaped}\n\"###);\n"
        );

        let mut child = Command::new("rustc")
            .args(["--target", target])
            .args(["--crate-type", "staticlib", "--emit", "obj", "-o"])
            .arg(&obj)
            .args([
                "-",
                "-Abad_asm_style",
                "-Zunstable-options",
                "--edition",
                "2024",
            ])
            // 关键：清掉会再次加载本后端的变量（见文档注释）。
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("[cap:GLOBAL_ASM] 起 rustc 汇编子进程失败：{e}"))?;
        child
            .stdin
            .take()
            .ok_or_else(|| "[cap:GLOBAL_ASM] 子进程 stdin 不可用".to_string())?
            .write_all(src.as_bytes())
            .map_err(|e| format!("[cap:GLOBAL_ASM] 写汇编文本失败：{e}"))?;
        let out = child
            .wait_with_output()
            .map_err(|e| format!("[cap:GLOBAL_ASM] 等待汇编子进程失败：{e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "[cap:GLOBAL_ASM] global_asm! 汇编失败（{} 项）：\n{}",
                self.count,
                err.lines().take(12).collect::<Vec<_>>().join("\n")
            ));
        }
        Ok(obj)
    }
}
