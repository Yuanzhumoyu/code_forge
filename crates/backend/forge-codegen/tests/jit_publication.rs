//! 公开安装入口共享发布契约；泛型检查不把宿主架构当作目标准入条件。
#![cfg(feature = "jit")]
#[path = "common/compile_context.rs"]
mod compile_context;
use compile_context::{compiled_in, context, module_in};
include!("common/machine_contracts.rs");

use forge_codegen::machine::{
    abi::TargetABI, encoder::TargetEncoder, frame::TargetFrameLowering, isa_info::IsaInfo,
    lowering::TargetLowering, reg_info::TargetRegInfo,
};
use forge_codegen::{
    CompileContext, CompileSession, RelocKind, RelocPatcher, TargetMachine, jit::JitLoader,
};
use forge_ir::{
    CallConvId, Endianness, FuncRef, FunctionBuilder, FunctionSignature, IrError, TypeId,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Clone, Copy, Debug)]
enum Route {
    Install,
    CompileModule,
    LinkSession,
}

fn publish<M: TargetMachine>(
    jit: &mut JitLoader<M>,
    context: &Arc<CompileContext<M>>,
    route: Route,
    source: &str,
) -> Result<(), IrError> {
    if matches!(route, Route::CompileModule) {
        let module = module_in(source, context);
        return jit.compile_module(&module);
    }
    let compiled = compiled_in(source, context.clone());
    match route {
        Route::Install => jit.install(compiled).map(|_| ()),
        Route::LinkSession => {
            let mut link = jit.link_session();
            let id = link.add(compiled)?;
            let result = link.finish();
            assert_eq!(jit.module(id).is_some(), result.is_ok());
            result
        }
        Route::CompileModule => unreachable!(),
    }
}

fn expect_value<M: TargetMachine>(jit: &JitLoader<M>, name: &str, expected: i64) -> bool {
    // 事务检查对交叉目标也执行；只有后端提供独立宿主能力才调用这些整数夹具。
    let function = jit.bind::<extern "C" fn() -> i64>(name).unwrap();
    let native = function.is_host_compatible();
    if native {
        // SAFETY: 成功链接的夹具只操作所属 loader 保活的数据和整数函数。
        assert_eq!(unsafe { function.call() }, expected);
    }
    native
}

fn mapped_code<M: TargetMachine>(jit: &JitLoader<M>, name: &str) -> Vec<u8> {
    let function = jit.function(name).unwrap();
    // SAFETY: 读取已发布映射内的真实代码范围；不执行交叉目标代码。
    unsafe { std::slice::from_raw_parts(jit.get_ptr(name).unwrap(), function.code.len()) }.to_vec()
}

fn check_module_routes<M: TargetMachine>(machine: M) -> bool {
    let context = context(machine);
    let mut executed = false;
    for route in [Route::Install, Route::CompileModule, Route::LinkSession] {
        let mut jit = JitLoader::from_context(context.clone());
        publish(
            &mut jit,
            &context,
            route,
            "@kept_data = global i64 17
             define i64 @kept() { entry: %v = load i64, ptr @kept_data ret i64 %v }",
        )
        .unwrap();
        let old_pointer = jit.get_ptr("kept").unwrap();
        let old_code = mapped_code(&jit, "kept");
        let old_data = jit.lookup_symbol("kept_data").unwrap();
        let types = forge_ir::TypeStore::with_data_layout(
            jit.signature("kept").unwrap().target.data_layout().clone(),
        );
        let data_len = usize::try_from(types.layout(TypeId::I64).unwrap().allocation_size).unwrap();
        let data_pointer = jit.get_data_ptr("kept_data").unwrap();
        // SAFETY: 从实际目标布局取得长度；loader 保活工作存储，客体地址不解引用。
        let old_bytes = unsafe { std::slice::from_raw_parts(data_pointer, data_len) }.to_vec();
        let source = "@pending_data = global i64 41
                      declare i64 @publication_missing()
                      define i64 @pending() {
                      entry: %v = call i64 @publication_missing()
                             %d = load i64, ptr @pending_data
                             %r = add i64 %v, %d ret i64 %r }";
        let error = publish(&mut jit, &context, route, source).unwrap_err();
        assert!(
            error.to_string().contains("publication_missing"),
            "{route:?}: {error}"
        );
        for name in ["pending", "pending_data"] {
            assert!(jit.lookup_symbol(name).is_none(), "{route:?}: {name}");
        }
        assert!(jit.bind::<extern "C" fn() -> i64>("pending").is_err());
        assert_eq!(jit.len(), 1);

        // 重复定义与其同批的新数据一起失败，不能覆盖现有函数或留下名字占用。
        assert!(
            publish(
                &mut jit,
                &context,
                route,
                "@pending_data = global i64 99 define i64 @kept() { entry: ret i64 99 }",
            )
            .is_err()
        );
        assert!(jit.lookup_symbol("pending_data").is_none());
        assert_eq!(jit.get_ptr("kept"), Some(old_pointer));
        assert_eq!(jit.lookup_symbol("kept_data"), Some(old_data));
        assert_eq!(mapped_code(&jit, "kept"), old_code);
        assert_eq!(jit.function("kept").unwrap().code, old_code);
        assert_eq!(
            unsafe { std::slice::from_raw_parts(data_pointer, data_len) },
            old_bytes
        );
        executed |= expect_value(&jit, "kept", 17);

        // 成功重试把提供者与调用者放在同一映射，避免假定任意短分支都能跨映射。
        let retry = source.replace(
            "declare i64 @publication_missing()",
            "define i64 @publication_missing() { entry: ret i64 13 }",
        );
        publish(&mut jit, &context, route, &retry).unwrap();
        let pending_pointer = jit.get_ptr("pending").unwrap();
        let pending_code = mapped_code(&jit, "pending");
        executed |= expect_value(&jit, "pending", 54);
        assert!(jit.register_external("publication_missing", 1).is_err());
        jit.register_external("publication_unrelated", 1).unwrap();
        jit.set_symbol_resolver(|_| Some(2));
        assert_eq!(jit.get_ptr("pending"), Some(pending_pointer));
        assert_eq!(mapped_code(&jit, "pending"), pending_code);
        assert_eq!(mapped_code(&jit, "kept"), old_code);
        executed |= expect_value(&jit, "pending", 54);
        executed |= expect_value(&jit, "kept", 17);
        eprintln!(
            "publication: {} {route:?} rollback/retry/frozen",
            context.machine().isa_info().name()
        );
    }
    executed
}

contract_test!(
    "jit-publication",
    module_entry_points_share_rollback_retry_and_frozen_dependencies,
    check_module_routes
);

fn constant(builder: &mut FunctionBuilder, value: i64) {
    builder.create_entry_block();
    let result = builder.const_int(value, TypeId::I64);
    builder.ret(&[result]);
}

fn check_builder_failures<M: TargetMachine>(machine: M) -> bool {
    let patcher = Arc::new(InspectionPatcher(machine.reloc_patcher()));
    let context = context(InspectionMachine {
        base: machine,
        patcher,
    });
    let mut jit = JitLoader::from_context(context.clone());
    let signature = FunctionSignature::new(&[], &[TypeId::I64]);
    let invalid = signature
        .clone()
        .with_calling_convention(CallConvId::named("unregistered-publication-convention"));
    // 创建块但不结束：确实触发 builder::finish，而不是编译器的另一类错误。
    let error = jit
        .add_function("first", &signature, |builder| {
            builder.create_entry_block();
        })
        .unwrap_err();
    assert!(
        error.to_string().contains("no explicit terminator"),
        "{error}"
    );
    assert!(
        jit.add_function("first", &invalid, |b| constant(b, 99))
            .is_err()
    );
    assert!(jit.is_empty());
    jit.add_function("first", &signature, |b| constant(b, 17))
        .unwrap();
    let old_pointer = jit.get_ptr("first").unwrap();
    let old_code = mapped_code(&jit, "first");
    let invoked = AtomicBool::new(false);
    assert!(
        jit.add_function("first", &signature, |_| {
            invoked.store(true, Ordering::SeqCst);
        })
        .is_err()
    );
    assert!(!invoked.load(Ordering::SeqCst));
    assert!(
        jit.add_function("second", &invalid, |b| constant(b, 99))
            .is_err()
    );
    jit.add_function("second", &signature, |b| constant(b, 13))
        .unwrap();
    // 整模块的局部编号不进入便捷函数调用序。
    publish(
        &mut jit,
        &context,
        Route::CompileModule,
        "define internal i64 @private_zero() { entry: ret i64 99 }
         define i64 @separate() { entry: ret i64 99 }",
    )
    .unwrap();
    jit.add_function("sum", &signature, |builder| {
        builder.create_entry_block();
        let first = builder.call(FuncRef::new(0), &[], &[TypeId::I64])[0];
        let second = builder.call(FuncRef::new(1), &[], &[TypeId::I64])[0];
        let result = builder.iadd(first, second);
        builder.ret(&[result]);
    })
    .unwrap();
    let relocations = &jit.function("sum").unwrap().relocations;
    for name in ["first", "second"] {
        assert!(
            relocations
                .iter()
                .any(|reloc| reloc.symbol.name() == Some(name))
        );
    }
    assert_eq!(jit.get_ptr("first"), Some(old_pointer));
    assert_eq!(mapped_code(&jit, "first"), old_code);
    assert!(context.machine().host_abi().is_none());
    assert!(
        !jit.bind::<extern "C" fn() -> i64>("sum")
            .unwrap()
            .is_host_compatible()
    );
    eprintln!(
        "publication: {} builder/compile/duplicate numbering",
        context.machine().isa_info().name()
    );
    false
}

contract_test!(
    "jit-publication",
    convenient_functions_commit_numbers_only_after_success,
    check_builder_failures
);

struct FailingPatcher {
    original: Option<Arc<dyn RelocPatcher>>,
    calls: AtomicUsize,
    reject_after: AtomicUsize,
    failures: AtomicUsize,
}

impl RelocPatcher for FailingPatcher {
    fn encode(
        &self,
        field: &mut [u8],
        kind: RelocKind,
        name: &str,
        value: i128,
        endian: Endianness,
    ) -> Result<(), IrError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call >= self.reject_after.load(Ordering::SeqCst) {
            self.failures.fetch_add(1, Ordering::SeqCst);
            field.fill(0xff);
            return Err(IrError::Emit(
                "publication link encoder rejected field".into(),
            ));
        }
        match &self.original {
            Some(patcher) => patcher.encode(field, kind, name, value, endian),
            None => forge_isa_runtime::relocation::write_integer(
                field,
                value,
                kind.is_relative(),
                endian,
            ),
        }
    }
}

/// 仅用于发布状态和名字编号检查。宿主映射距离不属于本测试的输入；真实编码器
/// 拒绝超范围位移时，用零位移保留同一字段形态。这些产物永不执行，真实分支的
/// 范围与原子拒绝另由 relocation-branch-ranges 门禁验证。
struct InspectionPatcher(Option<Arc<dyn RelocPatcher>>);

impl RelocPatcher for InspectionPatcher {
    fn encode(
        &self,
        field: &mut [u8],
        kind: RelocKind,
        name: &str,
        value: i128,
        endian: Endianness,
    ) -> Result<(), IrError> {
        let Some(original) = &self.0 else {
            return forge_isa_runtime::relocation::write_integer(
                field,
                value,
                kind.is_relative(),
                endian,
            );
        };
        let before = field.to_vec();
        match original.encode(field, kind, name, value, endian) {
            Err(IrError::Emit(message)) if message.contains("does not fit instruction field") => {
                field.copy_from_slice(&before);
                original.encode(field, kind, name, 0, endian)
            }
            result => result,
        }
    }
}

struct InspectionMachine<M> {
    base: M,
    patcher: Arc<dyn RelocPatcher>,
}

impl<M: TargetMachine> TargetMachine for InspectionMachine<M> {
    type Inst = M::Inst;
    type Reg = M::Reg;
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
        self.base.lowering()
    }
    fn encoder(&self) -> &Arc<dyn TargetEncoder<Inst = Self::Inst>> {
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
    fn default_abi_target(&self) -> Option<forge_ir::TargetTriple> {
        self.base.default_abi_target()
    }
    // 默认 None：这些映射即使带有本机 ISA 身份，也不能获得执行能力。
    fn reloc_patcher(&self) -> Option<Arc<dyn RelocPatcher>> {
        Some(self.patcher.clone())
    }
}

fn check_late_link_failure<M: TargetMachine>(machine: M) -> bool {
    let patcher = Arc::new(FailingPatcher {
        original: Some(Arc::new(InspectionPatcher(machine.reloc_patcher()))),
        calls: AtomicUsize::new(0),
        reject_after: AtomicUsize::new(usize::MAX),
        failures: AtomicUsize::new(0),
    });
    let context = context(InspectionMachine {
        base: machine,
        patcher: patcher.clone(),
    });
    let mut jit = JitLoader::from_context(context.clone());
    let signature = FunctionSignature::new(&[], &[TypeId::I64]);
    jit.add_function("first", &signature, |b| constant(b, 17))
        .unwrap();
    let old_pointer = jit.get_ptr("first").unwrap();
    let old_code = mapped_code(&jit, "first");
    let caller = |builder: &mut FunctionBuilder| {
        builder.create_entry_block();
        let result = builder.call(FuncRef::new(0), &[], &[TypeId::I64]);
        builder.ret(&result);
    };
    // 编译器可能为公共尾声生成局部跳转。先编译同一调用形态，测量这些字段数量；
    // 仅拒绝随后真正的链接字段，不写死任意后端的局部跳转数量或重定位名字。
    patcher.calls.store(0, Ordering::SeqCst);
    let source = module_in(
        "declare i64 @first() define i64 @second() { entry: %v = call i64 @first() ret i64 %v }",
        &context,
    );
    let compiled = CompileSession::from_context(context.clone())
        .compile_module(&source)
        .unwrap();
    assert!(
        !compiled
            .unit("second")
            .unwrap()
            .artifact
            .function
            .relocations
            .is_empty()
    );
    let local_fields = patcher.calls.load(Ordering::SeqCst);
    assert_eq!(patcher.failures.load(Ordering::SeqCst), 0);
    patcher.calls.store(0, Ordering::SeqCst);
    patcher.reject_after.store(local_fields, Ordering::SeqCst);
    let error = jit.add_function("second", &signature, caller).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("publication link encoder rejected field"),
        "{error}"
    );
    assert_eq!(patcher.failures.load(Ordering::SeqCst), 1);
    assert_eq!(patcher.calls.load(Ordering::SeqCst), local_fields + 1);
    assert!(jit.get_ptr("second").is_none());
    assert!(jit.bind::<extern "C" fn() -> i64>("second").is_err());
    assert_eq!(jit.len(), 1);
    assert_eq!(jit.get_ptr("first"), Some(old_pointer));
    assert_eq!(mapped_code(&jit, "first"), old_code);
    patcher.reject_after.store(usize::MAX, Ordering::SeqCst);
    // 使用不同常量区分 second 与 first，再由编号 1 调用 second。
    jit.add_function("second", &signature, |b| constant(b, 13))
        .unwrap();
    jit.add_function("third", &signature, |builder| {
        builder.create_entry_block();
        let result = builder.call(FuncRef::new(1), &[], &[TypeId::I64]);
        builder.ret(&result);
    })
    .unwrap();
    assert!(
        jit.function("third")
            .unwrap()
            .relocations
            .iter()
            .any(|reloc| reloc.symbol.name() == Some("second"))
    );
    assert_eq!(mapped_code(&jit, "first"), old_code);
    assert!(context.machine().host_abi().is_none());
    assert!(
        !jit.bind::<extern "C" fn() -> i64>("third")
            .unwrap()
            .is_host_compatible()
    );
    eprintln!(
        "publication: {} late encoder rollback/retry/numbering",
        context.machine().isa_info().name()
    );
    false
}

contract_test!(
    "jit-publication",
    convenient_link_failure_never_publishes_or_consumes_a_number,
    check_late_link_failure
);
