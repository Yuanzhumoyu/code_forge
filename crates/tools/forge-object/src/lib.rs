//! Forge Object — ELF/PE/Mach-O object file writer.

mod cfi;
mod compose;
mod data_emission;
mod data_expression;
mod debug;
mod elf;
mod input;
mod module;
pub mod object_writer;
mod relocation_bits;
mod storage;
mod symbol;
pub mod target;

pub use compose::compose_objects;
pub use debug::{DebugRelocation, DebugSection, DebugTarget};
pub use forge_abi_model::LinkRelocTable;
pub use input::{ObjectData, ObjectFunction, ObjectInitializer, ObjectInput, ObjectLayout};
pub use module::write_module;
pub use object_writer::ObjectWriter;
pub use target::TargetConfig;
