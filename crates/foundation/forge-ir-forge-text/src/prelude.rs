//! 拆分后各实现模块共享的导入（集中一处，避免重复与漂移）。
#![allow(unused_imports)]

pub(crate) use crate::attrs::{
    function_attrs_text, global_prefix, mem_flags_text, param_attrs_text,
};
pub(crate) use crate::common::fmt_type;
pub(crate) use crate::consts::{const_text, operand};
pub(crate) use crate::function::function_text;
pub(crate) use crate::names::{block_label, block_name, build_names, value_name};
pub(crate) use forge_ir::entity::map::SecondaryMap;
pub(crate) use forge_ir::ir::dfg::ValueDef;
pub(crate) use forge_ir::ir::function::{Function, Module};
pub(crate) use forge_ir::ir::immediate::Immediate;
pub(crate) use forge_ir::ir::opcode::Opcode;
pub(crate) use forge_ir::ir::types::{FunctionSignature, TypeStore};
pub(crate) use forge_ir::{Block, ConstId, Endianness, TermKind, TypeId, Value};
pub(crate) use std::fmt::Write as _;
