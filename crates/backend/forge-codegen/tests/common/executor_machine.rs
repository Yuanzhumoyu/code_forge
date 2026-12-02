//! 在真实编译中注入 panic、取消或发射错误，其余机器组件委托 x86 后端。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use forge_codegen::machine::{
    abi::TargetABI, encoder::TargetEncoder, frame::TargetFrameLowering, isa_info::IsaInfo,
    lowering::TargetLowering, reg_info::TargetRegInfo,
};
use forge_codegen::{CancellationToken, TargetMachine};

type X86 = forge_codegen::x86::TargetMachine;

pub struct InterruptMachine {
    base: X86,
    action: AtomicUsize,
    cancel: CancellationToken,
    failing_encoder: Arc<dyn TargetEncoder<Inst = <X86 as TargetMachine>::Inst>>,
}

struct FailEncoder;
impl TargetEncoder for FailEncoder {
    type Inst = <X86 as TargetMachine>::Inst;
    fn encode(
        &self,
        _: &Self::Inst,
        _: &forge_codegen::AllocResult,
        _: &mut forge_codegen::CodeSink,
    ) -> Result<(), forge_codegen::machine::encoder::EncodeError> {
        Err(forge_codegen::machine::encoder::EncodeError::Other(
            "injected emission error".into(),
        ))
    }
}

impl InterruptMachine {
    pub fn new(action: usize, cancel: CancellationToken) -> Self {
        Self {
            base: X86::new(),
            action: AtomicUsize::new(action),
            cancel,
            failing_encoder: Arc::new(FailEncoder),
        }
    }
}

impl TargetMachine for InterruptMachine {
    type Inst = <X86 as TargetMachine>::Inst;
    type Reg = <X86 as TargetMachine>::Reg;

    fn isa_info(&self) -> &Arc<dyn IsaInfo> {
        self.base.isa_info()
    }
    fn reg_info(&self) -> &Arc<dyn TargetRegInfo<Reg = Self::Reg>> {
        self.base.reg_info()
    }
    fn abi(&self) -> &Arc<dyn TargetABI<Reg = Self::Reg>> {
        self.base.abi()
    }
    fn lowering(&self) -> &Arc<dyn TargetLowering<Inst = Self::Inst>> {
        // 元数据会在模块约定检查时读取；在指令选择入口注入，确保已取得任务额度。
        // 一次原子操作领取瞬时动作；持久发射错误模式 3 留给 encoder 消费。
        let action = self
            .action
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |action| {
                Some(if action == 3 { 3 } else { 0 })
            })
            .unwrap();
        match action {
            1 => panic!("injected backend panic"),
            2 => self.cancel.cancel(),
            _ => {}
        }
        self.base.lowering()
    }
    fn encoder(&self) -> &Arc<dyn TargetEncoder<Inst = Self::Inst>> {
        // 3 专用于发射错误事件测试，编码器真正返回 Err，覆盖正常错误路径。
        if self.action.load(Ordering::SeqCst) == 3 {
            return &self.failing_encoder;
        }
        self.base.encoder()
    }
    fn frame_lowering(&self) -> &Arc<dyn TargetFrameLowering<Inst = Self::Inst>> {
        self.base.frame_lowering()
    }
    fn int_widths(&self) -> &[u16] {
        self.base.int_widths()
    }
    fn multiword_carry(&self) -> bool {
        self.base.multiword_carry()
    }
}
