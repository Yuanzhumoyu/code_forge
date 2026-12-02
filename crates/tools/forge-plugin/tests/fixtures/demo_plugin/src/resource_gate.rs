//! 仅在资源测试中暂停一次原生指令选择；所有机器能力仍委托真实后端。
use forge_codegen::machine;
use machine::target::TargetMachine as Machine;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[path = "../../../../../../../verification/fixtures/plugin_resource_control.rs"]
mod control;

type Native = super::native::demoplugin::TargetMachine;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    Armed,
    Entered,
}

static PHASE: Mutex<Phase> = Mutex::new(Phase::Idle);
static CHANGED: Condvar = Condvar::new();

fn pause() {
    let mut phase = PHASE.lock().expect("测试门闩未中毒");
    if *phase == Phase::Armed {
        *phase = Phase::Entered;
        CHANGED.notify_all();
        drop(
            CHANGED
                .wait_while(phase, |phase| *phase == Phase::Entered)
                .expect("等待测试门闩"),
        );
    }
}

// 宿主只传整数，不跨动态库共享 Mutex、Condvar 或其他 Rust 对象。
#[unsafe(no_mangle)]
pub extern "C" fn __forge_fixture_resource_control(operation: u32) -> u32 {
    let Ok(mut phase) = PHASE.lock() else {
        return control::ERROR;
    };
    match operation {
        control::ARM if *phase == Phase::Idle => {
            *phase = Phase::Armed;
            control::OK
        }
        control::WAIT_ENTERED => {
            let Ok((phase, _)) =
                CHANGED.wait_timeout_while(phase, Duration::from_secs(30), |phase| {
                    *phase == Phase::Armed
                })
            else {
                return control::ERROR;
            };
            if *phase == Phase::Entered {
                control::OK
            } else {
                control::ERROR
            }
        }
        control::RELEASE => {
            *phase = Phase::Idle;
            CHANGED.notify_all();
            control::OK
        }
        _ => control::ERROR,
    }
}

// 类型检查同时约束导出入口与宿主使用的函数指针签名。
const _: control::ControlFn = __forge_fixture_resource_control;

#[derive(Clone)]
pub struct TargetMachine(Native);

impl TargetMachine {
    pub fn new() -> Self {
        Self(Native::new())
    }
}

impl Machine for TargetMachine {
    type Inst = <Native as Machine>::Inst;
    type Reg = <Native as Machine>::Reg;

    fn isa_info(&self) -> &Arc<dyn machine::isa_info::IsaInfo> {
        self.0.isa_info()
    }
    fn reg_info(&self) -> &Arc<dyn machine::reg_info::TargetRegInfo<Reg = Self::Reg>> {
        self.0.reg_info()
    }
    fn abi(&self) -> &Arc<dyn machine::abi::TargetABI<Reg = Self::Reg>> {
        self.0.abi()
    }
    fn lowering(&self) -> &Arc<dyn machine::lowering::TargetLowering<Inst = Self::Inst>> {
        pause();
        self.0.lowering()
    }
    fn encoder(&self) -> &Arc<dyn machine::encoder::TargetEncoder<Inst = Self::Inst>> {
        self.0.encoder()
    }
    fn frame_lowering(&self) -> &Arc<dyn machine::frame::TargetFrameLowering<Inst = Self::Inst>> {
        self.0.frame_lowering()
    }
    fn default_abi_target(&self) -> Option<forge_codegen::ir::TargetTriple> {
        self.0.default_abi_target()
    }
    fn host_abi(&self) -> Option<Arc<machine::host::HostAbi>> {
        self.0.host_abi()
    }
    fn runtime_symbols(&self) -> Option<Arc<machine::runtime_symbols::RuntimeSymbols>> {
        self.0.runtime_symbols()
    }
    fn decoder(&self) -> Option<&Arc<dyn machine::decoder::TargetDecoder<Inst = Self::Inst>>> {
        self.0.decoder()
    }
    fn int_widths(&self) -> &[u16] {
        self.0.int_widths()
    }
    fn multiword_carry(&self) -> bool {
        self.0.multiword_carry()
    }
    fn reloc_patcher(&self) -> Option<Arc<dyn machine::reloc_patcher::RelocPatcher>> {
        self.0.reloc_patcher()
    }
    fn disassembler(
        &self,
    ) -> Option<&Arc<dyn machine::disasm::TargetDisassembler<Inst = Self::Inst>>> {
        self.0.disassembler()
    }
    fn assembler(
        &self,
    ) -> Option<&Arc<dyn machine::assembler::TargetAssembler<Inst = Self::Inst>>> {
        self.0.assembler()
    }
}
