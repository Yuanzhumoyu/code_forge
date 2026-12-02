//! 汇编测试适配器由调用方提供真实能力；此处不维护 ISA 目录或目标布局默认值。
use super::classify::{AsmTarget, ParseErr};
use code_forge::backend::machine::assembler::{AsmError, TargetAssembler};
use code_forge::backend::{CompiledFunction, TargetSpec};
use std::sync::Arc;

/// 解析、编码与反汇编使用同一个适配实例，避免按名字再次选择另一份实现。
pub trait AssemblyTarget: AsmTarget {
    fn assemble(&self, source: &str) -> Result<CompiledFunction, String>;
    fn disassemble(&self, bytes: &[u8]) -> Result<String, String>;
}

type Encode<I> = fn(&I) -> Result<Vec<u8>, String>;

pub struct Adapter<A: TargetAssembler> {
    assembler: A,
    probe: fn(&str) -> bool,
    encode: Encode<A::Inst>,
    disassemble: fn(&[u8]) -> Result<String, String>,
    target: Arc<TargetSpec>,
    alignment: u32,
}

impl<A: TargetAssembler> Adapter<A> {
    /// 布局、指令对齐和编码方法是调用方独立交付的事实；适配器不从指针宽度猜测。
    pub fn new(
        assembler: A,
        probe: fn(&str) -> bool,
        encode: Encode<A::Inst>,
        disassemble: fn(&[u8]) -> Result<String, String>,
        target: Arc<TargetSpec>,
        alignment: u32,
    ) -> Result<Self, String> {
        if !alignment.is_power_of_two() {
            return Err(format!("非法代码对齐 {alignment}"));
        }
        Ok(Self {
            assembler,
            probe,
            encode,
            disassemble,
            target,
            alignment,
        })
    }
}

impl<A: TargetAssembler> AsmTarget for Adapter<A> {
    fn isa(&self) -> &str {
        self.target.isa()
    }
    fn parse(&self, source: &str) -> Result<usize, ParseErr> {
        self.assembler
            .parse_insts(source)
            .map(|insts| insts.len())
            .map_err(|e| match e {
                AsmError::UndefinedLabel(_) => ParseErr::UndefinedLabel,
                other => ParseErr::Other(other.to_string()),
            })
    }
    fn could_be_instruction(&self, source: &str) -> bool {
        (self.probe)(source)
    }
}

impl<A: TargetAssembler> AssemblyTarget for Adapter<A> {
    fn assemble(&self, source: &str) -> Result<CompiledFunction, String> {
        let insts = self
            .assembler
            .parse_insts(source)
            .map_err(|e| format!("parse: {e}"))?;
        let mut code = Vec::new();
        for inst in insts {
            code.extend((self.encode)(&inst)?);
        }
        if code.is_empty() {
            return Err("汇编结果为空，不能作为可执行函数".into());
        }
        Ok(CompiledFunction {
            target: self.target.clone(),
            alignment: self.alignment,
            code_size: code.len(),
            code,
            relocations: Vec::new(),
            line_entries: Vec::new(),
            cfi: None,
            stack_objects: Vec::new(),
        })
    }
    fn disassemble(&self, bytes: &[u8]) -> Result<String, String> {
        (self.disassemble)(bytes)
    }
}
