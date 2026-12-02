//! Windows 动态 TLS：一个进程级索引、一份每线程实例链表。
//!
//! INIT_ONCE 发布唯一索引，TLS 保存线程状态，静态地址以模板符号作键。线程句柄
//! 的单次 wait 在线程结束后回收所有实例，fiber 的切换和删除不影响线程局部身份。
//! 所有结构布局/尺寸整数来自目标数据，DWORD/BOOL 固定 I32；仅系统 ABI 已支持的
//! Windows 目标可使用本运行时。回调代码的生命周期约束见 thread.rs。

use crate::compile::Compilation;
use crate::error::ForgeError;
use crate::func_ref::FuncRefTable;
use crate::prelude::*;

#[cfg(test)]
mod tests;
mod thread;

pub(crate) const TLS_RUNTIME: &str = "__forge_tls_addr";
pub(crate) const PROCESS: &str = "__forge_tls_process";
const THREAD: &str = "__forge_tls_thread";
const CLEANUP: &str = "__forge_tls_cleanup";

pub(crate) fn tls_init_sym(sym: &str) -> String {
    format!("__forge_tls_init_{sym}")
}

struct Record {
    offsets: Vec<u64>,
    size: u64,
    align: u64,
}
impl Record {
    fn new(types: &TypeContext, fields: Vec<TypeId>) -> Self {
        let mut types = types.borrow_mut();
        let count = fields.len();
        let ty = types.struct_anon(fields, false);
        Self {
            offsets: (0..count)
                .map(|i| u64::from(types.field_offset(ty, i as u32).unwrap()))
                .collect(),
            size: u64::from(types.size_bytes(ty)),
            align: u64::from(types.alignment(ty)),
        }
    }
}

pub(crate) struct TlsLayout {
    types: TypeContext,
    size_ty: TypeId,
    process: Record, // INIT_ONCE, DWORD index
    state: Record,   // node head, real thread handle, registered wait handle
    node: Record,    // next, template key, payload, payload allocation size, payload alignment
    instruction_trace: bool,
}
impl TlsLayout {
    pub(crate) fn new(data: DataLayout, instruction_trace: bool) -> Result<Self, ForgeError> {
        let &(bytes, align) = data
            .pointer_layout
            .get(&0)
            .ok_or_else(|| ForgeError::Message("TLS requires a target pointer layout".into()))?;
        let size_ty = match bytes {
            4 => TypeId::I32,
            8 => TypeId::I64,
            _ => {
                return Err(ForgeError::Message(format!(
                    "Windows TLS does not support {bytes}-byte pointers"
                )));
            }
        };
        if !align.is_power_of_two() {
            return Err(ForgeError::Message("invalid TLS pointer alignment".into()));
        }
        let types = TypeContext::new();
        types.borrow_mut().set_data_layout(data);
        let process = Record::new(&types, vec![TypeId::PTR, TypeId::I32]);
        let state = Record::new(&types, vec![TypeId::PTR; 3]);
        let node = Record::new(
            &types,
            vec![TypeId::PTR, TypeId::PTR, TypeId::PTR, size_ty, size_ty],
        );
        Ok(Self {
            types,
            size_ty,
            process,
            state,
            node,
            instruction_trace,
        })
    }
    pub(crate) fn process_data(&self) -> (Vec<u8>, u64) {
        (vec![0; self.process.size as usize], self.process.align)
    }
    fn builder(&self, name: &str, params: &[(TypeId, &str)], rets: &[TypeId]) -> FunctionBuilder {
        FunctionBuilder::new(
            name,
            self.types.clone(),
            FunctionSignature::new(params, rets),
        )
        .with_instruction_trace(self.instruction_trace)
    }
    fn field(&self, b: &mut FunctionBuilder, base: Value, record: &Record, index: usize) -> Value {
        let offset = b.const_int(record.offsets[index], self.size_ty);
        b.gep(base, &[offset], TypeId::I8)
    }
    fn allocate(
        &self,
        b: &mut FunctionBuilder,
        table: &mut FuncRefTable,
        record: &Record,
    ) -> Value {
        let size = b.const_int(record.size, self.size_ty);
        let align = b.const_int(record.align, self.size_ty);
        call(b, table, "__rust_alloc", &[size, align], &[TypeId::PTR])[0]
    }
    fn free(
        &self,
        b: &mut FunctionBuilder,
        table: &mut FuncRefTable,
        value: Value,
        record: &Record,
    ) {
        let size = b.const_int(record.size, self.size_ty);
        let align = b.const_int(record.align, self.size_ty);
        call(b, table, "__rust_dealloc", &[value, size, align], &[]);
    }
}
fn call(
    b: &mut FunctionBuilder,
    table: &mut FuncRefTable,
    name: &str,
    args: &[Value],
    rets: &[TypeId],
) -> Vec<Value> {
    b.call(FuncRef::new(table.intern(name)), args, rets)
}
fn abort(b: &mut FunctionBuilder, table: &mut FuncRefTable) {
    let code = b.const_int(3, TypeId::I32);
    call(b, table, "ExitProcess", &[code], &[]);
    b.unreachable();
}

pub(crate) fn build_tls_runtime(
    table: &mut FuncRefTable,
    compilation: &Compilation,
    options: &CompileOptions,
    data: DataLayout,
) -> Result<Vec<(String, CompiledFunction)>, ForgeError> {
    let target = TlsLayout::new(
        data,
        crate::trace::trace_enabled("IR", compilation.traces()),
    )?;
    [
        address(table, &target)?,
        thread::get(table, &target)?,
        thread::cleanup(table, &target)?,
    ]
    .into_iter()
    .map(|f| Ok((f.name.to_string(), compilation.compile(&f, options)?)))
    .collect()
}

fn address(table: &mut FuncRefTable, target: &TlsLayout) -> Result<Function, ForgeError> {
    let mut b = target.builder(
        TLS_RUNTIME,
        &[
            (TypeId::PTR, "template"),
            (target.size_ty, "size"),
            (target.size_ty, "align"),
        ],
        &[TypeId::PTR],
    );
    let (entry, p) = b.create_entry_block();
    let (scan, nodes) = b.create_block_with_params(&[(TypeId::PTR, "node")]);
    let compare = b.create_block();
    let found = b.create_block();
    let next = b.create_block();
    let allocate = b.create_block();
    let allocate_payload = b.create_block();
    let publish = b.create_block();
    let release_node = b.create_block();
    let die = b.create_block();
    b.switch_to_block(entry);
    let state = call(&mut b, table, THREAD, &[], &[TypeId::PTR])[0];
    let head_addr = target.field(&mut b, state, &target.state, 0);
    let head = b.load(head_addr, TypeId::PTR);
    b.jump(scan, &[head]);
    b.switch_to_block(scan);
    let exists = b.is_not_null(nodes[0]);
    b.branch(exists, compare, &[], allocate, &[]);
    b.switch_to_block(compare);
    let key_addr = target.field(&mut b, nodes[0], &target.node, 1);
    let key = b.load(key_addr, TypeId::PTR);
    let same = b.icmp(IntCC::Eq, key, p[0]);
    b.branch(same, found, &[], next, &[]);
    b.switch_to_block(found);
    let payload_addr = target.field(&mut b, nodes[0], &target.node, 2);
    let payload = b.load(payload_addr, TypeId::PTR);
    b.ret(&[payload]);
    b.switch_to_block(next);
    let next_addr = target.field(&mut b, nodes[0], &target.node, 0);
    let next_node = b.load(next_addr, TypeId::PTR);
    b.jump(scan, &[next_node]);
    b.switch_to_block(allocate);
    let node = target.allocate(&mut b, table, &target.node);
    let ok = b.is_not_null(node);
    b.branch(ok, allocate_payload, &[], die, &[]);
    b.switch_to_block(allocate_payload);
    let zero = b.const_int(0, target.size_ty);
    let one = b.const_int(1, target.size_ty);
    let empty = b.icmp(IntCC::Eq, p[1], zero);
    // ZST 也要返回非空、对齐且地址稳定的块；复制长度仍为零。
    let size = b.select(empty, one, p[1]);
    let payload = call(&mut b, table, "__rust_alloc", &[size, p[2]], &[TypeId::PTR])[0];
    let ok = b.is_not_null(payload);
    b.branch(ok, publish, &[], release_node, &[]);
    b.switch_to_block(publish);
    call(
        &mut b,
        table,
        "memcpy",
        &[payload, p[0], p[1]],
        &[TypeId::PTR],
    );
    for (i, value) in [head, p[0], payload, size, p[2]].into_iter().enumerate() {
        let field = target.field(&mut b, node, &target.node, i);
        b.store(value, field);
    }
    // 线程结束前只有当前线程访问链表；wait 回调在线程句柄发信号后才取得所有权。
    b.store(node, head_addr);
    b.ret(&[payload]);
    b.switch_to_block(release_node);
    target.free(&mut b, table, node, &target.node);
    b.jump(die, &[]);
    b.switch_to_block(die);
    abort(&mut b, table);
    Ok(b.finish()?)
}
