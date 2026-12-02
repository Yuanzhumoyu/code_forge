//! 线程状态所有权：当前线程构造并使用，系统在线程句柄发信号后调 cleanup。
//! 回收可以晚于 Join 返回，但不会早于线程退出；不依赖 Rust/CRT 的线程启动包装器。
//! 回调所在模块以 GetModuleHandleEx(PIN|FROM_ADDRESS) 固定到进程结束，避免静态库
//! 被链接进可卸载 DLL 后悬挂回调。此运行时选择进程生命周期，暂不提供 DLL 卸载协议。
use super::*;

pub(super) fn get(table: &mut FuncRefTable, target: &TlsLayout) -> Result<Function, ForgeError> {
    let mut b = target.builder(THREAD, &[], &[TypeId::PTR]);
    let (entry, _) = b.create_entry_block();
    let initialize = b.create_block();
    let pin = b.create_block();
    let allocate_index = b.create_block();
    let publish_index = b.create_block();
    let cancel = b.create_block();
    let read = b.create_block();
    let check_error = b.create_block();
    let allocate = b.create_block();
    let open = b.create_block();
    let register = b.create_block();
    let publish = b.create_block();
    let close = b.create_block();
    let free = b.create_block();
    let die = b.create_block();
    let (done, result) = b.create_block_with_params(&[(TypeId::PTR, "state")]);
    b.switch_to_block(entry);
    let process = b.global_addr(GlobalId::new(table.intern_global_named(PROCESS)));
    let callback = b.global_addr(GlobalId::new(table.intern_global_named(CLEANUP)));
    let zero = b.const_int(0, TypeId::I32);
    let null_int = b.const_int(0, target.size_ty);
    let null = b.inttoptr(null_int, TypeId::PTR);
    let pending = b.alloca(TypeId::I32, 1);
    let module = b.alloca(TypeId::PTR, 1);
    b.store(zero, pending);
    let index_addr = target.field(&mut b, process, &target.process, 1);
    let began = call(
        &mut b,
        table,
        "InitOnceBeginInitialize",
        &[process, zero, pending, null],
        &[TypeId::I32],
    )[0];
    let ok = b.icmp(IntCC::Ne, began, zero);
    b.branch(ok, initialize, &[], die, &[]);
    b.switch_to_block(initialize);
    let value = b.load(pending, TypeId::I32);
    let first = b.icmp(IntCC::Ne, value, zero);
    b.branch(first, pin, &[], read, &[]);
    b.switch_to_block(pin);
    let pin_flags = b.const_int(5, TypeId::I32); // PIN | FROM_ADDRESS
    let pinned = call(
        &mut b,
        table,
        "GetModuleHandleExW",
        &[pin_flags, callback, module],
        &[TypeId::I32],
    )[0];
    let ok = b.icmp(IntCC::Ne, pinned, zero);
    b.branch(ok, allocate_index, &[], cancel, &[]);
    b.switch_to_block(allocate_index);
    let index = call(&mut b, table, "TlsAlloc", &[], &[TypeId::I32])[0];
    let invalid = b.const_int(u32::MAX, TypeId::I32);
    let failed = b.icmp(IntCC::Eq, index, invalid);
    b.branch(failed, cancel, &[], publish_index, &[]);
    b.switch_to_block(publish_index);
    b.store(index, index_addr);
    let completed = call(
        &mut b,
        table,
        "InitOnceComplete",
        &[process, zero, null],
        &[TypeId::I32],
    )[0];
    let ok = b.icmp(IntCC::Ne, completed, zero);
    b.branch(ok, read, &[], die, &[]);
    b.switch_to_block(cancel);
    let failed = b.const_int(4, TypeId::I32);
    call(
        &mut b,
        table,
        "InitOnceComplete",
        &[process, failed, null],
        &[TypeId::I32],
    );
    b.jump(die, &[]);
    b.switch_to_block(read);
    let index = b.load(index_addr, TypeId::I32);
    let current = call(&mut b, table, "TlsGetValue", &[index], &[TypeId::PTR])[0];
    let exists = b.is_not_null(current);
    b.branch(exists, done, &[current], check_error, &[]);
    b.switch_to_block(check_error);
    let error = call(&mut b, table, "GetLastError", &[], &[TypeId::I32])[0];
    let ok = b.icmp(IntCC::Eq, error, zero);
    b.branch(ok, allocate, &[], die, &[]);
    b.switch_to_block(allocate);
    let state = target.allocate(&mut b, table, &target.state);
    let ok = b.is_not_null(state);
    b.branch(ok, open, &[], die, &[]);
    b.switch_to_block(open);
    let head_addr = target.field(&mut b, state, &target.state, 0);
    let thread_addr = target.field(&mut b, state, &target.state, 1);
    let wait_addr = target.field(&mut b, state, &target.state, 2);
    b.store(null, head_addr);
    let id = call(&mut b, table, "GetCurrentThreadId", &[], &[TypeId::I32])[0];
    let synchronize = b.const_int(0x100000, TypeId::I32);
    let thread = call(
        &mut b,
        table,
        "OpenThread",
        &[synchronize, zero, id],
        &[TypeId::PTR],
    )[0];
    let ok = b.is_not_null(thread);
    b.branch(ok, register, &[], free, &[]);
    b.switch_to_block(register);
    b.store(thread, thread_addr);
    let infinite = b.const_int(u32::MAX, TypeId::I32);
    let once = b.const_int(8, TypeId::I32); // WT_EXECUTEONLYONCE
    // 不使用 WAITTHREAD 执行回调；cleanup 内需注销 wait，不能占用系统 wait 线程。
    let registered = call(
        &mut b,
        table,
        "RegisterWaitForSingleObject",
        &[wait_addr, thread, callback, state, infinite, once],
        &[TypeId::I32],
    )[0];
    let ok = b.icmp(IntCC::Ne, registered, zero);
    b.branch(ok, publish, &[], close, &[]);
    b.switch_to_block(publish);
    let stored = call(
        &mut b,
        table,
        "TlsSetValue",
        &[index, state],
        &[TypeId::I32],
    )[0];
    let ok = b.icmp(IntCC::Ne, stored, zero);
    // 注册后回调已拥有回收责任。设置失败时先注销，确认不会再回调才能释放状态。
    let cancel_wait = b.create_block();
    b.branch(ok, done, &[state], cancel_wait, &[]);
    b.switch_to_block(cancel_wait);
    let wait = b.load(wait_addr, TypeId::PTR);
    let minus_one = b.const_int(-1, target.size_ty);
    let wait_all = b.inttoptr(minus_one, TypeId::PTR);
    let cancelled = call(
        &mut b,
        table,
        "UnregisterWaitEx",
        &[wait, wait_all],
        &[TypeId::I32],
    )[0];
    let ok = b.icmp(IntCC::Ne, cancelled, zero);
    b.branch(ok, close, &[], die, &[]);
    b.switch_to_block(close);
    call(&mut b, table, "CloseHandle", &[thread], &[TypeId::I32]);
    b.jump(free, &[]);
    b.switch_to_block(free);
    target.free(&mut b, table, state, &target.state);
    b.jump(die, &[]);
    b.switch_to_block(die);
    abort(&mut b, table);
    b.switch_to_block(done);
    b.ret(&result);
    Ok(b.finish()?)
}

pub(super) fn cleanup(
    table: &mut FuncRefTable,
    target: &TlsLayout,
) -> Result<Function, ForgeError> {
    // WAITORTIMERCALLBACK 的第二参是 BOOLEAN（8 位），不是 BOOL（32 位）。
    let mut b = target.builder(
        CLEANUP,
        &[(TypeId::PTR, "state"), (TypeId::I8, "timed_out")],
        &[],
    );
    let (entry, p) = b.create_entry_block();
    let (scan, node) = b.create_block_with_params(&[(TypeId::PTR, "node")]);
    let release = b.create_block();
    let finish = b.create_block();
    b.switch_to_block(entry);
    let head_addr = target.field(&mut b, p[0], &target.state, 0);
    let head = b.load(head_addr, TypeId::PTR);
    b.jump(scan, &[head]);
    b.switch_to_block(scan);
    let exists = b.is_not_null(node[0]);
    b.branch(exists, release, &[], finish, &[]);
    b.switch_to_block(release);
    let mut fields = Vec::new();
    for (i, ty) in [
        (0, TypeId::PTR),
        (2, TypeId::PTR),
        (3, target.size_ty),
        (4, target.size_ty),
    ] {
        let addr = target.field(&mut b, node[0], &target.node, i);
        fields.push(b.load(addr, ty));
    }
    call(
        &mut b,
        table,
        "__rust_dealloc",
        &[fields[1], fields[2], fields[3]],
        &[],
    );
    target.free(&mut b, table, node[0], &target.node);
    b.jump(scan, &[fields[0]]);
    b.switch_to_block(finish);
    let thread_addr = target.field(&mut b, p[0], &target.state, 1);
    let wait_addr = target.field(&mut b, p[0], &target.state, 2);
    let thread = b.load(thread_addr, TypeId::PTR);
    let wait = b.load(wait_addr, TypeId::PTR);
    let zero = b.const_int(0, target.size_ty);
    let null = b.inttoptr(zero, TypeId::PTR);
    // 回调中不能同步等待自己。单次 wait 不会再触发，异步注销的 ERROR_IO_PENDING
    // 表示当前回调返回后释放注册资源；此后 OS 不会再解引用 context。
    call(
        &mut b,
        table,
        "UnregisterWaitEx",
        &[wait, null],
        &[TypeId::I32],
    );
    call(&mut b, table, "CloseHandle", &[thread], &[TypeId::I32]);
    target.free(&mut b, table, p[0], &target.state);
    b.ret(&[]);
    Ok(b.finish()?)
}
