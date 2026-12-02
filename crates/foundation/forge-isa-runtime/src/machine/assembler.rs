//! TargetAssembler — 汇编文本 → 指令接口。
//!
//! ISA-DSL 生成代码的每 ISA `Assembler` 直接实现 `parse_insts`（表驱动 asm
//! 模板，无 v11 的 lalrpop parser / AsmLine 中间表示层）。

/// 汇编错误。
#[derive(Debug, Clone, thiserror::Error)]
pub enum AsmError {
    #[error("parse error: {0}")]
    ParseError(String),
    #[error("undefined label: {0}")]
    UndefinedLabel(String),
    #[error("ambiguous instruction: {0}")]
    Ambiguous(String),
    #[error("type mismatch: {mnemonic} operand {index} expected {expected}, got {got}")]
    TypeMismatch {
        mnemonic: String,
        index: usize,
        expected: String,
        got: String,
    },
    #[error("{0}")]
    Other(String),
}

/// GNU as／LLVM MC 的块注释按空白处理，保留字节偏移和换行供模板与诊断定位。
/// 引号内的注释标记是字面文本；不解释各 ISA 独立声明的行注释字符。
pub fn mask_block_comments(source: &str) -> Result<String, AsmError> {
    let bytes = source.as_bytes();
    let mut output = bytes.to_vec();
    let mut index = 0;
    let mut quote = None;
    while index < bytes.len() {
        if let Some(delimiter) = quote {
            if bytes[index] == b'\\' {
                index = (index + 2).min(bytes.len());
                continue;
            }
            if bytes[index] == delimiter {
                quote = None;
            }
        } else if matches!(bytes[index], b'\'' | b'"') {
            quote = Some(bytes[index]);
        } else if bytes[index..].starts_with(b"/*") {
            let start = index;
            index += 2;
            while index < bytes.len() && !bytes[index..].starts_with(b"*/") {
                index += 1;
            }
            if index == bytes.len() {
                return Err(AsmError::ParseError(format!(
                    "unterminated block comment at byte {start}"
                )));
            }
            index += 2;
            for byte in &mut output[start..index] {
                if !matches!(*byte, b'\r' | b'\n') {
                    *byte = b' ';
                }
            }
            continue;
        }
        index += 1;
    }
    // 注释内的每个字节变为空格，外部 UTF-8 完整保留，故转换不会失败。
    Ok(String::from_utf8(output).expect("masked assembly remains UTF-8"))
}

/// 汇编器。
pub trait TargetAssembler: Send + Sync + 'static {
    type Inst: super::inst::MachineInst;

    /// 解析 ASM 源码 → 指令列表（含标签解析）。
    fn parse_insts(&self, source: &str) -> Result<Vec<Self::Inst>, AsmError>;

    /// 解析 ASM 源码，并允许**文本里出现、定义在文本之外**的标签（v27 M6-94）。
    ///
    /// `external` = `(名字, Block)`：目标是 CFG 身份，不是源文本里的数值位移。
    /// 不得乘标签槽的 unit，也不得按目标指针位宽截断；真正位移由布局后重定位计算。
    /// 外部标签只能用于标签操作数，不能参与立即数运算。默认实现：
    ///
    /// - 没有外部标签 ⇒ 退化为 [`Self::parse_insts`]（零行为变化）；
    /// - 有外部标签 ⇒ **明确拒绝**（不认识这个能力的 ISA 不该静默按别的语义解析）。
    fn parse_insts_with_labels(
        &self,
        source: &str,
        external: &[(&str, crate::prelude::Block)],
    ) -> Result<Vec<Self::Inst>, AsmError> {
        if external.is_empty() {
            self.parse_insts(source)
        } else {
            Err(AsmError::Other(
                "本 ISA 的汇编器不支持外部标签（inline asm 的 label 操作数）".to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_comments_keep_token_boundaries_lines_and_quoted_literals() {
        let text =
            "/*{0:e}中文*/\nmov/* one */ r0, r1\n.ascii \"/*literal*/\\\"end\"\n/*跨行\n末尾*/";
        let result = mask_block_comments(text).unwrap();
        assert_eq!(result.len(), text.len());
        assert_eq!(result.matches('\n').count(), text.matches('\n').count());
        assert!(result.contains("mov          r0, r1"));
        assert!(result.contains("\"/*literal*/\\\"end\""));
        assert!(!result.contains("中文"));
        assert!(!result.contains("{0:e}"));
        assert!(mask_block_comments("mov r0, r1 /*missing").is_err());
    }
}
