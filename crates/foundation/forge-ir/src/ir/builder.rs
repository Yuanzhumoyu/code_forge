//! IR 构建器。
//!
//! `FunctionBuilder` — 创建 Function/Blocks，并支持直接发射指令 (委托给内部 IRBuilder)。
//! `IRBuilder` — 低级指令构建器。
//!
//! # Example
//! ```ignore
//! let mut fb = FunctionBuilder::new("add", TypeStore::new(), sig);
//! fb.create_block_here();
//! let v = fb.constant(42i32);
//! fb.ret(&[v]);
//! let func = fb.finish().expect("build");
//! ```

use crate::ir::types::Vector;

use crate::error::IrError;

use crate::analysis::debug_info::SourceLocation;
use crate::entity::*;
use crate::ir::function::{Function, ParamAttributes};
use crate::ir::immediate::Immediate;
use crate::ir::inst_flags::InstFlags;
use crate::ir::mem_flags::MemFlags;
use crate::ir::opcode::{FloatCC, IntCC, Opcode};
use crate::ir::types::{FunctionSignature, TypeContext};
use crate::util::imm_str::ImmStr;
use smallvec::SmallVec;

// === 指令构建宏（IRBuilder 方法样板）===
// 二元/一元运算的类型断言 + upcast + emit1 高度重复，用宏生成：
// - `int_binop!`     整数二元（结果 = upcast）
// - `int_binop_ub!`  整数二元（带 MAY_UB：sat）
// - `float_binop!`   浮点二元（结果 = upcast）
// - `unop_int!` / `unop_float!`  一元
// - `overflow_binop!`  溢出二元（返回 (value, overflow_i1)）
macro_rules! int_binop {
    ($name:ident, $op:ident) => {
        #[doc = concat!("整数二元运算（`Opcode::", stringify!($op), "`）：结果类型 = 两操作数 upcast 后的公共类型；语义/UB/副作用见该 opcode 的生成文档。")]
        pub fn $name(&mut self, a: Value, b: Value) -> Value {
            let at = self.type_of(a);
            let bt = self.type_of(b);
            if !(self.ty_is_int(at) && self.ty_is_int(bt)) {
                self.record_error(concat!(stringify!($name), " only support int"));
                return self.emit1(Opcode::$op, vec![a, b], vec![], at, InstFlags::NONE);
            }
            let t = self.upcast_or_error(at, bt, stringify!($name));
            self.emit1(Opcode::$op, vec![a, b], vec![], t, InstFlags::NONE)
        }
    };
}
macro_rules! int_binop_ub {
    ($name:ident, $op:ident) => {
        #[doc = concat!("整数二元运算（`Opcode::", stringify!($op), "`）：可能有 UB 的档（除零/溢出）——语义见该 opcode 的生成文档。")]
        pub fn $name(&mut self, a: Value, b: Value) -> Value {
            let at = self.type_of(a);
            let bt = self.type_of(b);
            if !(self.ty_is_int(at) && self.ty_is_int(bt)) {
                self.record_error(concat!(stringify!($name), " only support int"));
                return self.emit1(Opcode::$op, vec![a, b], vec![], at, InstFlags::MAY_UB);
            }
            let t = self.upcast_or_error(at, bt, stringify!($name));
            self.emit1(Opcode::$op, vec![a, b], vec![], t, InstFlags::MAY_UB)
        }
    };
}
macro_rules! float_binop {
    ($name:ident, $op:ident) => {
        #[doc = concat!("浮点二元运算（`Opcode::", stringify!($op), "`）：按 IEEE-754 舍入，不 trap；语义见该 opcode 的生成文档。")]
        pub fn $name(&mut self, a: Value, b: Value) -> Value {
            let at = self.type_of(a);
            let bt = self.type_of(b);
            if !(self.ctx.is_float(at) && self.ctx.is_float(bt)) {
                self.record_error(concat!(stringify!($name), " only support float"));
                return self.emit1(Opcode::$op, vec![a, b], vec![], at, InstFlags::NONE);
            }
            let t = self.upcast_or_error(at, bt, stringify!($name));
            self.emit1(Opcode::$op, vec![a, b], vec![], t, InstFlags::NONE)
        }
    };
}
macro_rules! unop_int {
    ($name:ident, $op:ident) => {
        #[doc = concat!("整数一元运算（`Opcode::", stringify!($op), "`）：结果与操作数同宽；语义/UB 见该 opcode 的生成文档。")]
        pub fn $name(&mut self, a: Value) -> Value {
            let t = self.type_of(a);
            if !self.ty_is_int(t) {
                self.record_error(concat!(stringify!($name), " only support int"));
            }
            self.emit1(Opcode::$op, vec![a], vec![], t, InstFlags::NONE)
        }
    };
}
macro_rules! unop_float {
    ($name:ident, $op:ident) => {
        #[doc = concat!("浮点一元运算（`Opcode::", stringify!($op), "`）：保持浮点类型；语义见该 opcode 的生成文档。")]
        pub fn $name(&mut self, a: Value) -> Value {
            let t = self.type_of(a);
            if !self.ctx.is_float(t) {
                self.record_error(concat!(stringify!($name), " only support float"));
            }
            self.emit1(Opcode::$op, vec![a], vec![], t, InstFlags::NONE)
        }
    };
}
macro_rules! overflow_binop {
    ($name:ident, $op:ident) => {
        #[doc = concat!("带标志的二元运算（`Opcode::", stringify!($op), "`）：返回（结果, 标志）两个值；语义见该 opcode 的生成文档。")]
        pub fn $name(&mut self, a: Value, b: Value) -> (Value, Value) {
            let at = self.type_of(a);
            let bt = self.type_of(b);
            let t = if self.ty_is_int(at) && self.ty_is_int(bt) {
                self.upcast_or_error(at, bt, stringify!($name))
            } else {
                self.record_error(concat!(stringify!($name), " only support int"));
                at
            };
            let results = self.emit(
                Opcode::$op,
                vec![a, b],
                vec![],
                &[t, self.ctx.bool_ty()],
                InstFlags::MAY_UB,
            );
            (results[0], results[1])
        }
    };
}

/// IR 构建器：按函数增量发射指令与块（方法面见各 opcode 的构建入口）。
pub struct FunctionBuilder {
    /// 正在构建的函数。**解析器 crate 需要直接读写函数实体**（属性、符号、
    /// 边实参与终结符替换），因此与 Cranelift 的 `FunctionBuilder` 一样公开；
    /// builder 的块/位置不变量仍由方法维护，调用方不要手动改 `cur_block` 等状态。
    pub func: Function,
    ctx: TypeContext,
    cur_block: Block,
    block_open: bool,
    /// Current source location — applied to all instructions emitted until changed.
    current_loc: Option<SourceLocation>,
    instruction_trace: bool,
    /// 构建期间捕获的首个语义错误（如类型不匹配）；在 `finish()` 时统一返回，
    /// 避免前端或库调用方因类型错误直接 panic。
    first_error: Option<IrError>,
}

impl FunctionBuilder {
    /// 建函数构建器：给函数名、类型上下文与签名；参数值由 create_entry_block 产生。
    pub fn new(name: impl Into<ImmStr>, ctx: TypeContext, signature: FunctionSignature) -> Self {
        let cc = signature.calling_convention.clone();
        let sig_ref = ctx.register_signature(signature);
        let func = Function::new(name, ctx.clone(), sig_ref, cc);
        Self {
            func,
            ctx,
            cur_block: Block(0),
            block_open: false,
            current_loc: None,
            instruction_trace: false,
            first_error: None,
        }
    }

    /// 记录构建期间的首个语义错误（仅保留最早现场，避免级联噪音）。
    fn record_error(&mut self, msg: impl Into<String>) {
        if self.first_error.is_none() {
            self.first_error = Some(IrError::Semantic(msg.into()));
        }
    }

    /// 查询构建器是否已记录语义错误。
    pub fn has_error(&self) -> bool {
        self.first_error.is_some()
    }

    /// 查询当前基本块是否仍处于未终止（可继续发射指令）状态。
    pub fn is_block_open(&self) -> bool {
        self.block_open
    }

    /// 尝试对两类型做 upcast；失败时记录错误并返回左操作数类型以便继续构建。
    fn upcast_or_error(&mut self, a: TypeId, b: TypeId, op: &str) -> TypeId {
        match self.upcast_ty(a, b) {
            Some(t) => t,
            None => {
                self.record_error(format!("{op}: incompatible operand types {a:?} and {b:?}"));
                a
            }
        }
    }

    /// 开启或关闭本构建器的逐指令追踪；默认关闭，不读取进程环境。
    pub fn with_instruction_trace(mut self, enabled: bool) -> Self {
        self.instruction_trace = enabled;
        self
    }

    /// 取只读类型上下文（查或建类型用），不改变构建器状态。
    pub fn type_ctx(&self) -> &TypeContext {
        &self.ctx
    }

    /// 声明函数参数属性，索引与签名参数一致；应在创建入口前设置。
    /// sret 描述输出地址的 ABI 身份，不能通过参数名字或普通指针类型推断。
    pub fn set_param_attrs(&mut self, attrs: Vec<ParamAttributes>) {
        self.func.param_attrs = attrs;
    }

    /// 设置目标的 IR 数据布局（指针宽度/端序/对齐）。
    ///
    /// 必须在本函数构建指令**之前**调用：`TypeStore` 的 `PTR` 宽度、
    /// `size_of/align_of` 都从这里派生。`forge-rustc` 按 rustc target 设置；
    /// 32/16 位目标不再沿用默认 x86_64。
    pub fn set_data_layout(&mut self, dl: crate::ir::data_layout::DataLayout) {
        self.ctx.borrow_mut().set_data_layout(dl);
    }

    /// 该类型是否为整数——**走 type store**，因此任意位宽（`i1`/`i3`/`i31`/`i1024`）都正确。
    ///
    /// 与 `TypeId::is_int()` 的区别：后者是内建类型枚举的固定表，看不到任意位宽类型。
    /// builder 的类别断言一律走本方法（v27 M5 · 任意位宽整数）。
    /// 语义与 `TypeId::is_int()` 保持**同集**：指针也算（`Isub` 的 ptr-diff 等既有用法依赖它）。
    fn ty_is_int(&self, t: TypeId) -> bool {
        let store = self.type_ctx().borrow();
        store.is_int(t) || store.is_ptr(t)
    }

    /// 两类型的公共上层类型（**任意位宽**；见 `TypeStore::upcast`）。
    fn upcast_ty(&self, a: TypeId, b: TypeId) -> Option<TypeId> {
        self.type_ctx().upcast(a, b)
    }

    /// 设置后续发射指令的源码位置（B1 per-statement line-tables：
    /// forge-rustc 每条 MIR statement lower 前调用，loc 附加到每条
    /// forge-ir 指令（Instruction.loc），主库 emission 据此生成
    /// (机器码偏移, 行) 行号表）。
    pub fn set_current_loc(&mut self, loc: Option<SourceLocation>) {
        self.current_loc = loc;
    }

    /// 返回 Value 的代码生成类型（该值不存在时返回 `None`）。
    ///
    /// 跨 crate 查询值类型的唯一公开入口——外部不得直接访问
    /// `func.dfg`（P3.1：`func` 字段已收为 `pub(crate)`）。
    pub fn value_type(&self, value: Value) -> Option<TypeId> {
        self.func.dfg.value_type(value)
    }

    /// 构建期间查询稳定的定义身份，供源位置/调试对象登记使用。
    pub fn value_def(&self, value: Value) -> Option<crate::ValueDef> {
        self.func.dfg.value_def(value).copied()
    }

    /// 为指定指令追加标志位（如调试信息引用的局部 `Alloca` 标记 `SIDE_EFFECT` 以阻止优化消除）。
    pub fn add_inst_flags(&mut self, inst: Inst, flags: InstFlags) {
        self.func.dfg.inst_mut(inst).flags |= flags;
    }

    // --- 块管理 ---
    /// 建入口块并返回它的参数值；每个函数只应调用一次。
    pub fn create_entry_block(&mut self) -> (Block, Vec<Value>) {
        let param_tys = self.func.param_types();
        let (block, params) = self.func.dfg.make_block_with_params(&param_tys);
        self.func.layout.push(block);
        self.func.entry_block = Some(block);
        self.cur_block = block;
        self.block_open = true;
        (block, params)
    }
    /// 可选绑定：给 value 绑定一个名称（display/调试输出用 `%name`）。
    /// 名称绑定是可选的——不绑定则 display 自动编号；重复绑定同名值由
    /// display 消歧（`%x`、`%x_1`…）保证输出 SSA 唯一。同名重复绑定覆盖更新。
    pub fn bind_name(&mut self, value: Value, name: &str) -> &mut Self {
        let name_id = self.ctx.borrow_mut().intern_str(name);
        self.func.value_names.insert(value, name_id);
        self
    }

    /// 可选绑定：给 block 绑定一个名称（display 输出 `%name` 作为块标签）。
    pub fn bind_block_name(&mut self, block: Block, name: &str) -> &mut Self {
        let name_id = self.ctx.borrow_mut().intern_str(name);
        self.func.block_names.insert(block, name_id);
        self
    }

    /// 建带 N 个参数的新块并切换为当前块，返回块与参数值（个数由泛型 N 静态保证）。
    pub fn create_block_here_with<const N: usize>(
        &mut self,
        params: [(TypeId, &str); N],
    ) -> (Block, [Value; N]) {
        let (block, values) = self.create_block_with_params(&params);
        self.cur_block = block;
        self.block_open = true;
        let arr: [Value; N] = values.try_into().unwrap_or_else(|_| {
            panic!("create_block_here_with: expected {N} params");
        });
        (block, arr)
    }

    /// 在指定块里执行闭包 f，结束后把当前块切回原来那个（构建嵌套块用）。
    pub fn build_block<R, F>(&mut self, block: Block, f: F) -> R
    where
        F: FnOnce(&mut Self) -> R,
    {
        let prev = self.cur_block;
        let prev_open = self.block_open;
        self.cur_block = block;
        self.block_open = true;
        let result = f(self);
        self.cur_block = prev;
        self.block_open = prev_open;
        result
    }

    /// 收尾：关闭当前块、校验并返回构建好的 Function；调用后本构建器不应再用。
    pub fn finish(mut self) -> Result<Function, IrError> {
        if let Some(err) = self.first_error {
            return Err(err);
        }
        // 防御：每个基本块必须已终止（ret/jump/branch/unreachable/switch）。
        // 漏写时块终结符为 `None`，会被编译期无条件 lower 成 UD2，运行到该块即
        // 非法指令崩溃（曾导致 forge-tests 进程 0xC000001D）。
        for (i, bd) in self.func.dfg.block_data_iter().enumerate() {
            if bd.terminator.is_none() {
                return Err(IrError::Internal(format!(
                    "FunctionBuilder::finish: fn {} block {i} has no explicit terminator — \
                     each block must end with ret/jump/branch/unreachable/switch",
                    self.func.name
                )));
            }
        }
        self.func.types = self.ctx;
        Ok(self.func)
    }

    /// 构造向量常量（lane 值列表；元素类型由 `T` 推导）。
    ///
    /// 常量命名家族：`const_int` / `const_float` / `const_bool` / `const_big` /
    /// **`const_vector`**（本函数）——与池侧 `intern_*` 呼应。
    ///
    /// 元素按 LE 字节序拼接存储（u128 → 16 字节，全位宽不丢失）；大端框架用
    /// [`Self::const_vector_endian`]。端序随常量记进池，DSL 还原时按 `from_le`/`from_be`。
    ///
    /// ```
    /// # use forge_ir::ir::builder::FunctionBuilder;
    /// # use forge_ir::{TypeContext, FunctionSignature, TypeId};
    /// let sig = FunctionSignature::new(&[], &[TypeId::F32]);
    /// let mut b = FunctionBuilder::new("f", TypeContext::new(), sig);
    /// b.create_block_here();
    /// let v = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0]); // <4 x f32>
    /// ```
    pub fn const_vector<T: Vector>(&mut self, lanes: Vec<T>) -> Value {
        self.const_vector_endian(lanes, Endianness::Little)
    }

    /// 显式端序版：按 `endian` 把各元素值转字节（Little → `to_le_bytes`、
    /// Big → `to_be_bytes`）拼接存储。大端框架的数值常量用这个。
    pub fn const_vector_endian<T: Vector>(&mut self, lanes: Vec<T>, endian: Endianness) -> Value {
        let len = lanes.len() as u32;
        let data: Vec<u8> = lanes
            .into_iter()
            .flat_map(|lane| lane.lane_bytes(endian))
            .collect();
        let ty = self.ctx.vector_ty(T::vector_ty(), len);
        self.const_vector_bytes_endian(data, ty, endian)
    }

    /// 便捷：从静态数组构造向量常量（`[T; N]` 版，空数组断言）。
    ///
    /// ```
    /// # use forge_ir::ir::builder::FunctionBuilder;
    /// # use forge_ir::{TypeContext, FunctionSignature, TypeId};
    /// let sig = FunctionSignature::new(&[], &[TypeId::F32]);
    /// let mut b = FunctionBuilder::new("f", TypeContext::new(), sig);
    /// b.create_block_here();
    /// let v = b.const_vector_array([1.0f32, 2.0, 3.0, 4.0]); // <4 x f32>
    /// ```
    pub fn const_vector_array<const N: usize, T: Vector>(&mut self, v: [T; N]) -> Value {
        assert!(N != 0, "const_vector_array: 数组长度不能为 0");
        let data: Vec<u8> = v
            .into_iter()
            .flat_map(|lane| lane.lane_bytes(Endianness::Little))
            .collect();
        let ty = self.ctx.vector_ty(T::vector_ty(), N as u32);
        self.const_vector_bytes(data, ty)
    }
}

// ============================================================
// 指令方法（单层 FunctionBuilder —— 原 IRBuilder 方法体并入）
// ============================================================
impl FunctionBuilder {
    /// 创建带参数类型的基本块（无参数名），并切换到该块。
    pub fn create_block_with_tys(&mut self, param_tys: &[TypeId]) -> (Block, Vec<Value>) {
        let (block, param_values) = self.func.append_block(param_tys);
        if self.func.entry_block.is_none() {
            self.func.entry_block = Some(block);
        }
        self.cur_block = block;
        self.block_open = true;
        (block, param_values)
    }
    /// 建一个游离块，不切换当前块。
    pub fn create_block(&mut self) -> Block {
        let (block, _) = self.func.append_block(&[]);
        if self.func.entry_block.is_none() {
            self.func.entry_block = Some(block);
        }
        block
    }

    /// 建块并立即切换为当前块。
    pub fn create_block_here(&mut self) -> Block {
        let id = self.create_block();
        self.switch_to_block(id);
        id
    }
    /// 建带参数值的块，并切换到该块；非空参数名会绑定到对应值。
    pub fn create_block_with_params(&mut self, params: &[(TypeId, &str)]) -> (Block, Vec<Value>) {
        let param_tys: Vec<TypeId> = params.iter().map(|(t, _)| *t).collect();
        let (block, values) = self.create_block_with_tys(&param_tys);
        for ((_, name), v) in params.iter().zip(values.iter()) {
            if !name.is_empty() {
                self.bind_name(*v, name);
            }
        }
        (block, values)
    }
    /// 切换当前块（目标块必须尚未填充）。
    pub fn switch_to_block(&mut self, block: Block) {
        self.cur_block = block;
        self.block_open = true;
    }
    /// 取当前块；没有打开块时返回 None。
    pub fn current_block(&self) -> Block {
        self.cur_block
    }
    /// 取某块的参数值列表（按声明序）。
    pub fn block_params(&self, block: Block) -> Vec<Value> {
        self.func.dfg.block_param_values(block).to_vec()
    }

    fn emit(
        &mut self,
        opcode: Opcode,
        operands: Vec<Value>,
        immediates: Vec<Immediate>,
        result_tys: &[TypeId],
        flags: InstFlags,
    ) -> SmallVec<[Value; 2]> {
        self.emit_with_mem(
            opcode,
            operands,
            immediates,
            result_tys,
            flags,
            MemFlags::NONE,
        )
    }

    /// 带内存访问标志的发射（load/store 系列）。
    fn emit_with_mem(
        &mut self,
        opcode: Opcode,
        operands: Vec<Value>,
        immediates: Vec<Immediate>,
        result_tys: &[TypeId],
        flags: InstFlags,
        mem_flags: MemFlags,
    ) -> SmallVec<[Value; 2]> {
        self.emit_with_meta(
            opcode,
            operands,
            immediates,
            result_tys,
            flags,
            mem_flags,
            &[],
            None,
        )
    }

    /// 内存语义与参数属性在建指令时一起写入，void 调用也无需靠返回值寻找指令补属性。
    #[allow(clippy::too_many_arguments)]
    fn emit_with_meta(
        &mut self,
        opcode: Opcode,
        operands: Vec<Value>,
        immediates: Vec<Immediate>,
        result_tys: &[TypeId],
        flags: InstFlags,
        mem_flags: MemFlags,
        param_attrs: &[ParamAttributes],
        call: Option<crate::CallSite>,
    ) -> SmallVec<[Value; 2]> {
        if self.instruction_trace {
            eprintln!("[ir] {:?} ops={:?} imms={:?}", opcode, operands, immediates);
        }
        assert!(self.block_open);
        let block = self.cur_block;
        // 一次拷贝：Vec → SmallVec（record_inst 复用原始 operands 引用）
        let ops: SmallVec<[Value; 4]> = SmallVec::from_iter(operands.iter().copied());
        let imms: SmallVec<[Immediate; 4]> = SmallVec::from_vec(immediates);
        let inst = self.func.dfg.make_inst_with_meta_and_loc(
            opcode,
            block,
            ops,
            imms,
            result_tys,
            flags,
            mem_flags,
            SmallVec::new(),
            self.current_loc.clone(),
        );
        self.func.dfg.inst_mut(inst).param_attrs = SmallVec::from_iter(param_attrs.iter().cloned());
        if let Some(call) = call {
            self.func.dfg.inst_mut(inst).call = Some(Box::new(call));
        }
        self.func.use_lists.record_inst(inst, &operands);
        SmallVec::from_iter(self.func.dfg.inst_results(inst).iter().copied())
    }
    /// 单结果指令的底层构造入口；显式类型由调用方提供，完整校验由 Verifier 执行。
    pub fn emit1(
        &mut self,
        opcode: Opcode,
        operands: Vec<Value>,
        immediates: Vec<Immediate>,
        result_ty: TypeId,
        flags: InstFlags,
    ) -> Value {
        self.emit(opcode, operands, immediates, &[result_ty], flags)[0]
    }

    /// 查询已构造值的类型；缺失表示 builder 调用方使用了无效值。
    fn type_of(&self, v: Value) -> TypeId {
        self.func
            .dfg
            .value_type(v)
            .unwrap_or_else(|| panic!("v{} no type", v.0))
    }

    /// Opcode::Iadd 的构建入口：整数加法：a + b，结果类型 = 两操作数 upcast 后的公共类型。
    pub fn iadd(&mut self, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        if !(self.ty_is_int(at) && self.ty_is_int(bt)) {
            self.record_error("iadd only support int");
            return self.emit1(Opcode::Iadd, vec![a, b], vec![], at, InstFlags::NONE);
        }
        if at == TypeId::BOOL && bt == TypeId::BOOL {
            // bool 加法 = 模 2（XOR）：1+1=0。后端 32 位 ADD 会产生 2（脏值，
            // 高位非 0），用 Bxor 保证结果 0/1 规范化且结果类型保持 BOOL。
            return self.emit1(Opcode::Bxor, vec![a, b], vec![], at, InstFlags::NONE);
        }
        let t = self.upcast_or_error(at, bt, "iadd");
        self.emit1(Opcode::Iadd, vec![a, b], vec![], t, InstFlags::NONE)
    }
    /// Opcode::Isub 的构建入口：整数减法：a 减 b，结果类型 = upcast 后的公共类型。
    pub fn isub(&mut self, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        // 指针差（PTR - PTR，ptrdiff）是合法操作；is_int 已涵盖 bool/ptr
        if !(self.ty_is_int(at) && self.ty_is_int(bt)) {
            self.record_error("isub only support int/ptr");
            return self.emit1(Opcode::Isub, vec![a, b], vec![], at, InstFlags::NONE);
        }
        if at == TypeId::BOOL && bt == TypeId::BOOL {
            // bool 减法 = 模 2（XOR）：0-1=1。后端 32 位 SUB 会产生 0xFFFFFFFF
            // （脏值），用 Bxor 保证结果 0/1 规范化且结果类型保持 BOOL。
            return self.emit1(Opcode::Bxor, vec![a, b], vec![], at, InstFlags::NONE);
        }
        let t = self.upcast_or_error(at, bt, "isub");
        self.emit1(Opcode::Isub, vec![a, b], vec![], t, InstFlags::NONE)
    }
    int_binop!(imul, Imul);
    // 除零及 MIN/-1 都有确定结果，构建器不得重新附加 MAY_UB。
    int_binop!(udiv, Udiv);
    int_binop!(sdiv, Sdiv);
    int_binop!(urem, Urem);
    int_binop!(srem, Srem);
    int_binop!(band, Band);
    int_binop!(bor, Bor);
    int_binop!(bxor, Bxor);
    /// Opcode::Bnot 的构建入口：按位取反：逐位取反，结果与操作数同宽。
    pub fn bnot(&mut self, a: Value) -> Value {
        let t = self.type_of(a);
        if !self.ty_is_int(t) {
            self.record_error("bnot only support int");
            return self.emit1(Opcode::Bnot, vec![a], vec![], t, InstFlags::NONE);
        }
        if t == TypeId::BOOL {
            // bool 取反规范化：~x & 1 == x ^ 1。后端 32 位 NOT 对 bool 输入
            // 产生 0xFFFFFFFF（-1），破坏 0/1 布尔语义；用 xor true（预置常量槽）
            // 保证结果规范化，且指令类型仍为 BOOL。
            let one = self.const_bool(true);
            self.emit1(Opcode::Bxor, vec![a, one], vec![], t, InstFlags::NONE)
        } else {
            self.emit1(Opcode::Bnot, vec![a], vec![], t, InstFlags::NONE)
        }
    }
    /// Opcode::Ishl 的构建入口：逻辑左移：低位补 0，结果同宽。
    pub fn ishl(&mut self, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        if !(self.ty_is_int(at) && self.ty_is_int(bt)) {
            self.record_error("ishl only support int");
        }
        self.emit1(Opcode::Ishl, vec![a, b], vec![], at, InstFlags::NONE)
    }
    /// Opcode::Ushr 的构建入口：逻辑右移：高位补 0 的无符号移位，结果同宽。
    pub fn ushr(&mut self, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        if !(self.ty_is_int(at) && self.ty_is_int(bt)) {
            self.record_error("ushr only support int");
        }
        self.emit1(Opcode::Ushr, vec![a, b], vec![], at, InstFlags::NONE)
    }
    /// Opcode::Sshr 的构建入口：算术右移：高位补符号位，结果同宽。
    pub fn sshr(&mut self, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        if !(self.ty_is_int(at) && self.ty_is_int(bt)) {
            self.record_error("sshr only support int");
        }
        self.emit1(Opcode::Sshr, vec![a, b], vec![], at, InstFlags::NONE)
    }
    /// 整数／指针比较：标量结果 i1，向量结果为同形状 i1 向量。
    pub fn icmp(&mut self, cond: IntCC, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        let result = match super::comparison::result_type(&self.ctx, Opcode::Icmp, at, bt) {
            Ok(ty) => ty,
            Err(err) => {
                if self.first_error.is_none() {
                    self.first_error = Some(err);
                }
                TypeId::BOOL
            }
        };
        self.emit1(
            Opcode::Icmp,
            vec![a, b],
            vec![Immediate::IntCC(cond)],
            result,
            InstFlags::NONE,
        )
    }
    /// 浮点比较的每个 lane 返回 i1，语义位宽不随浮点寄存器宽度改变。
    pub fn fcmp(&mut self, cond: FloatCC, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        let result = match super::comparison::result_type(&self.ctx, Opcode::Fcmp, at, bt) {
            Ok(ty) => ty,
            Err(err) => {
                if self.first_error.is_none() {
                    self.first_error = Some(err);
                }
                TypeId::BOOL
            }
        };
        self.emit1(
            Opcode::Fcmp,
            vec![a, b],
            vec![Immediate::FloatCC(cond)],
            result,
            InstFlags::NONE,
        )
    }
    float_binop!(fadd, Fadd);
    float_binop!(fsub, Fsub);
    float_binop!(fmul, Fmul);
    float_binop!(fdiv, Fdiv);
    float_binop!(frem, Frem);
    unop_float!(fneg, Fneg);
    unop_float!(fabs, Fabs);
    unop_float!(fsqrt, Fsqrt);
    /// Opcode::Fadd 的构建入口：浮点加法：按 IEEE-754 舍入，NaN 与 Inf 依 IEEE 传播，不 trap。
    pub fn fadd_fast(&mut self, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        if !(self.ctx.is_float(at) && self.ctx.is_float(bt)) {
            self.record_error("fadd_fast only support float");
            return self.emit1(Opcode::Fadd, vec![a, b], vec![], at, InstFlags::FMF_FAST);
        }
        let t = self.upcast_or_error(at, bt, "fadd_fast");
        self.emit1(Opcode::Fadd, vec![a, b], vec![], t, InstFlags::FMF_FAST)
    }
    /// Opcode::Fadd 的构建入口：浮点加法：按 IEEE-754 舍入，NaN 与 Inf 依 IEEE 传播，不 trap。
    pub fn fadd_with_flags(&mut self, a: Value, b: Value, flags: InstFlags) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        if !(self.ctx.is_float(at) && self.ctx.is_float(bt)) {
            self.record_error("fadd_with_flags only support float");
            return self.emit1(Opcode::Fadd, vec![a, b], vec![], at, flags);
        }
        let t = self.upcast_or_error(at, bt, "fadd_with_flags");
        self.emit1(Opcode::Fadd, vec![a, b], vec![], t, flags)
    }
    /// Opcode::StackAddr 的构建入口：取帧内地址：立即数给相对帧基址的字节偏移。
    pub fn stack_addr(&mut self, offset: i32) -> Value {
        self.emit1(
            Opcode::StackAddr,
            vec![],
            vec![Immediate::Int(offset as i64)],
            TypeId::PTR,
            InstFlags::NONE,
        )
    }
    /// Opcode::GlobalAddr 的构建入口：取全局符号地址：立即数给全局项，结果是该符号的地址，可被 Load 或 Store 使用。
    pub fn global_addr(&mut self, global: GlobalId) -> Value {
        self.emit1(
            Opcode::GlobalAddr,
            vec![],
            vec![Immediate::Global(global)],
            TypeId::PTR,
            InstFlags::NONE,
        )
    }
    /// 对当前线程的 TLS 对象取址；访问模型必须显式指定，不随宿主架构推测。
    pub fn tls_addr(&mut self, global: GlobalId, model: crate::TlsModel) -> Value {
        self.emit1(
            Opcode::TlsAddr,
            vec![],
            crate::TlsAddress { global, model }.immediates().to_vec(),
            TypeId::PTR,
            InstFlags::NONE,
        )
    }

    /// Opcode::Alloca 的构建入口：栈上分配：立即数给元素类型与个数，结果是对象地址（帧槽），函数入口生效。
    pub fn alloca(&mut self, ty: TypeId, count: u32) -> Value {
        self.alloca_aligned(ty, u64::from(count), 0)
    }

    /// 静态对象分配；align=0 随目标类型布局，显式对齐必须由后端保证实际地址。
    /// count=0 的对象无有效字节，后端仍可给它分配独立的可寻址槽。
    pub fn alloca_aligned(&mut self, ty: TypeId, count: u64, align: u32) -> Value {
        self.emit1(
            Opcode::Alloca,
            vec![],
            crate::AllocaInfo {
                element: ty,
                count,
                align,
                address_space: 0,
            }
            .immediates()
            .to_vec(),
            TypeId::PTR,
            InstFlags::NONE,
        )
    }
    /// Opcode::GetElementPtr 的构建入口：聚合或数组取址：立即数给访问路径，操作数 0 是基址指针。
    pub fn gep(&mut self, ptr: Value, indices: &[Value], indexed_ty: TypeId) -> Value {
        let mut operands = vec![ptr];
        operands.extend_from_slice(indices);
        self.emit1(
            Opcode::GetElementPtr,
            operands,
            vec![Immediate::Type(indexed_ty)],
            TypeId::PTR,
            InstFlags::NONE,
        )
    }
    /// 统一内存读取：根据目标类型自动分派 `Opcode::Fload`（浮点）或 `Opcode::Load`（整数/指针/向量/聚合）。
    pub fn load(&mut self, addr: Value, ty: TypeId) -> Value {
        let op = if self.ctx.is_float(ty) {
            Opcode::Fload
        } else {
            Opcode::Load
        };
        self.emit1(op, vec![addr], vec![], ty, InstFlags::NONE)
    }
    /// 带内存标志的统一读取（如 volatile/对齐），按目标类型自动分派 `Fload` / `Load`。
    pub fn load_with_flags(&mut self, addr: Value, ty: TypeId, mem_flags: MemFlags) -> Value {
        let op = if self.ctx.is_float(ty) {
            Opcode::Fload
        } else {
            Opcode::Load
        };
        self.emit_with_mem(op, vec![addr], vec![], &[ty], InstFlags::NONE, mem_flags)[0]
    }
    /// 统一内存写入：根据值类型自动分派 `Opcode::Fstore`（浮点）或 `Opcode::Store`。
    pub fn store(&mut self, value: Value, addr: Value) {
        let op = if self
            .func
            .dfg
            .value_type(value)
            .is_some_and(|t| self.ctx.is_float(t))
        {
            Opcode::Fstore
        } else {
            Opcode::Store
        };
        self.emit(op, vec![value, addr], vec![], &[], InstFlags::SIDE_EFFECT);
    }
    /// 内联汇编（v27 M2.5）：**纯文本形态**（S1）——无操作数、无结果，
    /// 由本 ISA 的汇编器在降级期解析成机器指令就地插入。
    pub fn inline_asm(&mut self, text: &str) {
        let _ = self.inline_asm_with("", text, &[], &[]);
    }

    /// 内联汇编（v27 M2.5/S2a）：带**寄存器约束**。
    ///
    /// `constraints` 是紧凑文本（`"i,g;o,g;io,g"`：`i`/`o`/`io` = in/out/inout，
    /// 第二段是寄存器类/显式寄存器）。i/io 依次读取输入，o/io 依次定义输出 SSA 值。
    pub fn inline_asm_with(
        &mut self,
        constraints: &str,
        text: &str,
        in_operands: &[Value],
        out_tys: &[TypeId],
    ) -> Vec<Value> {
        let (c, s) = {
            let mut ctx = self.ctx.borrow_mut();
            (ctx.intern_str(constraints), ctx.intern_str(text))
        };
        self.emit(
            Opcode::InlineAsm,
            in_operands.to_vec(),
            vec![Immediate::String(c), Immediate::String(s)],
            out_tys,
            InstFlags::SIDE_EFFECT,
        )
        .into_iter()
        .collect()
    }

    /// 带标签汇编是终结符；所有目标以 Block 出边建模，不接受裸整数标签号。
    /// 自身无 SSA 输出；有输出约束时每条边指向以 asm_result 开头的专用捕获块。
    pub fn asm_br(
        &mut self,
        constraints: &str,
        text: &str,
        inputs: &[Value],
        fallthrough: Option<(Block, &[Value])>,
        labels: &[(&str, Block, &[Value])],
    ) {
        let (c, s) = {
            let mut ctx = self.ctx.borrow_mut();
            (ctx.intern_str(constraints), ctx.intern_str(text))
        };
        let mut edges = Vec::new();
        if let Some((block, args)) = fallthrough {
            edges.push((self.ctx.borrow_mut().intern_str(""), block, args));
        }
        for &(name, block, args) in labels {
            edges.push((self.ctx.borrow_mut().intern_str(name), block, args));
        }
        self.func
            .asm_br(self.cur_block, c, s, inputs, fallthrough.is_some(), &edges);
        self.finish_terminator();
    }

    /// 捕获当前出口上的第 index 个输出；必须在普通指令之前按序构建全部捕获。
    pub fn asm_result(&mut self, index: u32, ty: TypeId) -> Value {
        self.emit1(
            Opcode::AsmResult,
            vec![],
            vec![Immediate::Uint(u64::from(index))],
            ty,
            InstFlags::SIDE_EFFECT,
        )
    }

    /// 带内存标志的统一写入，按值类型自动分派 `Fstore` / `Store`。参数顺序：`(value, addr, mem_flags)`。
    pub fn store_with_flags(&mut self, value: Value, addr: Value, mem_flags: MemFlags) {
        let op = if self
            .func
            .dfg
            .value_type(value)
            .is_some_and(|t| self.ctx.is_float(t))
        {
            Opcode::Fstore
        } else {
            Opcode::Store
        };
        self.emit_with_mem(
            op,
            vec![value, addr],
            vec![],
            &[],
            InstFlags::SIDE_EFFECT,
            mem_flags,
        );
    }

    // --- 向量/SIMD 操作 ---

    /// Opcode::Vadd 的构建入口：向量逐元素加：两操作数同长度同元素类型，结果与操作数同型，按元素宽度派生。
    pub fn vadd(&mut self, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        if !(self.ctx.is_vector(at) && self.ctx.is_vector(bt) && at == bt) {
            self.record_error("vadd only support same-typed vectors");
        }
        self.emit1(Opcode::Vadd, vec![a, b], vec![], at, InstFlags::NONE)
    }
    /// Opcode::Vsub 的构建入口：向量逐元素减：两操作数同长度同元素类型，结果与操作数同型，按元素宽度派生。
    pub fn vsub(&mut self, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        if !(self.ctx.is_vector(at) && self.ctx.is_vector(bt) && at == bt) {
            self.record_error("vsub only support same-typed vectors");
        }
        self.emit1(Opcode::Vsub, vec![a, b], vec![], at, InstFlags::NONE)
    }
    /// Opcode::Vmul 的构建入口：向量逐元素乘：两操作数同长度同元素类型，结果与操作数同型，按元素宽度派生。
    pub fn vmul(&mut self, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        if !(self.ctx.is_vector(at) && self.ctx.is_vector(bt) && at == bt) {
            self.record_error("vmul only support same-typed vectors");
        }
        self.emit1(Opcode::Vmul, vec![a, b], vec![], at, InstFlags::NONE)
    }
    /// 抽取单个 lane；index 是整数 SSA 操作数，常量与变量使用相同 IR 形状。
    pub fn vextract(&mut self, vec: Value, index: Value) -> Value {
        let t = self.type_of(vec);
        let elem_ty = if self.ctx.is_vector(t) {
            self.ctx.element_type(t).unwrap_or_else(|| {
                self.record_error("vextract: vector elem type");
                t
            })
        } else {
            self.record_error("vextract only support vector");
            t
        };
        // LLVM：idx 是操作数（i32 Value）——常量与变量统一
        self.emit1(
            Opcode::Vextract,
            vec![vec, index],
            vec![],
            elem_ty,
            InstFlags::NONE,
        )
    }
    /// 插入单个 lane；index 是整数 SSA 操作数，结果保持向量类型。
    pub fn vinsert(&mut self, vec: Value, elem: Value, index: Value) -> Value {
        let t = self.type_of(vec);
        if !self.ctx.is_vector(t) {
            self.record_error("vinsert only support vector");
        }
        // LLVM：idx 是操作数（i32 Value）——常量与变量统一
        self.emit1(
            Opcode::Vinsert,
            vec![vec, elem, index],
            vec![],
            t,
            InstFlags::NONE,
        )
    }
    /// 固定向量两源混洗；掩码索引两源拼接空间，结果 lane 数等于掩码长度。
    pub fn shuffle_vector(&mut self, a: Value, b: Value, mask: &[u32]) -> Value {
        let t = self.type_of(a);
        if !(self.ctx.is_vector(t) && self.type_of(b) == t) {
            self.record_error("shuffle_vector requires same-typed fixed vectors");
            return self.emit1(
                Opcode::ShuffleVector,
                vec![a, b],
                vec![],
                t,
                InstFlags::NONE,
            );
        }
        let Some(element) = self.ctx.element_type(t) else {
            self.record_error("shuffle element type");
            return self.emit1(
                Opcode::ShuffleVector,
                vec![a, b],
                vec![],
                t,
                InstFlags::NONE,
            );
        };
        let Ok(len) = u32::try_from(mask.len()) else {
            self.record_error("shuffle mask length exceeds u32");
            return self.emit1(
                Opcode::ShuffleVector,
                vec![a, b],
                vec![],
                t,
                InstFlags::NONE,
            );
        };
        if len == 0 {
            self.record_error("shuffle mask must be nonempty");
            return self.emit1(
                Opcode::ShuffleVector,
                vec![a, b],
                vec![],
                t,
                InstFlags::NONE,
            );
        }
        let result_ty = self.ctx.vector_ty(element, len);
        let immediates: Vec<Immediate> = mask.iter().map(|&m| Immediate::Uint(m as u64)).collect();
        self.emit1(
            Opcode::ShuffleVector,
            vec![a, b],
            immediates,
            result_ty,
            InstFlags::NONE,
        )
    }

    // --- 原子操作 ---

    /// 原子读取的独立入口；即使结果未用也保留同步与观察语义。
    pub fn atomic_load(&mut self, addr: Value, ty: TypeId, access: crate::AtomicAccess) -> Value {
        self.emit_with_mem(
            Opcode::AtomicLoad,
            vec![addr],
            vec![
                Immediate::Uint(access.ordering as u64),
                Immediate::Uint(access.scope as u64),
                Immediate::Uint(u64::from(access.align)),
            ],
            &[ty],
            InstFlags::ATOMIC | InstFlags::SIDE_EFFECT,
            if access.volatile {
                MemFlags::VOLATILE
            } else {
                MemFlags::NONE
            },
        )[0]
    }

    pub fn atomic_store(&mut self, value: Value, addr: Value, access: crate::AtomicAccess) {
        self.emit_with_mem(
            Opcode::AtomicStore,
            vec![value, addr],
            vec![
                Immediate::Uint(access.ordering as u64),
                Immediate::Uint(access.scope as u64),
                Immediate::Uint(u64::from(access.align)),
            ],
            &[],
            InstFlags::ATOMIC | InstFlags::SIDE_EFFECT,
            if access.volatile {
                MemFlags::VOLATILE
            } else {
                MemFlags::NONE
            },
        );
    }

    /// 原子读改写返回旧值；默认跨线程范围并保证值大小的对齐。
    pub fn atomic_rmw(
        &mut self,
        op: crate::ir::opcode::AtomicRmwOp,
        ptr: Value,
        val: Value,
        ordering: crate::ir::opcode::Ordering,
    ) -> Value {
        let t = self.type_of(val);
        self.emit1(
            Opcode::AtomicRmw,
            vec![ptr, val],
            vec![
                Immediate::Uint(op as u64),
                Immediate::Uint(ordering as u64),
                Immediate::Uint(crate::SynchronizationScope::CrossThread as u64),
                Immediate::Uint(u64::from(self.ctx.size_bytes(t))),
            ],
            t,
            InstFlags::ATOMIC | InstFlags::SIDE_EFFECT,
        )
    }
    /// 返回旧值。机器实现必须使用强 CAS（weak 允许更强实现），才能由 old == cmp 推导成功。
    pub fn cmpxchg(
        &mut self,
        ptr: Value,
        cmp: Value,
        new: Value,
        ordering_success: crate::ir::opcode::Ordering,
        ordering_failure: crate::ir::opcode::Ordering,
        weak: bool,
    ) -> Value {
        let t = self.type_of(cmp);
        self.emit1(
            Opcode::Cmpxchg,
            vec![ptr, cmp, new],
            vec![
                Immediate::Uint(ordering_success as u64),
                Immediate::Uint(ordering_failure as u64),
                Immediate::Uint(weak as u64),
                Immediate::Uint(crate::SynchronizationScope::CrossThread as u64),
                Immediate::Uint(u64::from(self.ctx.size_bytes(t))),
            ],
            t,
            InstFlags::ATOMIC | InstFlags::SIDE_EFFECT,
        )
    }
    /// Opcode::Fence 的构建入口：内存屏障：立即数给内存序，有副作用，编译期访存不可跨过它重排。
    pub fn fence(&mut self, ordering: crate::ir::opcode::Ordering) {
        self.fence_in_scope(ordering, crate::SynchronizationScope::CrossThread);
    }

    /// SingleThread 仍是优化器屏障；机器层可省略硬件屏障，不能删去 IR 语义。
    pub fn fence_in_scope(
        &mut self,
        ordering: crate::Ordering,
        scope: crate::SynchronizationScope,
    ) {
        self.emit(
            Opcode::Fence,
            vec![],
            vec![
                Immediate::Uint(ordering as u64),
                Immediate::Uint(scope as u64),
            ],
            &[],
            InstFlags::SIDE_EFFECT,
        );
    }

    // --- 复合类型操作 ---

    /// Opcode::ExtractValue 的构建入口：抽取聚合字段：立即数给字段路径（自首层下标起），结果是该字段的值。
    pub fn extract_value(&mut self, agg: Value, field_idx: u32) -> Value {
        let t = self.type_of(agg);
        // 结果类型 = 聚合类型（struct/array）第 field_idx 个元素/字段的类型
        let elem_ty = self
            .ctx
            .borrow()
            .aggregate_elem_type(t, field_idx)
            .unwrap_or(TypeId::VOID);
        self.emit1(
            Opcode::ExtractValue,
            vec![agg],
            vec![Immediate::Uint(field_idx as u64)],
            elem_ty,
            InstFlags::NONE,
        )
    }
    /// Opcode::InsertValue 的构建入口：插入聚合字段：立即数给字段路径，结果由原聚合与新值合成，无副作用。
    pub fn insert_value(&mut self, agg: Value, elem: Value, field_idx: u32) -> Value {
        let t = self.type_of(agg);
        self.emit1(
            Opcode::InsertValue,
            vec![agg, elem],
            vec![Immediate::Uint(field_idx as u64)],
            t,
            InstFlags::NONE,
        )
    }
    /// 类型便捷入口：按位宽取整数类型（`i1` 即 bool，见 `TypeContext::int_ty`）。
    pub fn int_type(&self, bits: u32) -> TypeId {
        self.ctx.int_ty(bits)
    }

    /// 类型便捷入口：按总位宽取浮点类型（16/32/64/128）。
    pub fn float_type(&self, bits: u16) -> TypeId {
        self.ctx.float_ty(bits)
    }

    /// 常量**唯一**的便捷入口：把 Rust 标量物化成 IR 常量（见 [`AsConst`]）。
    pub fn constant<V: crate::ir::constant::AsConst>(&mut self, value: V) -> Value {
        value.into_const(self)
    }

    /// `Opcode::Iconst`：整数常量（`i1` 即 bool）。
    ///
    /// 取代旧的 `iconst` / `iconst_i128` / `iconst_bool`：一个入口覆盖全部整数位宽，
    /// 位宽取自结果类型的 `scalar_bits`，入池前套 `canonical_int`（符号扩展规范形）。
    pub fn const_int<V: Into<i128>>(&mut self, value: V, ty: TypeId) -> Value {
        let bits = self
            .func
            .types
            .borrow()
            .scalar_bits(ty)
            .or_else(|| ty.builtin_scalar_bits())
            .unwrap_or(1)
            .max(1);
        let cid = self.func.constants.intern_int(value.into(), bits);
        self.emit1(
            Opcode::Iconst,
            vec![],
            vec![Immediate::Const(cid)],
            ty,
            InstFlags::NONE,
        )
    }

    /// `Opcode::Iconst`：任意精度整数常量（`bits > 128` 只能走这里）。
    ///
    /// 值先按类型位宽规范化（`Big::truncate_to_bits`），保证 `-1` 在 `i3` 里与 `7` 同常量。
    pub fn const_big(&mut self, value: crate::util::big::Big, ty: TypeId) -> Value {
        let bits = self
            .func
            .types
            .borrow()
            .scalar_bits(ty)
            .or_else(|| ty.builtin_scalar_bits())
            .unwrap_or(1)
            .max(1);
        let norm = if bits >= 128 {
            value
        } else {
            value.truncate_to_bits(bits)
        };
        let cid = self.func.constants.intern_big(norm);
        self.emit1(
            Opcode::Iconst,
            vec![],
            vec![Immediate::Const(cid)],
            ty,
            InstFlags::NONE,
        )
    }

    /// 浮点常量的**值宽**（bits）——取自结果类型的浮点格式；拿不到类型信息时按 64 位兜底。
    /// 值宽进常量池的去重键：同一位模式在 f32/f64/f128 下是不同常量。
    fn float_const_width(&self, ty: TypeId) -> u16 {
        use crate::ir::types::TypeEntry;
        match self.ctx.borrow().get(ty) {
            TypeEntry::Float { fmt } => fmt.total_bits(),
            _ => 64,
        }
    }

    /// `Opcode::Fconst`：浮点常量（`f16`/`bf16`/`f32`/`f64`/`f128` 共用一个入口）。
    ///
    /// `bits` 是 IEEE 754 位模式；值宽取自结果类型的浮点格式（拿不到时按 64 位兜底）。
    pub fn const_float<B: Into<u128>>(&mut self, bits: B, ty: TypeId) -> Value {
        let width = self.float_const_width(ty);
        let cid = self.func.constants.intern_float(bits.into(), width);
        self.emit1(
            Opcode::Fconst,
            vec![],
            vec![Immediate::Const(cid)],
            ty,
            InstFlags::NONE,
        )
    }

    /// `Opcode::Iconst`：bool 常量（`i1`）。
    pub fn const_bool(&mut self, value: bool) -> Value {
        self.const_int(i128::from(value), TypeId::BOOL)
    }

    /// 底层：从**原始字节**构造向量常量（默认 Little 端序）。
    pub fn const_vector_bytes(&mut self, data: Vec<u8>, ty: TypeId) -> Value {
        self.const_vector_bytes_endian(data, ty, Endianness::Little)
    }

    /// 底层：显式端序版——字节按 `endian` 解释，端序记进常量池供 DSL 还原。
    /// debug 下校验段长 = vector_len × elem_size。
    pub fn const_vector_bytes_endian(
        &mut self,
        data: Vec<u8>,
        ty: TypeId,
        endian: Endianness,
    ) -> Value {
        let expect = self.ctx.borrow().vector_len(ty).unwrap_or(0) as usize
            * self
                .ctx
                .borrow()
                .element_type(ty)
                .map(|e| self.ctx.borrow().size_bytes(e) as usize)
                .unwrap_or(0);
        debug_assert_eq!(
            data.len(),
            expect,
            "const_vector_bytes: 字节长度 {data_len} 必须等于 vector_len*elem_size = {expect}",
            data_len = data.len()
        );
        let cid = self.func.constants.intern_vector(&data, endian);
        self.emit1(
            Opcode::Vconst,
            vec![],
            vec![Immediate::Const(cid)],
            ty,
            InstFlags::NONE,
        )
    }

    /// Opcode::Sextend 的构建入口：有符号扩展：把源整数按符号位扩展到更宽的目标整数，位模式变长。
    pub fn sextend(&mut self, v: Value, to: TypeId) -> Value {
        // **同类型 = 无操作**：`sextend` 要求 src 严格窄于 dst（同宽在 IR 里非法）。
        // 唯一入口兜住，避免各调用点自己判宽时漏（v27 M6：`usize` 下标直接
        // `uextend(i64→i64)` ⇒ `int src (5) < int dst (5)`）。
        if self.func.dfg.value_type(v) == Some(to) {
            return v;
        }
        self.emit1(
            Opcode::Sextend,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Uextend 的构建入口：零扩展：高位补 0，把源整数扩展到更宽的目标整数，值不变。
    pub fn uextend(&mut self, v: Value, to: TypeId) -> Value {
        // 同 `sextend`：同宽扩展是恒等操作，发指令反而非法。
        if self.func.dfg.value_type(v) == Some(to) {
            return v;
        }
        self.emit1(
            Opcode::Uextend,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Ireduce 的构建入口：整数截断：取源整数的低 N 位，源宽必须严格大于目标宽，值按位模式截断。
    pub fn ireduce(&mut self, v: Value, to: TypeId) -> Value {
        // **同类型 = 无操作**：`ireduce` 是"变窄"，同宽调用在 IR 里非法
        // （verifier 的 Convert 族要求 src **严格**宽于 dst）。各调用点自己判宽容易漏
        // （v27 M6 实测：`pack_sp`、判别值 `discr` 两处都漏过 ⇒ `int src (5) < int dst (5)`），
        // 所以在这唯一入口兜住——语义等价于返回原值，不改变行为。
        if self.func.dfg.value_type(v) == Some(to) {
            return v;
        }
        self.emit1(
            Opcode::Ireduce,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Bitcast 的构建入口：位重解释：源与目标位宽必须相同，只换类型、不换任何位模式。
    pub fn bitcast(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::Bitcast,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Fptrunc 的构建入口：浮点降精度：例如 f64 到 f32，按 IEEE 舍入，可能溢出成 Inf，不 trap。
    pub fn fptrunc(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::Fptrunc,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Fpext 的构建入口：浮点升精度：目标类型更宽，数值无损，只改类型不改变位模式含义。
    pub fn fpext(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::Fpext,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Fptosi 的构建入口：浮点到有符号整数：向零截断。
    pub fn fptosi(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::Fptosi,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Sitofp 的构建入口：有符号整数到浮点：按 IEEE 舍入，不 trap，也无溢出标志。
    pub fn sitofp(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::Sitofp,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Fptoui 的构建入口：浮点到无符号整数：向零截断。
    pub fn fptoui(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::Fptoui,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// 浮点向零截断并饱和到有符号目标范围；NaN 返回零。
    pub fn fptosi_sat(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::FptosiSat,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// 浮点向零截断并饱和到无符号目标范围；NaN 和负数返回零。
    pub fn fptoui_sat(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::FptouiSat,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Uitofp 的构建入口：无符号整数到浮点：按 IEEE 舍入，不 trap，也无溢出标志。
    pub fn uitofp(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::Uitofp,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Ptrtoint 的构建入口：指针到整数：取地址的位模式，数值不变，结果宽度由目标整数类型决定。
    pub fn ptrtoint(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::Ptrtoint,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Inttoptr 的构建入口：整数到指针：与 Ptrtoint 互为逆，位模式不变，指针宽度由目标决定。
    pub fn inttoptr(&mut self, v: Value, to: TypeId) -> Value {
        self.emit1(
            Opcode::Inttoptr,
            vec![v],
            vec![Immediate::Type(to)],
            to,
            InstFlags::NONE,
        )
    }
    /// Opcode::Copy 的构建入口：值复制：等宽同类型搬移，生成物按操作数宽度派生具体的搬移指令。
    pub fn copy(&mut self, v: Value) -> Value {
        let t = self.type_of(v);
        self.emit1(Opcode::Copy, vec![v], vec![], t, InstFlags::NONE)
    }
    /// Opcode::Select 的构建入口：三元选择：条件为真取第一个值，否则取第二个。
    pub fn select(&mut self, cond: Value, a: Value, b: Value) -> Value {
        let t = self.type_of(a);
        self.emit1(Opcode::Select, vec![cond, a, b], vec![], t, InstFlags::NONE)
    }
    /// Opcode::Freeze 的构建入口：冻结：把可能是 poison 或 undef 的值固定成某个确定值，之后不再传播 poison。
    pub fn freeze(&mut self, v: Value) -> Value {
        let t = self.type_of(v);
        self.emit1(Opcode::Freeze, vec![v], vec![], t, InstFlags::NONE)
    }

    // --- Bit manipulation (6) ---

    unop_int!(clz, Clz);
    unop_int!(ctz, Ctz);
    unop_int!(popcnt, Popcnt);
    unop_int!(bitreverse, Bitreverse);
    /// Opcode::Rotl 的构建入口：循环左移：移出的高位绕回低位，位数按位宽取模，纯运算无副作用。
    pub fn rotl(&mut self, a: Value, amount: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(amount);
        if !(self.ty_is_int(at) && self.ty_is_int(bt)) {
            self.record_error("rotl only support int");
        }
        self.emit1(Opcode::Rotl, vec![a, amount], vec![], at, InstFlags::NONE)
    }
    /// Opcode::Rotr 的构建入口：循环右移：移出的低位绕回高位，位数按位宽取模，纯运算无副作用。
    pub fn rotr(&mut self, a: Value, amount: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(amount);
        if !(self.ty_is_int(at) && self.ty_is_int(bt)) {
            self.record_error("rotr only support int");
        }
        self.emit1(Opcode::Rotr, vec![a, amount], vec![], at, InstFlags::NONE)
    }

    // --- Integer extended (10) ---

    unop_int!(abs, Abs);
    int_binop!(smin, Smin);
    int_binop!(smax, Smax);
    int_binop!(umin, Umin);
    int_binop!(umax, Umax);
    int_binop_ub!(sadd_sat, SaddSat);
    int_binop_ub!(ssub_sat, SsubSat);
    int_binop_ub!(uadd_sat, UaddSat);
    int_binop_ub!(usub_sat, UsubSat);
    unop_int!(bswap, Bswap);

    // --- Float extended (8) ---

    /// Opcode::Fma 的构建入口：融合乘加：a 乘 b 再加 c，只在最后舍入一次，中间乘积不舍入，也不 trap。
    pub fn fma(&mut self, a: Value, b: Value, c: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        let ct = self.type_of(c);
        // 三项必须具有同一浮点格式；类型目录也包含用户定义的浮点格式。
        // 不按内置 TypeId 白名单识别，也不只为前两项推导一个未实际转换的结果类型。
        if !(at == bt && at == ct && self.ctx.is_float(at)) {
            self.record_error("fma requires three values of the same float type");
        }
        self.emit1(Opcode::Fma, vec![a, b, c], vec![], at, InstFlags::NONE)
    }
    float_binop!(fmin, Fmin);
    float_binop!(fmax, Fmax);
    float_binop!(fcopysign, Fcopysign);
    unop_float!(ffloor, Ffloor);
    unop_float!(fceil, Fceil);
    unop_float!(ftrunc, Ftrunc);
    unop_float!(fround, Fround);

    // --- Overflow arithmetic (6) — returns (value, overflow_flag: i1) ---

    overflow_binop!(sadd_overflow, SaddOverflow);
    overflow_binop!(uadd_overflow, UaddOverflow);
    overflow_binop!(ssub_overflow, SsubOverflow);
    overflow_binop!(usub_overflow, UsubOverflow);
    overflow_binop!(smul_overflow, SmulOverflow);
    overflow_binop!(umul_overflow, UmulOverflow);

    // --- Value semantics (2) ---

    /// Opcode::Poison 的构建入口：毒值：任何使用它算出的结果也是 poison。
    pub fn poison(&mut self, ty: TypeId) -> Value {
        self.emit1(
            Opcode::Poison,
            vec![],
            vec![Immediate::Type(ty)],
            ty,
            InstFlags::NONE,
        )
    }
    /// Opcode::Undef 的构建入口：未定义值：每次读取可任取一个合法值。
    pub fn undef(&mut self, ty: TypeId) -> Value {
        self.emit1(
            Opcode::Undef,
            vec![],
            vec![Immediate::Type(ty)],
            ty,
            InstFlags::NONE,
        )
    }

    // --- SIMD extended (5) ---

    /// Opcode::Vdiv 的构建入口：向量逐元素除：目标不支持该元素类型的向量除法时编译期明确拒绝，不静默降级。
    pub fn vdiv(&mut self, a: Value, b: Value) -> Value {
        let at = self.type_of(a);
        let bt = self.type_of(b);
        if !(self.ctx.is_vector(at) && self.ctx.is_vector(bt) && at == bt) {
            self.record_error("vdiv only support same-typed vectors");
        }
        self.emit1(Opcode::Vdiv, vec![a, b], vec![], at, InstFlags::MAY_UB)
    }
    /// Opcode::Vneg 的构建入口：向量逐元素取负：逐个 lane 翻符号位，结果与操作数同型，无副作用。
    pub fn vneg(&mut self, a: Value) -> Value {
        let t = self.type_of(a);
        if !self.ctx.is_vector(t) {
            self.record_error("vneg only support vector");
        }
        self.emit1(Opcode::Vneg, vec![a], vec![], t, InstFlags::NONE)
    }
    /// Opcode::Vabs 的构建入口：向量逐元素取绝对值：逐个 lane 清符号位，结果与操作数同型，无副作用。
    pub fn vabs(&mut self, a: Value) -> Value {
        let t = self.type_of(a);
        if !self.ctx.is_vector(t) {
            self.record_error("vabs only support vector");
        }
        self.emit1(Opcode::Vabs, vec![a], vec![], t, InstFlags::NONE)
    }
    /// Opcode::Vbitcast 的构建入口：向量位重解释：源与目标等位宽，例如 4 个 i32 与 16 个 i8 互相转换。
    pub fn vbitcast(&mut self, v: Value, to_ty: TypeId) -> Value {
        self.emit1(
            Opcode::Vbitcast,
            vec![v],
            vec![Immediate::Type(to_ty)],
            to_ty,
            InstFlags::NONE,
        )
    }
    /// Opcode::Vbroadcast 的构建入口：广播：把标量复制到所有 lane，结果类型是等位宽向量，无副作用。
    pub fn vbroadcast(&mut self, elem: Value, vec_ty: TypeId) -> Value {
        self.emit1(
            Opcode::Vbroadcast,
            vec![elem],
            vec![Immediate::Type(vec_ty)],
            vec_ty,
            InstFlags::NONE,
        )
    }

    /// 宽向量 → 128 位片段提取（V256 → V128；fragment=0 低半 / 1 高半）。
    /// 结果类型 = 128 位向量（动态 `vector_ty(elem, 4)`，与 V128 同 id）。
    pub fn vsplit(&mut self, vec: Value, fragment: u32) -> Value {
        let t = self.type_of(vec);
        let elem = if self.ctx.is_vector(t) {
            self.ctx.element_type(t).unwrap_or_else(|| {
                self.record_error("vsplit: vector elem type");
                t
            })
        } else {
            self.record_error(format!("vsplit only support vector (got {t:?})"));
            return self.emit1(
                Opcode::Vsplit,
                vec![vec],
                vec![Immediate::Uint(fragment as u64)],
                t,
                InstFlags::NONE,
            );
        };
        let out_ty = self.ctx.vector_ty(elem, 4);
        self.emit1(
            Opcode::Vsplit,
            vec![vec],
            vec![Immediate::Uint(fragment as u64)],
            out_ty,
            InstFlags::NONE,
        )
    }

    /// 128 位片段拼接成宽向量（lo 为低 128 位、hi 为高 128 位 → 256 位）。
    /// 结果 lane 数 = 256 / 元素位宽（f32 → 8、f64/i64 → 4），与内建 V256 去重。
    pub fn vconcat(&mut self, lo: Value, hi: Value) -> Value {
        let lt = self.type_of(lo);
        let elem = if self.ctx.is_vector(lt) {
            self.ctx.element_type(lt).unwrap_or_else(|| {
                self.record_error("vconcat: vector elem type");
                lt
            })
        } else {
            self.record_error("vconcat only support vector operands");
            return self.emit1(Opcode::Vconcat, vec![lo, hi], vec![], lt, InstFlags::NONE);
        };
        let elem_bits = self.ctx.borrow().size_bytes(elem) * 8;
        let out_ty = self.ctx.vector_ty(elem, 256 / elem_bits.max(1));
        self.emit1(
            Opcode::Vconcat,
            vec![lo, hi],
            vec![],
            out_ty,
            InstFlags::NONE,
        )
    }

    // --- Trap / pointer predicates (3) ---

    /// Opcode::Trap 的构建入口：显式陷阱：执行到即产生运行时陷阱。
    pub fn trap(&mut self) {
        self.emit(Opcode::Trap, vec![], vec![], &[], InstFlags::SIDE_EFFECT);
    }
    /// Opcode::IsNull 的构建入口：指针判空：与 null 比较得到 i1，只比较地址值、不做任何解引用。
    pub fn is_null(&mut self, ptr: Value) -> Value {
        self.emit1(
            Opcode::IsNull,
            vec![ptr],
            vec![],
            self.ctx.bool_ty(),
            InstFlags::NONE,
        )
    }
    /// Opcode::IsNotNull 的构建入口：指针非空判定：与 null 比较后取反得到 i1，只比较地址值。
    pub fn is_not_null(&mut self, ptr: Value) -> Value {
        self.emit1(
            Opcode::IsNotNull,
            vec![ptr],
            vec![],
            self.ctx.bool_ty(),
            InstFlags::NONE,
        )
    }

    /// **物化 `va_list` 对象并返回其地址**（v20 变参 V2/V3）：结果类型 = 指针。
    ///
    /// 对象形状与放置都由**调用约定**给（win64：对象 = 1 个指针字段，指向栈上未命名实参；
    /// sysv64/riscv/arm64 需要寄存器保存区，发射侧尚未物化 ⇒ 生成器 fail-closed）。
    /// 前端拿到对象地址后：用 [`Self::va_arg`] 逐个取值（推荐），或按约定自己 `load`/`gep`。
    pub fn va_start(&mut self) -> Value {
        self.emit1(
            Opcode::VaStart,
            vec![],
            vec![],
            TypeId::PTR,
            InstFlags::NONE,
        )
    }

    /// **`va_arg`**（v20 变参 V4）：从 `ap` 指向的 `va_list` 对象里取一个 `ty` 的实参，
    /// **原地推进**游标（对象被改写），返回取到的值。
    ///
    /// `ap` = [`Self::va_start`] 的结果（对象地址）。语义与文本层的
    /// `va_arg <ptrty> <ptr>, <ty>` 与 LLVM 的 `va_arg` 一致：**带副作用**
    /// （`InstFlags::SIDE_EFFECT`——重排或消去它会改变后续读取的值）。
    pub fn va_arg(&mut self, ap: Value, ty: TypeId) -> Value {
        self.emit1(Opcode::VaArg, vec![ap], vec![], ty, InstFlags::SIDE_EFFECT)
    }
    /// Opcode::Nop 的构建入口：空操作：无操作数、无结果、无副作用，可用于占位、对齐或调试打点。
    pub fn nop(&mut self) {
        self.emit(Opcode::Nop, vec![], vec![], &[], InstFlags::NONE);
    }
    /// 终结符与普通指令共享 builder 的位置上下文。
    fn finish_terminator(&mut self) {
        let term = self
            .func
            .dfg
            .block_terminator(self.cur_block)
            .expect("terminator just created");
        self.func.dfg.inst_mut(term).loc = self.current_loc.clone();
        self.block_open = false;
    }

    /// Opcode::Ret 的构建入口：函数返回：操作数是返回值，void 函数没有操作数，属于终结指令。
    pub fn ret(&mut self, values: &[Value]) {
        self.func.ret(self.cur_block, values);
        self.finish_terminator();
    }

    /// Opcode::Jmp 的构建入口：无条件跳转：立即数给目标块，属于终结指令，不带任何条件。
    pub fn jump(&mut self, target: Block, args: &[Value]) {
        self.func.jump(self.cur_block, target, args);
        self.finish_terminator();
    }
    /// Opcode::Br 的构建入口：条件分支：操作数 0 是 i1 条件，立即数给 then 与 else 两个块。
    pub fn branch(
        &mut self,
        cond: Value,
        then_block: Block,
        then_args: &[Value],
        else_block: Block,
        else_args: &[Value],
    ) {
        self.func.branch(
            self.cur_block,
            cond,
            then_block,
            then_args,
            else_block,
            else_args,
        );
        self.finish_terminator();
    }
    /// Opcode::Unreachable 的构建入口：不可达：执行到即为 UB，属于终结指令，也用于标记不可能到达的路径。
    pub fn unreachable(&mut self) {
        self.func.unreachable(self.cur_block);
        self.finish_terminator();
    }
    /// Opcode::Switch 的构建入口：多路分支：操作数 0 是判别值，立即数给 case 值与块的对照表以及默认块。
    pub fn switch(
        &mut self,
        discriminant: Value,
        default: Block,
        cases: &[(i64, Block, &[Value])],
    ) {
        self.func
            .switch(self.cur_block, discriminant, default, [], cases);
        self.finish_terminator();
    }
    /// Opcode::Call 的构建入口：直接调用：立即数通道给被调函数，操作数是实参。
    pub fn call(&mut self, func: FuncRef, args: &[Value], ret_tys: &[TypeId]) -> Vec<Value> {
        self.call_with_attrs(func, args, ret_tys, &[])
    }

    /// 直接调用并声明参数 ABI 属性；属性索引与 args 一致，空尾部视为默认属性。
    pub fn call_with_attrs(
        &mut self,
        func: FuncRef,
        args: &[Value],
        ret_tys: &[TypeId],
        attrs: &[ParamAttributes],
    ) -> Vec<Value> {
        self.call_with_site(func, args, ret_tys, attrs, crate::CallSite::default())
    }

    /// 在创建指令时附加完整调用接口；零返回值也保留约定、固定前缀和返回属性。
    pub fn call_with_site(
        &mut self,
        func: FuncRef,
        args: &[Value],
        ret_tys: &[TypeId],
        attrs: &[ParamAttributes],
        site: crate::CallSite,
    ) -> Vec<Value> {
        self.emit_with_meta(
            Opcode::Call,
            args.to_vec(),
            vec![Immediate::Func(func)],
            ret_tys,
            InstFlags::SIDE_EFFECT,
            MemFlags::NONE,
            attrs,
            Some(site),
        )
        .to_vec()
    }

    /// invoke 调用（LLVM `invoke <retty> @f(args) to label %ok unwind label %pad`）。
    /// 正常返回走 `normal`（返回值经 `normal_args` 传块参数），异常走 `unwind`。
    /// P1.1 文本层：仅构建/展示；codegen 对含 invoke 的函数报 Unsupported。
    #[allow(clippy::too_many_arguments)]
    pub fn invoke(
        &mut self,
        callee: FuncRef,
        args: &[Value],
        ret_ty: TypeId,
        normal_block: Block,
        normal_args: &[Value],
        unwind_block: Block,
        unwind_args: &[Value],
    ) {
        self.func.invoke(
            self.cur_block,
            callee,
            args,
            ret_ty,
            normal_block,
            normal_args,
            unwind_block,
            unwind_args,
        );
        self.finish_terminator();
    }

    /// resume 终结符（LLVM `resume <ty> %l`；重新抛出异常）。
    pub fn resume(&mut self, value: Value) {
        self.func.resume(self.cur_block, value);
        self.finish_terminator();
    }

    /// landingpad 指令（LLVM `landingpad <ty> cleanup`；返回异常值）。
    pub fn landingpad(&mut self, ty: TypeId) -> Value {
        self.emit1(
            Opcode::LandingPad,
            vec![],
            vec![],
            ty,
            InstFlags::SIDE_EFFECT,
        )
    }

    /// Opcode::CallIndirect 的构建入口：间接调用：操作数 0 是被调函数指针，其余是实参，有副作用且不可被 DCE 删除。
    pub fn call_indirect(&mut self, ptr: Value, args: &[Value], ret_tys: &[TypeId]) -> Vec<Value> {
        self.call_indirect_with_attrs(ptr, args, ret_tys, &[])
    }

    /// 间接调用的属性仅覆盖实参，不包含操作数 0 的函数地址。
    pub fn call_indirect_with_attrs(
        &mut self,
        ptr: Value,
        args: &[Value],
        ret_tys: &[TypeId],
        attrs: &[ParamAttributes],
    ) -> Vec<Value> {
        self.call_indirect_with_site(ptr, args, ret_tys, attrs, crate::CallSite::default())
    }

    /// 间接调用显式声明其接口；参数属性索引不包含目标地址。
    pub fn call_indirect_with_site(
        &mut self,
        ptr: Value,
        args: &[Value],
        ret_tys: &[TypeId],
        attrs: &[ParamAttributes],
        site: crate::CallSite,
    ) -> Vec<Value> {
        let mut operands = vec![ptr];
        operands.extend_from_slice(args);
        self.emit_with_meta(
            Opcode::CallIndirect,
            operands,
            vec![],
            ret_tys,
            InstFlags::SIDE_EFFECT,
            MemFlags::NONE,
            attrs,
            Some(site),
        )
        .to_vec()
    }

    // ============================================================
    // 结构化控制流组合子（人体工学封装）
    // ============================================================

    /// 结构化 `if / else` 组合子：按 `cond` 分支到 `then_fn` / `else_fn`，并将两分支结果汇入合流块。
    ///
    /// - 两分支若未提前终止（如 `ret` / `unreachable`），自动跳转到合流块并传递返回的值切片；
    /// - 函数返回时当前块位于合流块，返回值即合流块的块参数列表。
    pub fn if_else<Ft, Fe>(
        &mut self,
        cond: Value,
        result_tys: &[TypeId],
        then_fn: Ft,
        else_fn: Fe,
    ) -> Vec<Value>
    where
        Ft: FnOnce(&mut Self) -> Vec<Value>,
        Fe: FnOnce(&mut Self) -> Vec<Value>,
    {
        let origin_bb = self.cur_block;
        let then_bb = self.create_block();
        let else_bb = self.create_block();
        let (merge_bb, merge_vals) = self.create_block_with_tys(result_tys);

        self.switch_to_block(origin_bb);
        self.branch(cond, then_bb, &[], else_bb, &[]);

        self.switch_to_block(then_bb);
        let then_vals = then_fn(self);
        if self.block_open {
            self.jump(merge_bb, &then_vals);
        }

        self.switch_to_block(else_bb);
        let else_vals = else_fn(self);
        if self.block_open {
            self.jump(merge_bb, &else_vals);
        }

        self.switch_to_block(merge_bb);
        merge_vals
    }

    /// 结构化 `while` 循环组合子：用循环头块参数携带循环状态。
    ///
    /// - `init_vals` 为进入循环的初始状态；
    /// - `cond_fn` 在循环头求值布尔条件；
    /// - `body_fn` 在循环体计算下一轮状态（若未提前终止，自动回跳循环头）；
    /// - 结束后当前块位于循环出口块，返回最终状态值列表。
    pub fn while_loop<Fc, Fb>(
        &mut self,
        init_vals: &[Value],
        cond_fn: Fc,
        body_fn: Fb,
    ) -> Vec<Value>
    where
        Fc: FnOnce(&mut Self, &[Value]) -> Value,
        Fb: FnOnce(&mut Self, &[Value]) -> Vec<Value>,
    {
        let origin_bb = self.cur_block;
        let state_tys: Vec<TypeId> = init_vals.iter().map(|&v| self.type_of(v)).collect();
        let (header_bb, header_vals) = self.create_block_with_tys(&state_tys);
        let body_bb = self.create_block();
        let exit_bb = self.create_block();

        self.switch_to_block(origin_bb);
        self.jump(header_bb, init_vals);

        self.switch_to_block(header_bb);
        let cond = cond_fn(self, &header_vals);
        self.branch(cond, body_bb, &[], exit_bb, &[]);

        self.switch_to_block(body_bb);
        let next_vals = body_fn(self, &header_vals);
        if self.block_open {
            self.jump(header_bb, &next_vals);
        }

        self.switch_to_block(exit_bb);
        header_vals
    }
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// v27 M5（任意位宽整数 · M-A 验收）：**非 2 的幂位宽**（i3/i7）能通过 builder 断言与
    /// verifier —— `iadd`/`icmp`/`ishl` 全部可用，且结果类型保持原位宽（R1 精确路径的前提）。
    #[test]
    fn test_arbitrary_width_i3_binops_verify() {
        let ctx = TypeContext::new();
        let i3 = ctx.int_ty(3);
        let i7 = ctx.int_ty(7);
        let sig = FunctionSignature::new(&[], &[TypeId::BOOL]);
        let mut fb = FunctionBuilder::new("w3", ctx, sig);
        fb.create_block_here();
        let a = fb.const_int(5, i3);
        let b = fb.const_int(3, i3);
        let sum = fb.iadd(a, b);
        assert_eq!(fb.func.dfg.value_type(sum), Some(i3), "i3 加法结果仍是 i3");
        let one3 = fb.const_int(1, i3);
        let sh = fb.ishl(sum, one3);
        assert_eq!(fb.func.dfg.value_type(sh), Some(i3));
        let cmp = fb.icmp(IntCC::Ult, sh, a);
        assert_eq!(fb.func.dfg.value_type(cmp), Some(TypeId::BOOL));
        // 混合位宽按位宽 upcast：i3 + i7 ⇒ i7
        let one7 = fb.const_int(1, i7);
        let wide = fb.iadd(a, one7);
        assert_eq!(fb.func.dfg.value_type(wide), Some(i7));
        fb.ret(&[cmp]);
        let func = fb.finish().expect("i3/i7 的整数运算应能通过 verifier");
        assert_eq!(func.dfg.block_count(), 1);
    }

    /// 超过 128 位的常量走 `Big` 通道（`iconst_big`），值按类型位宽规范化后入池。
    #[test]
    fn test_iconst_big_arbitrary_width() {
        let ctx = TypeContext::new();
        let i1024 = ctx.int_ty(1024);
        let sig = FunctionSignature::new(&[], &[i1024]);
        let mut fb = FunctionBuilder::new("w1024", ctx, sig);
        fb.create_block_here();
        let big = crate::util::big::Big::from_i128(1i128 << 100);
        let v = fb.const_big(big, i1024);
        assert_eq!(fb.func.dfg.value_type(v), Some(i1024));
        fb.ret(&[v]);
        let func = fb.finish().expect("i1024 常量应可构建");
        assert_eq!(func.dfg.block_count(), 1);
    }
    #[test]
    fn test_simple() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut fb = FunctionBuilder::new("test", TypeContext::new(), sig);
        fb.create_block_here();
        let v = fb.constant(42i32);
        fb.ret(&[v]);
        let func = fb.finish().expect("build");
        assert_eq!(func.dfg.block_count(), 1);
    }

    /// 内建向量类型注册：is_vector(V128) 可用、element_type 返回 f32。
    #[test]
    fn test_builtin_vector_types_registered() {
        let ctx = TypeContext::new();
        assert!(ctx.is_vector(TypeId::V64), "V64 应为向量类型");
        assert!(ctx.is_vector(TypeId::V128), "V128 应为向量类型");
        assert!(ctx.is_vector(TypeId::V256), "V256 应为向量类型");
        assert_eq!(ctx.element_type(TypeId::V128), Some(TypeId::F32));
        assert_eq!(ctx.size_bytes(TypeId::V128), 16);
        // 动态 vector_ty 与内建 V128 去重命中同一 TypeId
        assert_eq!(ctx.vector_ty(TypeId::F32, 4), TypeId::V128);
    }

    /// vconst 构造向量常量；vextract 结果类型为标量 f32。
    #[test]
    fn test_vconst_and_vextract_ty() {
        let sig = FunctionSignature::new(&[], &[TypeId::F32]);
        let mut fb = FunctionBuilder::new("vconst", TypeContext::new(), sig);
        fb.create_block_here();
        let v = fb.const_vector(vec![1.5f32, 2.5, 3.5, 4.5]);
        assert_eq!(fb.func.dfg.value_type(v), Some(TypeId::V128));
        let zero = fb.constant(0i32);
        let e = fb.vextract(v, zero);
        assert_eq!(fb.func.dfg.value_type(e), Some(TypeId::F32));
        fb.ret(&[e]);
        let function = fb.finish().expect("build");
        crate::Verifier::with_ctx(function.types.clone())
            .verify(&function)
            .unwrap();
    }

    /// vconst_array：数组 → 动态向量常量，类型为 vector_ty(elem, N)。
    #[test]
    fn test_vconst_array_ty() {
        let sig = FunctionSignature::new(&[], &[TypeId::F32]);
        let mut fb = FunctionBuilder::new("vconst_array", TypeContext::new(), sig);
        fb.create_block_here();

        // f32 数组 → <4 x f32>（去重命中内建 V128）
        let v = fb.const_vector_array([1.0f32, 2.0, 3.0, 4.0]);
        assert_eq!(fb.func.dfg.value_type(v), Some(TypeId::V128));

        // f64 数组 → 动态 <2 x f64>（非内建）
        let v2 = fb.const_vector_array([1.5f64, -2.5]);
        let ty2 = fb.type_ctx().vector_ty(TypeId::F64, 2);
        assert_eq!(fb.func.dfg.value_type(v2), Some(ty2));

        // i32 数组 → 动态 <4 x i32>（V128 内建仅 <4 x f32>，不参与去重）
        let v3 = fb.const_vector_array([1i32, -1, 7, 2]);
        let ty3 = fb.type_ctx().vector_ty(TypeId::I32, 4);
        assert_eq!(fb.func.dfg.value_type(v3), Some(ty3));
        assert_eq!(
            fb.type_ctx()
                .element_type(fb.func.dfg.value_type(v3).unwrap()),
            Some(TypeId::I32)
        );

        fb.ret(&[]);
        fb.finish().expect("build");
    }

    /// lane 索引是 SSA 值；构造器与完整校验器对 extract/insert 的形状必须一致。
    #[test]
    fn vector_lane_operations_verify_with_dynamic_index() {
        let mut b = FunctionBuilder::new(
            "lanes",
            TypeContext::new(),
            FunctionSignature::new(
                &[(TypeId::V128, "v"), (TypeId::I32, "index")],
                &[TypeId::V128],
            ),
        );
        let (_, args) = b.create_entry_block();
        let element = b.vextract(args[0], args[1]);
        let result = b.vinsert(args[0], element, args[1]);
        b.ret(&[result]);
        let function = b.finish().unwrap();
        crate::Verifier::with_ctx(function.types.clone())
            .verify(&function)
            .unwrap();
    }

    /// vconst 泛型 u128：16 字节完整存储（不截断）——<1 x i128> 数据可查。
    #[test]
    fn test_vconst_u128_bytes_integrity() {
        let sig = FunctionSignature::new(&[], &[TypeId::I128]);
        let mut fb = FunctionBuilder::new("u128", TypeContext::new(), sig);
        fb.create_block_here();
        let v = fb.const_vector(vec![u128::MAX]);
        let ty = fb.type_ctx().vector_ty(TypeId::I128, 1);
        assert_eq!(fb.func.dfg.value_type(v), Some(ty));
    }

    #[test]
    fn test_branch() {
        let ctx = TypeContext::new();
        let sig =
            FunctionSignature::new(&[(ctx.i32_ty(), "a"), (ctx.i32_ty(), "b")], &[ctx.i32_ty()]);
        let bi = sig.params[0].0;
        let mut fb = FunctionBuilder::new("max", ctx, sig);
        let (entry, params) = fb.create_entry_block();
        let then_blk = fb.create_block();
        let else_blk = fb.create_block();
        let merge_blk = fb.create_block_with_params(&[(bi, "r")]).0;
        fb.switch_to_block(entry);
        let cond = fb.icmp(IntCC::Sgt, params[0], params[1]);
        fb.branch(cond, then_blk, &[], else_blk, &[]);
        fb.build_block(then_blk, |fb| {
            fb.jump(merge_blk, &[params[0]]);
        });
        fb.build_block(else_blk, |fb| {
            fb.jump(merge_blk, &[params[1]]);
        });
        fb.switch_to_block(merge_blk);
        let mp = fb.block_params(merge_blk);
        fb.ret(&[mp[0]]);
        let func = fb.finish().expect("build");
        assert_eq!(func.dfg.block_count(), 4);
    }

    // ── 安全检查：二元运算返回值向上转型 ──

    #[test]
    fn test_int_binary_upcast_result_ty() {
        let sig = FunctionSignature::new(&[], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("upcast", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        let b = fb.constant(2i64);
        // 新覆盖的整数二元运算：结果类型应向上转型为 i64
        let r = fb.band(a, b);
        assert_eq!(fb.func.dfg.value_type(r), Some(TypeId::I64));
        let r2 = fb.sadd_sat(a, b);
        assert_eq!(fb.func.dfg.value_type(r2), Some(TypeId::I64));
        // 溢出运算：value 向上转型，overflow flag 为 bool
        let (v, f) = fb.sadd_overflow(a, b);
        assert_eq!(fb.func.dfg.value_type(v), Some(TypeId::I64));
        assert_eq!(fb.func.dfg.value_type(f), Some(TypeId::BOOL));
        fb.ret(&[r]);
    }

    /// v27 M5（128 位迁移 · 第 1 步）：`forge-ir` 已有一等 `I128` 类型。
    /// 本测试钉住"**IR 层可以合法表达 128 位算术**"这个前提——
    /// 拆分/指令选择属于后端（legalize/isel），不该由前端 lowering 手工拼两半。
    #[test]
    fn test_i128_binop_is_expressible() {
        let sig = FunctionSignature::new(&[], &[TypeId::I128]);
        let mut fb = FunctionBuilder::new("w128", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.const_int(7, TypeId::I128);
        let b = fb.const_int(5, TypeId::I128);
        let sum = fb.iadd(a, b);
        assert_eq!(fb.func.dfg.value_type(sum), Some(TypeId::I128));
        let masked = fb.band(sum, b);
        assert_eq!(fb.func.dfg.value_type(masked), Some(TypeId::I128));
        fb.ret(&[masked]);
        let func = fb.finish().expect("128 位二元运算应可合法构建");
        assert_eq!(func.dfg.block_count(), 1);
    }

    #[test]
    fn test_float_binary_upcast_result_ty() {
        let sig = FunctionSignature::new(&[], &[TypeId::F64]);
        let mut fb = FunctionBuilder::new("fupcast", TypeContext::new(), sig);
        fb.create_block_here();
        let x = fb.constant(1.0f32);
        let y = fb.constant(2.0f64);
        let r = fb.fmin(x, y);
        assert_eq!(fb.func.dfg.value_type(r), Some(TypeId::F64));
        // FMA 三项必须同格式；需要升位时先显式转换，不能只改结果类型。
        let wide_x = fb.fpext(x, TypeId::F64);
        let r2 = fb.fma(wide_x, y, y);
        assert_eq!(fb.func.dfg.value_type(r2), Some(TypeId::F64));
        fb.ret(&[r]);
    }

    #[test]
    fn test_shift_result_ty_keeps_lhs() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut fb = FunctionBuilder::new("shift", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        let amt = fb.constant(2i8);
        // 移位结果类型取左操作数，不随 amount 类型改变
        let r = fb.ishl(a, amt);
        assert_eq!(fb.func.dfg.value_type(r), Some(TypeId::I32));
        fb.ret(&[r]);
    }

    // ── 安全检查：非法类型操作数在 finish() 返回 IrError::Semantic（不 panic） ──

    #[test]
    fn test_band_float_errors() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut fb = FunctionBuilder::new("p1", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1.0f64);
        let b = fb.constant(2.0f64);
        fb.band(a, b);
        fb.ret(&[]);
        let err = fb.finish().err().expect("should fail");
        assert!(err.to_string().contains("band only support int"), "{err}");
    }

    #[test]
    fn test_bnot_float_errors() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut fb = FunctionBuilder::new("p2", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1.0f64);
        fb.bnot(a);
        fb.ret(&[]);
        let err = fb.finish().err().expect("should fail");
        assert!(err.to_string().contains("bnot only support int"), "{err}");
    }

    #[test]
    fn test_ishl_float_amount_errors() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut fb = FunctionBuilder::new("p3", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        let amt = fb.constant(1.0f64);
        fb.ishl(a, amt);
        fb.ret(&[]);
        let err = fb.finish().err().expect("should fail");
        assert!(err.to_string().contains("ishl only support int"), "{err}");
    }

    #[test]
    fn test_overflow_float_errors() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut fb = FunctionBuilder::new("p4", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        let b = fb.constant(1.0f64);
        fb.sadd_overflow(a, b);
        fb.ret(&[]);
        let err = fb.finish().err().expect("should fail");
        assert!(
            err.to_string().contains("sadd_overflow only support int"),
            "{err}"
        );
    }

    #[test]
    fn test_fmin_int_errors() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut fb = FunctionBuilder::new("p5", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        let b = fb.constant(2i32);
        fb.fmin(a, b);
        fb.ret(&[]);
        let err = fb.finish().err().expect("should fail");
        assert!(err.to_string().contains("fmin only support float"), "{err}");
    }

    #[test]
    fn test_ffloor_int_errors() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut fb = FunctionBuilder::new("p6", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        fb.ffloor(a);
        fb.ret(&[]);
        let err = fb.finish().err().expect("should fail");
        assert!(
            err.to_string().contains("ffloor only support float"),
            "{err}"
        );
    }

    #[test]
    fn test_vadd_scalar_errors() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut fb = FunctionBuilder::new("p7", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        let b = fb.constant(2i32);
        fb.vadd(a, b);
        fb.ret(&[]);
        let err = fb.finish().err().expect("should fail");
        assert!(
            err.to_string()
                .contains("vadd only support same-typed vectors"),
            "{err}"
        );
    }

    #[test]
    fn test_vextract_scalar_errors() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut fb = FunctionBuilder::new("p8", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        let zero = fb.constant(0i32);
        fb.vextract(a, zero);
        fb.ret(&[]);
        let err = fb.finish().err().expect("should fail");
        assert!(
            err.to_string().contains("vextract only support vector"),
            "{err}"
        );
    }

    #[test]
    fn test_module_define_and_combinators_and_unified_load_store() {
        let mut module = crate::Module::new();
        let sig = FunctionSignature::void()
            .param(TypeId::I32)
            .param(TypeId::PTR)
            .ret(TypeId::I32);
        let func_ref = module
            .define_function("sum_to_n", sig, |fb, params| {
                let n = params[0];
                let fptr = params[1];
                let fval = fb.load(fptr, TypeId::F64);
                fb.store(fval, fptr);
                let zero = fb.constant(0i32);
                let one = fb.constant(1i32);
                let final_state = fb.while_loop(
                    &[zero, zero],
                    |b, state| b.icmp(IntCC::Slt, state[0], n),
                    |b, state| {
                        let next_i = b.iadd(state[0], one);
                        let next_sum = b.iadd(state[1], next_i);
                        vec![next_i, next_sum]
                    },
                );
                let is_pos = fb.icmp(IntCC::Sgt, final_state[1], zero);
                let out = fb.if_else(
                    is_pos,
                    &[TypeId::I32],
                    |_| vec![final_state[1]],
                    |b| vec![b.constant(0i32)],
                );
                fb.ret(&out);
            })
            .expect("define_function should succeed");
        let func = module.get_function(func_ref);
        let verify_res = crate::verify::Verifier::with_ctx(func.types.clone()).verify(func);
        assert!(verify_res.is_ok(), "verify failed: {verify_res:?}");
        let entry = func.entry_block.expect("entry block");
        let has_fload = func
            .dfg
            .block_inst_iter(entry)
            .any(|inst| inst.opcode == Opcode::Fload);
        let has_fstore = func
            .dfg
            .block_inst_iter(entry)
            .any(|inst| inst.opcode == Opcode::Fstore);
        assert!(
            has_fload && has_fstore,
            "load/store should auto-dispatch float opcodes"
        );
    }

    // ── bool 特殊处理：is_int 涵盖 bool/ptr；bool×bool 保持 bool，bool×int 按 upcast 提升 ──

    /// bool 常量去重进同一条位值：反复调用不膨胀常量池（新池无预置槽）。
    #[test]
    fn test_iconst_bool_reuses_preset_slot() {
        let sig = FunctionSignature::new(&[], &[TypeId::BOOL]);
        let mut fb = FunctionBuilder::new("bool_slot", TypeContext::new(), sig);
        fb.create_block_here();
        let _t1 = fb.constant(true);
        let _t2 = fb.constant(true);
        let f1 = fb.constant(false);
        // 只有 true/false 两条（首次插入后去重命中）
        assert_eq!(fb.func.constants.len(), 2, "bool 只有 0/1 两条（无预置槽）");
        // 收集所有 Iconst 指令的 ConstId，验证 true/false 各命中同一条
        let mut const_ids = Vec::new();
        for (_, inst) in fb.func.dfg.insts() {
            if inst.opcode == Opcode::Iconst
                && let Some(Immediate::Const(cid)) = inst.immediates.first()
            {
                const_ids.push(*cid);
            }
        }
        assert_eq!(const_ids.len(), 3);
        assert_eq!(const_ids[0], const_ids[1], "t1/t2 引用同一条");
        assert_ne!(const_ids[0], const_ids[2], "true 与 false 是两条");
        // 位宽都是 1（bool），值为 1/0
        let t = fb.func.constants.bits(const_ids[0]).expect("true 位值");
        let f = fb.func.constants.bits(const_ids[2]).expect("false 位值");
        assert_eq!((t.bits, t.width), (1, 1));
        assert_eq!((f.bits, f.width), (0, 1));
        fb.ret(&[f1]);
    }

    /// bnot(bool) 规范化为 bxor(x, true)，结果保持 BOOL 类型。
    #[test]
    fn test_bnot_bool_normalized() {
        let sig = FunctionSignature::new(&[], &[TypeId::BOOL]);
        let mut fb = FunctionBuilder::new("bnot_bool", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        let b = fb.constant(2i32);
        let cond = fb.icmp(IntCC::Eq, a, b); // bool false(0)
        let not = fb.bnot(cond);
        assert_eq!(fb.func.dfg.value_type(not), Some(TypeId::BOOL));
        // not 的定义指令应为 Bxor（而非 Bnot），且第二个操作数为预置 true 常量
        let crate::ValueDef::Inst(inst, _) = fb.func.dfg.value_def(not).unwrap() else {
            panic!("bnot result should be inst def");
        };
        let inst_data = fb.func.dfg.inst_data_opt(*inst).unwrap();
        assert_eq!(inst_data.opcode, Opcode::Bxor);
        fb.ret(&[not]);
    }

    /// iadd/isub 对 bool×bool 发射 Bxor（模 2 语义），混合 bool×int 保持 Iadd。
    #[test]
    fn test_bool_arith_normalized() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut fb = FunctionBuilder::new("bool_arith_norm", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        let b = fb.constant(2i32);
        let c1 = fb.icmp(IntCC::Eq, a, a); // bool true
        let c2 = fb.icmp(IntCC::Eq, b, a); // bool false
        // bool×bool：iadd/isub 均生成 Bxor，结果保持 BOOL
        let add = fb.iadd(c1, c2);
        let sub = fb.isub(c1, c2);
        assert_eq!(fb.func.dfg.value_type(add), Some(TypeId::BOOL));
        assert_eq!(fb.func.dfg.value_type(sub), Some(TypeId::BOOL));
        for v in [add, sub] {
            let crate::ValueDef::Inst(inst, _) = fb.func.dfg.value_def(v).unwrap() else {
                panic!("bool arith result should be inst def");
            };
            let inst_data = fb.func.dfg.inst_data_opt(*inst).unwrap();
            assert_eq!(inst_data.opcode, Opcode::Bxor);
        }
        // bool×int 混合：保持 Iadd，结果 upcast 到 I32
        let mix = fb.iadd(c1, a);
        assert_eq!(fb.func.dfg.value_type(mix), Some(TypeId::I32));
        let crate::ValueDef::Inst(mix_inst, _) = fb.func.dfg.value_def(mix).unwrap() else {
            panic!("mixed result should be inst def");
        };
        let mix_data = fb.func.dfg.inst_data_opt(*mix_inst).unwrap();
        assert_eq!(mix_data.opcode, Opcode::Iadd);
        fb.ret(&[mix]);
    }

    #[test]
    fn test_bool_special_handling() {
        let sig = FunctionSignature::new(&[], &[TypeId::BOOL]);
        let mut fb = FunctionBuilder::new("bool_special", TypeContext::new(), sig);
        fb.create_block_here();
        let a = fb.constant(1i32);
        let b = fb.constant(2i32);
        let c1 = fb.icmp(IntCC::Eq, a, a); // bool（true）
        let c2 = fb.icmp(IntCC::Ne, b, b); // bool（false）
        // 逻辑运算：band(bool, bool) 保持 bool 结果
        let and = fb.band(c1, c2);
        assert_eq!(fb.func.dfg.value_type(and), Some(TypeId::BOOL));
        // 算术运算：iadd(bool, bool) 结果仍为 bool（upcast BOOL×BOOL → BOOL）
        let sum = fb.iadd(c1, c2);
        assert_eq!(fb.func.dfg.value_type(sum), Some(TypeId::BOOL));
        // 一元逻辑运算：bnot(bool) 保持 bool
        let not = fb.bnot(c1);
        assert_eq!(fb.func.dfg.value_type(not), Some(TypeId::BOOL));
        // bool×int 混合：upcast 提升为 int
        let mix = fb.iadd(c1, a);
        assert_eq!(fb.func.dfg.value_type(mix), Some(TypeId::I32));
        // ptr 参与整数运算：isub(ptr, ptr) 为合法 ptrdiff
        let p1 = fb.stack_addr(0);
        let p2 = fb.stack_addr(8);
        let diff = fb.isub(p1, p2);
        assert_eq!(fb.func.dfg.value_type(diff), Some(TypeId::PTR));
        fb.ret(&[and]);
    }
}
