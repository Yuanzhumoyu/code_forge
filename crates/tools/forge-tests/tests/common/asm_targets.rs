//! 仓库发行谱的测试夹具。第三方测试直接构造 Adapter，不需要加入这份用例目录。
#![allow(dead_code)]
use forge_tests::asm::targets::{Adapter, AssemblyTarget};

macro_rules! fixture {
    ($function:ident, $module:ident) => {
        pub fn $function() -> Box<dyn AssemblyTarget> {
            use code_forge::backend::{TargetMachine, $module};
            let machine = $module::TargetMachine::new();
            // 本语料明确使用该发行谱的 64 位小端 ABI；通用 Adapter 没有此默认值。
            let target = forge_tests::exec::artifact::target(
                machine.isa_info().name(),
                code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
                machine.int_widths(),
            );
            Box::new(
                Adapter::new(
                    $module::Assembler,
                    $module::could_be_instruction,
                    |inst| {
                        $module::encode(inst)
                            .map(|bytes| bytes.to_vec())
                            .map_err(|e| e.to_string())
                    },
                    |bytes| {
                        let (inst, size) =
                            $module::decode(bytes).ok_or_else(|| "无法解码".to_owned())?;
                        if size != bytes.len() {
                            return Err(format!("解码只消耗 {size}/{} 字节", bytes.len()));
                        }
                        Ok($module::disassemble(&inst))
                    },
                    target,
                    machine.isa_info().code_alignment(),
                )
                .unwrap(),
            )
        }
    };
}
fixture!(x86, x86);
fixture!(riscv64, riscv64);
fixture!(aarch64, arm64);

pub fn corpus_targets() -> Vec<(&'static str, Box<dyn AssemblyTarget>)> {
    vec![
        ("x86", x86()),
        ("riscv64", riscv64()),
        ("aarch64", aarch64()),
    ]
}
