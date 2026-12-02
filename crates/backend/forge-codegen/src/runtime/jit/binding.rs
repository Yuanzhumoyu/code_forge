//! JIT 签名绑定与借用句柄：绑定不执行代码，调用和裸指针导出显式 unsafe。

use super::JitLoader;
use super::signature::{JitCallSignature, JitValue};
mod error;
use crate::machine::target::TargetMachine;
use crate::pipeline::signature::{JitSigShape, JitType};
pub use error::JitBindError;

/// 变参“长度怎么处理”的显式契约（只是绑定期元数据；callee 侧仍需实现）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VariadicTermination {
    /// 调用者自行保证（最弱；`bind_variadic` 的默认）。
    Unspecified,
    /// 固定前缀第 `param` 个参数是计数；绑定期校验它是整数。
    Counted { param: usize },
    /// 末位哨兵；callee 扫描到哨兵停止。
    Sentinel,
    /// printf 风格格式串；由 callee 解析。
    Format,
}

#[allow(clippy::result_large_err)]
pub(super) fn compare_shape(
    expected: &JitSigShape,
    actual: &JitSigShape,
    kind: &'static str,
) -> Result<(), JitBindError> {
    // 先报告共同前缀中的类型违约。窄目标会把宽整数拆成多个 ABI 载体，
    // 参数总数同时变化时也不能让数量诊断掩盖指针／整数等实际类型差异。
    for (i, (e, a)) in expected.params.iter().zip(&actual.params).enumerate() {
        if e == a {
            continue;
        }
        if matches!(e, JitType::UnsupportedAbi(_)) || matches!(a, JitType::UnsupportedAbi(_)) {
            return Err(JitBindError::UnsupportedAbi {
                reason: format!("{kind} 第 {i} 个形参：请求 {e:?}，产物 {a:?}"),
            });
        }
        return Err(JitBindError::ParamType {
            kind,
            index: i,
            expected: e.clone(),
            found: a.clone(),
            hint: "JIT 产物按 ABI 收参；聚合/128 位需 M2 的 ABI planner",
        });
    }
    if expected.params.len() != actual.params.len() {
        return Err(JitBindError::ParamCount {
            expected: expected.params.len(),
            found: actual.params.len(),
        });
    }
    if expected.returns != actual.returns {
        if expected
            .returns
            .iter()
            .chain(actual.returns.iter())
            .any(|t| matches!(t, JitType::UnsupportedAbi(_)))
        {
            return Err(JitBindError::UnsupportedAbi {
                reason: format!(
                    "{kind} 返回：请求 {:?}，产物 {:?}",
                    expected.returns, actual.returns
                ),
            });
        }
        return Err(JitBindError::ReturnMismatch {
            kind,
            expected: expected.returns.clone(),
            found: actual.returns.clone(),
        });
    }
    Ok(())
}

/// 借用装载器的函数句柄。绑定只校验签名，不证明生成代码的执行安全。
///
/// 句柄存储地址而不构造 `F`；跨目标检查或自定义签名描述也不会在安全代码中
/// 产生任意 Rust 值。执行须满足 [`Self::raw`] 或 `call` 的安全契约。
///
/// 安全代码不能执行或导出裸函数指针：
///
/// ```compile_fail,E0133
/// use forge_codegen::jit::JitFn;
/// fn execute(f: &JitFn<'_, extern "C" fn() -> i64>) -> i64 {
///     f.call()
/// }
/// ```
///
/// ```compile_fail,E0133
/// use forge_codegen::jit::JitFn;
/// fn export(f: &JitFn<'_, extern "C" fn() -> i64>) -> extern "C" fn() -> i64 {
///     f.raw()
/// }
/// ```
///
/// 句柄不得逃离装载器：
///
/// ```compile_fail,E0515
/// use forge_codegen::{jit::{JitFn, JitLoader}, x86};
/// fn escape(loader: JitLoader<x86::TargetMachine>) -> JitFn<'static, extern "C" fn()> {
///     loader.bind("entry").unwrap()
/// }
/// ```
///
/// 完成执行安全证明后，可以在装载器借用期间显式调用：
///
/// ```no_run
/// use forge_codegen::jit::JitFn;
/// unsafe fn execute(f: &JitFn<'_, extern "C" fn() -> i64>) -> i64 {
///     // SAFETY: 此示例的调用者负责证明生成代码符合 call 的全部契约。
///     unsafe { f.call() }
/// }
/// ```
#[derive(Debug)]
pub struct JitFn<'a, F> {
    address: *const u8,
    abi: Option<JitSigShape>,
    source: Option<JitSigShape>,
    host: bool,
    _marker: std::marker::PhantomData<(&'a (), F)>,
}

impl<F: Copy> JitFn<'_, F> {
    /// 导出不携带装载器生命周期的函数指针。
    ///
    /// # Safety
    /// `F` 必须是与此地址的实际调用约定和参数/返回布局完全一致的函数指针。
    /// 调用者须保证每次使用时装载器及所有外部符号仍存活，目标可在当前机器执行，
    /// 链接已完成，且代码满足 Rust 的内存、值有效性及展开规则。若 `F` 是安全函数
    /// 指针，其全部安全调用也必须满足这些条件；签名检查本身不提供该证明。
    pub unsafe fn raw(&self) -> F {
        assert!(self.host, "客体工作存储不能导出本机函数指针");
        assert_eq!(
            std::mem::size_of::<F>(),
            std::mem::size_of_val(&self.address)
        );
        // SAFETY: 调用者证明 F 是相同表示的有效函数指针；上面验证复制大小。
        unsafe { std::mem::transmute_copy(&self.address) }
    }
}

impl<F> JitFn<'_, F> {
    /// 绑定时的 ABI 签名（`bind_raw` 可能没有）。
    pub fn abi(&self) -> Option<&JitSigShape> {
        self.abi.as_ref()
    }

    /// 绑定时的源码签名。
    pub fn source(&self) -> Option<&JitSigShape> {
        self.source.as_ref()
    }

    /// 类型化绑定已核对架构、位宽、端序、目标环境、请求 CPU 扩展及独立宿主 ABI 计划。
    /// bind_raw 核对基础目标、环境与请求扩展。未声明的指令需求和代码语义仍由执行者证明。
    /// call 与 raw 都要求可在当前宿主执行；代码语义安全仍由调用者承担。
    pub fn is_host_compatible(&self) -> bool {
        self.host
    }
}

/// 带长度契约的变参句柄（`bind_variadic_with_termination`）。
pub struct JitVariadicFn<'a, F> {
    inner: JitFn<'a, F>,
    termination: VariadicTermination,
}

impl<F: Copy> JitVariadicFn<'_, F> {
    /// 导出变参函数指针，失去装载器借用约束。
    ///
    /// # Safety
    /// 须满足 [`JitFn::raw`] 的全部条件，并保证实参提升、数量及终止契约符合 callee。
    ///
    /// ```compile_fail,E0133
    /// use forge_codegen::jit::JitVariadicFn;
    /// fn export(f: &JitVariadicFn<'_, unsafe extern "C" fn(...)>) {
    ///     let _ = f.raw();
    /// }
    /// ```
    pub unsafe fn raw(&self) -> F {
        unsafe { self.inner.raw() }
    }
}

impl<F> JitVariadicFn<'_, F> {
    pub fn termination(&self) -> VariadicTermination {
        self.termination
    }

    pub fn is_host_compatible(&self) -> bool {
        self.inner.is_host_compatible()
    }

    pub fn abi(&self) -> Option<&JitSigShape> {
        self.inner.abi()
    }
}

macro_rules! jit_fn_call {
    ($($p:ident),*) => {
        impl<$($p,)* R> JitFn<'_, extern "C" fn($($p),*) -> R> {
            /// 执行生成代码，调用期间借用装载器。
            ///
            /// # Safety
            /// 调用者须证明实际 ABI 匹配、全部重定位已完成且外部符号有效，生成代码
            /// 遵守指针边界、别名、并发与展开规则，并产生有效的 R。bool/char/枚举、
            /// 引用和函数指针等类型的有效值约束不能由签名匹配推导。
            #[allow(non_snake_case, clippy::too_many_arguments)]
            #[inline]
            pub unsafe fn call(&self, $($p: $p),*) -> R {
                assert!(
                    self.host,
                    "JIT 目标不能在当前宿主执行"
                );
                // 使用 unsafe 函数指针执行，避免内部制造可在任意安全上下文调用的指针。
                let function: unsafe extern "C" fn($($p),*) -> R =
                    unsafe { std::mem::transmute(self.address) };
                unsafe { function($($p),*) }
            }
        }
    };
}

jit_fn_call!();
jit_fn_call!(A);
jit_fn_call!(A, B);
jit_fn_call!(A, B, C);
jit_fn_call!(A, B, C, D);
jit_fn_call!(A, B, C, D, E);
jit_fn_call!(A, B, C, D, E, F);
jit_fn_call!(A, B, C, D, E, F, G);
jit_fn_call!(A, B, C, D, E, F, G, H);
jit_fn_call!(A, B, C, D, E, F, G, H, I);
jit_fn_call!(A, B, C, D, E, F, G, H, I, J);
jit_fn_call!(A, B, C, D, E, F, G, H, I, J, K);
jit_fn_call!(A, B, C, D, E, F, G, H, I, J, K, L);
jit_fn_call!(A, B, C, D, E, F, G, H, I, J, K, L, M);
jit_fn_call!(A, B, C, D, E, F, G, H, I, J, K, L, M, N);
jit_fn_call!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O);
jit_fn_call!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P);

/// 切片适配：**指针 + 长度** ABI（不是 C `...`）。
///
/// JIT 函数签名为 `(ptr: *const T, len: usize) -> R`；Rust 侧传 `&[T]`，
/// 长度由 `len` 明示，不依赖 ABI 自动计数，也没有外部 C 变参保存区问题。
pub struct JitSliceFn<'a, T, R> {
    inner: JitFn<'a, extern "C" fn(*const T, usize) -> R>,
}

impl<T, R> JitSliceFn<'_, T, R> {
    /// 调 JIT：`f(slice.as_ptr(), slice.len())`。
    ///
    /// # Safety
    /// 须满足 `JitFn::call` 契约；callee 只可在切片范围内读取有效字段，遵守共享
    /// 借用规则，不得在调用结束后保留指针。切片长度不证明 callee 实际遵守边界。
    pub unsafe fn call(&self, args: &[T]) -> R {
        unsafe { self.inner.call(args.as_ptr(), args.len()) }
    }

    /// 产物目标是否与宿主一致（`call` 会检查）。
    pub fn is_host_compatible(&self) -> bool {
        self.inner.is_host_compatible()
    }

    /// 绑定时的 ABI 签名。
    pub fn abi(&self) -> Option<&JitSigShape> {
        self.inner.abi()
    }
}

/// 可变切片适配：JIT 函数签名为 `(ptr: *mut T, len: usize) -> R`。
pub struct JitSliceMutFn<'a, T, R> {
    inner: JitFn<'a, extern "C" fn(*mut T, usize) -> R>,
}

impl<T, R> JitSliceMutFn<'_, T, R> {
    /// 调 JIT：`f(slice.as_mut_ptr(), slice.len())`。
    ///
    /// # Safety
    /// 须满足 `JitFn::call` 契约；callee 只能访问切片范围，返回时所有元素仍为有效 T，
    /// 不得保留指针或破坏独占借用。覆盖拥有资源的值还须正确处理其所有权。
    pub unsafe fn call(&self, args: &mut [T]) -> R {
        unsafe { self.inner.call(args.as_mut_ptr(), args.len()) }
    }

    pub fn is_host_compatible(&self) -> bool {
        self.inner.is_host_compatible()
    }

    pub fn abi(&self) -> Option<&JitSigShape> {
        self.inner.abi()
    }
}

/// 单个值的共享引用适配：JIT 函数签名 `(ptr: *const T) -> R`。
///
/// `T` 不需要 `repr(C)` 或 `JitValue`：绑定层只传指针，字段布局由 JIT 函数与
/// 宿主共同约定。Rust 侧用 `&T` 调用，借用期覆盖整个调用。
pub struct JitRefFn<'a, T, R> {
    inner: JitFn<'a, extern "C" fn(*const T) -> R>,
}

impl<T, R> JitRefFn<'_, T, R> {
    /// 调 JIT：`f(&value as *const T)`。
    ///
    /// # Safety
    /// 须满足 `JitFn::call` 契约；callee 须使用 T 的真实布局，仅访问有效字段，
    /// 遵守共享借用规则，且不得在返回后保留指针。
    pub unsafe fn call(&self, value: &T) -> R {
        unsafe { self.inner.call(value as *const T) }
    }

    pub fn is_host_compatible(&self) -> bool {
        self.inner.is_host_compatible()
    }

    pub fn abi(&self) -> Option<&JitSigShape> {
        self.inner.abi()
    }
}

/// 单个值的可变引用适配：JIT 函数签名 `(ptr: *mut T) -> R`。
pub struct JitRefMutFn<'a, T, R> {
    inner: JitFn<'a, extern "C" fn(*mut T) -> R>,
}

impl<T, R> JitRefMutFn<'_, T, R> {
    /// 调 JIT：`f(&mut value as *mut T)`。
    ///
    /// # Safety
    /// 须满足 `JitFn::call` 契约；callee 须使用 T 的真实布局并遵守独占借用，
    /// 返回时 T 仍有效，资源所有权正确，且没有保留传入的指针。
    pub unsafe fn call(&self, value: &mut T) -> R {
        unsafe { self.inner.call(value as *mut T) }
    }

    pub fn is_host_compatible(&self) -> bool {
        self.inner.is_host_compatible()
    }

    pub fn abi(&self) -> Option<&JitSigShape> {
        self.inner.abi()
    }
}

/// 输出缓冲区适配：JIT 函数签名 `(out: *mut T) -> R`。
///
/// 宿主提供对齐的 `MaybeUninit<T>`，调用返回缓冲区及 R；不推断是否初始化。
/// `T` 无需 `repr(C)`/`JitValue`，布局及初始化状态由调用者与 callee 约定。
pub struct JitOutFn<'a, T, R> {
    inner: JitFn<'a, extern "C" fn(*mut T) -> R>,
}

impl<T, R> JitOutFn<'_, T, R> {
    /// 调 JIT：`f(out_ptr)`；返回 `(MaybeUninit<T>, R)`。
    ///
    /// # Safety
    /// 须满足 `JitFn::call` 契约；callee 不得越界写入、读取未初始化字段或保留指针。
    /// 允许不写入或部分写入；调用者只有证明全部字段构成有效 T 后才能 assume_init。
    pub unsafe fn call(&self) -> (std::mem::MaybeUninit<T>, R) {
        let mut out = std::mem::MaybeUninit::<T>::uninit();
        let r = unsafe { self.inner.call(out.as_mut_ptr()) };
        (out, r)
    }

    pub fn is_host_compatible(&self) -> bool {
        self.inner.is_host_compatible()
    }

    pub fn abi(&self) -> Option<&JitSigShape> {
        self.inner.abi()
    }
}

/// 带一个输入的聚合**输出**绑定：JIT 函数签名 `(a: A, out: *mut T) -> R`。
pub struct JitOutWithFn<'a, A, T, R> {
    inner: JitFn<'a, extern "C" fn(A, *mut T) -> R>,
}

impl<A, T, R> JitOutWithFn<'_, A, T, R> {
    /// 调 JIT：`f(a, out_ptr)`；返回 `(MaybeUninit<T>, R)`。
    ///
    /// # Safety
    /// 与 [`JitOutFn::call`] 相同；A 中的指针与资源还须满足 callee 的输入契约。
    pub unsafe fn call(&self, a: A) -> (std::mem::MaybeUninit<T>, R) {
        let mut out = std::mem::MaybeUninit::<T>::uninit();
        let r = unsafe { self.inner.call(a, out.as_mut_ptr()) };
        (out, r)
    }

    pub fn is_host_compatible(&self) -> bool {
        self.inner.is_host_compatible()
    }

    pub fn abi(&self) -> Option<&JitSigShape> {
        self.inner.abi()
    }
}

impl<M: TargetMachine> JitLoader<M> {
    /// v32 M2-a：按引用传聚合（只读）——绑定 `(ptr: *const T) -> R`。
    ///
    /// 绑定只检查指针 ABI；执行时须证明 callee 使用正确字段布局。
    ///
    /// ```compile_fail,E0133
    /// use forge_codegen::{jit::JitLoader, x86};
    /// fn execute(loader: &JitLoader<x86::TargetMachine>) {
    ///     loader.bind_ref::<i64, ()>("entry").unwrap().call(&0);
    /// }
    /// ```
    #[allow(clippy::result_large_err)]
    pub fn bind_ref<T: 'static, R: JitValue>(
        &self,
        name: &str,
    ) -> Result<JitRefFn<'_, T, R>, JitBindError> {
        let inner = self.bind::<extern "C" fn(*const T) -> R>(name)?;
        Ok(JitRefFn { inner })
    }

    /// v32 M2-a：按引用传聚合（可写）——绑定 `(ptr: *mut T) -> R`。
    ///
    /// ```compile_fail,E0133
    /// use forge_codegen::{jit::JitLoader, x86};
    /// fn execute(loader: &JitLoader<x86::TargetMachine>) {
    ///     loader.bind_ref_mut::<i64, ()>("entry").unwrap().call(&mut 0);
    /// }
    /// ```
    #[allow(clippy::result_large_err)]
    pub fn bind_ref_mut<T: 'static, R: JitValue>(
        &self,
        name: &str,
    ) -> Result<JitRefMutFn<'_, T, R>, JitBindError> {
        let inner = self.bind::<extern "C" fn(*mut T) -> R>(name)?;
        Ok(JitRefMutFn { inner })
    }

    /// 绑定输出缓冲区 `(out: *mut T) -> R`，调用返回 `(MaybeUninit<T>, R)`。
    ///
    /// 绑定不承诺 callee 会写入完整 T，初始化状态由调用者判断。
    ///
    /// ```compile_fail,E0133
    /// use forge_codegen::{jit::JitLoader, x86};
    /// fn execute(loader: &JitLoader<x86::TargetMachine>) {
    ///     let _ = loader.bind_out::<String, ()>("entry").unwrap().call();
    /// }
    /// ```
    #[allow(clippy::result_large_err)]
    pub fn bind_out<T: 'static, R: JitValue>(
        &self,
        name: &str,
    ) -> Result<JitOutFn<'_, T, R>, JitBindError> {
        let inner = self.bind::<extern "C" fn(*mut T) -> R>(name)?;
        Ok(JitOutFn { inner })
    }

    /// v32 M2-c2：带一个输入的聚合输出——绑定 `(a: A, out: *mut T) -> R`。
    ///
    /// ```compile_fail,E0133
    /// use forge_codegen::{jit::JitLoader, x86};
    /// fn execute(loader: &JitLoader<x86::TargetMachine>) {
    ///     let _ = loader.bind_out_with::<u64, String, ()>("entry").unwrap().call(1);
    /// }
    /// ```
    #[allow(clippy::result_large_err)]
    pub fn bind_out_with<A: JitValue, T: 'static, R: JitValue>(
        &self,
        name: &str,
    ) -> Result<JitOutWithFn<'_, A, T, R>, JitBindError> {
        let inner = self.bind::<extern "C" fn(A, *mut T) -> R>(name)?;
        Ok(JitOutWithFn { inner })
    }

    /// 绑定 `(ptr, len)` ABI 的 JIT 函数，调用传 `&[T]`。
    ///
    /// 长度显式、运行时可变，不需要 C `...`；执行仍需证明 callee 遵守边界。
    ///
    /// ```compile_fail,E0133
    /// use forge_codegen::{jit::JitLoader, x86};
    /// fn execute(loader: &JitLoader<x86::TargetMachine>) {
    ///     loader.bind_slice::<i64, ()>("entry").unwrap().call(&[0]);
    /// }
    /// ```
    #[allow(clippy::result_large_err)]
    pub fn bind_slice<T: 'static, R: JitValue>(
        &self,
        name: &str,
    ) -> Result<JitSliceFn<'_, T, R>, JitBindError> {
        let inner = self.bind::<extern "C" fn(*const T, usize) -> R>(name)?;
        Ok(JitSliceFn { inner })
    }

    /// 绑定可变切片 `(ptr: *mut T, len)` ABI。
    ///
    /// ```compile_fail,E0133
    /// use forge_codegen::{jit::JitLoader, x86};
    /// fn execute(loader: &JitLoader<x86::TargetMachine>) {
    ///     loader.bind_slice_mut::<i64, ()>("entry").unwrap().call(&mut [0]);
    /// }
    /// ```
    #[allow(clippy::result_large_err)]
    pub fn bind_slice_mut<T: 'static, R: JitValue>(
        &self,
        name: &str,
    ) -> Result<JitSliceMutFn<'_, T, R>, JitBindError> {
        let inner = self.bind::<extern "C" fn(*mut T, usize) -> R>(name)?;
        Ok(JitSliceMutFn { inner })
    }

    /// v32：按**产物 ABI 签名**绑定类型化函数句柄。
    ///
    /// 绑定只做签名校验，不执行代码；跨目标时 `call` 会 panic。
    #[allow(clippy::result_large_err)]
    pub fn bind<F: JitCallSignature>(&self, name: &str) -> Result<JitFn<'_, F>, JitBindError> {
        let entry = self
            .entry(name)
            .map_err(|e| JitBindError::Lookup(e.to_string()))?;
        self.bind_entry(entry, name)
    }

    /// 按模块身份绑定内部或私有函数；来自另一 loader 的身份不会解析。
    #[allow(clippy::result_large_err)]
    pub fn bind_symbol<F: JitCallSignature>(
        &self,
        id: super::SymbolId,
    ) -> Result<JitFn<'_, F>, JitBindError> {
        let entry = self
            .entry_by_id(id)
            .map_err(|e| JitBindError::Lookup(e.to_string()))?;
        self.bind_entry(entry, &format!("{id:?}"))
    }

    #[allow(clippy::result_large_err)]
    fn bind_entry<F: JitCallSignature>(
        &self,
        entry: &super::CompiledEntry,
        name: &str,
    ) -> Result<JitFn<'_, F>, JitBindError> {
        if entry.jit_sig.variadic {
            return Err(JitBindError::Variadic {
                name: name.to_string(),
            });
        }
        let source = F::source(&entry.jit_sig.target);
        let abi = super::abi::validate(
            &source,
            &entry.jit_sig,
            self.context.call_planner().as_ref(),
        )?;
        let host = entry.native
            && super::host::validate(&source, &entry.jit_sig, self.host_abi.as_deref())?;
        Ok(JitFn {
            address: entry.working_address as *const u8,
            abi: Some(abi.clone()),
            source: Some(entry.jit_sig.source.clone()),
            host,
            _marker: std::marker::PhantomData,
        })
    }

    /// v32：只校验**源码签名**（IR 语义契约），不返回可调用指针。
    #[allow(clippy::result_large_err)]
    pub fn bind_source<F: JitCallSignature>(
        &self,
        name: &str,
    ) -> Result<JitSigShape, JitBindError> {
        let entry = self
            .entry(name)
            .map_err(|e| JitBindError::Lookup(e.to_string()))?;
        if entry.jit_sig.variadic {
            return Err(JitBindError::Variadic {
                name: name.to_string(),
            });
        }
        let expected = F::source(&entry.jit_sig.target);
        compare_shape(&expected, &entry.jit_sig.source, "源码")?;
        Ok(expected)
    }

    /// 绑定 C 变参函数，只校验固定前缀与 `variadic`，不执行代码。
    ///
    /// 泛型 `call` 无法表达 C 变参，执行须经 unsafe `raw()`；调用者须验证目标
    /// 的变参 ABI、参数提升及 callee 的读取/终止规则。
    #[allow(clippy::result_large_err)]
    pub fn bind_variadic<F: JitCallSignature>(
        &self,
        name: &str,
    ) -> Result<JitFn<'_, F>, JitBindError> {
        let entry = self
            .entry(name)
            .map_err(|e| JitBindError::Lookup(e.to_string()))?;
        if !entry.jit_sig.variadic {
            return Err(JitBindError::NotVariadic {
                name: name.to_string(),
            });
        }
        let source = F::source(&entry.jit_sig.target);
        if !source.variadic {
            return Err(JitBindError::NotVariadic {
                name: format!("{name}（请求的 Rust 类型不是变参）"),
            });
        }
        let abi = super::abi::validate(
            &source,
            &entry.jit_sig,
            self.context.call_planner().as_ref(),
        )?;
        let host = entry.native
            && super::host::validate(&source, &entry.jit_sig, self.host_abi.as_deref())?;
        Ok(JitFn {
            address: entry.working_address as *const u8,
            abi: Some(abi.clone()),
            source: Some(entry.jit_sig.source.clone()),
            host,
            _marker: std::marker::PhantomData,
        })
    }

    /// 带显式长度契约的变参绑定。
    ///
    /// `Counted { param }` 会校验固定前缀第 `param` 个形参是整数；`Sentinel`/`Format`
    /// 只记录契约，由 callee 实现。长度怎么处理由调用者选择，而不是 ABI 自动猜。
    ///
    #[allow(clippy::result_large_err)]
    pub fn bind_variadic_with_termination<F: JitCallSignature>(
        &self,
        name: &str,
        termination: VariadicTermination,
    ) -> Result<JitVariadicFn<'_, F>, JitBindError> {
        let inner = self.bind_variadic::<F>(name)?;
        let signature = &self
            .entry(name)
            .map_err(|e| JitBindError::Lookup(e.to_string()))?
            .jit_sig;
        super::abi::validate_termination(signature, termination)?;
        Ok(JitVariadicFn { inner, termination })
    }

    /// 不做签名校验；call 与 raw 的宿主／存储检查仍然生效。
    ///
    /// # Safety
    /// F 必须是与产物 ABI 完全一致的函数指针类型。执行仍须遵守 `JitFn::call`
    /// 的内存和值有效性契约；本方法既不完成链接，也不验证代码语义。
    ///
    /// ```compile_fail,E0133
    /// use forge_codegen::{jit::JitLoader, x86};
    /// fn bind(loader: &JitLoader<x86::TargetMachine>) {
    ///     let _ = loader.bind_raw::<extern "C" fn()>("entry");
    /// }
    /// ```
    #[allow(clippy::result_large_err)]
    pub unsafe fn bind_raw<F>(&self, name: &str) -> Result<JitFn<'_, F>, JitBindError> {
        let entry = self
            .entry(name)
            .map_err(|e| JitBindError::Lookup(e.to_string()))?;
        let host = entry.native
            && self
                .host_abi
                .as_ref()
                .is_some_and(|r| super::host::supports(r, &entry.jit_sig));
        Ok(JitFn {
            address: entry.working_address as *const u8,
            abi: entry.jit_sig.abi.clone(),
            source: Some(entry.jit_sig.source.clone()),
            host,
            _marker: std::marker::PhantomData,
        })
    }
}
