//! rustc 原子访存的源契约：泛型常量决定内存序，目标布局决定访问大小。
//! 指针宽度、寄存器宽度和原子能力各自独立，不能用宿主 usize 或 I64 代替。
use super::*;
use rustc_middle::ty::GenericArgs;

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    /// rustc 的 AtomicOrdering 编码与 Forge 不同，必须显式映射。
    /// 不解析历史 intrinsic 后缀名；当前工具链的泛型参数是唯一事实源。
    fn atomic_ordering(
        &self,
        substs: GenericArgs<'tcx>,
        index: usize,
    ) -> Result<Ordering, ForgeError> {
        let value = substs.const_at(index).try_to_value().ok_or_else(|| {
            ForgeError::Message("atomic ordering must be a monomorphized constant".into())
        })?;
        // AtomicOrdering 是枚举，ValTree 的第一个分支叶子是判别值；
        // bool const 才直接是叶子，不能把两种常量表示混用。
        let code = value
            .try_to_branch()
            .and_then(|fields| fields.first())
            .and_then(|tag| tag.try_to_leaf())
            .map(|v| v.to_u32());
        match code {
            Some(0) => Ok(Ordering::Monotonic),
            Some(1) => Ok(Ordering::Release),
            Some(2) => Ok(Ordering::Acquire),
            Some(3) => Ok(Ordering::AcquireRelease),
            Some(4) => Ok(Ordering::SequentiallyConsistent),
            _ => Err(ForgeError::Message(format!(
                "invalid atomic ordering {code:?}"
            ))),
        }
    }

    pub(super) fn lower_atomic_access(
        &mut self,
        name: &str,
        args: &[Value],
        substs: GenericArgs<'tcx>,
    ) -> Result<Vec<Value>, ForgeError> {
        if matches!(name, "atomic_fence" | "atomic_singlethreadfence") {
            if !args.is_empty() {
                return Err(ForgeError::Message(format!(
                    "{name}: fence takes no runtime arguments"
                )));
            }
            let ordering = self.atomic_ordering(substs, 0)?;
            if ordering == Ordering::Monotonic {
                return Err(ForgeError::Message("atomic fence cannot be relaxed".into()));
            }
            let scope = if name == "atomic_singlethreadfence" {
                SynchronizationScope::SingleThread
            } else {
                SynchronizationScope::CrossThread
            };
            self.builder.fence_in_scope(ordering, scope);
            return Ok(vec![]);
        }
        let store = name == "atomic_store";
        let expected_args = if store { 2 } else { 1 };
        if args.len() != expected_args {
            return Err(ForgeError::Message(format!(
                "{name}: expected {expected_args} runtime arguments, got {}",
                args.len()
            )));
        }
        let (ty, align) = self.atomic_type(name, substs.type_at(0))?;
        let ordering = self.atomic_ordering(substs, 1)?;
        if (store && matches!(ordering, Ordering::Acquire | Ordering::AcquireRelease))
            || (!store && matches!(ordering, Ordering::Release | Ordering::AcquireRelease))
        {
            return Err(ForgeError::Message(format!(
                "{name}: invalid ordering {ordering:?}"
            )));
        }
        // 新版 core 的 volatile 是第三个泛型常量，与原子内存序正交。
        let volatile = substs
            .const_at(2)
            .try_to_value()
            .and_then(|v| v.try_to_bool())
            .ok_or_else(|| {
                ForgeError::Message("atomic volatility must be a bool constant".into())
            })?;
        let access = AtomicAccess {
            volatile,
            ..AtomicAccess::new(ordering, align)
        };
        if store {
            self.builder.atomic_store(args[1], args[0], access);
            Ok(vec![])
        } else {
            Ok(vec![self.builder.atomic_load(args[0], ty, access)])
        }
    }

    /// 对所有原子操作复用目标布局与能力校验；32 位地址不排除 64 位原子。
    fn atomic_type(&self, name: &str, source_ty: Ty<'tcx>) -> Result<(TypeId, u32), ForgeError> {
        if !matches!(source_ty.kind(), ty::Int(_) | ty::Uint(_) | ty::RawPtr(..)) {
            return Err(ForgeError::Message(format!(
                "{name}: requires integer or thin pointer, got {source_ty}"
            )));
        }
        if let ty::RawPtr(pointee, _) = source_ty.kind()
            && !pointee.is_sized(self.tcx, ty::TypingEnv::fully_monomorphized())
        {
            return Err(ForgeError::Message(format!(
                "{name}: atomic access requires a thin pointer, got {source_ty}"
            )));
        }
        let ty = map_type(source_ty, self.tcx, self.builder.type_ctx())?;
        let layout = self.type_layout(source_ty)?;
        let bits = layout.size.bits();
        let target = &self.tcx.sess.target;
        // 目标允许的访问宽度不等于地址宽度（32 位目标可能有 64 位原子）。
        // 这里只检查 rustc 的目标声明；具体 ISA 是否实现该宽度仍由机器规则决定。
        let cpu = self
            .tcx
            .sess
            .opts
            .cg
            .target_cpu
            .as_deref()
            .unwrap_or("generic");
        let (minimum, maximum) = target.atomic_widths(cpu);
        if bits < minimum || bits > maximum {
            return Err(ForgeError::Message(format!(
                "{name}: {bits}-bit access outside target atomic range {}..={}",
                minimum, maximum
            )));
        }
        let align = u32::try_from(layout.size.bytes()).map_err(|_| {
            ForgeError::Message("atomic access size exceeds alignment representation".into())
        })?;
        Ok((ty, align))
    }

    pub(super) fn lower_atomic_rmw(
        &mut self,
        name: &str,
        args: &[Value],
        substs: GenericArgs<'tcx>,
    ) -> Result<Vec<Value>, ForgeError> {
        let cas = matches!(name, "atomic_cxchg" | "atomic_cxchgweak");
        let expected_args = if cas { 3 } else { 2 };
        if args.len() != expected_args {
            return Err(ForgeError::Message(format!(
                "{name}: expected {expected_args} runtime arguments, got {}",
                args.len()
            )));
        }
        let source_ty = substs.type_at(0);
        self.atomic_type(name, source_ty)?;
        if !self.tcx.sess.target.atomic_cas {
            return Err(ForgeError::Message(format!(
                "{name}: target has no atomic compare/exchange capability"
            )));
        }
        if cas {
            let success = self.atomic_ordering(substs, 1)?;
            let failure = self.atomic_ordering(substs, 2)?;
            if matches!(failure, Ordering::Release | Ordering::AcquireRelease) {
                return Err(ForgeError::Message(format!(
                    "{name}: failure ordering cannot release"
                )));
            }
            let old = self.builder.cmpxchg(
                args[0],
                args[1],
                args[2],
                success,
                failure,
                name == "atomic_cxchgweak",
            );
            // IR 只有旧值结果，目标实现必须提供强 CAS；weak 允许采用强实现。
            let (observed, expected) = if source_ty.is_raw_ptr() {
                let address_ty = self.usize_ty();
                (
                    self.builder.ptrtoint(old, address_ty),
                    self.builder.ptrtoint(args[1], address_ty),
                )
            } else {
                (old, args[1])
            };
            let ok = self.builder.icmp(IntCC::Eq, observed, expected);
            return Ok(vec![old, ok]);
        }
        let operation = match name {
            "atomic_xchg" => AtomicRmwOp::Xchg,
            "atomic_xadd" => AtomicRmwOp::Add,
            "atomic_xsub" => AtomicRmwOp::Sub,
            "atomic_and" => AtomicRmwOp::And,
            "atomic_nand" => AtomicRmwOp::Nand,
            "atomic_or" => AtomicRmwOp::Or,
            "atomic_xor" => AtomicRmwOp::Xor,
            "atomic_max" => AtomicRmwOp::Max,
            "atomic_min" => AtomicRmwOp::Min,
            "atomic_umax" => AtomicRmwOp::Umax,
            "atomic_umin" => AtomicRmwOp::Umin,
            _ => {
                return Err(ForgeError::Message(format!(
                    "unknown atomic intrinsic {name}"
                )));
            }
        };
        let two_types = matches!(
            operation,
            AtomicRmwOp::Add
                | AtomicRmwOp::Sub
                | AtomicRmwOp::And
                | AtomicRmwOp::Nand
                | AtomicRmwOp::Or
                | AtomicRmwOp::Xor
        );
        if two_types {
            let operand_ty = substs.type_at(1);
            if !((source_ty.is_integral() && operand_ty == source_ty)
                || (source_ty.is_raw_ptr() && operand_ty == self.tcx.types.usize))
            {
                return Err(ForgeError::Message(format!(
                    "{name}: incompatible memory type {source_ty} and operand type {operand_ty}"
                )));
            }
        }
        if matches!(operation, AtomicRmwOp::Max | AtomicRmwOp::Min)
            && !matches!(source_ty.kind(), ty::Int(_))
            || matches!(operation, AtomicRmwOp::Umax | AtomicRmwOp::Umin)
                && !matches!(source_ty.kind(), ty::Uint(_))
        {
            return Err(ForgeError::Message(format!(
                "{name}: signedness does not match {source_ty}"
            )));
        }
        let ordering = self.atomic_ordering(substs, if two_types { 2 } else { 1 })?;
        let old = self
            .builder
            .atomic_rmw(operation, args[0], args[1], ordering);
        // 指针算术的 RHS 已是目标 usize（core 已把元素偏移换成字节偏移）。
        // 内存按等宽整数位图访问，返回值再恢复指针类型，不借宿主 I64。
        let old = if two_types && source_ty.is_raw_ptr() {
            self.builder.inttoptr(old, TypeId::PTR)
        } else {
            old
        };
        Ok(vec![old])
    }
}
