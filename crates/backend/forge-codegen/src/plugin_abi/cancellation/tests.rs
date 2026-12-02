use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct Signal {
    cancelled: AtomicBool,
    polls: AtomicUsize,
    retains: AtomicUsize,
    releases: AtomicUsize,
}

unsafe extern "C" fn retain_signal(context: *const c_void) {
    let signal = unsafe { &*context.cast::<Signal>() };
    signal.retains.fetch_add(1, Ordering::SeqCst);
    unsafe { Arc::increment_strong_count(context.cast::<Signal>()) };
}

unsafe extern "C" fn release_signal(context: *const c_void) {
    let signal = unsafe { &*context.cast::<Signal>() };
    signal.releases.fetch_add(1, Ordering::SeqCst);
    unsafe { Arc::decrement_strong_count(context.cast::<Signal>()) };
}

unsafe extern "C" fn poll_signal(context: *const c_void) -> u8 {
    let signal = unsafe { &*context.cast::<Signal>() };
    signal.polls.fetch_add(1, Ordering::SeqCst);
    u8::from(signal.cancelled.load(Ordering::SeqCst))
}

fn signal() -> (Arc<Signal>, PluginCancellation) {
    let signal = Arc::new(Signal {
        cancelled: AtomicBool::new(false),
        polls: AtomicUsize::new(0),
        retains: AtomicUsize::new(0),
        releases: AtomicUsize::new(0),
    });
    let raw = PluginCancellation {
        context: Arc::as_ptr(&signal).cast(),
        retain: Some(retain_signal),
        release: Some(release_signal),
        is_cancelled: Some(poll_signal),
    };
    (signal, raw)
}

#[test]
fn imported_signal_owns_one_reference_and_cancellation_is_latched() {
    let (signal, raw) = signal();
    let imported = unsafe { raw.import() }.unwrap();
    let clone = imported.clone();
    assert_eq!(signal.retains.load(Ordering::SeqCst), 1);
    assert_eq!(Arc::strong_count(&signal), 2);
    assert!(!imported.is_cancelled());
    signal.cancelled.store(true, Ordering::SeqCst);
    assert!(clone.is_cancelled());
    signal.cancelled.store(false, Ordering::SeqCst);
    assert!(imported.is_cancelled());
    assert_eq!(signal.polls.load(Ordering::SeqCst), 2);
    drop(imported);
    assert_eq!(signal.releases.load(Ordering::SeqCst), 0);
    drop(clone);
    assert_eq!(signal.releases.load(Ordering::SeqCst), 1);
    assert_eq!(Arc::strong_count(&signal), 1);
}

#[test]
fn imported_signal_survives_publisher_and_can_be_polled_on_other_threads() {
    let token = CancellationToken::new();
    let owner = RequestCancellation::new(&token);
    let imported = unsafe { owner.as_raw().import() }.unwrap();
    drop(owner);
    std::thread::scope(|scope| {
        let imported = &imported;
        scope
            .spawn(move || assert!(!imported.is_cancelled()))
            .join()
            .unwrap();
        token.cancel();
        scope
            .spawn(move || assert!(imported.is_cancelled()))
            .join()
            .unwrap();
    });
    assert!(imported.is_cancelled());
}

#[test]
fn incomplete_signal_is_rejected_before_any_callback() {
    let (signal, raw) = signal();
    for malformed in [
        PluginCancellation {
            context: std::ptr::null(),
            ..raw
        },
        PluginCancellation {
            retain: None,
            ..raw
        },
        PluginCancellation {
            release: None,
            ..raw
        },
        PluginCancellation {
            is_cancelled: None,
            ..raw
        },
    ] {
        assert!(unsafe { malformed.import() }.is_err());
    }
    assert_eq!(signal.retains.load(Ordering::SeqCst), 0);
    assert_eq!(signal.releases.load(Ordering::SeqCst), 0);
    assert_eq!(signal.polls.load(Ordering::SeqCst), 0);
}

#[test]
fn raw_request_cancellation_rejects_work_and_releases_owned_signal() {
    let (signal, raw) = signal();
    let server = crate::plugin_abi::PluginServer::new();
    signal.cancelled.store(true, Ordering::SeqCst);
    let handle = unsafe { server.request_raw(std::ptr::null(), 0, &raw, |_, _| unreachable!()) };
    assert_ne!(handle, 0);
    let (mut length, mut status) = (0, u32::MAX);
    unsafe { server.read(handle, std::ptr::null_mut(), 0, &mut length, &mut status) };
    assert_eq!(status, crate::plugin_abi::STATUS_ERROR);
    assert_eq!(signal.retains.load(Ordering::SeqCst), 1);
    assert_eq!(signal.releases.load(Ordering::SeqCst), 1);
    assert_eq!(server.release(handle), crate::plugin_abi::TRANSPORT_OK);
    assert_eq!(
        unsafe { server.request_raw(std::ptr::null(), 0, std::ptr::null(), |_, _| unreachable!()) },
        0
    );
}
